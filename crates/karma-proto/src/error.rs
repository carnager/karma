use thiserror::Error;

/// A message body could not be decoded.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum DecodeError {
    #[error("unexpected end of message: needed {needed} bytes, {remaining} remaining")]
    UnexpectedEof { needed: usize, remaining: usize },
    #[error("invalid message: {0}")]
    Invalid(&'static str),
    #[error("zlib decompression failed: {0}")]
    Zlib(String),
    #[error("decompressed message exceeds the limit of {0} bytes")]
    DecompressedTooLarge(usize),
}

/// The length-prefixed framing around a message is invalid.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum FrameError {
    #[error("frame of {len} bytes exceeds the limit of {max} bytes")]
    TooLarge { len: usize, max: usize },
    #[error("frame of {len} bytes is too short to hold a message code")]
    TooShort { len: usize },
}
