//! `Noise_NNpsk0_25519_ChaChaPoly_SHA256`, responder side only, as used by the
//! encrypted ESPHome Native API.
//!
//! The handshake is a single step: the first handshake message goes in, the
//! reply and the transport ciphers come out. Randomness is supplied by the
//! caller so the module stays free of I/O and entropy sources.

use chacha20poly1305::{AeadInOut, ChaCha20Poly1305, Key, KeyInit, Nonce, Tag};
use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};
use x25519_dalek::{X25519_BASEPOINT_BYTES, x25519};
use zeroize::Zeroize;

const PROTOCOL: &[u8] = b"Noise_NNpsk0_25519_ChaChaPoly_SHA256";

pub const KEY_LEN: usize = 32;
pub const TAG_LEN: usize = 16;
/// Length of both handshake messages: an ephemeral key and the tag of an empty payload.
pub const HANDSHAKE_LEN: usize = KEY_LEN + TAG_LEN;

/// Authentication failed or the peer sent an invalid handshake.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Error;

/// ChaCha20-Poly1305 with the Noise nonce layout: 32 zero bits and a 64-bit little-endian counter.
struct Cipher {
    aead: ChaCha20Poly1305,
    counter: u64,
}

impl Cipher {
    fn new(key: &[u8; KEY_LEN]) -> Self {
        Self {
            aead: ChaCha20Poly1305::new(&Key::from(*key)),
            counter: 0,
        }
    }

    fn next_nonce(&mut self) -> Result<Nonce, Error> {
        // The all-ones counter is reserved by the Noise specification.
        if self.counter == u64::MAX {
            return Err(Error);
        }
        let mut nonce = [0; 12];
        nonce[4..].copy_from_slice(&self.counter.to_le_bytes());
        self.counter += 1;
        Ok(Nonce::from(nonce))
    }

    /// Encrypts `buf[..len]` in place and appends the tag, returning the new length.
    fn seal(&mut self, ad: &[u8], buf: &mut [u8], len: usize) -> Result<usize, Error> {
        let end = len.checked_add(TAG_LEN).ok_or(Error)?;
        let nonce = self.next_nonce()?;
        let (data, rest) = buf.get_mut(..end).ok_or(Error)?.split_at_mut(len);
        let tag = self
            .aead
            .encrypt_inout_detached(&nonce, ad, data.into())
            .map_err(|_| Error)?;
        rest.copy_from_slice(&tag);
        Ok(end)
    }

    /// Decrypts `buf` (ciphertext followed by the tag) in place, returning the plaintext length.
    fn open(&mut self, ad: &[u8], buf: &mut [u8]) -> Result<usize, Error> {
        let len = buf.len().checked_sub(TAG_LEN).ok_or(Error)?;
        let nonce = self.next_nonce()?;
        let (data, tag) = buf.split_at_mut(len);
        let tag = Tag::try_from(&*tag).map_err(|_| Error)?;
        self.aead
            .decrypt_inout_detached(&nonce, ad, data.into(), &tag)
            .map_err(|_| Error)?;
        Ok(len)
    }
}

/// The traffic keys that result from a completed handshake.
pub struct Transport {
    recv: Cipher,
    send: Cipher,
}

impl Transport {
    /// Encrypts `buf[..len]` in place and appends the tag, returning the new length.
    pub fn seal(&mut self, buf: &mut [u8], len: usize) -> Result<usize, Error> {
        self.send.seal(&[], buf, len)
    }

    /// Decrypts `buf` (ciphertext followed by the tag) in place, returning the plaintext length.
    pub fn open(&mut self, buf: &mut [u8]) -> Result<usize, Error> {
        self.recv.open(&[], buf)
    }
}

struct Symmetric {
    chaining_key: [u8; 32],
    hash: [u8; 32],
    cipher: Option<Cipher>,
}

impl Symmetric {
    fn new(prologue: &[&[u8]]) -> Self {
        // The protocol name is longer than the hash, so it is hashed.
        let hash: [u8; 32] = Sha256::digest(PROTOCOL).into();
        let mut state = Self {
            chaining_key: hash,
            hash,
            cipher: None,
        };
        state.mix_hash(prologue);
        state
    }

    fn mix_hash(&mut self, parts: &[&[u8]]) {
        let mut hasher = Sha256::new();
        hasher.update(self.hash);
        for part in parts {
            hasher.update(part);
        }
        self.hash = hasher.finalize().into();
    }

