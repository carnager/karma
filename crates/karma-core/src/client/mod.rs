//! The client: peer connection management, searches and downloads on top of
//! a [`Session`].
//!
//! Like the session, a background task owns all state and [`Client`] is a
//! cheap handle to it. Everything that happens is reported as a
//! [`ClientEvent`].

pub(crate) mod distributed;
pub mod download;
mod limiter;
pub mod uploads;

pub use limiter::SpeedLimits;
pub use uploads::{UploadId, UploadState, UploadUpdate};

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use bytes::Bytes;
use futures_util::{SinkExt, StreamExt};
use karma_proto::DecodeError;
use karma_proto::distributed::DistributedSearch;
use karma_proto::peer::{
    self as proto_peer, FileEntry, PeerMessage, SearchResponse, SharedFileList, TransferDirection,
    UserInfo,
};
use karma_proto::server::{ServerRequest, ServerResponse};
use karma_proto::types::{ConnectionType, UserStatus};
use karma_shares::ShareIndex;
use tokio::net::TcpStream;
use tokio::sync::{Semaphore, mpsc, oneshot};
use tokio::task::AbortHandle;
use tokio_util::codec::Framed;
use tracing::{debug, warn};

use crate::peer::IDLE_TIMEOUT;
use crate::session::{PeerConnectError, SessionClosed, SessionError};
use crate::{LoginInfo, MessageCodec, ServerError, Session, SessionConfig, SessionEvent};
use limiter::Limiters;

/// How long the uploader gets to open the file connection after we accepted
/// its transfer request.
pub const FILE_CONNECTION_TIMEOUT: Duration = Duration::from_secs(60);

/// How often a failed or interrupted download is queued again before we
/// give up.
pub const MAX_RETRIES: u32 = 3;

/// How long a peer gets to send its share list. Big shares take a while.
pub const BROWSE_TIMEOUT: Duration = Duration::from_secs(120);

/// How long a peer gets to answer a user info request.
pub const USER_INFO_TIMEOUT: Duration = Duration::from_secs(30);

/// Reason we give peers that ask for files we don't share.
const NOT_SHARED: &str = "File not shared.";

/// How long a new connection gets to bring (or take) something before it may
/// be closed to make room.
const DELIVERY_TIME: Duration = Duration::from_secs(5);

/// How long a connection that was replaced by a newer one to the same peer
/// may still bring messages.
const REPLACED_TIMEOUT: Duration = Duration::from_secs(10);

/// Maximum outgoing messages buffered per peer connection.
const MAX_PEER_OUTGOING: usize = 64;

/// Maximum concurrent incoming `F` connections waiting to send their 4-byte token.
const MAX_PENDING_FILE_CONNS: usize = 64;

/// Maximum concurrent zlib-compressed peer frames being decoded on blocking threads.
const MAX_CONCURRENT_INFLATES: usize = 4;

/// Maximum files accepted from a single `FileSearchResponse`.
const MAX_SEARCH_FILES_PER_RESPONSE: usize = 300;

/// Consecutive malformed frames on a peer connection before closing it.
const MAX_MALFORMED_PEER_FRAMES: usize = 5;

/// Sanity cap for a download whose expected size wasn't specified up front (64 GiB).
const MAX_UNBOUNDED_DOWNLOAD_BYTES: u64 = 64 * 1024 * 1024 * 1024;

/// Limits that keep the client within its means.
#[derive(Debug, Clone, Copy)]
pub struct ClientConfig {
    /// Downloads requested from peers at once; the rest wait locally.
    pub max_active_downloads: usize,
    /// Open peer message connections. Beyond this, the least recently used
    /// connection nothing depends on is closed.
    pub max_peer_connections: usize,
    /// Files reported per search; later results are dropped.
    pub max_search_results: usize,
    /// First wait before trying an unreachable peer again; it doubles with
    /// every failure, up to fifteen times this.
    pub retry_delay: Duration,
    /// Connection attempts per download before it fails for good.
    pub max_connect_attempts: u32,
    /// Uploads running at once.
    pub upload_slots: usize,
    /// Files one user may have waiting in our upload queue.
    pub max_queued_uploads_per_user: usize,
}

impl Default for ClientConfig {
    fn default() -> Self {
        Self {
            max_active_downloads: 50,
            max_peer_connections: 500,
            max_search_results: 5000,
            retry_delay: Duration::from_secs(60),
            max_connect_attempts: 10,
            upload_slots: 2,
            max_queued_uploads_per_user: 1000,
        }
    }
}

pub type DownloadId = u64;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DownloadRequest {
    pub username: String,
    /// The remote path exactly as the peer listed it.
    pub path: String,
    /// Directory the file is saved in, under its remote basename.
    pub directory: PathBuf,
    /// Name to save it under instead.
    pub save_as: Option<String>,
    /// Only the original source may correct a stale listing.
    pub allow_size_change: bool,
    /// Listed or previously accepted byte count.
    pub size: Option<u64>,
}

impl DownloadRequest {
    #[must_use]
    pub fn new(
        username: impl Into<String>,
        path: impl Into<String>,
        directory: impl Into<PathBuf>,
    ) -> Self {
        Self {
            username: username.into(),
            path: path.into(),
            directory: directory.into(),
            save_as: None,
            allow_size_change: false,
            size: None,
        }
    }

    fn destination(&self) -> PathBuf {
        download::destination(
            &self.directory,
            self.save_as.as_deref().unwrap_or(&self.path),
        )
    }

    fn part(&self) -> PathBuf {
        download::part_path(&self.destination(), &self.username, &self.path)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DownloadState {
    /// Waiting for a free slot in our own queue.
    Waiting,
    /// The user is offline; the download resumes when they return.
    Offline,
    /// The user is online but couldn't be reached; we'll try again.
    Unreachable {
        reason: String,
    },
    /// Reaching the peer to ask for the file.
    Connecting,
    /// The peer has our request; `place` once it tells us.
    Queued {
        place: Option<u32>,
    },
    /// The peer is about to send; waiting for the file connection.
    Starting {
        size: u64,
    },
    Transferring {
        bytes: u64,
        size: u64,
    },
    Completed {
        path: PathBuf,
        size: u64,
    },
    Failed {
        reason: String,
    },
    Cancelled,
}

impl DownloadState {
    #[must_use]
    pub fn is_finished(&self) -> bool {
        matches!(
            self,
            Self::Completed { .. } | Self::Failed { .. } | Self::Cancelled
        )
    }

    /// Whether the download occupies one of our active slots.
    #[must_use]
    pub fn is_active(&self) -> bool {
        !self.is_finished()
            && !matches!(
                self,
                Self::Waiting | Self::Offline | Self::Unreachable { .. }
            )
    }
}

#[derive(Debug, Clone)]
pub struct DownloadUpdate {
    pub id: DownloadId,
    pub username: String,
    pub path: String,
    pub state: DownloadState,
}

#[derive(Debug)]
pub enum ClientEvent {
    /// A peer answered one of our searches.
    SearchResult {
        username: String,
        response: SearchResponse,
    },
    Download(DownloadUpdate),
    Upload(UploadUpdate),
    /// We joined the network that carries searches, or lost our place in it.
    /// Others only find our shares while we're part of it.
    SearchNetwork {
        joined: bool,
    },
    /// A server message nothing in the client handles.
    Server(ServerResponse),
    /// The server connection ended; no further events follow.
    Closed(ServerError),
}

/// Handle to a running client.
#[derive(Clone)]
pub struct Client {
    inner: Arc<Inner>,
}

/// How many transfers run at once; can be changed at any time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Slots {
    /// See [`ClientConfig::max_active_downloads`].
    pub downloads: usize,
    /// See [`ClientConfig::upload_slots`].
    pub uploads: usize,
}

/// Users who get special treatment.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct People {
    /// They see nothing of our shares and get nothing from us.
    pub blocked: HashSet<String>,
    /// Their uploads come first.
    pub preferred: HashSet<String>,
    /// The server tells us when they come and go, as
    /// [`ServerResponse::WatchUser`] and [`ServerResponse::UserStatus`].
    pub watched: HashSet<String>,
}

