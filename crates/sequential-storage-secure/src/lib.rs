#![no_std]

use chacha20poly1305::{KeyInit, Tag, XChaCha20Poly1305, XNonce, aead::AeadInPlace};
use core::ops::Range;
use embedded_storage_async::nor_flash::{MultiwriteNorFlash, NorFlash};
use sequential_storage::{
    cache::{Cache, Uncached},
    map::{MapConfig, MapConfigError, MapStorage},
};
use zeroize::Zeroizing;

pub const MAX_NAME_LEN: usize = 64;
pub const MAX_SECRET_LEN: usize = 512;
pub const SCRATCH_SIZE: usize = 736;

const KEY_LEN: usize = 2 + MAX_NAME_LEN * 2;
const HEADER_LEN: usize = 3;
const NONCE_LEN: usize = 24;
const TAG_LEN: usize = 16;
const RECORD_OVERHEAD: usize = HEADER_LEN + NONCE_LEN + TAG_LEN;
const MAX_RECORD_LEN: usize = MAX_SECRET_LEN + RECORD_OVERHEAD;
const VERSION: u8 = 1;
type RecordKey = [u8; KEY_LEN];
type NoCache = Cache<Uncached, Uncached, Uncached, RecordKey>;

/// Implement with a hardware-protected root key and a domain-separated KDF.
pub trait KeyProvider {
    type Error;
    fn derive_key(&mut self, output: &mut [u8; 32]) -> Result<(), Self::Error>;
}

/// Implement using a cryptographically secure entropy source.
pub trait NonceSource {
    type Error;
    fn fill_nonce(&mut self, nonce: &mut [u8; NONCE_LEN]) -> Result<(), Self::Error>;
}

impl<K: KeyProvider> KeyProvider for &mut K {
    type Error = K::Error;

    fn derive_key(&mut self, output: &mut [u8; 32]) -> Result<(), Self::Error> {
        (**self).derive_key(output)
    }
}

impl<R: NonceSource> NonceSource for &mut R {
    type Error = R::Error;

    fn fill_nonce(&mut self, nonce: &mut [u8; NONCE_LEN]) -> Result<(), Self::Error> {
        (**self).fill_nonce(nonce)
    }
}

#[derive(Debug)]
pub enum Error<F, K, R> {
    Storage(sequential_storage::Error<F>),
    Key(K),
    Random(R),
    InvalidName,
    ValueTooLarge,
    BufferTooSmall,
    Missing,
    InvalidRecord,
    Authentication,
}

#[derive(Debug)]
pub enum ConfigError {
    OutOfBounds,
    InvalidMap(MapConfigError),
}

/// An independent map occupying an exclusively owned NOR flash range.
pub struct SecureStorage<S: NorFlash, K, R> {
    map: MapStorage<RecordKey, S, NoCache>,
    key: K,
    random: R,
}

impl<S: NorFlash, K: KeyProvider, R: NonceSource> SecureStorage<S, K, R> {
    pub fn new(flash: S, range: Range<u32>, key: K, random: R) -> Result<Self, ConfigError> {
        if range.start >= range.end || range.end as usize > flash.capacity() {
            return Err(ConfigError::OutOfBounds);
        }
        let config = MapConfig::try_new(range).map_err(ConfigError::InvalidMap)?;
        Ok(Self {
            map: MapStorage::new(flash, config, Cache::new_uncached()),
            key,
            random,
        })
    }

    pub async fn set_secret(
        &mut self,
        namespace: &str,
        name: &str,
        value: &[u8],
        scratch: &mut [u8],
    ) -> Result<(), Error<S::Error, K::Error, R::Error>> {
        let id = record_key(namespace, name).ok_or(Error::InvalidName)?;
        if value.len() > MAX_SECRET_LEN {
            return Err(Error::ValueTooLarge);
        }
        if scratch.len() < SCRATCH_SIZE {
            return Err(Error::BufferTooSmall);
        }
        let mut key = Zeroizing::new([0; 32]);
        self.key.derive_key(&mut key).map_err(Error::Key)?;
        let mut nonce = [0; NONCE_LEN];
        self.random.fill_nonce(&mut nonce).map_err(Error::Random)?;
        let mut record = Zeroizing::new([0; MAX_RECORD_LEN]);
        let len =
            encode(&id, &key, &nonce, value, &mut record).map_err(|_| Error::Authentication)?;
        self.map
            .store_item(scratch, &id, &&record[..len])
            .await
            .map_err(Error::Storage)
    }

