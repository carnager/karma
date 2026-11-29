//! The first message on every peer connection: who we are and what the
//! connection is for, or the token answering an indirect connection request.

use crate::frame;
use crate::types::ConnectionType;
use crate::wire::{Reader, Writer};
use crate::{DecodeError, FrameError};

/// Init messages are tiny; anything bigger is not a handshake.
pub const MAX_INIT_FRAME: usize = 4096;

pub mod code {
    pub const PIERCE_FIREWALL: u8 = 0;
    pub const PEER_INIT: u8 = 1;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PeerInit {
    /// Answers our `ConnectToPeer` request: the peer connected to us with the
    /// token we gave the server.
    PierceFirewall { token: u32 },
    /// A direct connection. The token is always 0 in modern clients.
    PeerInit {
        username: String,
        kind: ConnectionType,
        token: u32,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PeerInitError {
    #[error(transparent)]
    Frame(#[from] FrameError),
    #[error(transparent)]
    Decode(#[from] DecodeError),
    #[error("unknown peer init code {0}")]
    UnknownCode(u8),
}

impl PeerInit {
    #[must_use]
    pub fn to_frame(&self) -> Vec<u8> {
        match self {
            Self::PierceFirewall { token } => {
                let mut w = Writer::frame_u8(code::PIERCE_FIREWALL);
                w.u32(*token);
                w.finish()
            }
            Self::PeerInit {
                username,
                kind,
                token,
            } => {
                let mut w = Writer::frame_u8(code::PEER_INIT);
                w.string(username).string(kind.as_str()).u32(*token);
                w.finish()
            }
        }
    }

    /// Decodes a frame body (u8 code followed by payload).
    pub fn from_body(body: &[u8]) -> Result<Self, PeerInitError> {
        let (code, payload) = frame::split_code_u8(body)?;
        let r = &mut Reader::new(payload);
        match code {
            code::PIERCE_FIREWALL => Ok(Self::PierceFirewall { token: r.u32()? }),
            code::PEER_INIT => Ok(Self::PeerInit {
                username: r.string()?,
                kind: r.string()?.into(),
                // Some clients omit the always-zero token.
                token: r.optional(Reader::u32)?.unwrap_or(0),
            }),
            other => Err(PeerInitError::UnknownCode(other)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn round_trip(msg: &PeerInit) -> PeerInit {
        let frame = msg.to_frame();
        assert_eq!(
            frame::frame_len(&frame, MAX_INIT_FRAME),
            Ok(Some(frame.len()))
        );
        PeerInit::from_body(&frame[frame::LEN_PREFIX..]).unwrap()
    }

    #[test]
    fn peer_init_bytes() {
        let msg = PeerInit::PeerInit {
            username: "me".into(),
            kind: ConnectionType::Peer,
            token: 0,
        };
        assert_eq!(
            msg.to_frame(),
            [
                16, 0, 0, 0, 1, 2, 0, 0, 0, b'm', b'e', 1, 0, 0, 0, b'P', 0, 0, 0, 0
            ]
        );
        assert_eq!(round_trip(&msg), msg);
    }

    #[test]
    fn pierce_firewall_bytes() {
        let msg = PeerInit::PierceFirewall { token: 7 };
        assert_eq!(msg.to_frame(), [5, 0, 0, 0, 0, 7, 0, 0, 0]);
        assert_eq!(round_trip(&msg), msg);
    }

    #[test]
    fn unknown_code() {
        assert_eq!(
            PeerInit::from_body(&[9, 0]),
            Err(PeerInitError::UnknownCode(9))
        );
    }
}
