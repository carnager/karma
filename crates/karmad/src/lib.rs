//! karmad: the Karma daemon.
//!
//! It stays logged in to Soulseek, keeps the download queue, and serves an
//! HTTP API with a WebSocket of events (see the `karma-api` crate for the
//! types). The binary in `main.rs` wires it to the config file.

pub mod api;
mod convert;
pub mod daemon;
mod network_manager;
pub mod open_files;
mod settings;
pub mod token;
pub mod ui;
pub mod wireguard;

use std::sync::Arc;

pub use daemon::{Daemon, DaemonConfig, DaemonError, Options, Patience, ShareWatch, image_type};

/// The whole HTTP app: the API under `/api/v1` and the web UI everywhere
/// else.
pub fn app(daemon: Arc<Daemon>, token: &str) -> axum::Router {
    api::router(daemon, token).merge(ui::router())
}
