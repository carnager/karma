//! Being found: taking part in the distributed network that carries searches,
//! and answering those that match our shares.
//!
//! The server suggests *possible parents*, users who are already part of the
//! network. We connect to them, and the first that sends us a search (after
//! telling its place in the network) becomes our parent; searches from anyone
//! else are ignored. Without parents to suggest, the server may send us
//! searches itself. We are a leaf: we don't pass searches on to others.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::mpsc::{SyncSender, TrySendError, sync_channel};
use std::time::{Duration, Instant};

use karma_proto::distributed::{DistributedMessage, DistributedSearch, MAX_DISTRIBUTED_FRAME};
use karma_proto::peer::{FileEntry, PeerMessage, SearchResponse};
use karma_proto::server::{PossibleParent, ServerRequest};
use karma_proto::types::ConnectionType;
use karma_shares::ShareIndex;
use tokio::io::{AsyncReadExt, BufReader};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio::task::AbortHandle;
use tracing::{debug, info, warn};

use super::{Actor, ClientEvent, Internal, Link};
use crate::Session;

/// How long a parent may be silent. The network always carries searches, so
/// a quiet one is gone.
const PARENT_TIMEOUT: Duration = Duration::from_secs(120);

/// Possible parents we try at once. The server suggests ten at a time.
const MAX_CANDIDATES: usize = 20;

/// Searches waiting to be matched; more are dropped.
const MAX_WAITING_SEARCHES: usize = 1024;

/// Files in one answer.
const MAX_ANSWER_FILES: usize = 300;

/// Peers we're connecting to at once. Beyond that, matches go unanswered:
/// many searchers can't be reached, and each attempt takes a while to fail.
const MAX_CONNECTING: usize = 100;

/// Maximum byte length accepted for a distributed `BranchRoot` username.
const MAX_BRANCH_ROOT_BYTES: usize = 128;

/// Rate-limit window for parent `BranchLevel`/`BranchRoot` updates forwarded to
/// the Soulseek server.
const PLACE_UPDATE_WINDOW: Duration = Duration::from_secs(10);

/// Maximum forwarded place updates per window per parent.
const MAX_PLACE_UPDATES_PER_WINDOW: u32 = 4;

/// Consecutive malformed distributed frames before dropping a parent.
const MAX_MALFORMED_PARENT_FRAMES: usize = 5;

/// Rate-limit window for outgoing search answers triggered by distributed
/// searches.
const SEARCH_ANSWER_WINDOW: Duration = Duration::from_secs(10);

/// Maximum search answers dispatched per window.
const MAX_SEARCH_ANSWERS_PER_WINDOW: usize = 200;

/// Our place in the distributed network.
pub(super) struct Distributed {
    /// Connections to possible parents, or only our parent's.
    links: HashMap<String, ParentLink>,
    parent: Option<String>,
    next_link: u64,
    /// The server sends us searches itself.
    from_server: bool,
    /// Phrases (folded) the server doesn't want in answers.
    forbidden: Arc<[String]>,
    matcher: SyncSender<MatchJob>,
    answer_window_start: Instant,
    answers_in_window: usize,
}

struct ParentLink {
    id: u64,
    task: AbortHandle,
    level: Option<u32>,
    root: Option<String>,
    place_window_start: Instant,
    place_updates_in_window: u32,
}

/// What a possible parent's connection reports.
pub(super) enum ParentEvent {
    Message(DistributedMessage),
    Closed,
}

struct MatchJob {
    shares: Arc<ShareIndex>,
    forbidden: Arc<[String]>,
    search: DistributedSearch,
}

impl Distributed {
    pub(super) fn new(internal: mpsc::UnboundedSender<Internal>) -> Self {
        Self {
            links: HashMap::new(),
            parent: None,
            next_link: 0,
            from_server: false,
            forbidden: Arc::from([]),
            matcher: start_matcher(internal),
            answer_window_start: Instant::now(),
            answers_in_window: 0,
        }
    }

    fn disconnect(&mut self) {
        for link in self.links.values() {
            link.task.abort();
        }
        self.links.clear();
        self.parent = None;
    }
}

