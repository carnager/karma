//! The daemon's state and its connection to the Soulseek network.

mod messages;
mod options;
mod people;
mod ports;
mod rooms;
mod sources;
mod timers;
mod watch;
mod wishes;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use karma_api as api;
use karma_core::client::download::local_folder;
use karma_core::server::ServerError;
use karma_core::session::SessionError;
use karma_core::{
    Client, ClientConfig, ClientEvent, DownloadRequest, DownloadState, DownloadUpdate,
    RequestError, SessionConfig,
};
use karma_portmap::Mapper;
use karma_proto::server::ServerResponse;
use karma_shares::{MetadataCache, NoCache, ShareIndex};
use karma_store::{ShareCache, Store, StoreError};
use thiserror::Error;
use tokio::sync::{Notify, broadcast, mpsc, watch as channel};
use tracing::{info, warn};

use crate::wireguard::{self, NetworkManager};
use crate::{convert, settings};
pub use options::{Options, image_type};
pub use sources::Patience;
pub use watch::ShareWatch;

use options::Runtime;
use people::Known;
use ports::Ports;
use rooms::Rooms;
use sources::Sources;
use timers::Timers;
use wishes::Wishes;

/// First pause before reconnecting; doubles up to [`MAX_RETRY_DELAY`].
const FIRST_RETRY_DELAY: Duration = Duration::from_secs(5);
const MAX_RETRY_DELAY: Duration = Duration::from_secs(300);

/// The same if we can't even listen, like while a VPN isn't up.
const MAX_LISTEN_RETRY_DELAY: Duration = Duration::from_secs(10);

/// Events buffered per WebSocket before it counts as lagging.
const EVENT_BUFFER: usize = 4096;

/// Maximum finished uploads retained in memory.
const MAX_FINISHED_UPLOADS: usize = 200;

/// Maximum remote user picture size served over the API (2 MiB).
const MAX_REMOTE_PICTURE: usize = 2 * 1024 * 1024;

#[derive(Debug, Clone)]
pub struct DaemonConfig {
    pub session: SessionConfig,
    pub client: ClientConfig,
    /// Whether to have the router forward our port, and how to reach it.
    pub port_mapping: bool,
    pub mapper: Mapper,
    /// Whether `NetworkManager` may make a VPN for us.
    pub network_manager: bool,
    /// Whether to get files from someone else if their source keeps us
    /// waiting, and how long that may take.
    pub switch_sources: bool,
    pub patience: Patience,
    /// Where the options stand at the start; they can change.
    pub options: Options,
    /// Where the profile picture is kept; `None` keeps it in memory.
    pub picture_path: Option<PathBuf>,
    /// When to notice changes in the shared folders.
    pub share_watch: ShareWatch,
    /// Downloads go to a subfolder of this, named after the remote folder.
    pub download_dir: PathBuf,
    /// Folders to share once sharing exists.
    pub share_dirs: Vec<PathBuf>,
    /// Where settings changes are saved; `None` keeps them in memory.
    pub config_path: Option<PathBuf>,
    /// Database for the audio metadata of shared files; `None` reads every
    /// file on every scan.
    pub cache_path: Option<PathBuf>,
}

/// Uploads of this daemon run. The client numbers them anew per session, so
/// they get lasting ids here.
#[derive(Default)]
struct Uploads {
    list: BTreeMap<u64, api::Upload>,
    /// This session's client id → our id.
    ids: std::collections::HashMap<karma_core::UploadId, u64>,
    /// Client ids of uploads removed from the list; their last updates
    /// (like the cancellation) must not bring them back.
    forgotten: std::collections::HashSet<karma_core::UploadId>,
    next_id: u64,
}

struct Shares {
    index: Arc<ShareIndex>,
    status: api::ShareStatus,
}

/// The directories, changeable at runtime.
struct Paths {
    download: PathBuf,
    shares: Vec<PathBuf>,
}

