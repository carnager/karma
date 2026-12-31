//! Async Soulseek networking for Karma, built on [`karma_proto`].

pub mod client;
mod codec;
mod listener;
mod net;
pub mod peer;
pub mod server;
pub mod session;

pub use client::download;
pub use client::{
    Client, ClientConfig, ClientEvent, DownloadId, DownloadRequest, DownloadState, DownloadUpdate,
    People, Profile, RequestError, Slots, SpeedLimits, UploadId, UploadState, UploadUpdate,
};
pub use codec::{MessageCodec, RawMessage};
pub use peer::{PeerConnection, PeerEnvelope};
pub use server::{LoginInfo, ServerConnection, ServerError};
pub use session::{IncomingPeer, PeerConnectError, Session, SessionConfig, SessionEvent};
