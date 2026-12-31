//! The types of karmad's API, version 1.
//!
//! The daemon serves them as JSON over HTTP (`/api/v1/…`) and pushes
//! [`Event`]s over a WebSocket (`/api/v1/events`). Clients (the web UI, a
//! native app, scripts) use the same types, so they can't drift apart. The
//! `OpenAPI` description at `/api/v1/openapi.json` is generated from them.

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// Prefix of every API route.
pub const PREFIX: &str = "/api/v1";

/// The daemon and its connection to the Soulseek network.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct Status {
    /// Version of karmad.
    pub version: String,
    /// The Soulseek account the daemon uses.
    pub username: String,
    /// The Soulseek server, `host:port`.
    pub server: String,
    pub connection: Connection,
    /// Port peers connect to, while connected.
    pub listen_port: Option<u16>,
    /// Whether searches reach us, so others can find our shares. It can take
    /// a few minutes after connecting.
    pub findable: bool,
    /// Network interface Soulseek is used over, like a VPN's, if one is set.
    pub interface: Option<String>,
    /// Whether peers come in over a VPN: it's the one to open the port then,
    /// not the router.
    pub vpn: bool,
    /// Whether the router, or the VPN, lets peers through to us.
    pub port_mapping: PortMapping,
    pub uptime_secs: u64,
}

/// State of the connection to the Soulseek server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Connection {
    /// Manually disconnected until POST /connect or a daemon restart.
    Offline,
    Connecting,
    Connected,
    /// The connection failed or dropped. If `retry_in_secs` is set, the daemon
    /// tries again by itself; otherwise `POST /connect` does.
    Disconnected {
        reason: String,
        retry_in_secs: Option<u64>,
    },
    /// Someone logged in with the same account elsewhere. The daemon doesn't
    /// fight over the account; `POST /connect` takes it back.
    LoggedInElsewhere,
}

/// Whether the router forwards our port.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum PortMapping {
    /// Turned off; the port may be forwarded by hand.
    Disabled,
    /// Not asked yet, or waiting for the answer.
    Pending,
    Open {
        method: PortMethod,
        /// Port peers connect to; may differ from the one we listen on.
        port: u16,
        /// Somebody had set up the forward already; it's left as it is.
        existing: bool,
        /// False if there's something else in between, like a second router
        /// or a VPN, so peers can't reach us anyway.
        reachable: bool,
    },
    /// The router didn't do it; asked again every few minutes.
    Closed {
        reason: PortFailure,
        /// For people.
        detail: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum PortMethod {
    Upnp,
    NatPmp,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum PortFailure {
    /// No router that can open ports answered.
    NoRouter,
    /// The router doesn't let us open ports.
    Refused,
    /// The port, and others tried, are used by someone else.
    Taken,
    Other,
}

/// Start a search.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct NewSearch {
    pub query: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct Search {
    pub id: u32,
    pub query: String,
    /// Unix time in seconds.
    pub started_at: u64,
    /// Peers that answered.
    pub responses: usize,
    /// Files in all answers.
    pub files: usize,
}

/// A search and every answer so far.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct SearchResults {
    pub search: Search,
    pub results: Vec<SearchResult>,
}

/// One peer's answer to a search.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct SearchResult {
    pub username: String,
    /// Whether the peer has a free upload slot right now.
    pub slot_free: bool,
    /// Average upload speed in bytes per second.
    pub upload_speed: u32,
    /// Uploads waiting in the peer's queue.
    pub queue_length: u32,
    pub files: Vec<File>,
}

/// A file offered by a peer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct File {
    /// Full remote path, backslash-separated; pass it unchanged to download.
    pub path: String,
    pub size: u64,
    /// kbps, for lossy formats.
    pub bitrate: Option<u32>,
    /// Seconds.
    pub duration: Option<u32>,
    pub vbr: Option<bool>,
    /// Hz, for lossless formats.
    pub sample_rate: Option<u32>,
    pub bit_depth: Option<u32>,
}

/// Queue files from one user.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct NewDownloads {
    pub username: String,
    /// Remote paths exactly as the user listed them.
    pub files: Vec<String>,
    /// The files' sizes, in the same order. Not needed for files in search
    /// results; helps finding other sources.
    #[serde(default)]
    pub sizes: Vec<u64>,
    /// A remote folder: the files keep their folders from here on. Without
    /// it, only the one they're in.
    #[serde(default)]
    pub root: Option<String>,
}

/// Get downloads from someone else.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct SwitchDownloads {
    pub ids: Vec<u64>,
    /// Who; if left out, whoever is the most promising.
    pub username: Option<String>,
}

