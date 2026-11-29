//! karmad: the Karma daemon.
//!
//! It stays logged in to Soulseek, keeps the download queue, and serves an
//! HTTP API with a WebSocket of events (see the `karma-api` crate for the
//! types). The binary in `main.rs` wires it to the config file.

pub mod api;
mod convert;
pub mod daemon;
pub mod token;

pub use daemon::{Daemon, DaemonConfig, DaemonError};