/// What others see about us.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Profile {
    pub description: String,
    pub picture: Option<Arc<Vec<u8>>>,
}

struct Inner {
    session: Session,
    limiters: Arc<Limiters>,
    commands: mpsc::UnboundedSender<Command>,
    next_download: AtomicU64,
}

enum Command {
    Search {
        token: u32,
        query: String,
        wishlist: bool,
    },
    RemoveSearch(u32),
    Download {
        id: DownloadId,
        request: DownloadRequest,
    },
    /// Get a download from another source instead.
    Replace {
        id: DownloadId,
        request: DownloadRequest,
    },
    Cancel {
        id: DownloadId,
    },
    Browse {
        username: String,
        reply: oneshot::Sender<Result<SharedFileList, String>>,
    },
    UserInfo {
        username: String,
        reply: oneshot::Sender<Result<UserInfo, String>>,
    },
    SetShares(Arc<ShareIndex>),
    CancelUpload {
        id: UploadId,
    },
    ClearUploads,
    SetSlots(Slots),
    SetPeople(People),
    SetProfile(Profile),
}

/// A request to a peer that didn't work out.
#[derive(Debug, thiserror::Error)]
pub enum RequestError {
    #[error(transparent)]
    SessionClosed(#[from] SessionClosed),
    /// The peer is offline, unreachable, or the connection broke.
    #[error("{0}")]
    Peer(String),
    #[error("{0} did not answer in time")]
    Timeout(String),
}

impl Client {
    /// Logs in and starts the client.
    pub async fn start(
        session_config: SessionConfig,
        config: ClientConfig,
    ) -> Result<(Self, LoginInfo, mpsc::Receiver<ClientEvent>), SessionError> {
        let (session, info, session_events) = Session::connect(session_config).await?;
        let (commands, command_rx) = mpsc::unbounded_channel();
        let (event_tx, events) = mpsc::channel(1024);
        let (internal_tx, internal_rx) = mpsc::unbounded_channel();
        // The server knows our average upload speed from earlier sessions.
        let _ = session.send(ServerRequest::GetUserStats {
            username: session.username().to_owned(),
        });
        let distributed = distributed::Distributed::new(internal_tx.clone());
        let limiters = Arc::new(Limiters::default());
        let empty_listing = empty_listing_frame();
        let actor = Actor {
            config,
            session: session.clone(),
            session_events,
            commands: command_rx,
            internal_tx,
            internal_rx,
            events: event_tx,
            peers: HashMap::new(),
            live_links: Arc::default(),
            next_link: 0,
            pending_file_conns: Arc::new(Semaphore::new(MAX_PENDING_FILE_CONNS)),
            inflate_permits: Arc::new(Semaphore::new(MAX_CONCURRENT_INFLATES)),
            searches: HashMap::new(),
            downloads: HashMap::new(),
            queue_changed: false,
            watched: HashSet::new(),
            offline: HashSet::new(),
            came_online: HashMap::new(),
            browses: HashMap::new(),
            infos: HashMap::new(),
            shares: Arc::new(ShareIndex::empty()),
            empty_listing: empty_listing.clone(),
            listing: Listing::Ready(empty_listing),
            uploads: uploads::Uploads::default(),
            distributed,
            limiters: Arc::clone(&limiters),
            people: People::default(),
            profile: Profile::default(),
        };
        session.spawn(actor.run());
        let client = Self {
            inner: Arc::new(Inner {
                session,
                limiters,
                commands,
                next_download: AtomicU64::new(1),
            }),
        };
        Ok((client, info, events))
    }

    #[must_use]
    pub fn session(&self) -> &Session {
        &self.inner.session
    }

    /// Starts a network-wide search; results arrive as
    /// [`ClientEvent::SearchResult`] with this token.
    pub fn search(&self, query: &str) -> Result<u32, SessionClosed> {
        self.start_search(query, false)
    }

    /// Like [`Client::search`], for searches repeated in the background. The
    /// server allows one per interval
    /// ([`ServerResponse::WishlistInterval`]).
    pub fn wishlist_search(&self, query: &str) -> Result<u32, SessionClosed> {
        self.start_search(query, true)
    }

    /// Stops forwarding search results for `token` and forgets its counter.
    pub fn remove_search(&self, token: u32) -> Result<(), SessionClosed> {
        self.command(Command::RemoveSearch(token))
    }

    fn start_search(&self, query: &str, wishlist: bool) -> Result<u32, SessionClosed> {
        let token = self.inner.session.next_token();
        self.command(Command::Search {
            token,
            query: query.to_owned(),
            wishlist,
        })?;
        Ok(token)
    }

    /// Queues a download; progress arrives as [`ClientEvent::Download`].
    pub fn download(&self, request: DownloadRequest) -> Result<DownloadId, SessionClosed> {
        let id = self.inner.next_download.fetch_add(1, Ordering::Relaxed);
        self.download_with_id(id, request)?;
        Ok(id)
    }

    /// Queues a download under an id chosen by the caller, e.g. one restored
    /// from storage. Later ids from [`Client::download`] won't collide with it.
    pub fn download_with_id(
        &self,
        id: DownloadId,
        request: DownloadRequest,
    ) -> Result<(), SessionClosed> {
        self.inner
            .next_download
            .fetch_max(id + 1, Ordering::Relaxed);
        self.command(Command::Download { id, request })
    }

    /// Gets a download from another source: whatever the old one is doing
    /// ends, and what it sent so far is thrown away. A download that just
    /// completed stays completed.
    pub fn replace_download(
        &self,
        id: DownloadId,
        request: DownloadRequest,
    ) -> Result<(), SessionClosed> {
        self.command(Command::Replace { id, request })
    }

    /// Stops a download. A partial file stays on disk so a later download of
    /// the same file resumes it.
    pub fn cancel_download(&self, id: DownloadId) -> Result<(), SessionClosed> {
        self.command(Command::Cancel { id })
    }

    /// Stops an upload; the peer is told it was cancelled.
    pub fn cancel_upload(&self, id: UploadId) -> Result<(), SessionClosed> {
        self.command(Command::CancelUpload { id })
    }

    /// Forgets completed, failed and cancelled uploads.
    pub fn clear_uploads(&self) -> Result<(), SessionClosed> {
        self.command(Command::ClearUploads)
    }

    /// Limits the total speed of transfers, running ones too.
    pub fn set_speed_limits(&self, limits: SpeedLimits) {
        self.inner.limiters.down.set(limits.down);
        self.inner.limiters.up.set(limits.up);
    }

    /// Changes how many transfers run at once. Running ones go on.
    pub fn set_slots(&self, slots: Slots) -> Result<(), SessionClosed> {
        self.command(Command::SetSlots(slots))
    }

    /// Replaces who gets special treatment.
    pub fn set_people(&self, people: People) -> Result<(), SessionClosed> {
        self.command(Command::SetPeople(people))
    }

    /// Replaces what others see about us.
    pub fn set_profile(&self, profile: Profile) -> Result<(), SessionClosed> {
        self.command(Command::SetProfile(profile))
    }

    /// Replaces what we share: browse requests are answered from it and the
    /// server learns the new counts.
    pub fn set_shares(&self, shares: Arc<ShareIndex>) -> Result<(), SessionClosed> {
        self.command(Command::SetShares(shares))
    }

