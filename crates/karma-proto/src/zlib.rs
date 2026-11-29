use std::io::{Read, Write};

use flate2::Compression;
use flate2::read::ZlibDecoder;
use flate2::write::ZlibEncoder;

use crate::DecodeError;

/// Inflates `data`, refusing to produce more than `limit` bytes so a tiny
/// hostile payload can't balloon into gigabytes.
pub(crate) fn inflate(data: &[u8], limit: usize) -> Result<Vec<u8>, DecodeError> {
    let mut out = Vec::new();
    ZlibDecoder::new(data)
        .take(limit as u64 + 1)
        .read_to_end(&mut out)
        .map_err(|e| DecodeError::Zlib(e.to_string()))?;
    if out.len() > limit {
        return Err(DecodeError::DecompressedTooLarge(limit));
    }
    Ok(out)
}

pub(crate) fn deflate(data: &[u8]) -> Vec<u8> {
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
    encoder
        .write_all(data)
        .and_then(|()| encoder.finish())
        .expect("writing to a Vec cannot fail")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let data = b"hello hello hello hello".repeat(100);
        assert_eq!(inflate(&deflate(&data), 1 << 20).unwrap(), data);
    }

    #[test]
    fn limit_is_enforced() {
        let bomb = deflate(&vec![0; 10_000]);
        assert_eq!(
            inflate(&bomb, 9_999),
            Err(DecodeError::DecompressedTooLarge(9_999))
        );
        assert_eq!(inflate(&bomb, 10_000).unwrap().len(), 10_000);
    }

    #[test]
    fn garbage_is_an_error() {
        assert!(matches!(
            inflate(b"not zlib", 100),
            Err(DecodeError::Zlib(_))
        ));
    }
}
