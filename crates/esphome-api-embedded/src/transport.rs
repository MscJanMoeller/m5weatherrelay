//! The connection's two transports, plaintext (`0x00`, varint length, varint type, payload)
//! and Noise (`0x01`, 16-bit big-endian length, body): the handshake and the framing of
//! messages in both directions.

use core::fmt::Write as _;
use core::ops::Range;

use femtopb::Message;
use heapless::{String, Vec};
use zeroize::Zeroize;

use crate::message;
use crate::noise::{self, Ciphers, HANDSHAKE_LEN, KEY_LEN, TAG_LEN};

pub const PLAINTEXT: u8 = 0x00;
pub const NOISE: u8 = 0x01;

/// The largest frame a client may send; ESPHome clients only send small requests.
const RX_CAPACITY: usize = 256;
/// The largest frame the device sends: the device wizard, a select with many options, or else a
/// device info response.
pub const TX_CAPACITY: usize = 1024;
/// Both varints of a plaintext header fit in three bytes, as in the ESPHome device firmware.
const VARINT_MAX_BYTES: usize = 3;
/// A Noise frame is the indicator and the 16-bit length in front of the body.
const NOISE_HEADER_LEN: usize = 3;
/// A plaintext header is the indicator and two varints.
pub const PLAINTEXT_HEADER_MAX_LEN: usize = 1 + 2 * VARINT_MAX_BYTES;
/// A Noise frame adds its header, the message header and the authentication tag to a message.
pub const NOISE_OVERHEAD: usize = NOISE_HEADER_LEN + 4 + TAG_LEN;
/// Longest client hello accepted. ESPHome ignores its contents but mixes it into the handshake.
const CLIENT_HELLO_CAPACITY: usize = 32;
const NOISE_PROLOGUE: &[u8] = b"NoiseAPIInit";
const HANDSHAKE_OK: u8 = 0;
const HANDSHAKE_ERROR: u8 = 1;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stage {
    /// Unprovisioned only: the first byte tells whether the client encrypts.
    Undecided,
    /// Noise only: waiting for the client's hello frame.
    ClientHello,
    /// Noise only: waiting for the first handshake message.
    Handshake,
    Open,
    Closed,
}

/// A frame of the connection setup that is still to be written.
#[derive(Clone, Copy)]
enum Reply {
    None,
    ServerHello,
    Handshake,
    Reject(&'static str),
}

/// What [`Transport::read`] found in the receive buffer.
pub enum Read {
    /// No complete frame is there yet.
    Incomplete,
    /// A frame of the connection setup or a broken one. Any answer comes from
    /// [`Transport::write_handshake`].
    Handled,
    /// A message of this type. Its content is [`Transport::payload`] until
    /// [`Transport::consume`].
    Message(u16),
}

pub struct Transport {
    /// `None` until an unprovisioned connection sees a Noise client, then all zeros.
    psk: Option<[u8; KEY_LEN]>,
    ephemeral: [u8; KEY_LEN],
    stage: Stage,
    reply: Reply,
    ciphers: Option<Ciphers>,
    client_hello: Vec<u8, CLIENT_HELLO_CAPACITY>,
    handshake_reply: [u8; 1 + HANDSHAKE_LEN],
    /// The length of the last message's frame and where its content is.
    frame_len: usize,
    payload: Range<usize>,
    rx: [u8; RX_CAPACITY],
    rx_len: usize,
    tx: [u8; TX_CAPACITY],
}

impl Transport {
    /// Without a `psk` the client chooses between plaintext and Noise with the all-zero key.
    pub fn new(psk: Option<[u8; KEY_LEN]>, ephemeral: [u8; KEY_LEN]) -> Self {
        Self {
            stage: if psk.is_some() {
                Stage::ClientHello
            } else {
                Stage::Undecided
            },
            psk,
            ephemeral,
            reply: Reply::None,
            ciphers: None,
            client_hello: Vec::new(),
            handshake_reply: [0; 1 + HANDSHAKE_LEN],
            frame_len: 0,
            payload: 0..0,
            rx: [0; RX_CAPACITY],
            rx_len: 0,
            tx: [0; TX_CAPACITY],
        }
    }

    pub fn receive_buffer(&mut self) -> &mut [u8] {
        &mut self.rx[self.rx_len..]
    }

    pub fn received(&mut self, len: usize) {
        self.rx_len = (self.rx_len + len).min(RX_CAPACITY);
    }

    pub fn is_closed(&self) -> bool {
        self.stage == Stage::Closed
    }

    pub fn close(&mut self) {
        self.stage = Stage::Closed;
    }

    /// The connection is set up, so messages may be sent.
    pub fn is_open(&self) -> bool {
        self.stage == Stage::Open && matches!(self.reply, Reply::None)
    }