/// Someone else who has the file of a download.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct Source {
    pub username: String,
    /// Remote path.
    pub path: String,
    /// This and the rest as of when they turned up in a search.
    pub slot_free: bool,
    pub upload_speed: u32,
    pub queue_length: u32,
    /// Whether we gave up on them before.
    pub tried: bool,
}

/// Where a download was wanted from at first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct Origin {
    pub username: String,
    /// Remote path.
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct Download {
    pub id: u64,
    pub username: String,
    /// Remote path.
    pub path: String,
    /// Local directory the file is saved in.
    pub directory: String,
    /// The file's size in bytes: what the peer offered once it does,
    /// before that what search results said, if they did.
    pub size: Option<u64>,
    pub state: DownloadState,
    /// Others known to have the very same file.
    pub sources: u32,
    /// Set if it comes from someone else now.
    pub origin: Option<Origin>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum DownloadState {
    /// Waiting for a free download slot.
    Waiting,
    /// The user is offline; continues when they return.
    Offline,
    /// The user couldn't be reached; retried later.
    Unreachable {
        reason: String,
    },
    Connecting,
    /// In the user's upload queue.
    Queued {
        place: Option<u32>,
    },
    Starting {
        size: u64,
    },
    Transferring {
        bytes: u64,
        size: u64,
    },
    Completed {
        /// Where the file ended up.
        path: String,
        size: u64,
    },
    Failed {
        reason: String,
    },
    Cancelled,
}

impl DownloadState {
    /// Completed, failed or cancelled.
    #[must_use]
    pub fn is_finished(&self) -> bool {
        matches!(
            self,
            Self::Completed { .. } | Self::Failed { .. } | Self::Cancelled
        )
    }
}

/// A file someone downloads from us.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct Upload {
    pub id: u64,
    pub username: String,
    /// The shared file's path as peers see it.
    pub path: String,
    pub state: UploadState,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum UploadState {
    /// Waiting for a free upload slot.
    Queued,
    /// Offered to the user; waiting for them to accept and connect.
    Starting {
        size: u64,
    },
    Transferring {
        bytes: u64,
        size: u64,
    },
    Completed {
        size: u64,
    },
    Failed {
        reason: String,
    },
    Cancelled,
}

impl UploadState {
    /// Completed, failed or cancelled.
    #[must_use]
    pub fn is_finished(&self) -> bool {
        matches!(
            self,
            Self::Completed { .. } | Self::Failed { .. } | Self::Cancelled
        )
    }
}

/// What a user tells about themselves.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct UserInfo {
    pub username: String,
    pub description: String,
    /// Whether `/users/{username}/picture` has an image.
    pub has_picture: bool,
    pub upload_slots: u32,
    /// Uploads waiting in the user's queue.
    pub queue_length: u32,
    /// Whether an upload slot is free right now.
    pub slot_free: bool,
}

/// A user's complete share listing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct Shares {
    pub username: String,
    pub folders: Vec<Folder>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct Folder {
    /// Remote folder path, backslash-separated.
    pub path: String,
    /// Files with their full remote path, ready to download.
    pub files: Vec<File>,
}

/// Downloads removed by a bulk delete.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct Removed {
    pub ids: Vec<u64>,
}

/// Settings that can be changed while the daemon runs. They are saved to
/// the config file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "they are independent settings"
)]
pub struct Settings {
    /// Absolute path new downloads go to (in a subfolder per remote folder).
    pub download_directory: String,
    /// Absolute paths of shared folders.
    pub share_directories: Vec<String>,
    /// Whether anything is shared.
    pub sharing_active: bool,
    /// Whether to have the router forward our port.
    pub port_mapping: bool,
    /// Whether downloads are moved to someone else who has the very same
    /// file if their source keeps us waiting.
    pub switch_sources: bool,
    /// Downloads requested at once.
    pub max_active_downloads: u32,
    /// Uploads running at once.
    pub upload_slots: u32,
    /// Total speeds in KB/s; 0 for no limit.
    pub download_limit: u32,
    pub upload_limit: u32,
    /// Port peers connect to. Changing it connects anew.
    pub listen_port: u16,
    /// Network interface Soulseek is used over, like a VPN's: this one or
    /// none. Changing it connects anew.
    pub interface: Option<String>,
    /// Gateway of a VPN that's asked for a port over NAT-PMP.
    pub nat_pmp_gateway: Option<String>,
    /// What others read about us.
    pub description: String,
    /// Whether we have a picture (`/profile/picture`).
    pub has_picture: bool,
}

