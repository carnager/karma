//! Messages on `D` connections: the distributed network that carries search
//! requests to every user.

use crate::wire::{Reader, Writer};
use crate::{DecodeError, FrameError, frame};

/// Distributed messages are small; a search term has no business being big.
pub const MAX_DISTRIBUTED_FRAME: usize = 64 * 1024;

pub mod code {
    pub const PING: u8 = 0;
    pub const SEARCH: u8 = 3;
    pub const BRANCH_LEVEL: u8 = 4;
    pub const BRANCH_ROOT: u8 = 5;
    pub const CHILD_DEPTH: u8 = 7;
    pub const EMBEDDED_MESSAGE: u8 = 93;
}

/// What every valid search starts with: the ASCII code of "1".
const SEARCH_IDENTIFIER: u32 = 49;

/// Somebody searches the network.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DistributedSearch {
    /// Who searches, and gets the answers.
    pub username: String,
    /// The searcher's token, to repeat in answers.
    pub token: u32,
    pub query: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DistributedMessage {
    Ping,
    /// Also decoded from the embedded message older `SoulseekQt` versions
    /// pass on.
    Search(DistributedSearch),
    /// How far the sender is from its branch root.
    BranchLevel(i32),
    /// Who is at the root of the sender's branch.
    BranchRoot(String),
    /// A message we have no use for.
    Other {
        code: u8,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DistributedDecodeError {
    #[error(transparent)]
    Frame(#[from] FrameError),
    #[error("malformed distributed message {code}: {source}")]
    Message { code: u8, source: DecodeError },
}

impl DistributedMessage {
    /// Decodes a frame body (u8 code followed by payload).
    pub fn from_body(body: &[u8]) -> Result<Self, DistributedDecodeError> {
        let (code, payload) = frame::split_code_u8(body)?;
        Self::decode(code, payload)
            .map_err(|source| DistributedDecodeError::Message { code, source })
    }

    /// Decodes a payload for the given message code.
    pub fn decode(code: u8, payload: &[u8]) -> Result<Self, DecodeError> {
        let r = &mut Reader::new(payload);
        match code {
            code::EMBEDDED_MESSAGE => match r.u8()? {
                code::SEARCH => Self::decode(code::SEARCH, &payload[1..]),
                // Nothing else is meant to be embedded.
                _ => Ok(Self::Other { code }),
            },
            code::PING => Ok(Self::Ping),
            code::SEARCH => {
                if r.u32()? != SEARCH_IDENTIFIER {
                    return Err(DecodeError::Invalid("unknown search identifier"));
                }
                Ok(Self::Search(DistributedSearch {
                    username: r.string()?,
                    token: r.u32()?,
                    query: r.string()?,
                }))
            }
            code::BRANCH_LEVEL => Ok(Self::BranchLevel(r.i32()?)),
            code::BRANCH_ROOT => Ok(Self::BranchRoot(r.string()?)),
            code => Ok(Self::Other { code }),
        }
    }

    /// Encodes the complete frame. [`Self::Other`] has nothing to encode but
    /// its code.
    #[must_use]
    pub fn to_frame(&self) -> Vec<u8> {
        let mut w = match self {
            Self::Ping => Writer::frame_u8(code::PING),
            Self::Search(_) => Writer::frame_u8(code::SEARCH),
            Self::BranchLevel(_) => Writer::frame_u8(code::BRANCH_LEVEL),
            Self::BranchRoot(_) => Writer::frame_u8(code::BRANCH_ROOT),
            Self::Other { code } => Writer::frame_u8(*code),
        };
        match self {
            Self::Ping | Self::Other { .. } => {}
            Self::Search(search) => {
                w.u32(SEARCH_IDENTIFIER)
                    .string(&search.username)
                    .u32(search.token)
                    .string(&search.query);
            }
            Self::BranchLevel(level) => {
                w.i32(*level);
            }
            Self::BranchRoot(username) => {
                w.string(username);
            }
        }
        w.finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn search() -> DistributedMessage {
        DistributedMessage::Search(DistributedSearch {
            username: "bob".into(),
            token: 7,
            query: "some song".into(),
        })
    }

    #[test]
    fn search_bytes() {
        let frame = search().to_frame();
        assert_eq!(frame[4], code::SEARCH);
        assert_eq!(frame[5..9], [49, 0, 0, 0]);
    }

    #[test]
    fn round_trips() {
        for msg in [
            DistributedMessage::Ping,
            search(),
            DistributedMessage::BranchLevel(3),
            DistributedMessage::BranchRoot("root".into()),
        ] {
            let frame = msg.to_frame();
            assert_eq!(DistributedMessage::from_body(&frame[4..]).unwrap(), msg);
        }
    }

    #[test]
    fn unpacks_embedded_searches() {
        let mut body = vec![code::EMBEDDED_MESSAGE];
        body.extend_from_slice(&search().to_frame()[4..]);
        assert_eq!(DistributedMessage::from_body(&body).unwrap(), search());

        let other = [code::EMBEDDED_MESSAGE, code::BRANCH_LEVEL, 1, 0, 0, 0];
        assert_eq!(
            DistributedMessage::from_body(&other).unwrap(),
            DistributedMessage::Other {
                code: code::EMBEDDED_MESSAGE
            }
        );
    }

    #[test]
    fn embedding_cannot_nest() {
        // Would otherwise let a peer recurse us as deep as a frame is long.
        let body = [code::EMBEDDED_MESSAGE; 1000];
        assert!(matches!(
            DistributedMessage::from_body(&body),
            Ok(DistributedMessage::Other { .. })
        ));
    }

    #[test]
    fn rejects_unknown_identifier() {
        let mut frame = search().to_frame();
        frame[5] = 50;
        assert!(DistributedMessage::from_body(&frame[4..]).is_err());
    }
}