    pub fn is_encrypted(&self) -> bool {
        self.ciphers.is_some()
    }

    /// The next frame of the connection setup, if one is due. `name` and `mac` introduce the
    /// device to a Noise client.
    pub fn write_handshake(&mut self, name: &str, mac: [u8; 6]) -> Option<usize> {
        match core::mem::replace(&mut self.reply, Reply::None) {
            Reply::None => None,
            Reply::ServerHello => self.write_server_hello(name, mac),
            Reply::Handshake => {
                let reply = self.handshake_reply;
                self.write_noise_frame(&reply)
            }
            Reply::Reject(reason) => {
                self.close();
                self.write_reject(reason)
            }
        }
    }

    /// Reads the frame at the start of the receive buffer.
    pub fn read(&mut self) -> Read {
        let Some(&indicator) = self.rx[..self.rx_len].first() else {
            return Read::Incomplete;
        };
        if self.stage == Stage::Undecided {
            match indicator {
                PLAINTEXT => self.stage = Stage::Open,
                NOISE => {
                    self.psk = Some([0; KEY_LEN]);
                    self.stage = Stage::ClientHello;
                }
                _ => {}
            }
        }
        let expected = if self.psk.is_some() { NOISE } else { PLAINTEXT };
        if indicator != expected {
            self.fail("Bad indicator byte");
            return Read::Handled;
        }
        let (header_len, body_len, msg_type) = match parse(&self.rx[..self.rx_len]) {
            Parsed::Incomplete => return Read::Incomplete,
            Parsed::Invalid => {
                self.close();
                return Read::Handled;
            }
            Parsed::Frame {
                header_len,
                body_len,
                msg_type,
            } => (header_len, body_len, msg_type),
        };
        let total = header_len + body_len;
        if total > RX_CAPACITY {
            self.close();
            return Read::Handled;
        }
        if self.rx_len < total {
            return Read::Incomplete;
        }

        self.frame_len = total;
        match self.stage {
            Stage::ClientHello => self.read_client_hello(header_len),
            Stage::Handshake => self.read_handshake(header_len),
            Stage::Open => match self.decrypt(header_len, msg_type) {
                Some((id, payload)) => {
                    self.payload = payload;
                    return Read::Message(id);
                }
                None => self.close(),
            },
            Stage::Undecided | Stage::Closed => {}
        }
        self.consume();
        Read::Handled
    }

    /// The content of the message [`Self::read`] returned.
    pub fn payload(&self) -> &[u8] {
        &self.rx[self.payload.clone()]
    }

    /// Drops the frame of the message [`Self::read`] returned.
    pub fn consume(&mut self) {
        self.rx.copy_within(self.frame_len..self.rx_len, 0);
        self.rx_len -= self.frame_len;
        self.frame_len = 0;
        self.payload = 0..0;
    }

    /// Refuses the client with a reason it can show, as ESPHome does, before the handshake is done.
    fn fail(&mut self, reason: &'static str) {
        if self.ciphers.is_some() {
            self.close();
        } else {
            self.reply = Reply::Reject(reason);
        }
    }

    fn read_client_hello(&mut self, header_len: usize) {
        self.client_hello.clear();
        if self
            .client_hello
            .extend_from_slice(&self.rx[header_len..self.frame_len])
            .is_err()
        {
            return self.fail("Bad handshake packet len");
        }
        self.reply = Reply::ServerHello;
        self.stage = Stage::Handshake;
    }

    fn read_handshake(&mut self, header_len: usize) {
        let [status, message @ ..] = &self.rx[header_len..self.frame_len] else {
            return self.fail("Empty handshake message");
        };
        if *status != HANDSHAKE_OK {
            return self.fail("Bad handshake error byte");
        }
        if message.len() != HANDSHAKE_LEN {
            return self.fail("Bad handshake packet len");
        }
        let Some(psk) = &self.psk else {
            return self.close();
        };
        let hello_len = u16::try_from(self.client_hello.len())
            .unwrap_or_default()
            .to_be_bytes();
        let prologue: [&[u8]; 3] = [NOISE_PROLOGUE, &hello_len, &self.client_hello];
        match noise::respond(psk, &prologue, &self.ephemeral, message) {
            Ok((reply, ciphers)) => {
                self.handshake_reply[0] = HANDSHAKE_OK;
                self.handshake_reply[1..].copy_from_slice(&reply);
                self.ciphers = Some(ciphers);
                self.ephemeral.zeroize();
                self.reply = Reply::Handshake;
                self.stage = Stage::Open;
            }
            Err(_) => self.fail("Handshake MAC failure"),
        }
    }