    /// Asks a peer for its complete share listing.
    pub async fn browse(&self, username: &str) -> Result<SharedFileList, RequestError> {
        let (reply, rx) = oneshot::channel();
        self.command(Command::Browse {
            username: username.to_owned(),
            reply,
        })?;
        Self::wait(username, BROWSE_TIMEOUT, rx).await
    }

    /// Asks a peer for its description, picture and upload slots.
    pub async fn user_info(&self, username: &str) -> Result<UserInfo, RequestError> {
        let (reply, rx) = oneshot::channel();
        self.command(Command::UserInfo {
            username: username.to_owned(),
            reply,
        })?;
        Self::wait(username, USER_INFO_TIMEOUT, rx).await
    }

    async fn wait<T>(
        username: &str,
        timeout: Duration,
        rx: oneshot::Receiver<Result<T, String>>,
    ) -> Result<T, RequestError> {
        match tokio::time::timeout(timeout, rx).await {
            Err(_) => Err(RequestError::Timeout(username.to_owned())),
            Ok(Err(_)) => Err(SessionClosed.into()),
            Ok(Ok(result)) => result.map_err(RequestError::Peer),
        }
    }

    fn command(&self, command: Command) -> Result<(), SessionClosed> {
        self.inner.commands.send(command).map_err(|_| SessionClosed)
    }
}

/// Work finished by background tasks, reported back to the actor.
enum Internal {
    Connected {
        username: String,
        result: Result<TcpStream, ConnectFailure>,
    },
    Message {
        username: String,
        message: PeerMessage,
    },
    LinkClosed {
        username: String,
        link: u64,
    },
    FileConnection {
        username: String,
        token: u32,
        stream: TcpStream,
    },
    Progress {
        id: DownloadId,
        bytes: u64,
    },
    Finished {
        id: DownloadId,
        result: Result<PathBuf, String>,
    },
    /// Time to try an unreachable peer again.
    Retry {
        id: DownloadId,
    },
    UploadProgress {
        id: UploadId,
        bytes: u64,
    },
    /// An upload ended; on success, with its speed in bytes per second.
    UploadFinished {
        id: UploadId,
        result: Result<u32, String>,
    },
    UploadOfferTimeout {
        id: UploadId,
        token: u32,
    },
    /// The compressed share listing frame for `generation` is ready.
    ListingReady {
        generation: u64,
        frame: Bytes,
    },
    /// Something from a (possible) parent in the distributed network.
    Parent {
        username: String,
        id: u64,
        event: distributed::ParentEvent,
    },
    /// Someone's search matches our shares.
    SearchMatched {
        search: DistributedSearch,
        files: Vec<FileEntry>,
    },
    FileTimeout {
        id: DownloadId,
        token: u32,
    },
}

enum ConnectFailure {
    Offline,
    Failed(String),
}

/// A peer message waiting to be written on a `P` link.
enum OutgoingMessage {
    Message(PeerMessage),
    Frame { code: u32, frame: Bytes },
}

/// Our message connection to one peer.
enum Link {
    /// Being opened; messages wait here.
    Connecting {
        queue: Vec<OutgoingMessage>,
        since: Instant,
    },
    Up {
        id: u64,
        outgoing: mpsc::Sender<OutgoingMessage>,
        task: AbortHandle,
        last_used: Instant,
        attached: Instant,
        /// Whether the peer sent us anything here.
        heard: bool,
    },
}

struct Download {
    request: DownloadRequest,
    state: DownloadState,
    /// The uploader's token for the current transfer attempt.
    token: Option<u32>,
    task: Option<AbortHandle>,
    retries: u32,
    /// Failed connection attempts in a row.
    connect_failures: u32,
}

struct Actor {
    config: ClientConfig,
    session: Session,
    session_events: mpsc::Receiver<SessionEvent>,
    commands: mpsc::UnboundedReceiver<Command>,
    internal_tx: mpsc::UnboundedSender<Internal>,
    internal_rx: mpsc::UnboundedReceiver<Internal>,
    events: mpsc::Sender<ClientEvent>,
    peers: HashMap<String, Link>,
    /// Open message connections, counting those that were replaced.
    live_links: Arc<AtomicUsize>,
    next_link: u64,
    /// Limits concurrent incoming `F` connections waiting on a 4-byte token.
    pending_file_conns: Arc<Semaphore>,
    /// Limits concurrent blocking zlib decodes across all peers.
    inflate_permits: Arc<Semaphore>,
    /// Files reported so far, per search token.
    searches: HashMap<u32, usize>,
    downloads: HashMap<DownloadId, Download>,
    /// A download was added or finished, so a waiting one may start.
    queue_changed: bool,
    /// Users we asked the server to keep us posted about.
    watched: HashSet<String>,
    /// Watched users the server last reported as offline.
    offline: HashSet<String>,
    /// When each watched user was last reported online, to spot connection
    /// attempts that started before they came back.
    came_online: HashMap<String, Instant>,
    /// Callers waiting for a user's share list.
    browses: HashMap<String, Vec<oneshot::Sender<Result<SharedFileList, String>>>>,
    /// Callers waiting for a user's info.
    infos: HashMap<String, Vec<oneshot::Sender<Result<UserInfo, String>>>>,
    shares: Arc<ShareIndex>,
    empty_listing: Bytes,
    listing: Listing,
    uploads: uploads::Uploads,
    distributed: distributed::Distributed,
    limiters: Arc<Limiters>,
    people: People,
    profile: Profile,
}

/// Our share listing, compressed once per index for every browse.
enum Listing {
    /// Being built for `generation`; these users are waiting for it.
    Building {
        generation: u64,
        waiting: HashSet<String>,
    },
    Ready(Bytes),
}

impl Actor {
    async fn run(mut self) {
        loop {
            tokio::select! {
                event = self.session_events.recv() => match event {
                    Some(SessionEvent::Closed(error)) => {
                        self.emit(ClientEvent::Closed(error)).await;
                        return;
                    }
                    Some(event) => self.on_session(event).await,
                    None => return,
                },
                command = self.commands.recv() => match command {
                    Some(command) => self.on_command(command).await,
                    None => return,
                },
                Some(internal) = self.internal_rx.recv() => self.on_internal(internal).await,
            }
            if self.queue_changed {
                self.queue_changed = false;
                self.start_waiting().await;
            }
            if self.uploads.changed {
                self.uploads.changed = false;
                self.start_uploads().await;
            }
        }
    }

    async fn emit(&self, event: ClientEvent) {
        let _ = self.events.send(event).await;
    }