impl Drop for Distributed {
    fn drop(&mut self) {
        self.disconnect();
    }
}

/// Matches searches on a thread of its own, so they hold up nothing else.
/// It ends with the returned sender.
fn start_matcher(internal: mpsc::UnboundedSender<Internal>) -> SyncSender<MatchJob> {
    let (jobs, queue) = sync_channel::<MatchJob>(MAX_WAITING_SEARCHES);
    let run = move || {
        while let Ok(job) = queue.recv() {
            let MatchJob {
                shares,
                forbidden,
                search,
            } = job;
            let files = shares.search(&search.query, &forbidden, MAX_ANSWER_FILES);
            if !files.is_empty()
                && internal
                    .send(Internal::SearchMatched { search, files })
                    .is_err()
            {
                return;
            }
        }
    };
    let spawned = std::thread::Builder::new()
        .name("karma-search".into())
        .spawn(run);
    if let Err(error) = spawned {
        warn!(%error, "no thread to match searches; they won't be answered");
    }
    jobs
}

impl Actor {
    /// Connects to users the server suggests, unless we have a parent.
    pub(super) fn on_possible_parents(&mut self, parents: Vec<PossibleParent>) {
        if self.distributed.parent.is_some() {
            return;
        }
        for PossibleParent { username, .. } in parents {
            if self.distributed.links.len() >= MAX_CANDIDATES {
                return;
            }
            if username == self.session.username()
                || self.people.blocked.contains(&username)
                || self.distributed.links.contains_key(&username)
            {
                continue;
            }
            let id = self.distributed.next_link;
            self.distributed.next_link += 1;
            let task = self.session.spawn(run_parent(
                self.session.clone(),
                username.clone(),
                id,
                self.internal_tx.clone(),
            ));
            let link = ParentLink {
                id,
                task: task.abort_handle(),
                level: None,
                root: None,
                place_window_start: Instant::now(),
                place_updates_in_window: 0,
            };
            self.distributed.links.insert(username, link);
        }
    }

    pub(super) async fn on_parent(&mut self, username: String, id: u64, event: ParentEvent) {
        let Some(link) = self.distributed.links.get_mut(&username) else {
            return;
        };
        if link.id != id {
            return; // replaced meanwhile
        }
        let ParentEvent::Message(message) = event else {
            self.drop_parent(&username).await;
            return;
        };
        match message {
            DistributedMessage::BranchLevel(level) => {
                let Ok(level) = u32::try_from(level) else {
                    self.drop_parent(&username).await;
                    return;
                };
                let mut changed = link.level != Some(level);
                link.level = Some(level);
                // Some clients don't name the root if it's themselves.
                if level == 0 && link.root.as_deref() != Some(username.as_str()) {
                    link.root = Some(username.clone());
                    changed = true;
                }
                if changed {
                    self.place_changed(&username).await;
                }
            }
            DistributedMessage::BranchRoot(root) => {
                if root.is_empty() || root.len() > MAX_BRANCH_ROOT_BYTES {
                    self.drop_parent(&username).await;
                    return;
                }
                if link.root.as_deref() == Some(root.as_str()) {
                    return;
                }
                link.root = Some(root);
                self.place_changed(&username).await;
            }
            DistributedMessage::Search(search) => {
                if self.distributed.parent.is_none() {
                    self.adopt(&username).await;
                }
                if self.distributed.parent.as_ref() == Some(&username) {
                    self.match_search(search);
                }
            }
            DistributedMessage::Ping | DistributedMessage::Other { .. } => {}
        }
    }

    /// Makes a possible parent our parent, if it told its place already.
    async fn adopt(&mut self, username: &str) {
        let distributed = &mut self.distributed;
        let Some(ParentLink {
            level: Some(level),
            root: Some(root),
            ..
        }) = distributed.links.get(username)
        else {
            return;
        };
        info!(
            parent = username,
            level, root, "joined the distributed network"
        );
        let place = [
            ServerRequest::HaveNoParent { no_parent: false },
            ServerRequest::BranchRoot {
                username: root.clone(),
            },
            ServerRequest::BranchLevel {
                level: level.saturating_add(1),
            },
        ];
        distributed.parent = Some(username.to_owned());
        distributed.from_server = false;
        distributed.links.retain(|name, link| {
            let keep = name == username;
            if !keep {
                link.task.abort();
            }
            keep
        });
        for request in place {
            let _ = self.session.send(request);
        }
        self.emit(ClientEvent::SearchNetwork { joined: true }).await;
    }

