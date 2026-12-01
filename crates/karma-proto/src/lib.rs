//! Soulseek wire protocol for Karma.
//!
//! This crate only turns bytes into messages and back; it performs no I/O, so
//! everything here can be unit-tested against captured byte streams.
//!
//! Reference: the Nicotine+ protocol documentation (`doc/SLSKPROTOCOL.md`).

pub mod distributed;
mod error;
pub mod frame;
pub mod peer;
pub mod peer_init;
pub mod server;
pub mod types;
pub mod wire;
mod zlib;

pub use error::{DecodeError, FrameError};

/// Default address of the official Soulseek server.
pub const DEFAULT_SERVER_ADDRESS: &str = "server.slsknet.org:2242";

/// Client major version sent on login.
///
/// `177` is reserved for experimental clients. Before a public release we
/// should coordinate a dedicated number with the Soulseek administrators.
pub const MAJOR_VERSION: u32 = 177;

/// Client minor version sent on login. Ours to choose; any non-zero value.
pub const MINOR_VERSION: u32 = 1;