    fn mix_key(&mut self, input: &[u8]) -> Result<(), Error> {
        let (chaining_key, mut key, _) = hkdf(&self.chaining_key, input)?;
        self.chaining_key = chaining_key;
        self.cipher = Some(Cipher::new(&key));
        key.zeroize();
        Ok(())
    }

    fn mix_key_and_hash(&mut self, input: &[u8]) -> Result<(), Error> {
        let (chaining_key, mut digest, mut key) = hkdf(&self.chaining_key, input)?;
        self.chaining_key = chaining_key;
        self.mix_hash(&[&digest]);
        self.cipher = Some(Cipher::new(&key));
        digest.zeroize();
        key.zeroize();
        Ok(())
    }

    /// Verifies the tag of an empty payload and hashes it.
    fn decrypt_empty(&mut self, tag: &[u8; TAG_LEN]) -> Result<(), Error> {
        let mut buf = *tag;
        let cipher = self.cipher.as_mut().ok_or(Error)?;
        cipher.open(&self.hash, &mut buf)?;
        self.mix_hash(&[tag]);
        Ok(())
    }

    /// Encrypts an empty payload, returning its tag.
    fn encrypt_empty(&mut self) -> Result<[u8; TAG_LEN], Error> {
        let mut tag = [0; TAG_LEN];
        let cipher = self.cipher.as_mut().ok_or(Error)?;
        cipher.seal(&self.hash, &mut tag, 0)?;
        self.mix_hash(&[&tag]);
        Ok(tag)
    }

    fn split(&self) -> Result<Transport, Error> {
        let (mut initiator_key, mut responder_key, _) = hkdf(&self.chaining_key, &[])?;
        let transport = Transport {
            recv: Cipher::new(&initiator_key),
            send: Cipher::new(&responder_key),
        };
        initiator_key.zeroize();
        responder_key.zeroize();
        Ok(transport)
    }
}

impl Drop for Symmetric {
    fn drop(&mut self) {
        self.chaining_key.zeroize();
        self.hash.zeroize();
    }
}

/// A hash-sized secret.
type Block = [u8; 32];

fn hmac(key: &Block, parts: &[&[u8]]) -> Result<Block, Error> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).map_err(|_| Error)?;
    for part in parts {
        mac.update(part);
    }
    Ok(mac.finalize().into_bytes().into())
}

/// The three-output HKDF of the Noise specification.
fn hkdf(chaining_key: &Block, input: &[u8]) -> Result<(Block, Block, Block), Error> {
    let mut temp = hmac(chaining_key, &[input])?;
    let first = hmac(&temp, &[&[1]]);
    let second = first.and_then(|first| hmac(&temp, &[&first, &[2]]));
    let third = second.and_then(|second| hmac(&temp, &[&second, &[3]]));
    temp.zeroize();
    Ok((first?, second?, third?))
}