    async fn on_session(&mut self, event: SessionEvent) {
        match event {
            SessionEvent::Server(msg) => {
                match msg {
                    ServerResponse::PossibleParents(parents) => {
                        return self.on_possible_parents(parents);
                    }
                    ServerResponse::EmbeddedMessage { code, payload } => {
                        return self.on_embedded(code, &payload).await;
                    }
                    ServerResponse::FileSearch {
                        username,
                        token,
                        query,
                    } => {
                        return self.match_search(DistributedSearch {
                            username,
                            token,
                            query,
                        });
                    }
                    ServerResponse::ResetDistributed => return self.reset_distributed().await,
                    ServerResponse::ExcludedSearchPhrases(phrases) => {
                        return self.set_forbidden_phrases(phrases);
                    }
                    ServerResponse::UserStats {
                        ref username,
                        stats,
                    } if username == self.session.username() => {
                        self.uploads.speed = stats.upload_speed;
                    }
                    _ => {}
                }
                match &msg {
                    ServerResponse::WatchUser {
                        username,
                        user: None,
                    } => self.user_missing(username).await,
                    ServerResponse::WatchUser {
                        username,
                        user: Some(user),
                    } => self.user_status(username, user.status).await,
                    ServerResponse::UserStatus {
                        username, status, ..
                    } => self.user_status(username, *status).await,
                    _ => {}
                }
                self.emit(ClientEvent::Server(msg)).await;
            }
            SessionEvent::Peer(peer) => match peer.kind {
                ConnectionType::Peer => self.attach(peer.username, peer.stream).await,
                ConnectionType::File => {
                    let expecting = self.downloads.values().any(|d| {
                        d.request.username == peer.username
                            && matches!(d.state, DownloadState::Starting { .. })
                    });
                    if !expecting {
                        debug!(
                            peer = peer.username,
                            "dropping unexpected file connection with no pending download"
                        );
                        return;
                    }
                    let Ok(permit) = Arc::clone(&self.pending_file_conns).try_acquire_owned()
                    else {
                        debug!(
                            peer = peer.username,
                            "dropping file connection: too many pending handshakes"
                        );
                        return;
                    };
                    let internal = self.internal_tx.clone();
                    self.session.spawn(async move {
                        let _permit = permit;
                        let (username, mut stream) = (peer.username, peer.stream);
                        match download::read_transfer_token(&mut stream).await {
                            Ok(token) => {
                                let _ = internal.send(Internal::FileConnection {
                                    username,
                                    token,
                                    stream,
                                });
                            }
                            Err(error) => {
                                debug!(peer = username, %error, "file connection without token");
                            }
                        }
                    });
                }
                // Users who'd like us as their parent in the distributed
                // network; we told the server we don't accept any.
                _ => debug!(peer = peer.username, kind = ?peer.kind, "dropping connection"),
            },
            SessionEvent::Closed(_) => unreachable!("handled in run"),
        }
    }

    async fn on_command(&mut self, command: Command) {
        match command {
            Command::Search {
                token,
                query,
                wishlist,
            } => {
                self.searches.insert(token, 0);
                let _ = self.session.send(if wishlist {
                    ServerRequest::WishlistSearch { token, query }
                } else {
                    ServerRequest::FileSearch { token, query }
                });
            }
            Command::RemoveSearch(token) => {
                self.searches.remove(&token);
            }
            Command::Download { id, request } => {
                // A finished download may be started again under its id.
                if self
                    .downloads
                    .get(&id)
                    .is_some_and(|d| !d.state.is_finished())
                {
                    warn!(id, "ignoring download with an id already in use");
                    return;
                }
                self.add_download(id, request).await;
            }
            Command::Replace { id, request } => self.replace(id, request).await,
            Command::Browse { username, reply } => {
                if add_waiter(&mut self.browses, &username, reply) {
                    self.send_to(&username, PeerMessage::SharedFileListRequest);
                }
            }
            Command::SetShares(shares) => {
                let _ = self.session.send(ServerRequest::SharedFoldersFiles {
                    folders: shares.folder_count(),
                    files: shares.file_count(),
                });
                self.shares = Arc::clone(&shares);
                self.cancel_unshared_uploads().await;
                // Requests waiting for the old listing get the new one.
                let (generation, waiting) = match &mut self.listing {
                    Listing::Building {
                        generation,
                        waiting,
                    } => (*generation + 1, std::mem::take(waiting)),
                    Listing::Ready(_) => (0, HashSet::new()),
                };
                self.listing = Listing::Building {
                    generation,
                    waiting,
                };
                let internal = self.internal_tx.clone();
                tokio::task::spawn_blocking(move || {
                    let frame = listing_frame(&shares);
                    let _ = internal.send(Internal::ListingReady { generation, frame });
                });
            }
            Command::UserInfo { username, reply } => {
                if add_waiter(&mut self.infos, &username, reply) {
                    self.send_to(&username, PeerMessage::UserInfoRequest);
                }
            }
            Command::CancelUpload { id } => self.cancel_upload(id).await,
            Command::ClearUploads => self.clear_uploads(),
            Command::SetSlots(slots) => {
                self.config.max_active_downloads = slots.downloads;
                self.config.upload_slots = slots.uploads;
                self.queue_changed = true;
                self.uploads.changed = true;
            }
            Command::SetPeople(people) => self.set_people(people).await,
            Command::SetProfile(profile) => self.profile = profile,
            Command::Cancel { id } => {
                let Some(download) = self.downloads.get_mut(&id) else {
                    return;
                };
                if download.state.is_finished() {
                    return;
                }
                if let Some(task) = download.task.take() {
                    task.abort();
                }
                self.set_state(id, DownloadState::Cancelled).await;
            }
        }
    }

    async fn add_download(&mut self, id: DownloadId, request: DownloadRequest) {
        self.downloads.insert(
            id,
            Download {
                request,
                state: DownloadState::Waiting,
                token: None,
                task: None,
                retries: 0,
                connect_failures: 0,
            },
        );
        self.emit_download(id).await;
        self.watch(id);
        self.queue_changed = true;
    }

    async fn replace(&mut self, id: DownloadId, request: DownloadRequest) {
        if let Some(old) = self.downloads.get_mut(&id) {
            if matches!(old.state, DownloadState::Completed { .. }) {
                return self.emit_download(id).await;
            }
            if let Some(task) = old.task.take() {
                task.abort();
            }
            // Nobody will resume it.
            let part = old.request.part();
            if part != request.part() {
                let _ = tokio::fs::remove_file(part).await;
            }
            let username = old.request.username.clone();
            self.downloads.remove(&id);
            self.unwatch_unneeded(username);
        }
        self.add_download(id, request).await;
    }

    async fn set_people(&mut self, people: People) {
        for username in people.watched.difference(&self.people.watched) {
            // Asking again makes the server tell their status.
            let username = username.clone();
            let _ = self.session.send(ServerRequest::WatchUser { username });
        }
        let old = std::mem::replace(&mut self.people, people);
        for username in old.watched {
            if !self.people.watched.contains(&username) && !self.watched.contains(&username) {
                let _ = self.session.send(ServerRequest::UnwatchUser { username });
            }
        }
        self.cancel_blocked_uploads().await;
    }

    /// Starts waiting downloads, oldest first, while slots are free.
    async fn start_waiting(&mut self) {
        let active = self
            .downloads
            .values()
            .filter(|d| d.state.is_active())
            .count();
        let free = self.config.max_active_downloads.saturating_sub(active);
        let mut waiting: Vec<DownloadId> = self
            .downloads
            .iter()
            .filter(|(_, d)| d.state == DownloadState::Waiting)
            .map(|(id, _)| *id)
            .collect();
        waiting.sort_unstable();
        let mut started = 0;
        for id in waiting {
            let user_offline = self
                .downloads
                .get(&id)
                .is_some_and(|d| self.offline.contains(&d.request.username));
            if user_offline {
                self.set_state(id, DownloadState::Offline).await;
            } else if started < free {
                self.request_file(id).await;
                started += 1;
            }
        }
    }

    /// Asks the peer to queue the file for us.
    async fn request_file(&mut self, id: DownloadId) {
        let Some(download) = self.downloads.get(&id) else {
            return;
        };
        let (username, path) = (
            download.request.username.clone(),
            download.request.path.clone(),
        );
        self.send_to(&username, PeerMessage::QueueUpload { path: path.clone() });
        self.send_to(&username, PeerMessage::PlaceInQueueRequest { path });
        let state = if matches!(self.peers.get(&username), Some(Link::Up { .. })) {
            DownloadState::Queued { place: None }
        } else {
            DownloadState::Connecting
        };
        self.set_state(id, state).await;
    }

