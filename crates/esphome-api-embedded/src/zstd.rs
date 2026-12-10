//! The device wizard travels as a zstd frame. A frame may store its content unchanged in a
//! raw block, so the device wraps the JSON it keeps without a compressor and the client
//! decompresses it as any other frame.

const MAGIC: [u8; 4] = [0x28, 0xb5, 0x2f, 0xfd];
/// The frame has no window descriptor and states the content size.
const SINGLE_SEGMENT: u8 = 1 << 5;
/// The content size takes two bytes: it is stored minus 256.
const SIZE_IN_TWO_BYTES: u8 = 1 << 6;
const SIZE_IN_TWO_BYTES_OFFSET: usize = 256;
/// A raw block that ends the frame has this in its low bits and no block type bits.
const LAST_RAW_BLOCK: u32 = 1;
const BLOCK_HEADER_LEN: usize = 3;

/// The bytes a frame adds to its content, at most.
pub const MAX_OVERHEAD: usize = MAGIC.len() + 1 + 2 + BLOCK_HEADER_LEN;
/// The longest content one frame holds.
pub const MAX_CONTENT_LEN: usize = SIZE_IN_TWO_BYTES_OFFSET + u16::MAX as usize;

fn size_field_len(content_len: usize) -> usize {
    if content_len < SIZE_IN_TWO_BYTES_OFFSET {
        1
    } else {
        2
    }
}

/// The length of the frame that holds `content_len` bytes, if they fit in one.
pub fn raw_frame_len(content_len: usize) -> Option<usize> {
    (content_len <= MAX_CONTENT_LEN)
        .then(|| MAGIC.len() + 1 + size_field_len(content_len) + BLOCK_HEADER_LEN + content_len)
}

/// Writes `content` as a zstd frame to the start of `out` and returns its length.
pub fn write_raw_frame(content: &[u8], out: &mut [u8]) -> Option<usize> {
    let total = raw_frame_len(content.len())?;
    let out = out.get_mut(..total)?;
    out[..MAGIC.len()].copy_from_slice(&MAGIC);
    let mut at = MAGIC.len();
    if size_field_len(content.len()) == 1 {
        out[at] = SINGLE_SEGMENT;
        out[at + 1] = u8::try_from(content.len()).ok()?;
        at += 2;
    } else {
        out[at] = SINGLE_SEGMENT | SIZE_IN_TWO_BYTES;
        let stored = u16::try_from(content.len() - SIZE_IN_TWO_BYTES_OFFSET).ok()?;
        out[at + 1..at + 3].copy_from_slice(&stored.to_le_bytes());
        at += 3;
    }
    let block = (u32::try_from(content.len()).ok()? << 3) | LAST_RAW_BLOCK;
    out[at..at + BLOCK_HEADER_LEN].copy_from_slice(&block.to_le_bytes()[..BLOCK_HEADER_LEN]);
    out[at + BLOCK_HEADER_LEN..].copy_from_slice(content);
    Some(total)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(content: &[u8]) -> Vec<u8> {
        let mut out = vec![0; raw_frame_len(content.len()).unwrap()];
        assert_eq!(write_raw_frame(content, &mut out), Some(out.len()));
        out
    }

    // Both layouts were decompressed by the reference zstd decoder.
    #[test]
    fn short_content_has_a_one_byte_size() {
        assert_eq!(
            frame(b"hi"),
            [0x28, 0xb5, 0x2f, 0xfd, 0x20, 2, 0x11, 0, 0, b'h', b'i']
        );
        assert_eq!(frame(&[7; 255])[4..6], [0x20, 255]);
    }

    #[test]
    fn longer_content_has_a_two_byte_size() {
        let content = [7; 300];
        let out = frame(&content);
        assert_eq!(
            out[..10],
            [0x28, 0xb5, 0x2f, 0xfd, 0x60, 44, 0, 0x61, 0x09, 0]
        );
        assert_eq!(out[10..], content);
        assert_eq!(out.len(), 300 + MAX_OVERHEAD);
    }

    #[test]
    fn content_beyond_one_frame_or_the_output_is_refused() {
        assert_eq!(raw_frame_len(MAX_CONTENT_LEN + 1), None);
        assert!(raw_frame_len(MAX_CONTENT_LEN).is_some());
        assert_eq!(write_raw_frame(b"hi", &mut [0; 10]), None);
    }
}