    /// A possible parent told its place in the network, or our parent's
    /// changed, and ours with it.
    async fn place_changed(&mut self, username: &str) {
        let Some(link) = self.distributed.links.get_mut(username) else {
            return;
        };
        // Below ourselves there'd be nobody to get searches from.
        if link.root.as_deref() == Some(self.session.username()) {
            self.drop_parent(username).await;
            return;
        }
        if self.distributed.parent.as_deref() != Some(username) {
            return;
        }
        if link.place_window_start.elapsed() >= PLACE_UPDATE_WINDOW {
            link.place_window_start = Instant::now();
            link.place_updates_in_window = 0;
        }
        if link.place_updates_in_window >= MAX_PLACE_UPDATES_PER_WINDOW {
            debug!(
                parent = username,
                "parent is sending branch updates too fast; throttling"
            );
            return;
        }
        if let (Some(level), Some(root)) = (link.level, link.root.clone()) {
            link.place_updates_in_window += 1;
            let _ = self
                .session
                .send(ServerRequest::BranchRoot { username: root });
            let _ = self.session.send(ServerRequest::BranchLevel {
                level: level.saturating_add(1),
            });
        }
    }

    /// Lets go of a possible parent. If it was our parent, the server has to
    /// suggest new ones.
    async fn drop_parent(&mut self, username: &str) {
        if let Some(link) = self.distributed.links.remove(username) {
            link.task.abort();
        }
        if self.distributed.parent.as_deref() == Some(username) {
            debug!(
                parent = username,
                "lost our place in the distributed network"
            );
            self.distributed.parent = None;
            self.leave().await;
        }
    }

    /// The server wants everyone to find new parents.
    pub(super) async fn reset_distributed(&mut self) {
        debug!("the server reset the distributed network");
        self.distributed.disconnect();
        self.leave().await;
    }

    /// Tells the server we're without a parent.
    async fn leave(&mut self) {
        self.distributed.from_server = false;
        for request in no_parent(self.session.username()) {
            let _ = self.session.send(request);
        }
        self.emit(ClientEvent::SearchNetwork { joined: false })
            .await;
    }

    pub(super) fn set_forbidden_phrases(&mut self, phrases: Vec<String>) {
        self.distributed.forbidden = phrases
            .into_iter()
            // An empty phrase is in every path.
            .filter(|p| !p.trim().is_empty())
            .map(|p| karma_shares::fold(&p))
            .collect();
    }

    /// The server sends us a distributed message itself: we are at the root
    /// of a branch.
    pub(super) async fn on_embedded(&mut self, code: u8, payload: &[u8]) {
        if self.distributed.parent.is_some() {
            return;
        }
        match DistributedMessage::decode(code, payload) {
            Ok(DistributedMessage::Search(search)) => {
                if !self.distributed.from_server {
                    info!("joined the distributed network as a branch root");
                    self.distributed.from_server = true;
                    self.emit(ClientEvent::SearchNetwork { joined: true }).await;
                }
                self.match_search(search);
            }
            Ok(_) => {}
            Err(error) => debug!(%error, "malformed embedded message"),
        }
    }

    /// Looks for shared files matching someone's search.
    pub(super) fn match_search(&mut self, search: DistributedSearch) {
        if self.shares.file_count() == 0
            || search.username == self.session.username()
            || self.people.blocked.contains(&search.username)
        {
            return;
        }
        let job = MatchJob {
            shares: Arc::clone(&self.shares),
            forbidden: Arc::clone(&self.distributed.forbidden),
            search,
        };
        if let Err(TrySendError::Full(_)) = self.distributed.matcher.try_send(job) {
            debug!("too many searches; skipping one");
        }
    }