    #[allow(clippy::too_many_lines, reason = "one flat match arm per message")]
    async fn on_internal(&mut self, internal: Internal) {
        match internal {
            Internal::Connected { username, result } => match result {
                Ok(stream) => self.attach(username, stream).await,
                Err(failure) => self.on_connect_failed(username, failure).await,
            },
            Internal::Message { username, message } => {
                if let Some(Link::Up {
                    last_used, heard, ..
                }) = self.peers.get_mut(&username)
                {
                    *last_used = Instant::now();
                    *heard = true;
                }
                self.on_peer_message(username, message).await;
            }
            Internal::LinkClosed { username, link } => {
                if matches!(self.peers.get(&username), Some(Link::Up { id, .. }) if *id == link) {
                    self.peers.remove(&username);
                }
            }
            Internal::FileConnection {
                username,
                token,
                stream,
            } => self.on_file_connection(&username, token, stream),
            Internal::Progress { id, bytes } => {
                if let Some(DownloadState::Transferring { size, .. }) =
                    self.downloads.get(&id).map(|d| &d.state)
                {
                    let size = *size;
                    self.set_state(id, DownloadState::Transferring { bytes, size })
                        .await;
                }
            }
            Internal::Finished { id, result } => {
                let Some(download) = self.downloads.get_mut(&id) else {
                    return;
                };
                download.task = None;
                let DownloadState::Transferring { size, .. } = download.state else {
                    return; // cancelled meanwhile
                };
                match result {
                    Ok(path) => {
                        self.set_state(id, DownloadState::Completed { path, size })
                            .await;
                    }
                    // Trying again doesn't fix our disk.
                    Err(reason) if download::is_local_failure(&reason) => {
                        self.set_state(id, DownloadState::Failed { reason }).await;
                    }
                    Err(reason) => self.retry_or_fail(id, reason).await,
                }
            }
            Internal::Retry { id } => {
                let unreachable = self
                    .downloads
                    .get(&id)
                    .is_some_and(|d| matches!(d.state, DownloadState::Unreachable { .. }));
                if unreachable {
                    self.set_state(id, DownloadState::Waiting).await;
                    self.queue_changed = true;
                }
            }
            Internal::Parent {
                username,
                id,
                event,
            } => self.on_parent(username, id, event).await,
            Internal::SearchMatched { search, files } => self.answer_search(&search, files),
            Internal::UploadProgress { id, bytes } => self.on_upload_progress(id, bytes).await,
            Internal::UploadFinished { id, result } => self.on_upload_finished(id, result).await,
            Internal::UploadOfferTimeout { id, token } => {
                self.on_upload_offer_timeout(id, token).await;
            }
            Internal::ListingReady { generation, frame } => {
                let current = matches!(&self.listing, Listing::Building { generation: g, .. } if *g == generation);
                if !current {
                    return; // the shares changed again meanwhile
                }
                let Listing::Building { waiting, .. } =
                    std::mem::replace(&mut self.listing, Listing::Ready(frame.clone()))
                else {
                    unreachable!("checked above");
                };
                for username in waiting {
                    if self.people.blocked.contains(&username) {
                        continue;
                    }
                    self.send_outgoing(&username, encoded_listing(&frame));
                }
            }
            Internal::FileTimeout { id, token } => {
                if let Some(download) = self.downloads.get(&id)
                    && download.token == Some(token)
                    && matches!(download.state, DownloadState::Starting { .. })
                {
                    let reason = "the peer never opened the file connection".to_owned();
                    self.retry_or_fail(id, reason).await;
                }
            }
        }
    }

    /// A connection attempt to `username` failed: tell everyone waiting for
    /// the peer.
    async fn on_connect_failed(&mut self, username: String, failure: ConnectFailure) {
        let Some(Link::Connecting { since, .. }) = self.peers.get(&username) else {
            // The peer reached us on its own meanwhile.
            return;
        };
        let stale = self
            .came_online
            .get(&username)
            .is_some_and(|online| online > since);
        self.peers.remove(&username);
        let reason = match &failure {
            ConnectFailure::Offline => "user is offline".to_owned(),
            ConnectFailure::Failed(reason) => reason.clone(),
        };
        answer_all(&mut self.browses, &username, Err(reason.clone()));
        answer_all(&mut self.infos, &username, Err(reason));
        let state = match failure {
            // The user came back while we were trying: try again.
            ConnectFailure::Offline if stale => {
                self.queue_changed = true;
                DownloadState::Waiting
            }
            ConnectFailure::Offline => {
                // Only watched users are reported when they come back.
                if self.watched.contains(&username) {
                    self.offline.insert(username.clone());
                }
                DownloadState::Offline
            }
            ConnectFailure::Failed(reason) => {
                for id in self.downloads_of(&username, |s| *s == DownloadState::Connecting) {
                    self.unreachable(id, reason.clone()).await;
                }
                return;
            }
        };
        for id in self.downloads_of(&username, |s| *s == DownloadState::Connecting) {
            self.set_state(id, state.clone()).await;
        }
    }

    /// The peer couldn't be reached: try again later, or give up after too
    /// many attempts.
    async fn unreachable(&mut self, id: DownloadId, reason: String) {
        let Some(download) = self.downloads.get_mut(&id) else {
            return;
        };
        download.connect_failures += 1;
        let failures = download.connect_failures;
        if failures >= self.config.max_connect_attempts {
            return self.set_state(id, DownloadState::Failed { reason }).await;
        }
        let delay = retry_delay(self.config.retry_delay, failures);
        debug!(id, reason, ?delay, "peer unreachable; retrying later");
        let internal = self.internal_tx.clone();
        self.session.spawn(async move {
            tokio::time::sleep(delay).await;
            let _ = internal.send(Internal::Retry { id });
        });
        self.set_state(id, DownloadState::Unreachable { reason })
            .await;
    }

    /// Queues the file again, keeping what we have, or gives up.
    async fn retry_or_fail(&mut self, id: DownloadId, reason: String) {
        let Some(download) = self.downloads.get_mut(&id) else {
            return;
        };
        if download.retries >= MAX_RETRIES {
            return self.set_state(id, DownloadState::Failed { reason }).await;
        }
        download.retries += 1;
        download.token = None;
        debug!(id, reason, retry = download.retries, "re-queueing download");
        self.request_file(id).await;
    }

