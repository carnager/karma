//! Length-prefixed framing shared by every Soulseek connection type.
//!
//! Each frame is a u32 little-endian length followed by that many bytes; the
//! body starts with the message code (u32 or u8 depending on connection type).

use crate::FrameError;

/// Size of the length prefix in bytes.
pub const LEN_PREFIX: usize = 4;

/// Upper bound for server frames. The largest legitimate ones (privileged
/// user list, room list) are a few megabytes.
pub const MAX_SERVER_FRAME: usize = 16 * 1024 * 1024;

/// Returns the total size (prefix included) of the first frame in `buf`, or
/// `None` if the frame is not complete yet.
pub fn frame_len(buf: &[u8], max_body: usize) -> Result<Option<usize>, FrameError> {
    let Some(prefix) = buf.first_chunk::<LEN_PREFIX>() else {
        return Ok(None);
    };
    let body = u32::from_le_bytes(*prefix) as usize;
    if body > max_body {
        return Err(FrameError::TooLarge {
            len: body,
            max: max_body,
        });
    }
    let total = LEN_PREFIX + body;
    Ok((buf.len() >= total).then_some(total))
}

/// Splits a frame body into its u32 code and payload.
pub fn split_code_u32(body: &[u8]) -> Result<(u32, &[u8]), FrameError> {
    match body.split_first_chunk::<4>() {
        Some((code, payload)) => Ok((u32::from_le_bytes(*code), payload)),
        None => Err(FrameError::TooShort { len: body.len() }),
    }
}

/// Splits a frame body into its u8 code and payload.
pub fn split_code_u8(body: &[u8]) -> Result<(u8, &[u8]), FrameError> {
    match body.split_first() {
        Some((code, payload)) => Ok((*code, payload)),
        None => Err(FrameError::TooShort { len: 0 }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn incomplete_prefix() {
        assert_eq!(frame_len(&[1, 0], 100), Ok(None));
    }

    #[test]
    fn incomplete_body() {
        assert_eq!(frame_len(&[4, 0, 0, 0, 1, 2], 100), Ok(None));
    }

    #[test]
    fn complete_frame_with_trailing_data() {
        assert_eq!(frame_len(&[2, 0, 0, 0, 1, 2, 9, 9], 100), Ok(Some(6)));
    }

    #[test]
    fn oversized_frame() {
        assert_eq!(
            frame_len(&[0, 0, 0, 1], 100),
            Err(FrameError::TooLarge {
                len: 1 << 24,
                max: 100
            })
        );
    }

    #[test]
    fn codes() {
        assert_eq!(split_code_u32(&[1, 0, 0, 0, 7]), Ok((1, &[7][..])));
        assert_eq!(
            split_code_u32(&[1, 0]),
            Err(FrameError::TooShort { len: 2 })
        );
        assert_eq!(split_code_u8(&[3, 7]), Ok((3, &[7][..])));
    }
}
