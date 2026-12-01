//! Messages exchanged with the Soulseek server.
//!
//! [`ServerRequest`] is what we send, [`ServerResponse`] is what we receive.
//! The same code often means different things in each direction, so the two
//! are kept separate. Messages we don't model yet decode to
//! [`ServerResponse::Unknown`] instead of failing.

use std::fmt::Write as _;
use std::net::Ipv4Addr;

use md5::{Digest, Md5};

use crate::types::{ConnectionType, Secret, UserStats, UserStatus};
use crate::wire::{Reader, Writer};
use crate::{DecodeError, FrameError, MAJOR_VERSION, MINOR_VERSION, frame};

/// Server message codes.
pub mod code {
    pub const LOGIN: u32 = 1;
    pub const SET_WAIT_PORT: u32 = 2;
    pub const GET_PEER_ADDRESS: u32 = 3;
    pub const WATCH_USER: u32 = 5;
    pub const UNWATCH_USER: u32 = 6;
    pub const GET_USER_STATUS: u32 = 7;
    pub const SAY_CHATROOM: u32 = 13;
    pub const JOIN_ROOM: u32 = 14;
    pub const LEAVE_ROOM: u32 = 15;
    pub const USER_JOINED_ROOM: u32 = 16;
    pub const USER_LEFT_ROOM: u32 = 17;
    pub const CONNECT_TO_PEER: u32 = 18;
    pub const MESSAGE_USER: u32 = 22;
    pub const MESSAGE_ACKED: u32 = 23;
    pub const FILE_SEARCH: u32 = 26;
    pub const SET_STATUS: u32 = 28;
    pub const SERVER_PING: u32 = 32;
    pub const SHARED_FOLDERS_FILES: u32 = 35;
    pub const GET_USER_STATS: u32 = 36;
    pub const RELOGGED: u32 = 41;
    pub const USER_SEARCH: u32 = 42;
    pub const ROOM_LIST: u32 = 64;
    pub const ADMIN_MESSAGE: u32 = 66;
    pub const PRIVILEGED_USERS: u32 = 69;
    pub const HAVE_NO_PARENT: u32 = 71;
    pub const PARENT_MIN_SPEED: u32 = 83;
    pub const PARENT_SPEED_RATIO: u32 = 84;
    pub const CHECK_PRIVILEGES: u32 = 92;
    pub const EMBEDDED_MESSAGE: u32 = 93;
    pub const ACCEPT_CHILDREN: u32 = 100;
    pub const POSSIBLE_PARENTS: u32 = 102;
    pub const WISHLIST_SEARCH: u32 = 103;
    pub const WISHLIST_INTERVAL: u32 = 104;
    pub const ROOM_SEARCH: u32 = 120;
    pub const SEND_UPLOAD_SPEED: u32 = 121;
    pub const BRANCH_LEVEL: u32 = 126;
    pub const BRANCH_ROOT: u32 = 127;
    pub const RESET_DISTRIBUTED: u32 = 130;
    pub const EXCLUDED_SEARCH_PHRASES: u32 = 160;
    pub const CANT_CONNECT_TO_PEER: u32 = 1001;
}

/// Lowercase hex MD5, as used by the login checksum.
#[must_use]
pub fn md5_hex(data: &[u8]) -> String {
    Md5::digest(data)
        .iter()
        .fold(String::with_capacity(32), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        })
}

