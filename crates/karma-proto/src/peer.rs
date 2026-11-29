//! Messages exchanged over a `P` (peer) connection.
//!
//! Unlike server messages, peer messages mean the same in both directions:
//! we decode a peer's `SharedFileListResponse` with the same code we use to
//! encode our own.

use crate::wire::{Reader, Writer};
use crate::zlib::{deflate, inflate};
use crate::{DecodeError, FrameError, frame};

/// Upper bound for peer frames. Compressed share lists of very large
/// collections reach tens of megabytes.
pub const MAX_PEER_FRAME: usize = 128 * 1024 * 1024;

/// Upper bound for a decompressed payload.
pub const MAX_INFLATED: usize = 512 * 1024 * 1024;

pub mod code {
    pub const SHARED_FILE_LIST_REQUEST: u32 = 4;
    pub const SHARED_FILE_LIST_RESPONSE: u32 = 5;
    pub const FILE_SEARCH_RESPONSE: u32 = 9;
    pub const USER_INFO_REQUEST: u32 = 15;
    pub const USER_INFO_RESPONSE: u32 = 16;
    pub const FOLDER_CONTENTS_REQUEST: u32 = 36;
    pub const FOLDER_CONTENTS_RESPONSE: u32 = 37;
    pub const TRANSFER_REQUEST: u32 = 40;
    pub const TRANSFER_RESPONSE: u32 = 41;
    pub const QUEUE_UPLOAD: u32 = 43;
    pub const PLACE_IN_QUEUE_RESPONSE: u32 = 44;
    pub const UPLOAD_FAILED: u32 = 46;
    pub const UPLOAD_DENIED: u32 = 50;
    pub const PLACE_IN_QUEUE_REQUEST: u32 = 51;
}

/// Which way a file moves, from the sender's point of view.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransferDirection {
    /// The sender wants to download from the recipient (legacy).
    Download,
    /// The sender is ready to upload to the recipient.
    Upload,
    Unknown(u32),
}

impl From<u32> for TransferDirection {
    fn from(v: u32) -> Self {
        match v {
            0 => Self::Download,
            1 => Self::Upload,
            other => Self::Unknown(other),
        }
    }
}

impl From<TransferDirection> for u32 {
    fn from(d: TransferDirection) -> Self {
        match d {
            TransferDirection::Download => 0,
            TransferDirection::Upload => 1,
            TransferDirection::Unknown(v) => v,
        }
    }
}

/// Audio metadata attached to a shared file. Every field is optional because
/// clients send different combinations.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FileAttributes {
    /// kbps
    pub bitrate: Option<u32>,
    /// seconds
    pub duration: Option<u32>,
    pub vbr: Option<bool>,
    /// Hz
    pub sample_rate: Option<u32>,
    /// bits
    pub bit_depth: Option<u32>,
}

impl FileAttributes {
    fn read(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let mut attrs = Self::default();
        let count = r.u32()?;
        for _ in 0..count {
            let (code, value) = (r.u32()?, r.u32()?);
            match code {
                0 => attrs.bitrate = Some(value),
                1 => attrs.duration = Some(value),
                2 => attrs.vbr = Some(value != 0),
                4 => attrs.sample_rate = Some(value),
                5 => attrs.bit_depth = Some(value),
                _ => {} // 3 (encoder) is obsolete; ignore anything unknown.
            }
        }
        Ok(attrs)
    }

    fn write(&self, w: &mut Writer) {
        let attrs: Vec<(u32, u32)> = [
            (0, self.bitrate),
            (1, self.duration),
            (2, self.vbr.map(u32::from)),
            (4, self.sample_rate),
            (5, self.bit_depth),
        ]
        .into_iter()
        .filter_map(|(code, value)| value.map(|v| (code, v)))
        .collect();
        w.list(&attrs, |w, (code, value)| {
            w.u32(*code).u32(*value);
        });
    }
}

/// A file in a share listing or search result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileEntry {
    /// Basename in share listings, full path (backslash-separated) in search
    /// results.
    pub name: String,
    pub size: u64,
    pub attributes: FileAttributes,
}

impl FileEntry {
    fn read(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        if r.u8()? == 0 {
            return Err(DecodeError::Invalid("file entry code 0"));
        }
        let name = r.string()?;
        let size = r.u64()?;
        let _extension = r.string()?;
        let attributes = FileAttributes::read(r)?;
        Ok(Self {
            name,
            size,
            attributes,
        })
    }