    #[allow(clippy::too_many_lines, reason = "one flat match arm per message")]
    async fn on_peer_message(&mut self, username: String, message: PeerMessage) {
        match message {
            PeerMessage::FileSearchResponse(mut response) => {
                if self.people.blocked.contains(&username) {
                    return;
                }
                let Some(reported) = self.searches.get_mut(&response.token) else {
                    return;
                };
                if *reported >= self.config.max_search_results {
                    return;
                }
                let remaining = self.config.max_search_results - *reported;
                response
                    .files
                    .truncate(remaining.min(MAX_SEARCH_FILES_PER_RESPONSE));
                response
                    .private_files
                    .truncate(MAX_SEARCH_FILES_PER_RESPONSE);
                *reported += response.files.len().max(1);
                self.emit(ClientEvent::SearchResult { username, response })
                    .await;
            }
            PeerMessage::TransferRequest {
                direction: TransferDirection::Upload,
                token,
                path,
                size,
            } => self.on_upload_offer(&username, token, &path, size).await,
            PeerMessage::TransferRequest {
                direction: TransferDirection::Download,
                token,
                path,
                ..
            } => self.on_download_request(&username, token, path).await,
            PeerMessage::TransferRequest { token, .. } => {
                let reply = PeerMessage::TransferResponse {
                    token,
                    allowed: false,
                    size: None,
                    reason: Some(NOT_SHARED.to_owned()),
                };
                self.send_to(&username, reply);
            }
            PeerMessage::TransferResponse {
                token,
                allowed,
                reason,
                ..
            } => {
                self.on_upload_reply(&username, token, allowed, reason)
                    .await;
            }
            PeerMessage::QueueUpload { path } => self.on_queue_upload(&username, path).await,
            PeerMessage::PlaceInQueueRequest { path } => {
                self.on_place_in_queue_request(&username, path);
            }
            PeerMessage::PlaceInQueueResponse { path, place } => {
                let queued = |s: &DownloadState| matches!(s, DownloadState::Queued { .. });
                if let Some(id) = self.find_download(&username, &path, queued) {
                    let place = Some(place);
                    self.set_state(id, DownloadState::Queued { place }).await;
                }
            }
            PeerMessage::UploadDenied { path, reason } => {
                let pending = |s: &DownloadState| {
                    s.is_active() && !matches!(s, DownloadState::Transferring { .. })
                };
                if let Some(id) = self.find_download(&username, &path, pending) {
                    let reason = uploads::truncate_reason(&reason);
                    self.set_state(id, DownloadState::Failed { reason }).await;
                }
            }
            PeerMessage::UploadFailed { path } => {
                // Only matters before data flows; a running transfer notices
                // the closed connection itself.
                let starting = |s: &DownloadState| matches!(s, DownloadState::Starting { .. });
                if let Some(id) = self.find_download(&username, &path, starting) {
                    self.retry_or_fail(id, "upload failed".to_owned()).await;
                }
            }
            PeerMessage::UserInfoRequest => {
                if self.people.blocked.contains(&username) {
                    return;
                }
                let info = self.user_info();
                self.send_to(&username, PeerMessage::UserInfoResponse(info));
            }
            PeerMessage::SharedFileListRequest if self.people.blocked.contains(&username) => {
                let message = encoded_listing(&self.empty_listing);
                self.send_outgoing(&username, message);
            }
            PeerMessage::SharedFileListRequest => {
                let max_waiting = self.config.max_peer_connections.max(64);
                match &mut self.listing {
                    Listing::Ready(frame) => {
                        let message = encoded_listing(frame);
                        self.send_outgoing(&username, message);
                    }
                    Listing::Building { waiting, .. } => {
                        if waiting.len() < max_waiting {
                            waiting.insert(username);
                        }
                    }
                }
            }
            PeerMessage::FolderContentsRequest { token, folder } => {
                let folders = if self.people.blocked.contains(&username) {
                    Vec::new()
                } else {
                    self.shares.folder_tree(&folder)
                };
                let reply = PeerMessage::FolderContentsResponse {
                    token,
                    folder,
                    folders,
                };
                self.send_to(&username, reply);
            }
            PeerMessage::SharedFileListResponse(list) => {
                answer_all(&mut self.browses, &username, Ok(list));
            }
            PeerMessage::UserInfoResponse(info) => {
                answer_all(&mut self.infos, &username, Ok(info));
            }
            other => debug!(
                peer = username,
                code = other.code(),
                "ignoring peer message"
            ),
        }
    }

    /// The peer is ready to send us `path`: accept if we still want it.
    async fn on_upload_offer(&mut self, username: &str, token: u32, path: &str, size: Option<u64>) {
        let mut accept = self.find_download(username, path, |s| {
            s.is_active() && !matches!(s, DownloadState::Transferring { .. })
        });
        if let Some(id) = accept {
            let request = &mut self
                .downloads
                .get_mut(&id)
                .expect("matched download")
                .request;
            let failure = match size {
                None => Some("Source omitted the file size. Try another source."),
                Some(n) if request.size == Some(n) => None,
                Some(_) if request.size.is_some() && !request.allow_size_change => {
                    Some("File size differs from the listing. Try another source.")
                }
                Some(n) if n > MAX_UNBOUNDED_DOWNLOAD_BYTES => {
                    Some("offered file size exceeds safety limit")
                }
                Some(n) => {
                    // Discard stale bytes before publishing the new size, even if
                    // the file connection never arrives and we retry later.
                    let reset = if request.size.is_some() {
                        tokio::fs::remove_file(request.part()).await
                    } else {
                        Ok(())
                    };
                    if reset.is_err_and(|e| e.kind() != std::io::ErrorKind::NotFound) {
                        Some("Could not remove the outdated partial download.")
                    } else {
                        request.size = Some(n);
                        None
                    }
                }
            };
            if let Some(reason) = failure {
                accept = None;
                self.set_state(
                    id,
                    DownloadState::Failed {
                        reason: reason.into(),
                    },
                )
                .await;
            }
        }
        let reply = PeerMessage::TransferResponse {
            token,
            allowed: accept.is_some(),
            size: None,
            reason: accept.is_none().then(|| "Cancelled".to_owned()),
        };
        self.send_to(username, reply);
        if let Some(id) = accept {
            let size = size.unwrap_or(0);
            if let Some(download) = self.downloads.get_mut(&id) {
                download.token = Some(token);
            }
            self.set_state(id, DownloadState::Starting { size }).await;
            let internal = self.internal_tx.clone();
            self.session.spawn(async move {
                tokio::time::sleep(FILE_CONNECTION_TIMEOUT).await;
                let _ = internal.send(Internal::FileTimeout { id, token });
            });
        }
    }

    fn on_file_connection(&mut self, username: &str, token: u32, stream: TcpStream) {
        let found = self.downloads.iter_mut().find(|(_, d)| {
            d.request.username == username
                && d.token == Some(token)
                && matches!(d.state, DownloadState::Starting { .. })
        });
        let Some((&id, download)) = found else {
            debug!(
                peer = username,
                token, "file connection for no pending download"
            );
            return;
        };
        let DownloadState::Starting { size } = download.state else {
            unreachable!("matched above");
        };
        download.state = DownloadState::Transferring { bytes: 0, size };
        let (part, final_path) = (download.request.part(), download.request.destination());
        let internal = self.internal_tx.clone();
        let limiters = Arc::clone(&self.limiters);
        let task = self.session.spawn(async move {
            let progress = |bytes| {
                let _ = internal.send(Internal::Progress { id, bytes });
            };
            let limiter = &limiters.down;
            let result = download::receive(stream, &part, &final_path, size, limiter, progress)
                .await
                .map_err(|e| e.to_string());
            let _ = internal.send(Internal::Finished { id, result });
        });
        download.task = Some(task.abort_handle());
    }

    fn find_download(
        &self,
        username: &str,
        path: &str,
        state: impl Fn(&DownloadState) -> bool,
    ) -> Option<DownloadId> {
        self.downloads
            .iter()
            .find(|(_, d)| {
                d.request.username == username && d.request.path == path && state(&d.state)
            })
            .map(|(id, _)| *id)
    }

    fn downloads_of(
        &self,
        username: &str,
        state: impl Fn(&DownloadState) -> bool,
    ) -> Vec<DownloadId> {
        self.downloads
            .iter()
            .filter(|(_, d)| d.request.username == username && state(&d.state))
            .map(|(id, _)| *id)
            .collect()
    }

    async fn set_state(&mut self, id: DownloadId, state: DownloadState) {
        let Some(download) = self.downloads.get_mut(&id) else {
            return;
        };
        if download.state == state {
            return;
        }
        let finished = state.is_finished();
        download.state = state;
        self.emit_download(id).await;
        if finished {
            self.queue_changed = true;
            if let Some(username) = self.downloads.get(&id).map(|d| d.request.username.clone()) {
                self.unwatch_unneeded(username);
            }
        }
    }