/// Messages we send to the server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServerRequest {
    Login {
        username: String,
        password: Secret,
        major_version: u32,
        minor_version: u32,
    },
    /// The port we accept peer connections on.
    SetWaitPort {
        port: u32,
    },
    GetPeerAddress {
        username: String,
    },
    WatchUser {
        username: String,
    },
    UnwatchUser {
        username: String,
    },
    GetUserStatus {
        username: String,
    },
    SayChatroom {
        room: String,
        message: String,
    },
    JoinRoom {
        room: String,
        private: bool,
    },
    LeaveRoom {
        room: String,
    },
    /// Ask the server to have `username` connect to us (firewall fallback).
    ConnectToPeer {
        token: u32,
        username: String,
        kind: ConnectionType,
    },
    MessageUser {
        username: String,
        message: String,
    },
    MessageAcked {
        id: u32,
    },
    FileSearch {
        token: u32,
        query: String,
    },
    SetStatus {
        status: UserStatus,
    },
    ServerPing,
    SharedFoldersFiles {
        folders: u32,
        files: u32,
    },
    GetUserStats {
        username: String,
    },
    UserSearch {
        username: String,
        token: u32,
        query: String,
    },
    RoomList,
    HaveNoParent {
        no_parent: bool,
    },
    CheckPrivileges,
    AcceptChildren {
        accept: bool,
    },
    WishlistSearch {
        token: u32,
        query: String,
    },
    RoomSearch {
        room: String,
        token: u32,
        query: String,
    },
    SendUploadSpeed {
        speed: u32,
    },
    BranchLevel {
        level: u32,
    },
    BranchRoot {
        username: String,
    },
    CantConnectToPeer {
        token: u32,
        username: String,
    },
}

impl ServerRequest {
    /// A login request with Karma's client version.
    #[must_use]
    pub fn login(username: impl Into<String>, password: Secret) -> Self {
        Self::Login {
            username: username.into(),
            password,
            major_version: MAJOR_VERSION,
            minor_version: MINOR_VERSION,
        }
    }

    #[must_use]
    pub fn code(&self) -> u32 {
        #[allow(
            clippy::wildcard_imports,
            reason = "the code module only holds constants"
        )]
        use code::*;
        match self {
            Self::Login { .. } => LOGIN,
            Self::SetWaitPort { .. } => SET_WAIT_PORT,
            Self::GetPeerAddress { .. } => GET_PEER_ADDRESS,
            Self::WatchUser { .. } => WATCH_USER,
            Self::UnwatchUser { .. } => UNWATCH_USER,
            Self::GetUserStatus { .. } => GET_USER_STATUS,
            Self::SayChatroom { .. } => SAY_CHATROOM,
            Self::JoinRoom { .. } => JOIN_ROOM,
            Self::LeaveRoom { .. } => LEAVE_ROOM,
            Self::ConnectToPeer { .. } => CONNECT_TO_PEER,
            Self::MessageUser { .. } => MESSAGE_USER,
            Self::MessageAcked { .. } => MESSAGE_ACKED,
            Self::FileSearch { .. } => FILE_SEARCH,
            Self::SetStatus { .. } => SET_STATUS,
            Self::ServerPing => SERVER_PING,
            Self::SharedFoldersFiles { .. } => SHARED_FOLDERS_FILES,
            Self::GetUserStats { .. } => GET_USER_STATS,
            Self::UserSearch { .. } => USER_SEARCH,
            Self::RoomList => ROOM_LIST,
            Self::HaveNoParent { .. } => HAVE_NO_PARENT,
            Self::CheckPrivileges => CHECK_PRIVILEGES,
            Self::AcceptChildren { .. } => ACCEPT_CHILDREN,
            Self::WishlistSearch { .. } => WISHLIST_SEARCH,
            Self::RoomSearch { .. } => ROOM_SEARCH,
            Self::SendUploadSpeed { .. } => SEND_UPLOAD_SPEED,
            Self::BranchLevel { .. } => BRANCH_LEVEL,
            Self::BranchRoot { .. } => BRANCH_ROOT,
            Self::CantConnectToPeer { .. } => CANT_CONNECT_TO_PEER,
        }
    }

    /// Encodes the complete frame: length prefix, code and payload.
    #[must_use]
    pub fn to_frame(&self) -> Vec<u8> {
        let mut w = Writer::frame_u32(self.code());
        self.write_payload(&mut w);
        w.finish()
    }

    fn write_payload(&self, w: &mut Writer) {
        match self {
            Self::Login {
                username,
                password,
                major_version,
                minor_version,
            } => {
                let checksum = md5_hex(format!("{username}{}", password.expose()).as_bytes());
                w.string(username)
                    .string(password.expose())
                    .u32(*major_version)
                    .string(&checksum)
                    .u32(*minor_version);
            }
            Self::SetWaitPort { port } => {
                w.u32(*port);
            }
            Self::GetPeerAddress { username }
            | Self::WatchUser { username }
            | Self::UnwatchUser { username }
            | Self::GetUserStatus { username }
            | Self::GetUserStats { username }
            | Self::BranchRoot { username } => {
                w.string(username);
            }
            Self::SayChatroom { room, message } => {
                w.string(room).string(message);
            }
            Self::JoinRoom { room, private } => {
                w.string(room).u32(u32::from(*private));
            }
            Self::LeaveRoom { room } => {
                w.string(room);
            }
            Self::ConnectToPeer {
                token,
                username,
                kind,
            } => {
                w.u32(*token).string(username).string(kind.as_str());
            }
            Self::MessageUser { username, message } => {
                w.string(username).string(message);
            }
            Self::MessageAcked { id } => {
                w.u32(*id);
            }
            Self::FileSearch { token, query } | Self::WishlistSearch { token, query } => {
                w.u32(*token).string(query);
            }
            Self::SetStatus { status } => {
                w.i32(i32::try_from(u32::from(*status)).unwrap_or(0));
            }
            Self::ServerPing | Self::RoomList | Self::CheckPrivileges => {}
            Self::SharedFoldersFiles { folders, files } => {
                w.u32(*folders).u32(*files);
            }
            Self::UserSearch {
                username: target,
                token,
                query,
            }
            | Self::RoomSearch {
                room: target,
                token,
                query,
            } => {
                w.string(target).u32(*token).string(query);
            }
            Self::HaveNoParent { no_parent: flag } | Self::AcceptChildren { accept: flag } => {
                w.bool(*flag);
            }
            Self::SendUploadSpeed { speed: v } | Self::BranchLevel { level: v } => {
                w.u32(*v);
            }
            Self::CantConnectToPeer { token, username } => {
                w.u32(*token).string(username);
            }
        }
    }
}