    /// Decrypts the frame if needed and finds the message type and content in it.
    fn decrypt(&mut self, header_len: usize, msg_type: u16) -> Option<(u16, Range<usize>)> {
        let Some(ciphers) = &mut self.ciphers else {
            return Some((msg_type, header_len..self.frame_len));
        };
        let body = &mut self.rx[header_len..self.frame_len];
        let len = ciphers.open(body).ok()?;
        let plain = &body[..len];
        let id = u16::from_be_bytes([*plain.first()?, *plain.get(1)?]);
        let data_len = usize::from(u16::from_be_bytes([*plain.get(2)?, *plain.get(3)?]));
        plain.get(4..4 + data_len)?;
        let start = header_len + 4;
        Some((id, start..start + data_len))
    }

    /// The frame of `len` bytes that one of the writing methods just built.
    pub fn frame(&self, len: usize) -> &[u8] {
        &self.tx[..len]
    }

    pub fn send<'m, M: Message<'m>>(&mut self, id: u16, message: &M) -> Option<usize> {
        self.write_message(id, message.encoded_len(), |buf| {
            let mut cursor = buf;
            // The buffer has exactly the encoded length.
            let _ = message.encode(&mut cursor);
        })
    }

    pub fn send_empty(&mut self, id: u16) -> Option<usize> {
        self.write_message(id, 0, |_| {})
    }

    /// Frames a message of `len` bytes that `fill` writes. Closes the connection if it does not
    /// fit.
    pub fn write_message(
        &mut self,
        id: u16,
        len: usize,
        fill: impl FnOnce(&mut [u8]),
    ) -> Option<usize> {
        let built = match &mut self.ciphers {
            None => {
                let mut header = [0; PLAINTEXT_HEADER_MAX_LEN];
                let header_len = write_plaintext_header(&mut header, id, len)?;
                let total = header_len + len;
                self.tx.get_mut(..total).map(|tx| {
                    tx[..header_len].copy_from_slice(&header[..header_len]);
                    fill(&mut tx[header_len..]);
                    total
                })
            }
            Some(ciphers) => {
                // Encrypted body: message type, data length, data, authentication tag.
                let plain_len = 4 + len;
                let sealed_len = plain_len + TAG_LEN;
                let total = NOISE_HEADER_LEN + sealed_len;
                match (
                    u16::try_from(sealed_len),
                    u16::try_from(len),
                    self.tx.get_mut(..total),
                ) {
                    (Ok(frame_len), Ok(data_len), Some(tx)) => {
                        tx[0] = NOISE;
                        tx[1..NOISE_HEADER_LEN].copy_from_slice(&frame_len.to_be_bytes());
                        let body = &mut tx[NOISE_HEADER_LEN..];
                        body[..2].copy_from_slice(&id.to_be_bytes());
                        body[2..4].copy_from_slice(&data_len.to_be_bytes());
                        fill(&mut body[4..plain_len]);
                        ciphers.seal(body, plain_len).ok().map(|_| total)
                    }
                    _ => None,
                }
            }
        };
        if built.is_none() {
            self.close();
        }
        built
    }

    fn write_server_hello(&mut self, name: &str, mac: [u8; 6]) -> Option<usize> {
        // Node name, NUL, the MAC as 12 lowercase hex digits, NUL.
        let mut payload = Vec::<u8, 96>::new();
        payload.push(1).ok()?;
        payload.extend_from_slice(name.as_bytes()).ok()?;
        payload.push(0).ok()?;
        for byte in mac {
            let mut hex = String::<2>::new();
            write!(hex, "{byte:02x}").ok()?;
            payload.extend_from_slice(hex.as_bytes()).ok()?;
        }
        payload.push(0).ok()?;
        self.write_noise_frame(&payload)
    }

    fn write_reject(&mut self, reason: &str) -> Option<usize> {
        if self.psk.is_none() {
            // A plaintext device answers with the plaintext indicator, which tells a
            // Noise client that this device does not encrypt.
            let total = 1 + reason.len();
            let tx = self.tx.get_mut(..total)?;
            tx[0] = PLAINTEXT;
            tx[1..].copy_from_slice(reason.as_bytes());
            return Some(total);
        }
        let mut payload = Vec::<u8, 32>::new();
        payload.push(HANDSHAKE_ERROR).ok()?;
        payload.extend_from_slice(reason.as_bytes()).ok()?;
        self.write_noise_frame(&payload)
    }