/// A change to the settings; fields left out stay as they are. Paths must
/// be absolute or start with `~/`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct SettingsUpdate {
    pub download_directory: Option<String>,
    pub share_directories: Option<Vec<String>>,
    pub port_mapping: Option<bool>,
    pub switch_sources: Option<bool>,
    pub max_active_downloads: Option<u32>,
    pub upload_slots: Option<u32>,
    pub download_limit: Option<u32>,
    pub upload_limit: Option<u32>,
    pub listen_port: Option<u16>,
    /// Empty for none.
    pub interface: Option<String>,
    /// Empty for none.
    pub nat_pmp_gateway: Option<String>,
    pub description: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Presence {
    Offline,
    Away,
    Online,
}

/// A user we keep something about.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct User {
    pub username: String,
    /// Listed, and watched for coming and going.
    pub buddy: bool,
    /// Sees nothing of our shares, gets nothing, and isn't heard.
    pub blocked: bool,
    /// Their uploads come first.
    pub preferred: bool,
    pub note: String,
    /// Known of buddies, while connected.
    pub presence: Option<Presence>,
    pub files: Option<u32>,
    pub upload_speed: Option<u32>,
}

/// A change to what we keep about a user; fields left out stay as they are.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct UserUpdate {
    pub buddy: Option<bool>,
    pub blocked: Option<bool>,
    pub preferred: Option<bool>,
    pub note: Option<String>,
}

/// A public chat room.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct RoomInfo {
    pub name: String,
    pub users: u32,
}

/// A chat room we're in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct Room {
    pub name: String,
    /// False until the server let us in, and while disconnected.
    pub joined: bool,
    pub users: u32,
    pub unread: u32,
    /// Whether someone unread said our name.
    pub mentioned: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct RoomMessage {
    pub id: u64,
    pub username: String,
    pub text: String,
    /// Unix time in seconds.
    pub at: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct RoomDetails {
    pub room: Room,
    pub users: Vec<String>,
    /// Since karmad started, oldest first.
    pub messages: Vec<RoomMessage>,
}

/// What we share, and whether the shared folders are being scanned.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ShareStatus {
    pub scanning: bool,
    /// Files found so far by a running scan.
    pub scanned_files: u64,
    /// Folders with files, as of the last finished scan.
    pub folders: u32,
    pub files: u32,
    /// Total bytes.
    pub size: u64,
    /// When the last scan finished, Unix time in seconds.
    pub scanned_at: Option<u64>,
}

/// A VPN for Karma to use.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct NewVpn {
    /// The provider's `WireGuard` config, the text of the file.
    pub config: String,
    /// What to call its network interface; up to 15 letters and digits.
    pub name: Option<String>,
}

/// A VPN Karma is set up for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct VpnSetup {
    pub interface: String,
    /// What to know about it, for people.
    pub notes: Vec<String>,
    /// Shell commands to run on the daemon's machine, as starting it needs
    /// root. None if it's up already.
    pub commands: Vec<String>,
}

/// The daemon's machine's network interfaces.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct NetworkInterfaces {
    pub interfaces: Vec<String>,
    /// Those of the VPNs Karma made, up or not. It can start and remove them.
    pub vpns: Vec<String>,
}

/// The subfolders of a folder on the daemon's machine, for picking
/// directories remotely.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct DirListing {
    /// Absolute path of the listed folder.
    pub path: String,
    /// Its parent, unless it's the root.
    pub parent: Option<String>,
    /// Names of its subfolders, hidden ones left out, sorted.
    pub directories: Vec<String>,
}

/// A private message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct Message {
    pub id: i64,
    /// Who the conversation is with.
    pub username: String,
    /// Whether we sent it.
    pub outgoing: bool,
    pub text: String,
    /// Unix time in seconds.
    pub at: u64,
    pub read: bool,
}

/// A user we have messages with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct Conversation {
    pub username: String,
    pub last: Message,
    /// Messages from them we haven't read.
    pub unread: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct NewMessage {
    /// A single line; line breaks become spaces.
    pub text: String,
}

/// A search repeated in the background.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct Wish {
    pub id: i64,
    pub query: String,
    /// Only lossless files count.
    pub lossless: bool,
    /// Background searching is paused; kept as a bookmark.
    pub paused: bool,
    /// Unix time in seconds.
    pub created_at: u64,
    pub searched_at: Option<u64>,
    /// Users who have something.
    pub users: u32,
    /// Users who have something we haven't looked at.
    pub fresh: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct NewWish {
    pub query: String,
    #[serde(default)]
    pub lossless: bool,
    /// Save without starting background searches.
    #[serde(default)]
    pub paused: bool,
}