/// Why the server refused our login.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoginRejection {
    InvalidUsername,
    EmptyPassword,
    InvalidPassword,
    InvalidVersion,
    ServerFull,
    ServerPrivate,
    Other(String),
}

impl From<String> for LoginRejection {
    fn from(s: String) -> Self {
        match s.as_str() {
            "INVALIDUSERNAME" => Self::InvalidUsername,
            "EMPTYPASSWORD" => Self::EmptyPassword,
            "INVALIDPASS" => Self::InvalidPassword,
            "INVALIDVERSION" => Self::InvalidVersion,
            "SVRFULL" => Self::ServerFull,
            "SVRPRIVATE" => Self::ServerPrivate,
            _ => Self::Other(s),
        }
    }
}

impl std::fmt::Display for LoginRejection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::InvalidUsername => "invalid username",
            Self::EmptyPassword => "empty password",
            Self::InvalidPassword => "wrong password for an existing user",
            Self::InvalidVersion => "client version is outdated",
            Self::ServerFull => "server is full",
            Self::ServerPrivate => "server does not accept registrations",
            Self::Other(s) => s,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoginResponse {
    Success {
        motd: String,
        own_ip: Ipv4Addr,
        /// MD5 of the password, as computed by the server.
        password_md5: String,
        is_supporter: bool,
    },
    Failure {
        reason: LoginRejection,
        detail: Option<String>,
    },
}