    fn write(&self, w: &mut Writer) {
        w.u8(1).string(&self.name).u64(self.size).string("");
        self.attributes.write(w);
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SharedFolder {
    /// Backslash-separated path.
    pub path: String,
    pub files: Vec<FileEntry>,
}

impl SharedFolder {
    fn read(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(Self {
            path: r.string()?,
            files: r.list(FileEntry::read)?,
        })
    }

    fn write(&self, w: &mut Writer) {
        w.string(&self.path).list(&self.files, |w, f| f.write(w));
    }
}

/// A peer's complete share listing.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SharedFileList {
    pub folders: Vec<SharedFolder>,
    /// Folders only shared with trusted users; visible but not downloadable.
    pub private_folders: Vec<SharedFolder>,
}

/// A peer's answer to one of our searches.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchResponse {
    pub username: String,
    pub token: u32,
    pub files: Vec<FileEntry>,
    pub slot_free: bool,
    /// Average upload speed in bytes per second.
    pub upload_speed: u32,
    pub queue_length: u32,
    pub private_files: Vec<FileEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserInfo {
    pub description: String,
    pub picture: Option<Vec<u8>>,
    pub upload_slots: u32,
    pub queue_length: u32,
    pub slot_free: bool,
    /// Who may upload to this user; not sent by `SoulseekQt`.
    pub upload_permission: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PeerMessage {
    SharedFileListRequest,
    SharedFileListResponse(SharedFileList),
    FileSearchResponse(SearchResponse),
    UserInfoRequest,
    UserInfoResponse(UserInfo),
    /// Ask for one folder (and its subfolders) instead of the whole share.
    FolderContentsRequest {
        token: u32,
        folder: String,
    },
    FolderContentsResponse {
        token: u32,
        folder: String,
        folders: Vec<SharedFolder>,
    },
    /// The sender is ready to upload `path` to us (or, legacy, wants it).
    TransferRequest {
        direction: TransferDirection,
        token: u32,
        path: String,
        /// Present for uploads.
        size: Option<u64>,
    },
    /// Answer to a `TransferRequest`.
    TransferResponse {
        token: u32,
        allowed: bool,
        /// Only in the deprecated answer to a download request.
        size: Option<u64>,
        /// Why the transfer was refused.
        reason: Option<String>,
    },
    /// Ask the peer to queue `path` for upload to us.
    QueueUpload {
        path: String,
    },
    PlaceInQueueRequest {
        path: String,
    },
    PlaceInQueueResponse {
        path: String,
        place: u32,
    },
    /// An upload's file connection closed before the transfer finished.
    UploadFailed {
        path: String,
    },
    /// The peer won't upload `path` to us.
    UploadDenied {
        path: String,
        reason: String,
    },
    /// A message we don't decode (yet).
    Unknown {
        code: u32,
        payload: Vec<u8>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PeerDecodeError {
    #[error(transparent)]
    Frame(#[from] FrameError),
    #[error("malformed peer message {code}: {source}")]
    Message { code: u32, source: DecodeError },
}

impl PeerMessage {
    #[must_use]
    pub fn code(&self) -> u32 {
        match self {
            Self::SharedFileListRequest => code::SHARED_FILE_LIST_REQUEST,
            Self::SharedFileListResponse(_) => code::SHARED_FILE_LIST_RESPONSE,
            Self::FileSearchResponse(_) => code::FILE_SEARCH_RESPONSE,
            Self::UserInfoRequest => code::USER_INFO_REQUEST,
            Self::UserInfoResponse(_) => code::USER_INFO_RESPONSE,
            Self::FolderContentsRequest { .. } => code::FOLDER_CONTENTS_REQUEST,
            Self::FolderContentsResponse { .. } => code::FOLDER_CONTENTS_RESPONSE,
            Self::TransferRequest { .. } => code::TRANSFER_REQUEST,
            Self::TransferResponse { .. } => code::TRANSFER_RESPONSE,
            Self::QueueUpload { .. } => code::QUEUE_UPLOAD,
            Self::PlaceInQueueRequest { .. } => code::PLACE_IN_QUEUE_REQUEST,
            Self::PlaceInQueueResponse { .. } => code::PLACE_IN_QUEUE_RESPONSE,
            Self::UploadFailed { .. } => code::UPLOAD_FAILED,
            Self::UploadDenied { .. } => code::UPLOAD_DENIED,
            Self::Unknown { code, .. } => *code,
        }
    }

    /// Encodes the complete frame: length prefix, code and payload.
    #[must_use]
    pub fn to_frame(&self) -> Vec<u8> {
        let mut w = Writer::frame_u32(self.code());
        match self {
            Self::SharedFileListRequest | Self::UserInfoRequest => {}
            Self::SharedFileListResponse(list) => {
                let mut body = Writer::new();
                body.list(&list.folders, |w, f| f.write(w))
                    .u32(0)
                    .list(&list.private_folders, |w, f| f.write(w));
                w.raw(&deflate(&body.finish()));
            }
            Self::FileSearchResponse(resp) => {
                let mut body = Writer::new();
                body.string(&resp.username)
                    .u32(resp.token)
                    .list(&resp.files, |w, f| f.write(w))
                    .bool(resp.slot_free)
                    .u32(resp.upload_speed)
                    .u32(resp.queue_length)
                    .u32(0)
                    .list(&resp.private_files, |w, f| f.write(w));
                w.raw(&deflate(&body.finish()));
            }
            Self::UserInfoResponse(info) => {
                w.string(&info.description);
                match &info.picture {
                    Some(picture) => w.bool(true).bytes(picture),
                    None => w.bool(false),
                };
                w.u32(info.upload_slots)
                    .u32(info.queue_length)
                    .bool(info.slot_free);
                if let Some(permission) = info.upload_permission {
                    w.u32(permission);
                }
            }
            Self::FolderContentsRequest { token, folder } => {
                w.u32(*token).string(folder);
            }
            Self::FolderContentsResponse {
                token,
                folder,
                folders,
            } => {
                let mut body = Writer::new();
                body.u32(*token)
                    .string(folder)
                    .list(folders, |w, f| f.write(w));
                w.raw(&deflate(&body.finish()));
            }
            Self::TransferRequest {
                direction,
                token,
                path,
                size,
            } => {
                w.u32((*direction).into()).u32(*token).string(path);
                if let Some(size) = size {
                    w.u64(*size);
                }
            }
            Self::TransferResponse {
                token,
                allowed,
                size,
                reason,
            } => {
                w.u32(*token).bool(*allowed);
                if *allowed {
                    if let Some(size) = size {
                        w.u64(*size);
                    }
                } else {
                    w.string(reason.as_deref().unwrap_or(""));
                }
            }
            Self::QueueUpload { path }
            | Self::PlaceInQueueRequest { path }
            | Self::UploadFailed { path } => {
                w.string(path);
            }
            Self::PlaceInQueueResponse { path, place } => {
                w.string(path).u32(*place);
            }
            Self::UploadDenied { path, reason } => {
                w.string(path).string(reason);
            }
            Self::Unknown { payload, .. } => {
                w.raw(payload);
            }
        }
        w.finish()
    }

    /// Decodes a frame body (code followed by payload).
    pub fn from_body(body: &[u8]) -> Result<Self, PeerDecodeError> {
        let (code, payload) = frame::split_code_u32(body)?;
        Self::decode(code, payload).map_err(|source| PeerDecodeError::Message { code, source })
    }

    /// Decodes a payload for the given message code.
    #[allow(clippy::too_many_lines, reason = "one flat match arm per message")]
    pub fn decode(code: u32, payload: &[u8]) -> Result<Self, DecodeError> {
        Ok(match code {
            code::SHARED_FILE_LIST_REQUEST => Self::SharedFileListRequest,
            code::SHARED_FILE_LIST_RESPONSE => {
                let data = inflate(payload, MAX_INFLATED)?;
                let r = &mut Reader::new(&data);
                let folders = r.list(SharedFolder::read)?;
                let _unknown = r.optional(Reader::u32)?;
                let private_folders = r
                    .optional(|r| r.list(SharedFolder::read))?
                    .unwrap_or_default();
                Self::SharedFileListResponse(SharedFileList {
                    folders,
                    private_folders,
                })
            }
            code::FILE_SEARCH_RESPONSE => {
                let data = inflate(payload, MAX_INFLATED)?;
                let r = &mut Reader::new(&data);
                let username = r.string()?;
                let token = r.u32()?;
                let files = r.list(FileEntry::read)?;
                let slot_free = r.bool()?;
                let upload_speed = r.u32()?;
                let queue_length = r.u32()?;
                let _unknown = r.optional(Reader::u32)?;
                let private_files = r.optional(|r| r.list(FileEntry::read))?.unwrap_or_default();
                Self::FileSearchResponse(SearchResponse {
                    username,
                    token,
                    files,
                    slot_free,
                    upload_speed,
                    queue_length,
                    private_files,
                })
            }
            code::USER_INFO_REQUEST => Self::UserInfoRequest,
            code::FOLDER_CONTENTS_REQUEST => {
                let r = &mut Reader::new(payload);
                Self::FolderContentsRequest {
                    token: r.u32()?,
                    folder: r.string()?,
                }
            }
            code::FOLDER_CONTENTS_RESPONSE => {
                let data = inflate(payload, MAX_INFLATED)?;
                let r = &mut Reader::new(&data);
                Self::FolderContentsResponse {
                    token: r.u32()?,
                    folder: r.string()?,
                    folders: r.list(SharedFolder::read)?,
                }
            }
            code::TRANSFER_REQUEST => {
                let r = &mut Reader::new(payload);
                let direction = TransferDirection::from(r.u32()?);
                let token = r.u32()?;
                let path = r.string()?;
                let size = match direction {
                    TransferDirection::Upload => Some(r.u64()?),
                    _ => r.optional(Reader::u64)?,
                };
                Self::TransferRequest {
                    direction,
                    token,
                    path,
                    size,
                }
            }
            code::TRANSFER_RESPONSE => {
                let r = &mut Reader::new(payload);
                let token = r.u32()?;
                let allowed = r.bool()?;
                let (size, reason) = if allowed {
                    (r.optional(Reader::u64)?, None)
                } else {
                    (None, r.optional(Reader::string)?)
                };
                Self::TransferResponse {
                    token,
                    allowed,
                    size,
                    reason,
                }
            }
            code::QUEUE_UPLOAD => Self::QueueUpload {
                path: Reader::new(payload).string()?,
            },
            code::PLACE_IN_QUEUE_REQUEST => Self::PlaceInQueueRequest {
                path: Reader::new(payload).string()?,
            },
            code::PLACE_IN_QUEUE_RESPONSE => {
                let r = &mut Reader::new(payload);
                Self::PlaceInQueueResponse {
                    path: r.string()?,
                    place: r.u32()?,
                }
            }
            code::UPLOAD_FAILED => Self::UploadFailed {
                path: Reader::new(payload).string()?,
            },
            code::UPLOAD_DENIED => {
                let r = &mut Reader::new(payload);
                Self::UploadDenied {
                    path: r.string()?,
                    reason: r.string()?,
                }
            }
            code::USER_INFO_RESPONSE => {
                let r = &mut Reader::new(payload);
                let description = r.string()?;
                let picture = if r.bool()? {
                    Some(r.bytes()?.to_vec())
                } else {
                    None
                };
                Self::UserInfoResponse(UserInfo {
                    description,
                    picture,
                    upload_slots: r.u32()?,
                    queue_length: r.u32()?,
                    slot_free: r.bool()?,
                    upload_permission: r.optional(Reader::u32)?,
                })
            }
            code => Self::Unknown {
                code,
                payload: payload.to_vec(),
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn round_trip(msg: &PeerMessage) -> PeerMessage {
        let frame = msg.to_frame();
        assert_eq!(
            frame::frame_len(&frame, MAX_PEER_FRAME),
            Ok(Some(frame.len()))
        );
        PeerMessage::from_body(&frame[frame::LEN_PREFIX..]).unwrap()
    }

    fn flac(name: &str) -> FileEntry {
        FileEntry {
            name: name.into(),
            size: 31_337_000,
            attributes: FileAttributes {
                duration: Some(245),
                sample_rate: Some(44_100),
                bit_depth: Some(16),
                ..FileAttributes::default()
            },
        }
    }

    fn mp3(name: &str) -> FileEntry {
        FileEntry {
            name: name.into(),
            size: 8_000_000,
            attributes: FileAttributes {
                bitrate: Some(320),
                duration: Some(200),
                vbr: Some(false),
                ..FileAttributes::default()
            },
        }
    }

    #[test]
    fn shared_file_list_round_trip() {
        let msg = PeerMessage::SharedFileListResponse(SharedFileList {
            folders: vec![
                SharedFolder {
                    path: "Music\\Artist\\Album".into(),
                    files: vec![flac("01 - Intro.flac"), flac("02 - Song.flac")],
                },
                SharedFolder {
                    path: "Music\\Empty".into(),
                    files: vec![],
                },
            ],
            private_folders: vec![SharedFolder {
                path: "Private".into(),
                files: vec![mp3("secret.mp3")],
            }],
        });
        assert_eq!(round_trip(&msg), msg);
    }

    #[test]
    fn shared_file_list_from_soulseek_ns_has_no_trailer() {
        // Soulseek NS omits the unknown field and the private folders.
        let mut body = Writer::new();
        body.list(
            &[SharedFolder {
                path: "a".into(),
                files: vec![mp3("b.mp3")],
            }],
            |w, f| f.write(w),
        );
        let mut w = Writer::frame_u32(code::SHARED_FILE_LIST_RESPONSE);
        w.raw(&deflate(&body.finish()));
        let frame = w.finish();
        let PeerMessage::SharedFileListResponse(list) =
            PeerMessage::from_body(&frame[4..]).unwrap()
        else {
            panic!("wrong variant");
        };
        assert_eq!(list.folders.len(), 1);
        assert_eq!(list.private_folders, []);
    }

    #[test]
    fn search_response_round_trip() {
        let msg = PeerMessage::FileSearchResponse(SearchResponse {
            username: "alice".into(),
            token: 42,
            files: vec![mp3("@@abcde\\Music\\x.mp3"), flac("@@abcde\\Music\\y.flac")],
            slot_free: true,
            upload_speed: 1_000_000,
            queue_length: 3,
            private_files: vec![],
        });
        assert_eq!(round_trip(&msg), msg);
    }

    #[test]
    fn file_entry_code_zero_is_rejected() {
        let mut body = Writer::new();
        body.string("alice").u32(1).u32(1).u8(0);
        let mut w = Writer::frame_u32(code::FILE_SEARCH_RESPONSE);
        w.raw(&deflate(&body.finish()));
        let frame = w.finish();
        assert!(matches!(
            PeerMessage::from_body(&frame[4..]),
            Err(PeerDecodeError::Message {
                source: DecodeError::Invalid(_),
                ..
            })
        ));
    }

    #[test]
    fn user_info_round_trip() {
        for msg in [
            PeerMessage::UserInfoResponse(UserInfo {
                description: "hi".into(),
                picture: Some(vec![0x89, b'P', b'N', b'G']),
                upload_slots: 2,
                queue_length: 0,
                slot_free: true,
                upload_permission: Some(1),
            }),
            PeerMessage::UserInfoResponse(UserInfo {
                description: String::new(),
                picture: None,
                upload_slots: 1,
                queue_length: 5,
                slot_free: false,
                upload_permission: None,
            }),
        ] {
            assert_eq!(round_trip(&msg), msg);
        }
    }

    #[test]
    fn transfer_messages_round_trip() {
        let path = "@@abcde\\Music\\x.flac".to_owned();
        for msg in [
            PeerMessage::TransferRequest {
                direction: TransferDirection::Upload,
                token: 7,
                path: path.clone(),
                size: Some(123_456_789_012),
            },
            PeerMessage::TransferRequest {
                direction: TransferDirection::Download,
                token: 8,
                path: path.clone(),
                size: None,
            },
            PeerMessage::TransferResponse {
                token: 7,
                allowed: true,
                size: None,
                reason: None,
            },
            PeerMessage::TransferResponse {
                token: 8,
                allowed: false,
                size: None,
                reason: Some("Queued".into()),
            },
            PeerMessage::QueueUpload { path: path.clone() },
            PeerMessage::PlaceInQueueRequest { path: path.clone() },
            PeerMessage::PlaceInQueueResponse {
                path: path.clone(),
                place: 12,
            },
            PeerMessage::UploadFailed { path: path.clone() },
            PeerMessage::UploadDenied {
                path,
                reason: "File not shared.".into(),
            },
        ] {
            assert_eq!(round_trip(&msg), msg);
        }
    }

    #[test]
    fn folder_contents_round_trip() {
        for msg in [
            PeerMessage::FolderContentsRequest {
                token: 3,
                folder: "Music\\Album".into(),
            },
            PeerMessage::FolderContentsResponse {
                token: 3,
                folder: "Music\\Album".into(),
                folders: vec![SharedFolder {
                    path: "Music\\Album".into(),
                    files: vec![flac("01.flac")],
                }],
            },
        ] {
            assert_eq!(round_trip(&msg), msg);
        }
    }

    #[test]
    fn transfer_response_bytes() {
        assert_eq!(
            PeerMessage::TransferResponse {
                token: 5,
                allowed: true,
                size: None,
                reason: None
            }
            .to_frame(),
            [9, 0, 0, 0, 41, 0, 0, 0, 5, 0, 0, 0, 1]
        );
    }

    #[test]
    fn requests_are_empty() {
        assert_eq!(
            PeerMessage::SharedFileListRequest.to_frame(),
            [4, 0, 0, 0, 4, 0, 0, 0]
        );
        assert_eq!(
            round_trip(&PeerMessage::UserInfoRequest),
            PeerMessage::UserInfoRequest
        );
    }
}