/// Answers the initiator's first message with the second one.
///
/// `prologue` is the data both sides mixed into the handshake before it
/// started. `ephemeral` is a fresh random private key; it must never be reused.
pub fn respond(
    psk: &[u8; KEY_LEN],
    prologue: &[&[u8]],
    ephemeral: &[u8; KEY_LEN],
    message: &[u8],
) -> Result<([u8; HANDSHAKE_LEN], Transport), Error> {
    let message: &[u8; HANDSHAKE_LEN] = message.try_into().map_err(|_| Error)?;
    let (initiator_ephemeral, tag) = message.split_at(KEY_LEN);
    let initiator_ephemeral: [u8; KEY_LEN] = initiator_ephemeral.try_into().map_err(|_| Error)?;
    let tag: [u8; TAG_LEN] = tag.try_into().map_err(|_| Error)?;

    let mut state = Symmetric::new(prologue);

    // -> psk, e
    state.mix_key_and_hash(psk)?;
    state.mix_hash(&[&initiator_ephemeral]);
    state.mix_key(&initiator_ephemeral)?;
    state.decrypt_empty(&tag)?;

    // <- e, ee
    let public = x25519(*ephemeral, X25519_BASEPOINT_BYTES);
    state.mix_hash(&[&public]);
    state.mix_key(&public)?;
    let mut shared = x25519(*ephemeral, initiator_ephemeral);
    let contributory = shared != [0; 32];
    let mixed = state.mix_key(&shared);
    shared.zeroize();
    if !contributory {
        return Err(Error);
    }
    mixed?;
    let tag = state.encrypt_empty()?;

    let mut reply = [0; HANDSHAKE_LEN];
    reply[..KEY_LEN].copy_from_slice(&public);
    reply[KEY_LEN..].copy_from_slice(&tag);
    Ok((reply, state.split()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    const PSK: [u8; 32] = [7; 32];
    const PROLOGUE: &[&[u8]] = &[b"NoiseAPIInit", &[0, 0]];
    const PROLOGUE_BYTES: &[u8] = b"NoiseAPIInit\0\0";

    fn initiator(psk: &[u8; 32]) -> snow::HandshakeState {
        snow::Builder::new("Noise_NNpsk0_25519_ChaChaPoly_SHA256".parse().unwrap())
            .psk(0, psk)
            .unwrap()
            .prologue(PROLOGUE_BYTES)
            .unwrap()
            .build_initiator()
            .unwrap()
    }

    #[test]
    fn interoperates_with_snow_in_both_directions() {
        let mut client = initiator(&PSK);
        let mut first = [0; 64];
        let len = client.write_message(&[], &mut first).unwrap();
        assert_eq!(len, HANDSHAKE_LEN);

        let (reply, mut server) = respond(&PSK, PROLOGUE, &[42; 32], &first[..len]).unwrap();
        let mut payload = [0; 64];
        assert_eq!(client.read_message(&reply, &mut payload).unwrap(), 0);
        let mut client = client.into_transport_mode().unwrap();

        let mut buf = [0; 64];
        buf[..5].copy_from_slice(b"hello");
        let sealed = server.seal(&mut buf, 5).unwrap();
        assert_eq!(sealed, 5 + TAG_LEN);
        let mut plain = [0; 64];
        let n = client.read_message(&buf[..sealed], &mut plain).unwrap();
        assert_eq!(&plain[..n], b"hello");

        let mut sealed = [0; 64];
        let n = client.write_message(b"reply", &mut sealed).unwrap();
        let len = server.open(&mut sealed[..n]).unwrap();
        assert_eq!(&sealed[..len], b"reply");
    }

    #[test]
    fn counters_advance_with_every_message() {
        let mut client = initiator(&PSK);
        let mut first = [0; 64];
        let len = client.write_message(&[], &mut first).unwrap();
        let (reply, mut server) = respond(&PSK, PROLOGUE, &[1; 32], &first[..len]).unwrap();
        client.read_message(&reply, &mut [0; 64]).unwrap();
        let mut client = client.into_transport_mode().unwrap();

        for round in 0..3u8 {
            let mut buf = [round; 40];
            let sealed = server.seal(&mut buf, 8).unwrap();
            let mut plain = [0; 40];
            let n = client.read_message(&buf[..sealed], &mut plain).unwrap();
            assert_eq!(&plain[..n], &[round; 8]);
        }
    }

    #[test]
    fn wrong_psk_is_rejected() {
        let mut client = initiator(&[9; 32]);
        let mut first = [0; 64];
        let len = client.write_message(&[], &mut first).unwrap();
        assert!(respond(&PSK, PROLOGUE, &[42; 32], &first[..len]).is_err());
    }

    #[test]
    fn different_prologue_is_rejected() {
        let mut client = initiator(&PSK);
        let mut first = [0; 64];
        let len = client.write_message(&[], &mut first).unwrap();
        let other: &[&[u8]] = &[b"NoiseAPIInit", &[0, 1, 9]];
        assert!(respond(&PSK, other, &[42; 32], &first[..len]).is_err());
    }

    #[test]
    fn malformed_first_message_is_rejected() {
        assert!(respond(&PSK, PROLOGUE, &[42; 32], &[0; 47]).is_err());
        assert!(respond(&PSK, PROLOGUE, &[42; 32], &[0; 48]).is_err());
    }

    #[test]
    fn tampered_transport_data_is_rejected() {
        let mut client = initiator(&PSK);
        let mut first = [0; 64];
        let len = client.write_message(&[], &mut first).unwrap();
        let (reply, mut server) = respond(&PSK, PROLOGUE, &[42; 32], &first[..len]).unwrap();
        client.read_message(&reply, &mut [0; 64]).unwrap();
        let mut client = client.into_transport_mode().unwrap();

        let mut sealed = [0; 64];
        let n = client.write_message(b"reply", &mut sealed).unwrap();
        sealed[0] ^= 1;
        assert!(server.open(&mut sealed[..n]).is_err());
    }
}