/// A user as listed in a chat room.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoomUser {
    pub username: String,
    pub status: UserStatus,
    pub stats: UserStats,
    pub slots_full: bool,
    pub country: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JoinedRoom {
    pub room: String,
    pub users: Vec<RoomUser>,
    /// Only set for private rooms.
    pub owner: Option<String>,
    pub operators: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoomInfo {
    pub name: String,
    pub users: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RoomList {
    pub public: Vec<RoomInfo>,
    pub owned_private: Vec<RoomInfo>,
    pub private: Vec<RoomInfo>,
    pub operated_private: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchedUser {
    pub status: UserStatus,
    pub stats: UserStats,
    pub country: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PossibleParent {
    pub username: String,
    pub ip: Ipv4Addr,
    pub port: u32,
}

/// Messages the server sends us.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServerResponse {
    Login(LoginResponse),
    PeerAddress {
        username: String,
        ip: Ipv4Addr,
        port: u32,
        obfuscation_type: Option<u32>,
        obfuscated_port: Option<u16>,
    },
    WatchUser {
        username: String,
        /// `None` if the user does not exist.
        user: Option<WatchedUser>,
    },
    UserStatus {
        username: String,
        status: UserStatus,
        privileged: bool,
    },
    SayChatroom {
        room: String,
        username: String,
        message: String,
    },
    JoinRoom(JoinedRoom),
    LeaveRoom {
        room: String,
    },
    UserJoinedRoom {
        room: String,
        user: RoomUser,
    },
    UserLeftRoom {
        room: String,
        username: String,
    },
    /// A peer wants us to connect to them (they are firewalled).
    ConnectToPeer {
        username: String,
        kind: ConnectionType,
        ip: Ipv4Addr,
        port: u32,
        token: u32,
        privileged: bool,
        obfuscation_type: Option<u32>,
        obfuscated_port: Option<u32>,
    },
    MessageUser {
        id: u32,
        timestamp: u32,
        username: String,
        message: String,
        is_new: bool,
    },
    /// Someone searches our shares (user or room search, outside the
    /// distributed network).
    FileSearch {
        username: String,
        token: u32,
        query: String,
    },
    UserStats {
        username: String,
        stats: UserStats,
    },
    /// Someone else logged in with our username; the server disconnects us.
    Relogged,
    RoomList(RoomList),
    AdminMessage(String),
    PrivilegedUsers(Vec<String>),
    ParentMinSpeed(u32),
    ParentSpeedRatio(u32),
    /// Remaining privileges, in seconds.
    CheckPrivileges(u32),
    /// A distributed message delivered because we are a branch root.
    EmbeddedMessage {
        code: u8,
        payload: Vec<u8>,
    },
    PossibleParents(Vec<PossibleParent>),
    /// Wishlist search interval in seconds.
    WishlistInterval(u32),
    ResetDistributed,
    ExcludedSearchPhrases(Vec<String>),
    CantConnectToPeer {
        token: u32,
    },
    /// A message we don't decode (yet).
    Unknown {
        code: u32,
        payload: Vec<u8>,
    },
}

impl ServerResponse {
    /// Decodes a frame body (code followed by payload).
    pub fn from_body(body: &[u8]) -> Result<Self, ServerDecodeError> {
        let (code, payload) = frame::split_code_u32(body)?;
        Self::decode(code, payload).map_err(|source| ServerDecodeError::Message { code, source })
    }

    /// Decodes a payload for the given message code.
    #[allow(clippy::too_many_lines, reason = "one flat match arm per message")]
    pub fn decode(code: u32, payload: &[u8]) -> Result<Self, DecodeError> {
        let r = &mut Reader::new(payload);
        let msg = match code {
            code::LOGIN => Self::Login(decode_login(r)?),
            code::GET_PEER_ADDRESS => Self::PeerAddress {
                username: r.string()?,
                ip: r.ipv4()?,
                port: r.u32()?,
                obfuscation_type: r.optional(Reader::u32)?,
                obfuscated_port: r.optional(Reader::u16)?,
            },
            code::WATCH_USER => {
                let username = r.string()?;
                let user = if r.bool()? {
                    let status = UserStatus::from(r.u32()?);
                    let stats = UserStats::read(r)?;
                    let country = if matches!(status, UserStatus::Away | UserStatus::Online) {
                        r.optional(Reader::string)?
                    } else {
                        None
                    };
                    Some(WatchedUser {
                        status,
                        stats,
                        country,
                    })
                } else {
                    None
                };
                Self::WatchUser { username, user }
            }
            code::GET_USER_STATUS => Self::UserStatus {
                username: r.string()?,
                status: r.u32()?.into(),
                privileged: r.optional(Reader::bool)?.unwrap_or(false),
            },
            code::SAY_CHATROOM => Self::SayChatroom {
                room: r.string()?,
                username: r.string()?,
                message: r.string()?,
            },
            code::JOIN_ROOM => Self::JoinRoom(decode_join_room(r)?),
            code::LEAVE_ROOM => Self::LeaveRoom { room: r.string()? },
            code::USER_JOINED_ROOM => {
                let room = r.string()?;
                let username = r.string()?;
                let status = r.u32()?.into();
                let stats = UserStats::read(r)?;
                let slots_full = r.optional(Reader::u32)?.is_some_and(|v| v != 0);
                let country = r.optional(Reader::string)?;
                Self::UserJoinedRoom {
                    room,
                    user: RoomUser {
                        username,
                        status,
                        stats,
                        slots_full,
                        country,
                    },
                }
            }
            code::USER_LEFT_ROOM => Self::UserLeftRoom {
                room: r.string()?,
                username: r.string()?,
            },
            code::CONNECT_TO_PEER => Self::ConnectToPeer {
                username: r.string()?,
                kind: r.string()?.into(),
                ip: r.ipv4()?,
                port: r.u32()?,
                token: r.u32()?,
                privileged: r.optional(Reader::bool)?.unwrap_or(false),
                obfuscation_type: r.optional(Reader::u32)?,
                obfuscated_port: r.optional(Reader::u32)?,
            },
            code::MESSAGE_USER => Self::MessageUser {
                id: r.u32()?,
                timestamp: r.u32()?,
                username: r.string()?,
                message: r.string()?,
                is_new: r.optional(Reader::bool)?.unwrap_or(true),
            },
            code::FILE_SEARCH => Self::FileSearch {
                username: r.string()?,
                token: r.u32()?,
                query: r.string()?,
            },
            code::GET_USER_STATS => Self::UserStats {
                username: r.string()?,
                stats: UserStats::read(r)?,
            },
            code::RELOGGED => Self::Relogged,
            code::ROOM_LIST => Self::RoomList(decode_room_list(r)?),
            code::ADMIN_MESSAGE => Self::AdminMessage(r.string()?),
            code::PRIVILEGED_USERS => Self::PrivilegedUsers(r.list(Reader::string)?),
            code::PARENT_MIN_SPEED => Self::ParentMinSpeed(r.u32()?),
            code::PARENT_SPEED_RATIO => Self::ParentSpeedRatio(r.u32()?),
            code::CHECK_PRIVILEGES => Self::CheckPrivileges(r.u32()?),
            code::EMBEDDED_MESSAGE => Self::EmbeddedMessage {
                code: r.u8()?,
                // The rest of the frame, without a length of its own.
                payload: payload[1..].to_vec(),
            },
            code::POSSIBLE_PARENTS => Self::PossibleParents(r.list(|r| {
                Ok(PossibleParent {
                    username: r.string()?,
                    ip: r.ipv4()?,
                    port: r.u32()?,
                })
            })?),
            code::WISHLIST_INTERVAL => Self::WishlistInterval(r.u32()?),
            code::RESET_DISTRIBUTED => Self::ResetDistributed,
            code::EXCLUDED_SEARCH_PHRASES => Self::ExcludedSearchPhrases(r.list(Reader::string)?),
            code::CANT_CONNECT_TO_PEER => Self::CantConnectToPeer { token: r.u32()? },
            code => Self::Unknown {
                code,
                payload: payload.to_vec(),
            },
        };
        Ok(msg)
    }
}

/// A server frame could not be turned into a [`ServerResponse`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ServerDecodeError {
    #[error(transparent)]
    Frame(#[from] FrameError),
    #[error("malformed server message {code}: {source}")]
    Message { code: u32, source: DecodeError },
}

fn decode_login(r: &mut Reader<'_>) -> Result<LoginResponse, DecodeError> {
    if r.bool()? {
        Ok(LoginResponse::Success {
            motd: r.string()?,
            own_ip: r.ipv4()?,
            password_md5: r.optional(Reader::string)?.unwrap_or_default(),
            is_supporter: r.optional(Reader::bool)?.unwrap_or(false),
        })
    } else {
        let reason = LoginRejection::from(r.string()?);
        let detail = r.optional(Reader::string)?;
        Ok(LoginResponse::Failure { reason, detail })
    }
}

/// Room membership arrives as parallel arrays; zip them into one record per
/// user, filling in defaults if an array is shorter than the user list.
fn decode_join_room(r: &mut Reader<'_>) -> Result<JoinedRoom, DecodeError> {
    let room = r.string()?;
    let names = r.list(Reader::string)?;
    let statuses = r.list(Reader::u32)?;
    let stats = r.list(UserStats::read)?;
    let slots_full = r.list(Reader::u32)?;
    let countries = r.list(Reader::string)?;

    let (owner, operators) = if r.is_empty() {
        (None, Vec::new())
    } else {
        (Some(r.string()?), r.list(Reader::string)?)
    };

    let users = names
        .into_iter()
        .enumerate()
        .map(|(i, username)| RoomUser {
            username,
            status: statuses
                .get(i)
                .copied()
                .map_or(UserStatus::Offline, Into::into),
            stats: stats.get(i).copied().unwrap_or_default(),
            slots_full: slots_full.get(i).is_some_and(|&v| v != 0),
            country: countries.get(i).cloned(),
        })
        .collect();

    Ok(JoinedRoom {
        room,
        users,
        owner,
        operators,
    })
}

fn decode_room_list(r: &mut Reader<'_>) -> Result<RoomList, DecodeError> {
    fn rooms(r: &mut Reader<'_>) -> Result<Vec<RoomInfo>, DecodeError> {
        let names = r.list(Reader::string)?;
        let counts = r.list(Reader::u32)?;
        Ok(names
            .into_iter()
            .enumerate()
            .map(|(i, name)| RoomInfo {
                name,
                users: counts.get(i).copied().unwrap_or(0),
            })
            .collect())
    }

    let public = rooms(r)?;
    let owned_private = r.optional(rooms)?.unwrap_or_default();
    let private = r.optional(rooms)?.unwrap_or_default();
    let operated_private = r.optional(|r| r.list(Reader::string))?.unwrap_or_default();
    Ok(RoomList {
        public,
        owned_private,
        private,
        operated_private,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(s: &str) -> Vec<u8> {
        s.split_whitespace()
            .map(|b| u8::from_str_radix(b, 16).unwrap())
            .collect()
    }

    fn decode(frame: &[u8]) -> ServerResponse {
        let total = frame::frame_len(frame, frame::MAX_SERVER_FRAME)
            .unwrap()
            .unwrap();
        assert_eq!(total, frame.len(), "frame length prefix is wrong");
        ServerResponse::from_body(&frame[frame::LEN_PREFIX..]).unwrap()
    }

    #[test]
    fn login_request_matches_protocol_doc_example() {
        let req = ServerRequest::Login {
            username: "username".into(),
            password: Secret::new("password"),
            major_version: 177,
            minor_version: 1,
        };
        let expected = hex(
            "48 00 00 00 01 00 00 00 08 00 00 00 75 73 65 72 6e 61 6d 65 08 00 00 00 70 61 73 73 77 6f 72 64 b1 00 00 00 20 00
             00 00 64 35 31 63 39 61 37 65 39 33 35 33 37 34 36 61 36 30 32 30 66 39 36 30 32 64 34 35 32 39 32 39 01 00 00 00",
        );
        assert_eq!(req.to_frame(), expected);
    }

    #[test]
    fn login_request_debug_hides_password() {
        let req = ServerRequest::login("me", Secret::new("hunter2"));
        assert!(!format!("{req:?}").contains("hunter2"));
    }

    #[test]
    fn login_success() {
        let mut w = Writer::frame_u32(code::LOGIN);
        w.bool(true)
            .string("Welcome")
            .ipv4(Ipv4Addr::new(1, 2, 3, 4))
            .string(&md5_hex(b"password"))
            .bool(true);
        assert_eq!(
            decode(&w.finish()),
            ServerResponse::Login(LoginResponse::Success {
                motd: "Welcome".into(),
                own_ip: Ipv4Addr::new(1, 2, 3, 4),
                password_md5: "5f4dcc3b5aa765d61d8327deb882cf99".into(),
                is_supporter: true,
            })
        );
    }

    #[test]
    fn login_failure_with_detail() {
        let mut w = Writer::frame_u32(code::LOGIN);
        w.bool(false)
            .string("INVALIDUSERNAME")
            .string("Nick too long.");
        assert_eq!(
            decode(&w.finish()),
            ServerResponse::Login(LoginResponse::Failure {
                reason: LoginRejection::InvalidUsername,
                detail: Some("Nick too long.".into()),
            })
        );
    }

    #[test]
    fn login_failure_without_detail() {
        let mut w = Writer::frame_u32(code::LOGIN);
        w.bool(false).string("INVALIDPASS");
        assert_eq!(
            decode(&w.finish()),
            ServerResponse::Login(LoginResponse::Failure {
                reason: LoginRejection::InvalidPassword,
                detail: None,
            })
        );
    }

    fn stats(files: u32) -> UserStats {
        UserStats {
            upload_speed: 1000,
            upload_count: 3,
            files,
            folders: 10,
        }
    }

    fn join_room_frame(private: bool) -> Vec<u8> {
        let mut w = Writer::frame_u32(code::JOIN_ROOM);
        w.string("indie")
            .list(&["alice", "bob"], |w, s| {
                w.string(s);
            })
            .list(&[2, 1], |w, s| {
                w.u32(*s);
            })
            .list(&[stats(5), stats(6)], |w, s| s.write(w))
            .list(&[0, 1], |w, s| {
                w.u32(*s);
            })
            .list(&["DE", "US"], |w, s| {
                w.string(s);
            });
        if private {
            w.string("alice").list(&["bob"], |w, s| {
                w.string(s);
            });
        }
        w.finish()
    }

    #[test]
    fn join_public_room() {
        let ServerResponse::JoinRoom(room) = decode(&join_room_frame(false)) else {
            panic!("wrong variant");
        };
        assert_eq!(room.room, "indie");
        assert_eq!(room.owner, None);
        assert_eq!(
            room.users[1],
            RoomUser {
                username: "bob".into(),
                status: UserStatus::Away,
                stats: stats(6),
                slots_full: true,
                country: Some("US".into()),
            }
        );
    }

    #[test]
    fn join_private_room() {
        let ServerResponse::JoinRoom(room) = decode(&join_room_frame(true)) else {
            panic!("wrong variant");
        };
        assert_eq!(room.owner.as_deref(), Some("alice"));
        assert_eq!(room.operators, ["bob"]);
    }

    #[test]
    fn room_list() {
        let names = |w: &mut Writer, n: &[&str]| {
            w.list(n, |w, s| {
                w.string(s);
            });
        };
        let counts = |w: &mut Writer, c: &[u32]| {
            w.list(c, |w, v| {
                w.u32(*v);
            });
        };
        let mut w = Writer::frame_u32(code::ROOM_LIST);
        names(&mut w, &["jazz", "metal"]);
        counts(&mut w, &[40, 12]);
        names(&mut w, &["mine"]);
        counts(&mut w, &[2]);
        names(&mut w, &[]);
        counts(&mut w, &[]);
        names(&mut w, &["ops"]);

        let ServerResponse::RoomList(list) = decode(&w.finish()) else {
            panic!("wrong variant");
        };
        assert_eq!(
            list.public,
            [
                RoomInfo {
                    name: "jazz".into(),
                    users: 40
                },
                RoomInfo {
                    name: "metal".into(),
                    users: 12
                }
            ]
        );
        assert_eq!(list.owned_private.len(), 1);
        assert_eq!(list.private, Vec::new());
        assert_eq!(list.operated_private, ["ops"]);
    }

    fn connect_to_peer_frame(with_obfuscation: bool) -> Vec<u8> {
        let mut w = Writer::frame_u32(code::CONNECT_TO_PEER);
        w.string("carol")
            .string("P")
            .ipv4(Ipv4Addr::new(10, 0, 0, 7))
            .u32(2234)
            .u32(99)
            .bool(false);
        if with_obfuscation {
            w.u32(1).u32(2235);
        }
        w.finish()
    }

    #[test]
    fn connect_to_peer_without_obfuscation() {
        let msg = decode(&connect_to_peer_frame(false));
        let ServerResponse::ConnectToPeer {
            kind,
            ip,
            token,
            obfuscation_type,
            ..
        } = msg
        else {
            panic!("wrong variant");
        };
        assert_eq!(kind, ConnectionType::Peer);
        assert_eq!(ip, Ipv4Addr::new(10, 0, 0, 7));
        assert_eq!(token, 99);
        assert_eq!(obfuscation_type, None);
    }

    #[test]
    fn connect_to_peer_with_obfuscation() {
        let ServerResponse::ConnectToPeer {
            obfuscation_type,
            obfuscated_port,
            ..
        } = decode(&connect_to_peer_frame(true))
        else {
            panic!("wrong variant");
        };
        assert_eq!(obfuscation_type, Some(1));
        assert_eq!(obfuscated_port, Some(2235));
    }

    #[test]
    fn unknown_code_is_passed_through() {
        let mut w = Writer::frame_u32(9999);
        w.u32(5);
        assert_eq!(
            decode(&w.finish()),
            ServerResponse::Unknown {
                code: 9999,
                payload: vec![5, 0, 0, 0]
            }
        );
    }

    #[test]
    fn truncated_known_message_reports_code() {
        let mut w = Writer::frame_u32(code::SAY_CHATROOM);
        w.string("room");
        let frame = w.finish();
        let err = ServerResponse::from_body(&frame[4..]).unwrap_err();
        assert!(matches!(
            err,
            ServerDecodeError::Message {
                code: code::SAY_CHATROOM,
                ..
            }
        ));
    }

    #[test]
    fn simple_requests() {
        assert_eq!(
            ServerRequest::SetWaitPort { port: 2234 }.to_frame(),
            [8, 0, 0, 0, 2, 0, 0, 0, 0xba, 0x08, 0, 0]
        );
        assert_eq!(
            ServerRequest::SetStatus {
                status: UserStatus::Online
            }
            .to_frame(),
            [8, 0, 0, 0, 28, 0, 0, 0, 2, 0, 0, 0]
        );
        assert_eq!(
            ServerRequest::HaveNoParent { no_parent: true }.to_frame(),
            [5, 0, 0, 0, 71, 0, 0, 0, 1]
        );
        assert_eq!(
            ServerRequest::ServerPing.to_frame(),
            [4, 0, 0, 0, 32, 0, 0, 0]
        );
    }
}