    /// Writes an unencrypted Noise frame, used during the handshake.
    fn write_noise_frame(&mut self, payload: &[u8]) -> Option<usize> {
        let total = NOISE_HEADER_LEN + payload.len();
        let len = u16::try_from(payload.len()).ok()?;
        let tx = self.tx.get_mut(..total)?;
        tx[0] = NOISE;
        tx[1..NOISE_HEADER_LEN].copy_from_slice(&len.to_be_bytes());
        tx[NOISE_HEADER_LEN..].copy_from_slice(payload);
        Some(total)
    }
}

impl Drop for Transport {
    fn drop(&mut self) {
        if let Some(psk) = &mut self.psk {
            psk.zeroize();
        }
        self.ephemeral.zeroize();
        // Noise frames are decrypted in place, so a key from a client is left here.
        self.rx.zeroize();
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Parsed {
    Incomplete,
    Invalid,
    /// `msg_type` is only known for plaintext frames; Noise frames carry it encrypted.
    Frame {
        header_len: usize,
        body_len: usize,
        msg_type: u16,
    },
}

enum Varint {
    Incomplete,
    Invalid,
    Done { value: u32, len: usize },
}

fn read_varint(buf: &[u8]) -> Varint {
    let mut value = 0;
    for index in 0..VARINT_MAX_BYTES {
        let Some(&byte) = buf.get(index) else {
            return Varint::Incomplete;
        };
        value |= u32::from(byte & 0x7f) << (7 * index);
        if byte & 0x80 == 0 {
            return Varint::Done {
                value,
                len: index + 1,
            };
        }
    }
    Varint::Invalid
}

/// Reads the header at the start of `buf`; the body is not required to be complete.
pub fn parse(buf: &[u8]) -> Parsed {
    match buf.first() {
        None => Parsed::Incomplete,
        Some(&NOISE) => match buf.get(1..NOISE_HEADER_LEN) {
            Some(&[high, low]) => Parsed::Frame {
                header_len: NOISE_HEADER_LEN,
                body_len: usize::from(u16::from_be_bytes([high, low])),
                msg_type: 0,
            },
            _ => Parsed::Incomplete,
        },
        Some(&PLAINTEXT) => {
            let (body_len, size_len) = match read_varint(&buf[1..]) {
                Varint::Done { value, len } => (value, len),
                Varint::Incomplete => return Parsed::Incomplete,
                Varint::Invalid => return Parsed::Invalid,
            };
            let (msg_type, type_len) = match read_varint(&buf[1 + size_len..]) {
                Varint::Done { value, len } => (value, len),
                Varint::Incomplete => return Parsed::Incomplete,
                Varint::Invalid => return Parsed::Invalid,
            };
            let (Ok(body_len), Ok(msg_type)) = (usize::try_from(body_len), u16::try_from(msg_type))
            else {
                return Parsed::Invalid;
            };
            Parsed::Frame {
                header_len: 1 + size_len + type_len,
                body_len,
                msg_type,
            }
        }
        Some(_) => Parsed::Invalid,
    }
}

/// Writes the plaintext header of a message and returns its length.
pub fn write_plaintext_header(
    out: &mut [u8; PLAINTEXT_HEADER_MAX_LEN],
    msg_type: u16,
    body_len: usize,
) -> Option<usize> {
    out[0] = PLAINTEXT;
    let mut len = 1;
    for value in [body_len, usize::from(msg_type)] {
        let bytes = message::varint(value);
        if bytes.len() > VARINT_MAX_BYTES {
            return None;
        }
        out.get_mut(len..len + bytes.len())?.copy_from_slice(&bytes);
        len += bytes.len();
    }
    Some(len)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_plaintext_headers_incrementally() {
        let frame = [0, 0xac, 0x02, 0x80, 0x01, 9];
        for len in 0..5 {
            assert_eq!(parse(&frame[..len]), Parsed::Incomplete, "{len} bytes");
        }
        assert_eq!(
            parse(&frame),
            Parsed::Frame {
                header_len: 5,
                body_len: 300,
                msg_type: 128
            }
        );
    }

    #[test]
    fn parses_noise_headers() {
        assert_eq!(parse(&[1, 0]), Parsed::Incomplete);
        assert_eq!(
            parse(&[1, 0x01, 0x02]),
            Parsed::Frame {
                header_len: 3,
                body_len: 258,
                msg_type: 0
            }
        );
    }

    #[test]
    fn rejects_unknown_indicators_and_oversized_varints() {
        assert_eq!(parse(&[2, 0, 0]), Parsed::Invalid);
        assert_eq!(parse(&[0, 0x80, 0x80, 0x80, 0x01]), Parsed::Invalid);
        // A message type beyond 16 bits.
        assert_eq!(parse(&[0, 0, 0x80, 0x80, 0x04]), Parsed::Invalid);
    }

    #[test]
    fn written_headers_parse_back() {
        for (msg_type, body_len) in [(1, 0), (25, 127), (124, 128), (300, 16_383), (9, 70_000)] {
            let mut header = [0; PLAINTEXT_HEADER_MAX_LEN];
            let len = write_plaintext_header(&mut header, msg_type, body_len).unwrap();
            assert_eq!(
                parse(&header[..len]),
                Parsed::Frame {
                    header_len: len,
                    body_len,
                    msg_type
                }
            );
        }
    }
}