    /// Leaves `output` unchanged on any error.
    pub async fn get_secret(
        &mut self,
        namespace: &str,
        name: &str,
        output: &mut [u8],
        scratch: &mut [u8],
    ) -> Result<usize, Error<S::Error, K::Error, R::Error>> {
        let id = record_key(namespace, name).ok_or(Error::InvalidName)?;
        if scratch.len() < SCRATCH_SIZE {
            return Err(Error::BufferTooSmall);
        }
        let stored = self
            .map
            .fetch_item::<&[u8]>(scratch, &id)
            .await
            .map_err(Error::Storage)?
            .ok_or(Error::Missing)?;
        let mut key = Zeroizing::new([0; 32]);
        self.key.derive_key(&mut key).map_err(Error::Key)?;
        decode(&id, &key, stored, output).map_err(|error| match error {
            RecordError::Invalid => Error::InvalidRecord,
            RecordError::BufferTooSmall => Error::BufferTooSmall,
            RecordError::Authentication => Error::Authentication,
        })
    }

    pub async fn remove_secret(
        &mut self,
        namespace: &str,
        name: &str,
        scratch: &mut [u8],
    ) -> Result<(), Error<S::Error, K::Error, R::Error>>
    where
        S: MultiwriteNorFlash,
    {
        let id = record_key(namespace, name).ok_or(Error::InvalidName)?;
        if scratch.len() < SCRATCH_SIZE {
            return Err(Error::BufferTooSmall);
        }
        if self
            .map
            .fetch_item::<&[u8]>(scratch, &id)
            .await
            .map_err(Error::Storage)?
            .is_none()
        {
            return Err(Error::Missing);
        }
        self.map
            .remove_item(scratch, &id)
            .await
            .map_err(Error::Storage)
    }
}

fn record_key(namespace: &str, name: &str) -> Option<RecordKey> {
    if namespace.len() > MAX_NAME_LEN || name.len() > MAX_NAME_LEN {
        return None;
    }
    let mut id = [0; KEY_LEN];
    id[0] = namespace.len() as u8;
    id[1] = name.len() as u8;
    id[2..2 + namespace.len()].copy_from_slice(namespace.as_bytes());
    id[2 + MAX_NAME_LEN..2 + MAX_NAME_LEN + name.len()].copy_from_slice(name.as_bytes());
    Some(id)
}

fn aad(id: &RecordKey, header: &[u8]) -> [u8; HEADER_LEN + KEY_LEN] {
    let mut aad = [0; HEADER_LEN + KEY_LEN];
    aad[..HEADER_LEN].copy_from_slice(header);
    aad[HEADER_LEN..].copy_from_slice(id);
    aad
}

fn encode(
    id: &RecordKey,
    key: &[u8; 32],
    nonce: &[u8; NONCE_LEN],
    value: &[u8],
    record: &mut [u8; MAX_RECORD_LEN],
) -> Result<usize, chacha20poly1305::Error> {
    record[0] = VERSION;
    record[1..3].copy_from_slice(&(value.len() as u16).to_le_bytes());
    record[HEADER_LEN..HEADER_LEN + NONCE_LEN].copy_from_slice(nonce);
    let start = HEADER_LEN + NONCE_LEN;
    let end = start + value.len();
    record[start..end].copy_from_slice(value);
    let associated = aad(id, &record[..HEADER_LEN]);
    let cipher = XChaCha20Poly1305::new(key.into());
    let tag = cipher.encrypt_in_place_detached(
        XNonce::from_slice(nonce),
        &associated,
        &mut record[start..end],
    )?;
    record[end..end + TAG_LEN].copy_from_slice(&tag);
    Ok(end + TAG_LEN)
}

#[derive(Debug, PartialEq, Eq)]
enum RecordError {
    Invalid,
    BufferTooSmall,
    Authentication,
}

fn decode(
    id: &RecordKey,
    key: &[u8; 32],
    record: &[u8],
    output: &mut [u8],
) -> Result<usize, RecordError> {
    if record.len() < RECORD_OVERHEAD || record[0] != VERSION {
        return Err(RecordError::Invalid);
    }
    let length = usize::from(u16::from_le_bytes([record[1], record[2]]));
    if length > MAX_SECRET_LEN || record.len() != RECORD_OVERHEAD + length {
        return Err(RecordError::Invalid);
    }
    if output.len() < length {
        return Err(RecordError::BufferTooSmall);
    }
    let start = HEADER_LEN + NONCE_LEN;
    let end = start + length;
    let mut plaintext = Zeroizing::new([0; MAX_SECRET_LEN]);
    plaintext[..length].copy_from_slice(&record[start..end]);
    let cipher = XChaCha20Poly1305::new(key.into());
    cipher
        .decrypt_in_place_detached(
            XNonce::from_slice(&record[HEADER_LEN..start]),
            &aad(id, &record[..HEADER_LEN]),
            &mut plaintext[..length],
            Tag::from_slice(&record[end..]),
        )
        .map_err(|_| RecordError::Authentication)?;
    output[..length].copy_from_slice(&plaintext[..length]);
    Ok(length)
}

#[cfg(test)]
extern crate std;

#[cfg(test)]
mod tests;