    /// Asks the server to tell us when the download's user comes and goes.
    fn watch(&mut self, id: DownloadId) {
        let Some(download) = self.downloads.get(&id) else {
            return;
        };
        if self.watched.insert(download.request.username.clone()) {
            let username = download.request.username.clone();
            let _ = self.session.send(ServerRequest::WatchUser { username });
        }
    }

    /// Stops watching a user once none of their downloads is left.
    fn unwatch_unneeded(&mut self, username: String) {
        let pending = self
            .downloads
            .values()
            .any(|d| d.request.username == username && !d.state.is_finished());
        if !pending && self.watched.remove(&username) {
            self.offline.remove(&username);
            self.came_online.remove(&username);
            if self.people.watched.contains(&username) {
                return;
            }
            let _ = self.session.send(ServerRequest::UnwatchUser { username });
        }
    }

    /// A watched user went offline or came back.
    async fn user_status(&mut self, username: &str, status: UserStatus) {
        if !self.watched.contains(username) {
            return;
        }
        if status == UserStatus::Offline {
            self.offline.insert(username.to_owned());
            // Requests waiting at the peer are gone with it; ask again later.
            let waiting = |s: &DownloadState| {
                matches!(
                    s,
                    DownloadState::Waiting
                        | DownloadState::Connecting
                        | DownloadState::Queued { .. }
                        | DownloadState::Unreachable { .. }
                )
            };
            for id in self.downloads_of(username, waiting) {
                self.set_state(id, DownloadState::Offline).await;
            }
        } else {
            self.came_online.insert(username.to_owned(), Instant::now());
            if !self.offline.remove(username) {
                return;
            }
            for id in self.downloads_of(username, |s| *s == DownloadState::Offline) {
                self.set_state(id, DownloadState::Waiting).await;
            }
            self.queue_changed = true;
        }
    }

    /// The server says a watched user doesn't exist.
    async fn user_missing(&mut self, username: &str) {
        if !self.watched.contains(username) {
            return;
        }
        for id in self.downloads_of(username, |s| !s.is_finished()) {
            if let Some(task) = self.downloads.get_mut(&id).and_then(|d| d.task.take()) {
                task.abort();
            }
            let reason = "user does not exist".to_owned();
            self.set_state(id, DownloadState::Failed { reason }).await;
        }
    }

    async fn emit_download(&self, id: DownloadId) {
        if let Some(d) = self.downloads.get(&id) {
            let update = DownloadUpdate {
                id,
                username: d.request.username.clone(),
                path: d.request.path.clone(),
                state: d.state.clone(),
            };
            self.emit(ClientEvent::Download(update)).await;
        }
    }

    /// Sends `message` to `username`, connecting first if needed.
    fn send_to(&mut self, username: &str, message: PeerMessage) {
        self.send_outgoing(username, OutgoingMessage::Message(message));
    }

    fn send_outgoing(&mut self, username: &str, message: OutgoingMessage) {
        let message = match self.peers.get_mut(username) {
            Some(Link::Up {
                outgoing,
                last_used,
                ..
            }) => match outgoing.try_send(message) {
                Ok(()) => {
                    *last_used = Instant::now();
                    return;
                }
                Err(mpsc::error::TrySendError::Full(_)) => {
                    debug!(peer = username, "peer outgoing queue full; closing slow peer");
                    if let Some(Link::Up { task, .. }) = self.peers.remove(username) {
                        task.abort();
                    }
                    return;
                }
                // The link died since we last heard of it.
                Err(mpsc::error::TrySendError::Closed(failed)) => failed,
            },
            Some(Link::Connecting { queue, .. }) => {
                if queue.len() < MAX_PEER_OUTGOING {
                    queue.push(message);
                } else {
                    debug!(peer = username, "dropping message: connecting queue full");
                }
                return;
            }
            None => message,
        };
        self.peers.insert(
            username.to_owned(),
            Link::Connecting {
                queue: vec![message],
                since: Instant::now(),
            },
        );
        let session = self.session.clone();
        let internal = self.internal_tx.clone();
        let username = username.to_owned();
        self.session.spawn(async move {
            let result = session
                .connect_peer(&username, ConnectionType::Peer)
                .await
                .map_err(|e| match e {
                    PeerConnectError::Offline(_) => ConnectFailure::Offline,
                    other => ConnectFailure::Failed(other.to_string()),
                });
            let _ = internal.send(Internal::Connected { username, result });
        });
    }

    /// Whether something is going on with `username` that needs its
    /// connection.
    fn needs_link(&self, username: &str) -> bool {
        awaited(&self.browses, username)
            || awaited(&self.infos, username)
            || self.uploads.awaits_reply(username)
            || self
                .downloads
                .values()
                .any(|d| d.request.username == username && d.state.is_active())
    }

    /// Frees a connection slot for `username` if we're at the limit, by
    /// closing the least recently used connections nobody depends on.
    /// Returns whether a slot is free.
    ///
    /// New connections keep theirs until they brought something: in a flood
    /// of search results, closing them right away would lose what they're
    /// about to deliver. Until then there may be twice as many connections.
    fn make_room(&mut self, username: &str) -> bool {
        let max = self.config.max_peer_connections;
        let mut open = 0;
        let mut fresh = false;
        let mut victims: Vec<(Instant, String)> = Vec::new();
        for (name, link) in &self.peers {
            let Link::Up {
                last_used,
                attached,
                heard,
                ..
            } = link
            else {
                continue;
            };
            open += 1;
            if name == username || self.needs_link(name) {
                continue;
            }
            if *heard || attached.elapsed() >= DELIVERY_TIME {
                victims.push((*last_used, name.clone()));
            } else {
                fresh = true;
            }
        }
        let mut closing = 0;
        if open >= max {
            victims.sort_unstable();
            for (_, victim) in victims.into_iter().take(open + 1 - max) {
                debug!(peer = victim, "closing least recently used peer connection");
                if let Some(Link::Up { task, .. }) = self.peers.remove(&victim) {
                    task.abort();
                }
                open -= 1;
                closing += 1;
            }
        }
        // Counts replaced connections too. They close by themselves, unless
        // someone opens them faster than that.
        let live = self.live_links.load(Ordering::Relaxed);
        live.saturating_sub(closing) < max * 2 && (open < max || fresh)
    }