#[derive(Debug, Error)]
pub enum DaemonError {
    #[error("not connected to the Soulseek server")]
    NotConnected,
    #[error("no such {0}")]
    NotFound(&'static str),
    #[error("{0}")]
    BadRequest(String),
    #[error(transparent)]
    Store(#[from] StoreError),
    /// The peer is offline, unreachable, or broke the connection.
    #[error("{0}")]
    Peer(String),
    #[error("{0} did not answer in time")]
    Timeout(String),
    /// The request doesn't fit the current state.
    #[error("{0}")]
    Conflict(String),
}

struct SearchEntry {
    query: String,
    started_at: u64,
    results: Vec<api::SearchResult>,
    files: usize,
}

impl SearchEntry {
    fn summary(&self, id: u32) -> api::Search {
        api::Search {
            id,
            query: self.query.clone(),
            started_at: self.started_at,
            responses: self.results.len(),
            files: self.files,
        }
    }
}

pub struct Daemon {
    config: DaemonConfig,
    paths: Mutex<Paths>,
    shares: Mutex<Shares>,
    rescan: Notify,
    uploads: Mutex<Uploads>,
    store: Mutex<Store>,
    client: Mutex<Option<Client>>,
    connection: Mutex<(api::Connection, Option<u16>)>,
    /// Whether we're part of the network that carries searches.
    findable: AtomicBool,
    ports: Ports,
    wishes: Wishes,
    sources: Sources,
    timers: Timers,
    runtime: Runtime,
    known: Known,
    rooms: Rooms,
    /// Other folders are shared now.
    folders_changed: Notify,
    /// Ends the connection, to make a new one.
    restart: Notify,
    searches: Mutex<BTreeMap<u32, SearchEntry>>,
    events: broadcast::Sender<api::Event>,
    started: Instant,
    /// Desired state. Repeating true also wakes a pending retry.
    online: channel::Sender<bool>,
}

/// Why a session ended.
enum Ended {
    Relogged,
    /// On purpose, to connect again.
    Restarted,
    Failed(String),
}

/// Locks a mutex, ignoring poisoning: a panicking handler must not take the
/// whole daemon down with it.
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn peer_error(error: RequestError) -> DaemonError {
    match error {
        RequestError::SessionClosed(_) => DaemonError::NotConnected,
        RequestError::Peer(reason) => DaemonError::Peer(reason),
        RequestError::Timeout(username) => DaemonError::Timeout(username),
    }
}

/// Options the way the config file has them.
fn edited(options: &Options) -> karma_config::edit::Options {
    karma_config::edit::Options {
        max_active_downloads: options.max_active_downloads,
        upload_slots: options.upload_slots,
        download_limit: options.download_limit,
        upload_limit: options.upload_limit,
        listen_port: options.listen_port,
        description: options.description.clone(),
    }
}

fn no_manager() -> DaemonError {
    DaemonError::BadRequest("NetworkManager isn't there, or doesn't let us".into())
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

impl Daemon {
    #[must_use]
    pub fn new(config: DaemonConfig, store: Store) -> Arc<Self> {
        let (events, _) = broadcast::channel(EVENT_BUFFER);
        let paths = Paths {
            download: config.download_dir.clone(),
            shares: config.share_dirs.clone(),
        };
        Arc::new(Self {
            ports: Ports::new(config.port_mapping),
            sources: Sources::new(config.switch_sources),
            timers: Timers::default(),
            runtime: Runtime::new(config.options.clone(), config.picture_path.clone()),
            known: Known::default(),
            rooms: Rooms::default(),
            folders_changed: Notify::new(),
            restart: Notify::new(),
            config,
            paths: Mutex::new(paths),
            shares: Mutex::new(Shares {
                index: Arc::new(ShareIndex::empty()),
                status: api::ShareStatus::default(),
            }),
            rescan: Notify::new(),
            uploads: Mutex::new(Uploads::default()),
            store: Mutex::new(store),
            client: Mutex::new(None),
            connection: Mutex::new((api::Connection::Connecting, None)),
            findable: AtomicBool::new(false),
            wishes: Wishes::default(),
            searches: Mutex::new(BTreeMap::new()),
            events,
            started: Instant::now(),
            online: channel::Sender::new(true),
        })
    }

    /// Starts connecting (and keeps reconnecting) and scanning the shared
    /// folders in the background.
    pub fn spawn(self: &Arc<Self>) -> tokio::task::JoinHandle<()> {
        self.load_people();
        self.load_rooms();
        self.rescan.notify_one();
        tokio::spawn(Arc::clone(self).scan_shares());
        tokio::spawn(Arc::clone(self).forward_port());
        tokio::spawn(Arc::clone(self).search_wishes());
        tokio::spawn(Arc::clone(self).watch_sources());
        tokio::spawn(Arc::clone(self).watch_shares());
        tokio::spawn(Arc::clone(self).run())
    }

    pub fn subscribe(&self) -> broadcast::Receiver<api::Event> {
        self.events.subscribe()
    }

    #[must_use]
    pub fn status(&self) -> api::Status {
        let (connection, listen_port) = lock(&self.connection).clone();
        api::Status {
            version: env!("CARGO_PKG_VERSION").to_owned(),
            username: self.config.session.username.clone(),
            server: self.config.session.server.clone(),
            connection,
            listen_port,
            findable: self.findable.load(Ordering::Relaxed),
            interface: self.runtime.options().interface,
            vpn: self.mapper().vpn,
            port_mapping: self.ports.state(),
            uptime_secs: self.started.elapsed().as_secs(),
        }
    }

    /// Go online, skip a retry delay or take back the account.
    pub fn connect_now(&self) {
        self.online.send_replace(true);
    }

    /// Stop the session and suppress retries until explicitly connected.
    pub fn disconnect(&self) {
        self.online.send_replace(false);
    }

    /// Connects anew with changed options, but doesn't go online if that's
    /// not wanted.
    fn reconnect(&self) {
        let (connection, _) = lock(&self.connection).clone();
        match connection {
            // Also stops an attempt that's still running: it must not end up
            // going around a VPN chosen since.
            api::Connection::Connecting | api::Connection::Connected => self.restart.notify_one(),
            api::Connection::Disconnected {
                retry_in_secs: Some(_),
                ..
            } => self.connect_now(),
            _ => {}
        }
    }

    fn client(&self) -> Result<Client, DaemonError> {
        lock(&self.client).clone().ok_or(DaemonError::NotConnected)
    }

    fn publish(&self, event: api::Event) {
        // No subscribers is fine.
        let _ = self.events.send(event);
    }

    fn set_connection(&self, connection: api::Connection, listen_port: Option<u16>) {
        *lock(&self.connection) = (connection, listen_port);
        // Every connection has to join the search network anew.
        self.findable.store(false, Ordering::Relaxed);
        self.publish(api::Event::Status(self.status()));
    }

    // --- searches ---

    pub fn start_search(&self, query: &str) -> Result<api::Search, DaemonError> {
        let query = query.trim();
        if query.is_empty() {
            return Err(DaemonError::BadRequest("the search query is empty".into()));
        }
        let client = self.client()?;
        // Held until it's listed, so no answer can come in before that.
        let mut searches = lock(&self.searches);
        let id = client
            .search(query)
            .map_err(|_| DaemonError::NotConnected)?;
        let entry = SearchEntry {
            query: query.to_owned(),
            started_at: unix_now(),
            results: Vec::new(),
            files: 0,
        };
        let summary = entry.summary(id);
        searches.insert(id, entry);
        Ok(summary)
    }

    #[must_use]
    pub fn searches(&self) -> Vec<api::Search> {
        lock(&self.searches)
            .iter()
            .map(|(id, entry)| entry.summary(*id))
            .collect()
    }

    pub fn search_results(&self, id: u32) -> Result<api::SearchResults, DaemonError> {
        let searches = lock(&self.searches);
        let entry = searches.get(&id).ok_or(DaemonError::NotFound("search"))?;
        Ok(api::SearchResults {
            search: entry.summary(id),
            results: entry.results.clone(),
        })
    }

    pub fn remove_search(&self, id: u32) -> Result<(), DaemonError> {
        let removed = lock(&self.searches).remove(&id);
        if removed.is_none() {
            return Err(DaemonError::NotFound("search"));
        }
        if let Some(client) = lock(&self.client).clone() {
            let _ = client.remove_search(id);
        }
        Ok(())
    }

    // --- downloads ---

    pub fn downloads(&self) -> Result<Vec<api::Download>, DaemonError> {
        let stored = lock(&self.store).downloads()?;
        Ok(stored.iter().map(convert::download).collect())
    }

    /// Queues files. They are remembered even while disconnected and start
    /// once connected.
    pub fn add_downloads(&self, new: api::NewDownloads) -> Result<Vec<api::Download>, DaemonError> {
        if new.username.trim().is_empty() {
            return Err(DaemonError::BadRequest("username is empty".into()));
        }
        if new.files.is_empty() || new.files.iter().any(|f| f.trim().is_empty()) {
            return Err(DaemonError::BadRequest("no files, or an empty path".into()));
        }
        if !new.sizes.is_empty() && new.sizes.len() != new.files.len() {
            return Err(DaemonError::BadRequest(
                "there must be as many sizes as files, or none".into(),
            ));
        }
        let client = lock(&self.client).clone();
        let mut added = Vec::with_capacity(new.files.len());
        let mut sizes = new.sizes.into_iter();
        for path in new.files {
            let size = sizes
                .next()
                .or_else(|| self.size_from_searches(&new.username, &path));
            let directory = lock(&self.paths)
                .download
                .join(local_folder(&path, new.root.as_deref()));
            let mut request = DownloadRequest::new(new.username.clone(), path, directory);
            request.size = size;
            request.allow_size_change = true;
            let get = |id| -> Result<_, DaemonError> {
                lock(&self.store)
                    .download(id)?
                    .ok_or(DaemonError::NotFound("download"))
            };
            let id = {
                let store = lock(&self.store);
                let id = store.add_download(&request)?;
                if let Some(size) = size {
                    store.expect_size(id, size)?;
                }
                id
            };
            let mut stored = get(id)?;
            if self.look_for_sources(&stored)? {
                stored = get(id)?;
            }
            let download = convert::download(&stored);
            self.publish(api::Event::Download(download.clone()));
            if let Some(client) = &client {
                // If the session just ended, the next one restores it.
                let _ = client.download_with_id(id, request);
            }
            added.push(download);
        }
        Ok(added)
    }

    /// Cancels a download if it's running and forgets it. A partial file
    /// stays on disk.
    pub fn remove_download(&self, id: u64) -> Result<(), DaemonError> {
        if !lock(&self.store).remove(id)? {
            return Err(DaemonError::NotFound("download"));
        }
        if let Some(client) = lock(&self.client).clone() {
            let _ = client.cancel_download(id);
        }
        self.publish(api::Event::DownloadRemoved { id });
        Ok(())
    }

    /// Forgets downloads in a finished state: `finished` (all of them),
    /// `completed`, `failed` or `cancelled`.
    pub fn clear_downloads(&self, state: &str) -> Result<Vec<u64>, DaemonError> {
        let states: &[&str] = match state {
            "finished" => &["completed", "failed", "cancelled"],
            "completed" => &["completed"],
            "failed" => &["failed"],
            "cancelled" => &["cancelled"],
            _ => {
                return Err(DaemonError::BadRequest(
                    "state must be finished, completed, failed or cancelled".into(),
                ));
            }
        };
        let ids = lock(&self.store).remove_in_states(states)?;
        for &id in &ids {
            self.publish(api::Event::DownloadRemoved { id });
        }
        Ok(ids)
    }

    /// Starts a failed or cancelled download again; a partial file resumes.
    pub fn retry_download(&self, id: u64) -> Result<api::Download, DaemonError> {
        let store = lock(&self.store);
        let stored = store
            .download(id)?
            .ok_or(DaemonError::NotFound("download"))?;
        if !matches!(
            stored.state,
            DownloadState::Failed { .. } | DownloadState::Cancelled
        ) {
            return Err(DaemonError::Conflict(
                "only failed or cancelled downloads can be retried".into(),
            ));
        }
        store.record(&DownloadUpdate {
            id,
            username: stored.request.username.clone(),
            path: stored.request.path.clone(),
            state: DownloadState::Waiting,
        })?;
        let stored = store
            .download(id)?
            .ok_or(DaemonError::NotFound("download"))?;
        drop(store);
        if let Some(client) = lock(&self.client).clone() {
            let _ = client.download_with_id(id, stored.request.clone());
        }
        let download = convert::download(&stored);
        self.publish(api::Event::Download(download.clone()));
        Ok(download)
    }

    // --- settings ---

    #[must_use]
    pub fn settings(&self) -> api::Settings {
        let options = self.runtime.options();
        let paths = lock(&self.paths);
        api::Settings {
            download_directory: paths.download.display().to_string(),
            share_directories: paths
                .shares
                .iter()
                .map(|d| d.display().to_string())
                .collect(),
            sharing_active: !paths.shares.is_empty(),
            port_mapping: self.ports.is_enabled(),
            switch_sources: self.sources.is_enabled(),
            max_active_downloads: u32::try_from(options.max_active_downloads).unwrap_or(u32::MAX),
            upload_slots: u32::try_from(options.upload_slots).unwrap_or(u32::MAX),
            download_limit: options.download_limit,
            upload_limit: options.upload_limit,
            listen_port: options.listen_port,
            interface: options.interface,
            nat_pmp_gateway: options.nat_pmp_gateway.map(|ip| ip.to_string()),
            description: options.description,
            has_picture: self.runtime.has_picture(),
        }
    }

    /// Checks, saves and applies new settings. New downloads use a new
    /// download directory at once; queued ones keep theirs.
    pub fn update_settings(
        &self,
        update: &api::SettingsUpdate,
    ) -> Result<api::Settings, DaemonError> {
        let download = update
            .download_directory
            .as_deref()
            .map(settings::download_dir)
            .transpose()?;
        let protected = self.protected_paths();
        let shares = update
            .share_directories
            .as_deref()
            .map(|dirs| settings::share_dirs(dirs, &protected))
            .transpose()?;

        let options = self.runtime.options().updated(update)?;

        // Save first: if the file can't be written, nothing changes.
        if let Some(config) = &self.config.config_path {
            let saved = |e: karma_config::ConfigError| {
                DaemonError::BadRequest(format!("could not save the settings: {e}"))
            };
            if let Some(dir) = &download {
                karma_config::edit::set_download_directory(config, dir).map_err(saved)?;
            }
            if let Some(dirs) = &shares {
                karma_config::edit::set_share_directories(config, dirs).map_err(saved)?;
            }
            if let Some(enabled) = update.port_mapping {
                karma_config::edit::set_port_mapping(config, enabled).map_err(saved)?;
            }
            if let Some(enabled) = update.switch_sources {
                karma_config::edit::set_switch_sources(config, enabled).map_err(saved)?;
            }
            let before = self.runtime.options();
            if options != before {
                karma_config::edit::set_options(config, &edited(&before), &edited(&options))
                    .map_err(saved)?;
                if (&before.interface, before.nat_pmp_gateway)
                    != (&options.interface, options.nat_pmp_gateway)
                {
                    karma_config::edit::set_vpn(
                        config,
                        options.interface.as_deref(),
                        options.nat_pmp_gateway,
                    )
                    .map_err(saved)?;
                }
            }
        }
        {
            let mut paths = lock(&self.paths);
            if let Some(dir) = download {
                paths.download = dir;
            }
            if let Some(dirs) = shares {
                if dirs != paths.shares {
                    self.rescan.notify_one();
                    self.folders_changed.notify_one();
                }
                paths.shares = dirs;
            }
        }
        if let Some(enabled) = update.port_mapping {
            self.set_port_mapping(enabled);
        }
        if let Some(enabled) = update.switch_sources {
            self.sources.set_enabled(enabled);
        }
        self.set_options(&options);
        let settings = self.settings();
        self.publish(api::Event::Settings(settings.clone()));
        Ok(settings)
    }

    async fn network_manager(&self) -> Option<NetworkManager> {
        if self.config.network_manager {
            NetworkManager::connect().await
        } else {
            None
        }
    }

    /// Makes a VPN from a `WireGuard` config, as far as we can, and has Karma
    /// use it, and only it.
    pub async fn set_up_vpn(&self, new: &api::NewVpn) -> Result<api::VpnSetup, DaemonError> {
        let Some(config) = &self.config.config_path else {
            return Err(DaemonError::BadRequest(
                "there's no config file to put it next to".into(),
            ));
        };
        let name = new.name.as_deref().map(str::trim).filter(|n| !n.is_empty());
        let configured = self.runtime.options().interface;
        let vpn = wireguard::install(
            &new.config,
            name,
            configured.as_deref(),
            config,
            self.network_manager().await,
        )
        .await
        .map_err(DaemonError::BadRequest)?;
        let update = api::SettingsUpdate {
            interface: Some(vpn.interface.clone()),
            // A gateway set for another VPN may be this one's too.
            nat_pmp_gateway: vpn.gateway.map(|ip| ip.to_string()),
            ..api::SettingsUpdate::default()
        };
        if let Err(error) = self.update_settings(&update) {
            vpn.undo().await;
            return Err(error);
        }
        if configured.as_deref() == Some(&vpn.interface) {
            // The interface isn't the one we had, just called the same.
            self.reconnect();
        }
        Ok(api::VpnSetup {
            interface: vpn.interface,
            notes: vpn.notes,
            commands: vpn.commands,
        })
    }

    pub async fn network_interfaces(&self) -> api::NetworkInterfaces {
        api::NetworkInterfaces {
            interfaces: wireguard::interfaces(),
            vpns: match self.network_manager().await {
                Some(manager) => manager.vpns().await,
                None => Vec::new(),
            },
        }
    }

    /// Starts a VPN we made.
    pub async fn start_vpn(&self, name: &str) -> Result<(), DaemonError> {
        let manager = self.network_manager().await.ok_or_else(no_manager)?;
        manager.start(name).await.map_err(DaemonError::BadRequest)?;
        if self.runtime.options().interface.as_deref() == Some(name) {
            self.reconnect();
        }
        Ok(())
    }

    /// Removes a VPN we made, unless it's in use: we'd stay offline, or worse,
    /// go around it.
    pub async fn remove_vpn(&self, name: &str) -> Result<(), DaemonError> {
        if self.runtime.options().interface.as_deref() == Some(name) {
            return Err(DaemonError::Conflict(format!(
                "Karma uses {name}; choose another network interface first"
            )));
        }
        let manager = self.network_manager().await.ok_or_else(no_manager)?;
        manager.remove(name).await.map_err(DaemonError::BadRequest)
    }

    pub fn list_directories(&self, path: Option<&str>) -> Result<api::DirListing, DaemonError> {
        settings::list(path)
    }

    /// Files and directories belonging to Karma itself that must never be
    /// exposed via `share_directories`.
    fn protected_paths(&self) -> Vec<PathBuf> {
        let mut paths = Vec::new();
        if let Some(p) = &self.config.config_path {
            paths.push(p.clone());
        }
        if let Some(p) = &self.config.cache_path {
            paths.push(p.clone());
        }
        if let Some(p) = &self.config.picture_path {
            paths.push(p.clone());
        }
        if let Ok(p) = karma_config::Config::default_path() {
            paths.push(p);
        }
        if let Ok(p) = Store::default_path() {
            paths.push(p);
        }
        paths
    }

    // --- shares ---

    #[must_use]
    pub fn share_status(&self) -> api::ShareStatus {
        lock(&self.shares).status.clone()
    }

    /// Scans the shared folders again (after files changed on disk).
    pub fn rescan_shares(&self) {
        self.rescan.notify_one();
    }

    /// Scans whenever asked to, one scan at a time. A request during a scan
    /// runs another one after it.
    async fn scan_shares(self: Arc<Self>) {
        loop {
            self.rescan.notified().await;
            let dirs = lock(&self.paths).shares.clone();
            self.update_shares(|s| {
                s.scanning = true;
                s.scanned_files = 0;
            });
            let started = Instant::now();
            let daemon = Arc::clone(&self);
            let cache_path = self.config.cache_path.clone();
            let scanned = tokio::task::spawn_blocking(move || {
                let mut cache: Box<dyn MetadataCache> =
                    match cache_path.map(|p| ShareCache::open(&p)) {
                        Some(Ok(cache)) => Box::new(cache),
                        Some(Err(error)) => {
                            warn!(%error, "no metadata cache; reading every file");
                            Box::new(NoCache)
                        }
                        None => Box::new(NoCache),
                    };
                ShareIndex::scan(&dirs, cache.as_mut(), |n| {
                    daemon.update_shares(|s| s.scanned_files = n as u64);
                })
            })
            .await;
            let index = match scanned {
                Ok(index) => Arc::new(index),
                Err(error) => {
                    warn!(%error, "share scan failed");
                    self.update_shares(|s| s.scanning = false);
                    continue;
                }
            };
            info!(
                folders = index.folder_count(),
                files = index.file_count(),
                secs = started.elapsed().as_secs_f32(),
                "shares scanned"
            );
            let before = std::mem::replace(&mut lock(&self.shares).index, Arc::clone(&index));
            self.update_shares(|s| {
                s.scanning = false;
                s.scanned_files = u64::from(index.file_count());
                s.folders = index.folder_count();
                s.files = index.file_count();
                s.size = index.size();
                s.scanned_at = Some(unix_now());
            });
            if before.folders() != index.folders()
                && let Some(client) = lock(&self.client).clone()
            {
                let _ = client.set_shares(index);
            }
        }
    }

    fn update_shares(&self, change: impl FnOnce(&mut api::ShareStatus)) {
        let status = {
            let mut shares = lock(&self.shares);
            change(&mut shares.status);
            shares.status.clone()
        };
        self.publish(api::Event::Shares(status));
    }

    // --- uploads ---

    #[must_use]
    pub fn uploads(&self) -> Vec<api::Upload> {
        lock(&self.uploads).list.values().cloned().collect()
    }

    /// Cancels an upload if it's still going, and forgets it.
    pub fn remove_upload(&self, id: u64) -> Result<(), DaemonError> {
        let client_id = {
            let mut uploads = lock(&self.uploads);
            if uploads.list.remove(&id).is_none() {
                return Err(DaemonError::NotFound("upload"));
            }
            let client_id = uploads
                .ids
                .iter()
                .find(|(_, ours)| **ours == id)
                .map(|(c, _)| *c);
            if let Some(c) = client_id {
                uploads.ids.remove(&c);
                uploads.forgotten.insert(c);
            }
            client_id
        };
        if let (Some(client_id), Some(client)) = (client_id, lock(&self.client).clone()) {
            let _ = client.cancel_upload(client_id);
        }
        self.publish(api::Event::UploadRemoved { id });
        Ok(())
    }

    /// Forgets completed, failed and cancelled uploads.
    pub fn clear_uploads(&self) -> Vec<u64> {
        let removed: Vec<u64> = {
            let mut uploads = lock(&self.uploads);
            let finished: Vec<u64> = uploads
                .list
                .iter()
                .filter(|(_, u)| u.state.is_finished())
                .map(|(id, _)| *id)
                .collect();
            for id in &finished {
                uploads.list.remove(id);
            }
            uploads.ids.retain(|_, ours| !finished.contains(ours));
            finished
        };
        if let Some(client) = lock(&self.client).clone() {
            let _ = client.clear_uploads();
        }
        for &id in &removed {
            self.publish(api::Event::UploadRemoved { id });
        }
        removed
    }

    fn on_upload(&self, update: karma_core::UploadUpdate) {
        let (upload, evicted) = {
            let mut uploads = lock(&self.uploads);
            if uploads.forgotten.contains(&update.id) {
                return;
            }
            let id = if let Some(&id) = uploads.ids.get(&update.id) {
                id
            } else {
                uploads.next_id += 1;
                let id = uploads.next_id;
                uploads.ids.insert(update.id, id);
                id
            };
            let upload = api::Upload {
                id,
                username: update.username,
                path: update.path,
                state: convert::upload_state(&update.state),
            };
            let finished = upload.state.is_finished();
            uploads.list.insert(id, upload.clone());
            let mut evicted = Vec::new();
            if finished {
                let finished_ids: Vec<u64> = uploads
                    .list
                    .iter()
                    .filter(|(_, u)| u.state.is_finished())
                    .map(|(k, _)| *k)
                    .collect();
                let excess = finished_ids.len().saturating_sub(MAX_FINISHED_UPLOADS);
                for old_id in finished_ids.into_iter().take(excess) {
                    uploads.list.remove(&old_id);
                    evicted.push(old_id);
                }
                if !evicted.is_empty() {
                    uploads.ids.retain(|_, ours| !evicted.contains(ours));
                }
            }
            (upload, evicted)
        };
        self.publish(api::Event::Upload(upload));
        for id in evicted {
            self.publish(api::Event::UploadRemoved { id });
        }
    }

    /// A session ended: its unfinished uploads ended with it.
    fn end_uploads(&self) {
        let ended: Vec<api::Upload> = {
            let mut uploads = lock(&self.uploads);
            uploads.ids.clear();
            uploads.forgotten.clear();
            uploads
                .list
                .values_mut()
                .filter(|u| !u.state.is_finished())
                .map(|u| {
                    u.state = api::UploadState::Failed {
                        reason: "disconnected".into(),
                    };
                    u.clone()
                })
                .collect()
        };
        for upload in ended {
            self.publish(api::Event::Upload(upload));
        }
    }

    // --- users ---

    pub async fn user_info(&self, username: &str) -> Result<api::UserInfo, DaemonError> {
        let info = self
            .client()?
            .user_info(username)
            .await
            .map_err(peer_error)?;
        Ok(api::UserInfo {
            username: username.to_owned(),
            description: info.description,
            has_picture: info.picture.is_some(),
            upload_slots: info.upload_slots,
            queue_length: info.queue_length,
            slot_free: info.slot_free,
        })
    }

    /// The user's picture, if they have one.
    pub async fn user_picture(&self, username: &str) -> Result<Option<Vec<u8>>, DaemonError> {
        let info = self
            .client()?
            .user_info(username)
            .await
            .map_err(peer_error)?;
        Ok(info
            .picture
            .filter(|p| !p.is_empty() && p.len() <= MAX_REMOTE_PICTURE))
    }

    pub async fn shares(&self, username: &str) -> Result<api::Shares, DaemonError> {
        let list = self.client()?.browse(username).await.map_err(peer_error)?;
        Ok(convert::shares(username, list))
    }

    // --- the connection ---

    /// How to connect, as the options are now.
    fn session_config(&self) -> karma_core::SessionConfig {
        let options = self.runtime.options();
        karma_core::SessionConfig {
            listen_port: options.listen_port,
            interface: options.interface,
            ..self.config.session.clone()
        }
    }

    async fn run(self: Arc<Self>) {
        let mut delay = FIRST_RETRY_DELAY;
        let mut online = self.online.subscribe();
        loop {
            if !*online.borrow_and_update() {
                self.sources.reset();
                match lock(&self.store).pause_downloads() {
                    Ok(paused) => {
                        for download in paused {
                            self.publish(api::Event::Download(convert::download(&download)));
                        }
                    }
                    Err(error) => warn!(%error, "could not pause downloads"),
                }
                self.set_connection(api::Connection::Offline, None);
                self.close_port().await;
                let _ = online.wait_for(|wanted| *wanted).await;
                delay = FIRST_RETRY_DELAY;
            }
            self.set_connection(api::Connection::Connecting, None);
            let started = tokio::select! {
                _ = online.wait_for(|wanted| !*wanted) => continue,
                () = self.restart.notified() => continue,
                result = Client::start(self.session_config(), self.config.client) => result,
            };
            let retry = match started {
                Ok((client, info, events)) => {
                    delay = FIRST_RETRY_DELAY;
                    info!(
                        username = %self.config.session.username,
                        port = client.session().listen_port(),
                        "connected; public IP {}",
                        info.own_ip
                    );
                    let port = client.session().listen_port();
                    *lock(&self.client) = Some(client.clone());
                    let shares = Arc::clone(&lock(&self.shares).index);
                    let _ = client.set_shares(shares);
                    self.set_connection(api::Connection::Connected, Some(port));
                    self.listening(port, info.own_ip);
                    self.wishes_connected();
                    self.sources.reset();
                    self.apply_options(&client);
                    self.apply_people(&client);
                    self.enter_rooms(&client);
                    self.restore_downloads(&client);
                    let ended = tokio::select! {
                        _ = online.wait_for(|wanted| !*wanted) => Ended::Restarted,
                        ended = self.pump(events) => ended,
                    };
                    client.session().disconnect();
                    *lock(&self.client) = None;
                    drop(client);
                    self.end_uploads();
                    self.forget_presence();
                    self.rooms_closed();
                    match ended {
                        Ended::Relogged => {
                            warn!("logged out: the account was used elsewhere");
                            self.set_connection(api::Connection::LoggedInElsewhere, None);
                            false
                        }
                        Ended::Restarted => continue,
                        Ended::Failed(reason) => {
                            warn!(%reason, "disconnected");
                            self.disconnected(reason, Some(delay));
                            true
                        }
                    }
                }
                // Wrong credentials won't fix themselves.
                Err(SessionError::Server(error @ ServerError::LoginRejected { .. })) => {
                    warn!(%error, "login rejected");
                    self.disconnected(error.to_string(), None);
                    false
                }
                Err(error) => {
                    warn!(%error, "could not connect");
                    if matches!(error, SessionError::Listen(_)) {
                        // Costs nobody anything: soon after the VPN is up,
                        // we are.
                        delay = delay.min(MAX_LISTEN_RETRY_DELAY);
                    }
                    self.disconnected(error.to_string(), Some(delay));
                    true
                }
            };
            if retry {
                self.timers
                    .set_reconnect(Some(unix_now().saturating_add(delay.as_secs())));
                tokio::select! {
                    () = tokio::time::sleep(delay) => {}
                    _ = online.changed() => {}
                }
                self.timers.set_reconnect(None);
                delay = (delay * 2).min(MAX_RETRY_DELAY);
            } else {
                self.timers.set_reconnect(None);
                let _ = online.changed().await;
                delay = FIRST_RETRY_DELAY;
            }
        }
    }

    fn disconnected(&self, reason: String, retry: Option<Duration>) {
        let connection = api::Connection::Disconnected {
            reason,
            retry_in_secs: retry.map(|d| d.as_secs()),
        };
        self.set_connection(connection, None);
    }

    /// Hands unfinished downloads from the store to a new client.
    fn restore_downloads(&self, client: &Client) {
        let unfinished = match lock(&self.store).unfinished() {
            Ok(unfinished) => unfinished,
            Err(error) => {
                warn!(%error, "could not read the download queue");
                return;
            }
        };
        if !unfinished.is_empty() {
            info!(count = unfinished.len(), "resuming downloads");
        }
        for d in unfinished {
            let _ = client.download_with_id(d.id, d.request);
        }
    }

    /// Handles client events until the session ends.
    async fn pump(&self, mut events: mpsc::Receiver<ClientEvent>) -> Ended {
        let mut relogged = false;
        loop {
            let event = tokio::select! {
                event = events.recv() => event,
                () = self.restart.notified() => return Ended::Restarted,
            };
            let Some(event) = event else {
                break;
            };
            match event {
                ClientEvent::Download(update) => {
                    let stored = {
                        let store = lock(&self.store);
                        if let Err(error) = store.record(&update) {
                            warn!(%error, "could not save a download");
                        }
                        store.download(update.id)
                    };
                    // Removed downloads report their cancellation; stay quiet.
                    if let Ok(Some(stored)) = stored {
                        self.publish(api::Event::Download(convert::download(&stored)));
                        // News about the source it comes from now.
                        if stored.request.username == update.username
                            && stored.request.path == update.path
                        {
                            self.watch_source(&update);
                        }
                    }
                }
                ClientEvent::SearchResult { username, response } => {
                    let search_id = response.token;
                    if self.is_blocked(&username) {
                        continue;
                    }
                    let result = convert::search_result(username, response);
                    if self.on_wish_result(search_id, &result) {
                        continue;
                    }
                    let mut searches = lock(&self.searches);
                    let Some(entry) = searches.get_mut(&search_id) else {
                        continue;
                    };
                    entry.files += result.files.len();
                    entry.results.push(result.clone());
                    drop(searches);
                    self.publish(api::Event::SearchResult { search_id, result });
                }
                ClientEvent::Upload(update) => self.on_upload(update),
                ClientEvent::SearchNetwork { joined } => {
                    self.findable.store(joined, Ordering::Relaxed);
                    self.publish(api::Event::Status(self.status()));
                }
                ClientEvent::Server(ServerResponse::Relogged) => relogged = true,
                ClientEvent::Server(ServerResponse::MessageUser {
                    id,
                    timestamp,
                    username,
                    message,
                    ..
                }) => self.on_message(id, timestamp, &username, &message),
                ClientEvent::Server(ServerResponse::WishlistInterval(seconds)) => {
                    self.set_wish_interval(seconds);
                }
                ClientEvent::Server(
                    message @ (ServerResponse::WatchUser { .. }
                    | ServerResponse::UserStatus { .. }
                    | ServerResponse::UserStats { .. }),
                ) => self.on_presence(&message),
                ClientEvent::Server(
                    message @ (ServerResponse::JoinRoom(_)
                    | ServerResponse::LeaveRoom { .. }
                    | ServerResponse::UserJoinedRoom { .. }
                    | ServerResponse::UserLeftRoom { .. }
                    | ServerResponse::SayChatroom { .. }
                    | ServerResponse::RoomList(_)),
                ) => self.on_room(message),
                ClientEvent::Server(_) => {}
                ClientEvent::Closed(error) => {
                    return if relogged {
                        Ended::Relogged
                    } else {
                        Ended::Failed(error.to_string())
                    };
                }
            }
        }
        Ended::Failed("the client stopped".into())
    }
}
