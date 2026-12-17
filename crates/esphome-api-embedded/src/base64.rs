//! Standard base64, the form in which ESPHome clients send the encryption key.

fn sextet(digit: u8) -> Option<u8> {
    match digit {
        b'A'..=b'Z' => Some(digit - b'A'),
        b'a'..=b'z' => Some(digit - b'a' + 26),
        b'0'..=b'9' => Some(digit - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

/// Decodes padded base64 into exactly `N` bytes; any other length or character is refused.
pub(crate) fn decode<const N: usize>(text: &[u8]) -> Option<[u8; N]> {
    let padding = (3 - N % 3) % 3;
    if text.len() != N.div_ceil(3) * 4 {
        return None;
    }
    let (digits, pad) = text.split_at(text.len() - padding);
    if pad.iter().any(|&byte| byte != b'=') {
        return None;
    }
    let mut bytes = [0; N];
    let mut written = 0;
    let mut bits = 0u32;
    let mut available = 0;
    for &digit in digits {
        bits = bits << 6 | u32::from(sextet(digit)?);
        available += 6;
        if available >= 8 {
            available -= 8;
            *bytes.get_mut(written)? = (bits >> available) as u8;
            written += 1;
            bits &= (1 << available) - 1;
        }
    }
    (written == N).then_some(bytes)
}

#[cfg(test)]
pub(crate) fn encode(bytes: &[u8]) -> std::string::String {
    const DIGITS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut text = std::string::String::new();
    for chunk in bytes.chunks(3) {
        let group = chunk
            .iter()
            .enumerate()
            .fold(0u32, |group, (index, &byte)| {
                group | u32::from(byte) << (16 - 8 * index)
            });
        for index in 0..4 {
            if index <= chunk.len() {
                text.push(char::from(
                    DIGITS[(group >> (18 - 6 * index) & 0x3f) as usize],
                ));
            } else {
                text.push('=');
            }
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_the_rfc_4648_vectors() {
        for (plain, text) in [
            (&b""[..], ""),
            (b"f", "Zg=="),
            (b"fo", "Zm8="),
            (b"foo", "Zm9v"),
            (b"foob", "Zm9vYg=="),
            (b"fooba", "Zm9vYmE="),
            (b"foobar", "Zm9vYmFy"),
        ] {
            assert_eq!(encode(plain), text);
        }
    }

    #[test]
    fn decodes_what_was_encoded() {
        assert_eq!(decode::<1>(b"Zg=="), Some(*b"f"));
        assert_eq!(decode::<2>(b"Zm8="), Some(*b"fo"));
        assert_eq!(decode::<3>(b"Zm9v"), Some(*b"foo"));
        assert_eq!(decode::<4>(b"Zm9vYg=="), Some(*b"foob"));
        let key: [u8; 32] = core::array::from_fn(|index| (index as u8).wrapping_mul(37) ^ 0xa5);
        assert_eq!(decode::<32>(encode(&key).as_bytes()), Some(key));
        assert_eq!(decode::<0>(b""), Some([]));
    }

    #[test]
    fn refuses_other_lengths_padding_and_characters() {
        let text = encode(&[7; 32]).into_bytes();
        assert_eq!(decode::<32>(&text), Some([7; 32]));
        assert_eq!(decode::<31>(&text), None);
        assert_eq!(decode::<32>(&text[..43]), None);
        assert_eq!(decode::<32>(&[&text[..], b"A"].concat()), None);

        let mut unpadded = text.clone();
        unpadded[43] = b'A';
        assert_eq!(decode::<32>(&unpadded), None);
        let mut padded_early = text.clone();
        padded_early[42] = b'=';
        assert_eq!(decode::<32>(&padded_early), None);
        let mut url_safe = text.clone();
        url_safe[0] = b'-';
        assert_eq!(decode::<32>(&url_safe), None);

        assert_eq!(decode::<32>(&[7; 32]), None);
        assert_eq!(decode::<3>(b"Zm9="), None);
    }
}