    /// Makes `stream` the message connection to `username`.
    async fn attach(&mut self, username: String, stream: TcpStream) {
        let wanted = self.needs_link(&username)
            || matches!(self.peers.get(&username), Some(Link::Connecting { .. }));
        let replacing = matches!(self.peers.get(&username), Some(Link::Up { .. }));
        let has_room = self.make_room(&username);
        let hard_limit = self.config.max_peer_connections.saturating_mul(2);
        if (!has_room && !wanted)
            || (!has_room && !replacing && self.live_links.load(Ordering::Relaxed) >= hard_limit)
        {
            debug!(peer = username, "too many peer connections; refusing one");
            return;
        }
        let link = self.next_link;
        self.next_link += 1;
        let (outgoing, rx) = mpsc::channel(MAX_PEER_OUTGOING);
        let task = self.session.spawn(run_link(
            username.clone(),
            link,
            stream,
            rx,
            self.internal_tx.clone(),
            LiveLink::new(&self.live_links),
            Arc::clone(&self.inflate_permits),
        ));
        let previous = self.peers.insert(
            username.clone(),
            Link::Up {
                id: link,
                outgoing: outgoing.clone(),
                task: task.abort_handle(),
                last_used: Instant::now(),
                attached: Instant::now(),
                heard: false,
            },
        );
        match previous {
            Some(Link::Connecting { queue, .. }) => {
                for message in queue {
                    if outgoing.try_send(message).is_err() {
                        break;
                    }
                }
            }
            Some(Link::Up { task, .. })
                if self.live_links.load(Ordering::Relaxed) >= hard_limit =>
            {
                task.abort();
            }
            _ => {}
        }
        // Requests waiting for this peer are now with it.
        for id in self.downloads_of(&username, |s| *s == DownloadState::Connecting) {
            if let Some(download) = self.downloads.get_mut(&id) {
                download.connect_failures = 0;
            }
            self.set_state(id, DownloadState::Queued { place: None })
                .await;
        }
    }
}

/// The compressed full wire frame of a `SharedFileListResponse` for `shares`.
fn listing_frame(shares: &ShareIndex) -> Bytes {
    Bytes::from(PeerMessage::SharedFileListResponse(shares.listing()).to_frame())
}

fn empty_listing_frame() -> Bytes {
    listing_frame(&ShareIndex::empty())
}

/// A ready-made share listing: a zero-copy handle to an already encoded wire frame.
fn encoded_listing(frame: &Bytes) -> OutgoingMessage {
    OutgoingMessage::Frame {
        code: proto_peer::code::SHARED_FILE_LIST_RESPONSE,
        frame: frame.clone(),
    }
}

/// Adds a caller waiting for an answer from `username`. Returns whether the
/// request still has to be sent, i.e. nobody else is already waiting.
fn add_waiter<T>(
    waiting: &mut HashMap<String, Vec<oneshot::Sender<T>>>,
    username: &str,
    reply: oneshot::Sender<T>,
) -> bool {
    let waiters = waiting.entry(username.to_owned()).or_default();
    waiters.retain(|w| !w.is_closed());
    waiters.push(reply);
    waiters.len() == 1
}

/// Whether someone still waits for an answer from `username`.
fn awaited<T>(waiting: &HashMap<String, Vec<oneshot::Sender<T>>>, username: &str) -> bool {
    waiting
        .get(username)
        .is_some_and(|waiters| waiters.iter().any(|w| !w.is_closed()))
}

/// Hands `answer` to everyone waiting for `username`. Only several waiters
/// cost copies: share listings can be huge.
fn answer_all<T: Clone>(
    waiting: &mut HashMap<String, Vec<oneshot::Sender<T>>>,
    username: &str,
    answer: T,
) {
    let mut waiters = waiting.remove(username).unwrap_or_default();
    waiters.retain(|w| !w.is_closed());
    let Some(last) = waiters.pop() else {
        return;
    };
    for waiter in waiters {
        let _ = waiter.send(answer.clone());
    }
    let _ = last.send(answer);
}

/// The wait before the next attempt after `failures` failed ones: `base`,
/// doubling each time, capped at fifteen times `base`.
fn retry_delay(base: Duration, failures: u32) -> Duration {
    let factor = 1u32
        .checked_shl(failures.saturating_sub(1))
        .unwrap_or(u32::MAX)
        .min(15);
    base * factor
}

/// Counts a message connection as open while it exists.
struct LiveLink(Arc<AtomicUsize>);

impl LiveLink {
    fn new(count: &Arc<AtomicUsize>) -> Self {
        count.fetch_add(1, Ordering::Relaxed);
        Self(Arc::clone(count))
    }
}

impl Drop for LiveLink {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

/// Pumps one peer connection: writes what the actor sends, reads what the
/// peer sends, and closes after [`IDLE_TIMEOUT`] without incoming messages.
async fn run_link(
    username: String,
    link: u64,
    stream: TcpStream,
    mut outgoing: mpsc::Receiver<OutgoingMessage>,
    internal: mpsc::UnboundedSender<Internal>,
    _live: LiveLink,
    inflate_permits: Arc<Semaphore>,
) {
    let (mut sink, mut source) = Framed::new(stream, MessageCodec::peer()).split();
    // Once the actor replaces this link we stop writing and give it a single
    // absolute deadline to finish delivering any in-flight answers.
    let mut writable = true;
    let mut replaced_deadline: Option<tokio::time::Instant> = None;
    let mut malformed = 0usize;
    loop {
        let deadline =
            replaced_deadline.unwrap_or_else(|| tokio::time::Instant::now() + IDLE_TIMEOUT);
        tokio::select! {
            message = outgoing.recv(), if writable => if let Some(message) = message {
                let (code, frame) = match message {
                    OutgoingMessage::Message(msg) => (msg.code(), Bytes::from(msg.to_frame())),
                    OutgoingMessage::Frame { code, frame } => (code, frame),
                };
                debug!(peer = %username, code, "-> peer");
                if let Err(error) = sink.send(frame).await {
                    debug!(peer = %username, %error, "peer connection write failed");
                    break;
                }
            } else {
                writable = false;
                replaced_deadline = Some(tokio::time::Instant::now() + REPLACED_TIMEOUT);
            },
            next = tokio::time::timeout_at(deadline, source.next()) => match next {
                Err(_) => {
                    debug!(peer = %username, "closing idle peer connection");
                    break;
                }
                Ok(None) => break,
                Ok(Some(Err(error))) => {
                    debug!(peer = %username, %error, "peer connection read failed");
                    break;
                }
                Ok(Some(Ok(raw))) => {
                    let Some(decoded) = decode_peer_frame(raw, deadline, &inflate_permits).await else {
                        break;
                    };
                    match decoded {
                        Ok(message) => {
                            malformed = 0;
                            debug!(peer = %username, code = message.code(), "<- peer");
                            let username = username.clone();
                            if internal.send(Internal::Message { username, message }).is_err() {
                                break;
                            }
                        }
                        Err(error @ DecodeError::DecompressedTooLarge { .. }) => {
                            warn!(peer = %username, %error, "closing peer after oversized compressed message");
                            break;
                        }
                        Err(error) => {
                            malformed += 1;
                            warn!(peer = %username, %error, "skipping malformed peer message");
                            if malformed >= MAX_MALFORMED_PEER_FRAMES {
                                debug!(peer = %username, "closing peer after repeated malformed messages");
                                break;
                            }
                        }
                    }
                }
            },
        }
    }
    let _ = internal.send(Internal::LinkClosed { username, link });
}

/// Decodes a single raw peer frame, skipping unused compressed types and
/// offloading large zlib decodes to bounded blocking threads.
async fn decode_peer_frame(
    raw: crate::codec::RawMessage,
    deadline: tokio::time::Instant,
    inflate_permits: &Semaphore,
) -> Option<Result<PeerMessage, DecodeError>> {
    // We never request or handle FolderContentsResponse; skip its zlib
    // decompression while still marking the peer heard.
    if raw.code == proto_peer::code::FOLDER_CONTENTS_RESPONSE {
        return Some(Ok(PeerMessage::Unknown {
            code: raw.code,
            payload: Vec::new(),
        }));
    }
    if matches!(
        raw.code,
        proto_peer::code::SHARED_FILE_LIST_RESPONSE | proto_peer::code::FILE_SEARCH_RESPONSE
    ) {
        let Ok(Ok(permit)) = tokio::time::timeout_at(deadline, inflate_permits.acquire()).await
        else {
            return None;
        };
        let code = raw.code;
        let payload = raw.payload;
        let res = tokio::task::spawn_blocking(move || PeerMessage::decode(code, &payload)).await;
        drop(permit);
        return res.ok();
    }
    Some(PeerMessage::decode(raw.code, &raw.payload))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retry_delays_back_off_and_cap() {
        let minutes: Vec<u64> = (1..=7)
            .map(|n| retry_delay(Duration::from_secs(60), n).as_secs() / 60)
            .collect();
        assert_eq!(minutes, [1, 2, 4, 8, 15, 15, 15]);
        assert_eq!(
            retry_delay(Duration::from_secs(1), 40),
            Duration::from_secs(15)
        );
    }
}