    /// Sends what we found to whoever searched.
    pub(super) fn answer_search(&mut self, search: &DistributedSearch, files: Vec<FileEntry>) {
        if self.people.blocked.contains(&search.username) {
            return;
        }
        if self.distributed.answer_window_start.elapsed() >= SEARCH_ANSWER_WINDOW {
            self.distributed.answer_window_start = Instant::now();
            self.distributed.answers_in_window = 0;
        }
        if self.distributed.answers_in_window >= MAX_SEARCH_ANSWERS_PER_WINDOW {
            debug!(peer = search.username, "search answer rate limit reached");
            return;
        }
        if !self.peers.contains_key(&search.username) {
            let connecting = self
                .peers
                .values()
                .filter(|l| matches!(l, Link::Connecting { .. }))
                .count();
            if connecting >= MAX_CONNECTING {
                debug!(peer = search.username, "too busy to answer a search");
                return;
            }
        }
        self.distributed.answers_in_window += 1;
        debug!(
            peer = search.username,
            query = search.query,
            files = files.len(),
            "answering a search"
        );
        let (slot_free, queue_length) = self.availability();
        let response = SearchResponse {
            username: self.session.username().to_owned(),
            token: search.token,
            files,
            slot_free,
            upload_speed: self.uploads.speed,
            queue_length,
            private_files: Vec::new(),
        };
        self.send_to(&search.username, PeerMessage::FileSearchResponse(response));
    }
}

/// What we tell the server while we have no parent.
pub(crate) fn no_parent(own_username: &str) -> [ServerRequest; 4] {
    [
        ServerRequest::HaveNoParent { no_parent: true },
        ServerRequest::BranchRoot {
            username: own_username.to_owned(),
        },
        ServerRequest::BranchLevel { level: 0 },
        ServerRequest::AcceptChildren { accept: false },
    ]
}

/// Connects to a possible parent and reports what it sends.
async fn run_parent(
    session: Session,
    username: String,
    id: u64,
    internal: mpsc::UnboundedSender<Internal>,
) {
    let report = |event| {
        internal
            .send(Internal::Parent {
                username: username.clone(),
                id,
                event,
            })
            .is_ok()
    };
    match session
        .connect_peer(&username, ConnectionType::Distributed)
        .await
    {
        Ok(stream) => {
            let mut stream = BufReader::new(stream);
            let mut malformed = 0usize;
            loop {
                match read_message(&mut stream).await {
                    Ok(Some(message)) => {
                        malformed = 0;
                        if !report(ParentEvent::Message(message)) {
                            return;
                        }
                    }
                    Ok(None) => {
                        malformed += 1;
                        if malformed >= MAX_MALFORMED_PARENT_FRAMES {
                            debug!(peer = username, "dropping parent after repeated malformed frames");
                            break;
                        }
                    }
                    Err(error) => {
                        debug!(peer = username, %error, "distributed connection ended");
                        break;
                    }
                }
            }
        }
        Err(error) => debug!(peer = username, %error, "could not reach a possible parent"),
    }
    report(ParentEvent::Closed);
}

/// Reads one message; `None` if it was malformed.
async fn read_message(
    stream: &mut BufReader<TcpStream>,
) -> std::io::Result<Option<DistributedMessage>> {
    use std::io::{Error, ErrorKind};
    let read = async {
        let len = stream.read_u32_le().await? as usize;
        if len > MAX_DISTRIBUTED_FRAME {
            return Err(Error::new(
                ErrorKind::InvalidData,
                format!("distributed message of {len} bytes"),
            ));
        }
        let mut body = vec![0; len];
        stream.read_exact(&mut body).await?;
        Ok(body)
    };
    let body = tokio::time::timeout(PARENT_TIMEOUT, read)
        .await
        .map_err(|_| Error::new(ErrorKind::TimedOut, "silent for too long"))??;
    match DistributedMessage::from_body(&body) {
        Ok(message) => Ok(Some(message)),
        Err(error) => {
            debug!(%error, "skipping a distributed message");
            Ok(None)
        }
    }
}
