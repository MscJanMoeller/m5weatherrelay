//! Framing of the two transports: plaintext (`0x00`, varint length, varint
//! type, payload) and Noise (`0x01`, 16-bit big-endian length, body).

pub const PLAINTEXT: u8 = 0x00;
pub const NOISE: u8 = 0x01;

/// Both varints of a plaintext header fit in three bytes, as in the ESPHome device firmware.
const VARINT_MAX_BYTES: usize = 3;
/// A Noise frame is the indicator and the 16-bit length in front of the body.
pub const NOISE_HEADER_LEN: usize = 3;
/// A plaintext header is the indicator and two varints.
pub const PLAINTEXT_HEADER_MAX_LEN: usize = 1 + 2 * VARINT_MAX_BYTES;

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
    len += write_varint(&mut out[len..], u32::try_from(body_len).ok()?)?;
    len += write_varint(&mut out[len..], u32::from(msg_type))?;
    Some(len)
}

fn write_varint(out: &mut [u8], mut value: u32) -> Option<usize> {
    for index in 0..VARINT_MAX_BYTES {
        let byte = (value & 0x7f) as u8;
        value >>= 7;
        if value == 0 {
            *out.get_mut(index)? = byte;
            return Some(index + 1);
        }
        *out.get_mut(index)? = byte | 0x80;
    }
    None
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
