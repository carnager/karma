//! Value types shared across message families.

use std::fmt;

use crate::DecodeError;
use crate::wire::{Reader, Writer};

/// Online status of a user.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum UserStatus {
    Offline,
    Away,
    Online,
    Unknown(u32),
}

impl From<u32> for UserStatus {
    fn from(v: u32) -> Self {
        match v {
            0 => Self::Offline,
            1 => Self::Away,
            2 => Self::Online,
            other => Self::Unknown(other),
        }
    }
}

impl From<UserStatus> for u32 {
    fn from(s: UserStatus) -> Self {
        match s {
            UserStatus::Offline => 0,
            UserStatus::Away => 1,
            UserStatus::Online => 2,
            UserStatus::Unknown(v) => v,
        }
    }
}

/// Share and speed statistics the server keeps per user.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct UserStats {
    /// Average upload speed in bytes per second.
    pub upload_speed: u32,
    /// Deprecated counter, kept for completeness.
    pub upload_count: u32,
    pub files: u32,
    pub folders: u32,
}

impl UserStats {
    /// Reads the five-field stats block used in several server messages.
    pub fn read(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let upload_speed = r.u32()?;
        let upload_count = r.u32()?;
        let _unknown = r.u32()?;
        let files = r.u32()?;
        let folders = r.u32()?;
        Ok(Self {
            upload_speed,
            upload_count,
            files,
            folders,
        })
    }

    pub fn write(&self, w: &mut Writer) {
        w.u32(self.upload_speed)
            .u32(self.upload_count)
            .u32(0)
            .u32(self.files)
            .u32(self.folders);
    }
}

/// The kind of peer connection being requested.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ConnectionType {
    /// `P`: peer messages (browse, search results, transfer negotiation).
    Peer,
    /// `F`: a raw file transfer.
    File,
    /// `D`: the distributed search network.
    Distributed,
    Other(String),
}

impl ConnectionType {
    #[must_use]
    pub fn as_str(&self) -> &str {
        match self {
            Self::Peer => "P",
            Self::File => "F",
            Self::Distributed => "D",
            Self::Other(s) => s,
        }
    }
}

impl From<String> for ConnectionType {
    fn from(s: String) -> Self {
        match s.as_str() {
            "P" => Self::Peer,
            "F" => Self::File,
            "D" => Self::Distributed,
            _ => Self::Other(s),
        }
    }
}

/// A string that must never show up in logs, such as a password.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(String);

impl Secret {
    #[must_use]
    pub fn new(s: impl Into<String>) -> Self {
        Self(s.into())
    }

    #[must_use]
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(***)")
    }
}