/// A change to a wish; fields left out stay as they are.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct WishUpdate {
    pub paused: Option<bool>,
}

/// What one user has for a wish.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct WishResult {
    /// All files found so far, with the user's latest slot and speed.
    pub result: SearchResult,
    /// When something new was last found, Unix time in seconds.
    pub found_at: u64,
    pub fresh: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct WishResults {
    pub wish: Wish,
    /// Newest first.
    pub results: Vec<WishResult>,
}

/// A scheduled background timer inside the daemon.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct Timer {
    pub id: String,
    pub name: String,
    /// When it runs next, Unix time in seconds. `None` when idle or disabled.
    pub next_at: Option<u64>,
    /// Repeat interval in seconds, if fixed.
    pub interval_secs: Option<u64>,
    /// Short status or context (e.g. next wish, lease renewal).
    pub detail: String,
}

/// An active wish in the upcoming background search rotation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ScheduledWish {
    pub id: i64,
    pub query: String,
    /// Estimated Unix time in seconds when its next turn comes up.
    pub next_at: Option<u64>,
    pub searched_at: Option<u64>,
}

/// Snapshot of scheduled daemon timers and the wishlist rotation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct Timers {
    /// Daemon clock when the snapshot was taken, Unix time in seconds.
    pub now: u64,
    pub timers: Vec<Timer>,
    /// Current wishlist search interval in seconds.
    pub wishlist_interval_secs: u64,
    /// Whether the Soulseek server set the wishlist interval (vs. the default).
    pub wishlist_interval_from_server: bool,
    pub active_wishes: u32,
    pub paused_wishes: u32,
    /// Next active wishes in rotation order.
    pub upcoming_wishes: Vec<ScheduledWish>,
}

/// Something that happened, pushed over the WebSocket.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    /// The daemon's status changed. Also sent first on every new socket.
    Status(Status),
    /// The settings changed.
    Settings(Settings),
    /// A share scan progressed or finished.
    Shares(ShareStatus),
    /// A download was added or changed.
    Download(Download),
    /// A download was removed from the list.
    DownloadRemoved {
        id: u64,
    },
    /// An upload was added or changed.
    Upload(Upload),
    /// An upload was removed from the list.
    UploadRemoved {
        id: u64,
    },
    /// A peer answered a search.
    SearchResult {
        search_id: u32,
        result: SearchResult,
    },
    /// A private message came in or was sent.
    Message(Message),
    /// The messages of a user were read.
    ConversationRead {
        username: String,
    },
    /// The messages of a user were removed.
    ConversationRemoved {
        username: String,
    },
    /// A wish was added, searched for, found something, or was looked at.
    Wish(Wish),
    WishRemoved {
        id: i64,
    },
    /// What we keep or know about a user changed. Gone if it's nothing.
    User(User),
    /// A room of ours was joined, read, or changed otherwise.
    Room(Room),
    RoomLeft {
        room: String,
    },
    RoomMessage {
        room: String,
        message: RoomMessage,
        /// Whether it says our name.
        mentioned: bool,
    },
    /// Someone entered or left a room of ours.
    RoomUser {
        room: String,
        username: String,
        joined: bool,
    },
    /// There's a new list of public rooms.
    RoomsListed,
    /// This socket fell behind and `missed` events were dropped: reload the
    /// lists over HTTP.
    Lagged {
        missed: u64,
    },
}

/// Body of every error response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct ApiError {
    pub error: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn events_are_tagged() {
        let event = Event::Download(Download {
            id: 3,
            username: "alice".into(),
            path: "Music\\a.flac".into(),
            directory: "/dl/Music".into(),
            size: Some(2),
            state: DownloadState::Transferring { bytes: 1, size: 2 },
            sources: 0,
            origin: None,
        });
        let json = serde_json::to_value(&event).unwrap();
        assert_eq!(json["type"], "download");
        assert_eq!(json["id"], 3);
        assert_eq!(json["state"]["state"], "transferring");
        assert_eq!(json["state"]["bytes"], 1);
        assert_eq!(serde_json::from_value::<Event>(json).unwrap(), event);
    }

    #[test]
    fn connection_states() {
        let json = serde_json::to_value(Connection::Disconnected {
            reason: "timeout".into(),
            retry_in_secs: Some(10),
        })
        .unwrap();
        assert_eq!(
            json,
            serde_json::json!({"state": "disconnected", "reason": "timeout", "retry_in_secs": 10})
        );
        let json = serde_json::to_value(Connection::LoggedInElsewhere).unwrap();
        assert_eq!(json, serde_json::json!({"state": "logged_in_elsewhere"}));
    }
}
