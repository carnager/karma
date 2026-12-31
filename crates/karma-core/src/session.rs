//! A logged-in session: the server connection, the peer listener, and the
//! bookkeeping needed to reach peers directly or through the server.
//!
//! A background task owns the server connection. [`Session`] is a cheap,
//! cloneable handle to it; the task stops once every handle is dropped.

use std::collections::HashMap;
use std::io;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use karma_proto::peer_init::PeerInit;
use karma_proto::server::{ServerRequest, ServerResponse};
use karma_proto::types::{ConnectionType, Secret, UserStatus};
use thiserror::Error;
use tokio::net::TcpStream;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc, oneshot};
use tokio_util::sync::CancellationToken;
use tracing::debug;

use crate::client::distributed::no_parent;
use crate::listener::{self, Handshake};
use crate::{LoginInfo, ServerConnection, ServerError, net, peer};

/// How long [`Session::connect_peer`] tries before giving up. Matches the
/// indirect connection timeout other clients use.
pub const PEER_CONNECT_TIMEOUT: Duration = Duration::from_secs(20);

/// How long the server gets to answer an address lookup.
pub const PEER_ADDRESS_TIMEOUT: Duration = Duration::from_secs(10);

/// How long a peer that asked us to connect to it may wait for its turn. It
/// gives up on us about then.
const ANSWER_TURN_TIMEOUT: Duration = Duration::from_secs(15);

/// Default for [`SessionConfig::max_pending_peers`].
pub const DEFAULT_MAX_PENDING_PEERS: usize = 1000;

/// Maximum queued indirect connection requests waiting for a turn.
const MAX_QUEUED_ANSWER_MULTIPLIER: usize = 4;
const MIN_QUEUED_ANSWERS: usize = 64;

#[derive(Debug, Clone)]
pub struct SessionConfig {
    /// Server address as `host:port`.
    pub server: String,
    pub username: String,
    pub password: Secret,
    /// Port to accept peer connections on; falls back to a free one if taken.
    pub listen_port: u16,
    /// Network interface for all connections, like a VPN's; `None` leaves it
    /// to the system.
    pub interface: Option<String>,
    pub login_timeout: Duration,
    /// Connections we open at once because peers asked for it. A search
    /// brings thousands of such requests, and many lead nowhere.
    pub max_pending_peers: usize,
    /// Whether outbound peer dials may target non-public IPv4 ranges (loopback,
    /// RFC1918, link-local, CGNAT, etc.). False in production; true for local
    /// integration tests.
    pub allow_private_peers: bool,
}

/// Things the session tells its owner about.
#[derive(Debug)]
pub enum SessionEvent {
    /// A server message the session doesn't handle itself.
    Server(ServerResponse),
    /// A peer connection for us to serve.
    Peer(IncomingPeer),
    /// The server connection ended; no further events follow.
    Closed(ServerError),
}

/// A peer connection that the peer started: either they connected to our
/// listener, or they asked the server to have us connect to them and we did.
#[derive(Debug)]
pub struct IncomingPeer {
    pub username: String,
    pub kind: ConnectionType,
    /// Zero for direct connections, the server's token for indirect ones.
    pub token: u32,
    pub addr: SocketAddr,
    /// Ready for messages: the init handshake is done.
    pub stream: TcpStream,
    /// Counts this connection as unfinished until someone takes it over.
    _slot: OwnedSemaphorePermit,
}

#[derive(Debug, Error)]
pub enum SessionError {
    #[error("could not open the peer listener: {0}")]
    Listen(#[source] io::Error),
    #[error(transparent)]
    Server(#[from] ServerError),
}

#[derive(Debug, Clone, Copy, Error)]
#[error("the session is closed")]
pub struct SessionClosed;

#[derive(Debug, Error)]
pub enum PeerConnectError {
    #[error("{0} is offline")]
    Offline(String),
    #[error(
        "could not reach {username}: direct connection failed ({direct}) and the peer could not connect to us"
    )]
    Unreachable { username: String, direct: String },
    #[error("timed out connecting to {0}")]
    Timeout(String),
    #[error(transparent)]
    SessionClosed(#[from] SessionClosed),
}

/// Handle to a running session.
#[derive(Clone)]
pub struct Session {
    inner: Arc<Inner>,
}

struct Inner {
    shutdown: CancellationToken,
    commands: mpsc::UnboundedSender<Command>,
    username: String,
    listen_port: u16,
    interface: Option<Arc<str>>,
    handshakes: mpsc::Sender<Handshake>,
    handshake_permits: Arc<Semaphore>,
    /// See [`Session::also_listen`].
    second_listener: Mutex<Option<SecondListener>>,
    next_token: AtomicU32,
    allow_private_peers: bool,
}

struct SecondListener {
    port: u16,
    accepting: tokio::task::AbortHandle,
}

impl Drop for SecondListener {
    fn drop(&mut self) {
        self.accepting.abort();
    }
}

enum Command {
    Send(ServerRequest),
    PeerAddress {
        username: String,
        reply: oneshot::Sender<Option<SocketAddr>>,
    },
    /// Ask the server to have `username` connect to us, and route their
    /// `PierceFirewall` with `token` back to `reply`.
    ConnectIndirect {
        token: u32,
        username: String,
        kind: ConnectionType,
        reply: oneshot::Sender<Pierce>,
    },
}

enum Pierce {
    Connected(TcpStream),
    /// The peer told the server it can't reach us.
    Refused,
}

impl Session {
    /// Close the server connection and stop peer work across all session handles.
    pub fn disconnect(&self) {
        self.inner.shutdown.cancel();
    }

    pub(crate) fn spawn(
        &self,
        work: impl Future<Output = ()> + Send + 'static,
    ) -> tokio::task::JoinHandle<Option<()>> {
        tokio::spawn(self.inner.shutdown.clone().run_until_cancelled_owned(work))
    }

    /// Opens the listener, logs in and announces ourselves to the server.
    pub async fn connect(
        config: SessionConfig,
    ) -> Result<(Self, LoginInfo, mpsc::Receiver<SessionEvent>), SessionError> {
        let interface: Option<Arc<str>> = config.interface.map(Into::into);
        let listener = listener::bind(config.listen_port, interface.as_deref())
            .await
            .map_err(SessionError::Listen)?;
        let listen_port = listener.local_addr().map_err(SessionError::Listen)?.port();

        let mut server =
            ServerConnection::connect_over(&config.server, interface.as_deref()).await?;
        let info = server
            .login(&config.username, config.password, config.login_timeout)
            .await?;
        // We start with nothing shared and no place in the search network;
        // the client takes it from there.
        let announcements = [
            ServerRequest::SetWaitPort {
                port: u32::from(listen_port),
            },
            ServerRequest::SetStatus {
                status: UserStatus::Online,
            },
            ServerRequest::SharedFoldersFiles {
                folders: 0,
                files: 0,
            },
        ];
        for req in announcements.iter().chain(&no_parent(&config.username)) {
            server.send(req).await?;
        }

        let (handshake_tx, handshake_rx) = mpsc::channel(64);
        let handshake_permits = Arc::new(Semaphore::new(listener::MAX_HANDSHAKES));
        tokio::spawn(listener::run(
            listener,
            handshake_tx.clone(),
            Arc::clone(&handshake_permits),
        ));

        let (command_tx, command_rx) = mpsc::unbounded_channel();
        let (event_tx, event_rx) = mpsc::channel(1024);
        let (internal_tx, internal_rx) = mpsc::unbounded_channel();
        let max_queued_answers = config
            .max_pending_peers
            .saturating_mul(MAX_QUEUED_ANSWER_MULTIPLIER)
            .max(MIN_QUEUED_ANSWERS);
        let shutdown = CancellationToken::new();
        let actor = Actor {
            shutdown: shutdown.clone(),
            server,
            commands: command_rx,
            handshakes: handshake_rx,
            events: event_tx,
            internal_tx,
            internal_rx,
            address_waiters: HashMap::new(),
            pending_pierce: HashMap::new(),
            answers: Arc::new(Semaphore::new(config.max_pending_peers)),
            file_answers: Arc::new(Semaphore::new(config.max_pending_peers)),
            answer_waiters: Arc::new(Semaphore::new(max_queued_answers)),
            file_answer_waiters: Arc::new(Semaphore::new(max_queued_answers)),
            allow_private_peers: config.allow_private_peers,
            interface: interface.clone(),
        };
        tokio::spawn(shutdown.clone().run_until_cancelled_owned(actor.run()));

        let session = Self {
            inner: Arc::new(Inner {
                shutdown,
                commands: command_tx,
                username: config.username,
                listen_port,
                interface,
                handshakes: handshake_tx,
                handshake_permits,
                second_listener: Mutex::new(None),
                next_token: AtomicU32::new(initial_token()),
                allow_private_peers: config.allow_private_peers,
            }),
        };
        Ok((session, info, event_rx))
    }

    #[must_use]
    pub fn username(&self) -> &str {
        &self.inner.username
    }

    /// The port peers can reach us on (unless a router is in the way).
    #[must_use]
    pub fn listen_port(&self) -> u16 {
        self.inner.listen_port
    }

    /// Accepts peers on `port` too, or no longer on another one than
    /// [`Session::listen_port`]. For VPNs that hand over connections on the
    /// port they assigned to us, not on the one we listen on.
    pub fn also_listen(&self, port: Option<u16>) -> io::Result<()> {
        let port = port.filter(|port| *port != self.inner.listen_port);
        let mut second = self
            .inner
            .second_listener
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if second.as_ref().map(|second| second.port) == port {
            return Ok(());
        }
        *second = None;
        if let Some(port) = port {
            let listener = net::listen(port, self.inner.interface.as_deref())?;
            let accepting = tokio::spawn(listener::run(
                listener,
                self.inner.handshakes.clone(),
                Arc::clone(&self.inner.handshake_permits),
            ))
            .abort_handle();
            *second = Some(SecondListener { port, accepting });
        }
        Ok(())
    }

    /// A fresh token for searches, transfers and connection requests.
    #[must_use]
    pub fn next_token(&self) -> u32 {
        self.inner.next_token.fetch_add(1, Ordering::Relaxed)
    }

    /// Starts a network-wide search and returns its token.
    ///
    /// Results arrive as `FileSearchResponse` messages on incoming peer
    /// connections (see [`SessionEvent::Peer`]), tagged with this token.
    pub fn search(&self, query: &str) -> Result<u32, SessionClosed> {
        let token = self.next_token();
        self.send(ServerRequest::FileSearch {
            token,
            query: query.to_owned(),
        })?;
        Ok(token)
    }

    pub fn send(&self, req: ServerRequest) -> Result<(), SessionClosed> {
        self.command(Command::Send(req))
    }

    /// Looks up a user's address; `None` if they are offline. The port is 0
    /// for users who don't accept connections.
    pub async fn peer_address(
        &self,
        username: &str,
    ) -> Result<Option<SocketAddr>, PeerConnectError> {
        let (reply, rx) = oneshot::channel();
        self.command(Command::PeerAddress {
            username: username.to_owned(),
            reply,
        })?;
        tokio::time::timeout(PEER_ADDRESS_TIMEOUT, rx)
            .await
            .map_err(|_| PeerConnectError::Timeout(username.to_owned()))?
            .map_err(|_| SessionClosed.into())
    }

    /// Opens a connection of the given kind to `username`, completing the
    /// init handshake.
    ///
    /// Follows the modern connection order: the direct connection and the
    /// indirect request (the peer connects to us) start at the same time, and
    /// whichever succeeds first wins.
    pub async fn connect_peer(
        &self,
        username: &str,
        kind: ConnectionType,
    ) -> Result<TcpStream, PeerConnectError> {
        let (pierce_tx, pierce_rx) = oneshot::channel();
        self.command(Command::ConnectIndirect {
            token: random_token(),
            username: username.to_owned(),
            kind: kind.clone(),
            reply: pierce_tx,
        })?;
        let (addr_tx, addr_rx) = oneshot::channel();
        self.command(Command::PeerAddress {
            username: username.to_owned(),
            reply: addr_tx,
        })?;

        let allow_private_peers = self.inner.allow_private_peers;
        let direct = async {
            let addr = addr_rx
                .await
                .map_err(|_| Direct::SessionClosed)?
                .ok_or(Direct::Offline)?;
            if addr.port() == 0 {
                let error = io::Error::new(
                    io::ErrorKind::ConnectionRefused,
                    "peer has no listening port",
                );
                return Err(Direct::Failed(error));
            }
            if let SocketAddr::V4(v4) = addr
                && !is_allowed_peer_ip(*v4.ip(), allow_private_peers)
            {
                let error = io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "peer address is not a public IPv4 address",
                );
                return Err(Direct::Failed(error));
            }
            peer::connect_direct(
                addr,
                self.username(),
                &kind,
                self.inner.interface.as_deref(),
            )
            .await
            .map_err(Direct::Failed)
        };
        tokio::time::timeout(PEER_CONNECT_TIMEOUT, race(username, direct, pierce_rx))
            .await
            .map_err(|_| PeerConnectError::Timeout(username.to_owned()))?
    }

    fn command(&self, command: Command) -> Result<(), SessionClosed> {
        self.inner.commands.send(command).map_err(|_| SessionClosed)
    }
}

enum Direct {
    Offline,
    SessionClosed,
    Failed(io::Error),
}

/// Waits for the first of the two connection attempts to succeed, or both to
/// fail.
async fn race(
    username: &str,
    direct: impl Future<Output = Result<TcpStream, Direct>>,
    mut pierce: oneshot::Receiver<Pierce>,
) -> Result<TcpStream, PeerConnectError> {
    tokio::pin!(direct);
    let mut direct_error: Option<String> = None;
    let mut refused = false;
    loop {
        tokio::select! {
            result = &mut direct, if direct_error.is_none() => match result {
                Ok(stream) => return Ok(stream),
                Err(Direct::Offline) => return Err(PeerConnectError::Offline(username.to_owned())),
                Err(Direct::SessionClosed) => return Err(SessionClosed.into()),
                Err(Direct::Failed(error)) => {
                    debug!(peer = username, %error, "direct connection failed; waiting for the indirect one");
                    direct_error = Some(error.to_string());
                }
            },
            result = &mut pierce, if !refused => match result {
                Ok(Pierce::Connected(stream)) => return Ok(stream),
                Ok(Pierce::Refused) => refused = true,
                Err(_) => return Err(SessionClosed.into()),
            },
        }
        if let (Some(direct), true) = (&direct_error, refused) {
            return Err(PeerConnectError::Unreachable {
                username: username.to_owned(),
                direct: direct.clone(),
            });
        }
    }
}

/// Tokens only need to be unique within a session; starting from the clock
/// keeps them from repeating across quick restarts.
fn initial_token() -> u32 {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.subsec_nanos());
    nanos | 1
}

/// Unpredictable non-zero token for indirect (`PierceFirewall`) handshakes so
/// an observer of sequential search/transfer tokens cannot hijack them.
fn random_token() -> u32 {
    let mut bytes = [0u8; 4];
    if getrandom::fill(&mut bytes).is_ok() {
        let token = u32::from_le_bytes(bytes);
        return if token == 0 { 1 } else { token };
    }
    initial_token()
}

/// Whether `ip` is safe to dial as a Soulseek peer.
#[must_use]
pub(crate) fn is_allowed_peer_ip(ip: Ipv4Addr, allow_private: bool) -> bool {
    if ip.is_unspecified() {
        return false;
    }
    if allow_private {
        return true;
    }
    let [a, b, c, _] = ip.octets();
    let is_this_network = a == 0;
    let is_cgnat = a == 100 && (b & 0xc0) == 64;
    let is_ietf_protocol = a == 192 && b == 0 && c == 0;
    let is_benchmarking = a == 198 && (b & 0xfe) == 18;
    let is_reserved = a >= 240;
    !is_this_network
        && !ip.is_loopback()
        && !ip.is_private()
        && !ip.is_link_local()
        && !ip.is_broadcast()
        && !ip.is_multicast()
        && !ip.is_documentation()
        && !is_cgnat
        && !is_ietf_protocol
        && !is_benchmarking
        && !is_reserved
}

struct Actor {
    shutdown: CancellationToken,
    server: ServerConnection,
    commands: mpsc::UnboundedReceiver<Command>,
    handshakes: mpsc::Receiver<Handshake>,
    events: mpsc::Sender<SessionEvent>,
    /// Background tasks queue server messages here.
    internal_tx: mpsc::UnboundedSender<ServerRequest>,
    internal_rx: mpsc::UnboundedReceiver<ServerRequest>,
    address_waiters: HashMap<String, Vec<oneshot::Sender<Option<SocketAddr>>>>,
    pending_pierce: HashMap<u32, oneshot::Sender<Pierce>>,
    /// Limits connections opened for peers. Transfers have a limit of their
    /// own, so search results don't hold them up.
    answers: Arc<Semaphore>,
    file_answers: Arc<Semaphore>,
    /// Bounds how many indirect requests may queue waiting for a turn.
    answer_waiters: Arc<Semaphore>,
    file_answer_waiters: Arc<Semaphore>,
    allow_private_peers: bool,
    interface: Option<Arc<str>>,
}

impl Actor {
    async fn run(mut self) {
        let error = loop {
            let result = tokio::select! {
                msg = self.server.recv() => match msg {
                    Ok(msg) => {
                        self.on_server(msg).await;
                        Ok(())
                    }
                    Err(error) => Err(error),
                },
                command = self.commands.recv() => match command {
                    Some(command) => self.on_command(command).await,
                    // Every handle is gone: nobody wants this session anymore.
                    None => return,
                },
                Some(req) = self.internal_rx.recv() => self.server.send(&req).await,
                Some(handshake) = self.handshakes.recv() => {
                    self.on_handshake(handshake).await;
                    Ok(())
                }
            };
            if let Err(error) = result {
                break error;
            }
        };
        debug!(%error, "session ended");
        let _ = self.events.send(SessionEvent::Closed(error)).await;
    }

    async fn emit(&self, event: SessionEvent) {
        // A dropped receiver just means nobody listens; keep serving handles.
        let _ = self.events.send(event).await;
    }

    async fn on_server(&mut self, msg: ServerResponse) {
        match msg {
            ServerResponse::PeerAddress {
                ref username,
                ip,
                port,
                ..
            } => {
                let Some(waiters) = self.address_waiters.remove(username) else {
                    return self.emit(SessionEvent::Server(msg)).await;
                };
                // 0.0.0.0 means offline. A real address with port 0 is an
                // online user without a listening port (yet): they can still
                // reach us, so it's not reported as offline.
                let addr = (!ip.is_unspecified())
                    .then(|| SocketAddr::from((ip, u16::try_from(port).unwrap_or(0))));
                for waiter in waiters {
                    let _ = waiter.send(addr);
                }
            }
            ServerResponse::ConnectToPeer {
                username,
                kind,
                ip,
                port,
                token,
                ..
            } => self.answer_indirect(username, kind, ip, port, token),
            ServerResponse::CantConnectToPeer { token } => {
                if let Some(waiter) = self.pending_pierce.remove(&token) {
                    let _ = waiter.send(Pierce::Refused);
                }
            }
            other => self.emit(SessionEvent::Server(other)).await,
        }
    }

    /// A peer that can't accept connections asks us to connect to it.
    fn answer_indirect(
        &self,
        username: String,
        kind: ConnectionType,
        ip: Ipv4Addr,
        port: u32,
        token: u32,
    ) {
        if !matches!(kind, ConnectionType::Peer | ConnectionType::File) {
            debug!(peer = username, ?kind, "ignoring indirect request with unsupported connection type");
            return;
        }
        let Some(port) = u16::try_from(port).ok().filter(|&p| p != 0) else {
            debug!(peer = username, port, "ignoring indirect request with invalid port");
            return;
        };
        if !is_allowed_peer_ip(ip, self.allow_private_peers) {
            debug!(peer = username, %ip, "ignoring indirect request to non-public address");
            return;
        }
        let (turns, waiters) = match kind {
            ConnectionType::File => (&self.file_answers, &self.file_answer_waiters),
            _ => (&self.answers, &self.answer_waiters),
        };
        let Ok(queued) = Arc::clone(waiters).try_acquire_owned() else {
            debug!(peer = username, "indirect connection queue full; refusing");
            let _ = self
                .internal_tx
                .send(ServerRequest::CantConnectToPeer { token, username });
            return;
        };
        let events = self.events.clone();
        let internal = self.internal_tx.clone();
        let interface = self.interface.clone();
        let turns = Arc::clone(turns);
        let addr = SocketAddr::from((ip, port));
        tokio::spawn(self.shutdown.clone().run_until_cancelled_owned(async move {
            let _queued = queued;
            let turn = tokio::time::timeout(ANSWER_TURN_TIMEOUT, turns.acquire_owned()).await;
            let Ok(Ok(slot)) = turn else {
                debug!(peer = username, "too busy to connect to a peer that asked");
                let _ = internal.send(ServerRequest::CantConnectToPeer { token, username });
                return;
            };
            match peer::pierce_firewall(addr, token, interface.as_deref()).await {
                Ok(stream) => {
                    let peer = IncomingPeer {
                        username,
                        kind,
                        token,
                        addr,
                        stream,
                        _slot: slot,
                    };
                    let _ = events.send(SessionEvent::Peer(peer)).await;
                }
                Err(error) => {
                    debug!(peer = username, %addr, %error, "could not answer indirect connection request");
                    let _ = internal.send(ServerRequest::CantConnectToPeer { token, username });
                }
            }
        }));
    }

    async fn on_command(&mut self, command: Command) -> Result<(), ServerError> {
        match command {
            Command::Send(req) => self.server.send(&req).await,
            Command::PeerAddress { username, reply } => {
                let waiters = self.address_waiters.entry(username.clone()).or_default();
                waiters.retain(|w| !w.is_closed());
                let ask = waiters.is_empty();
                waiters.push(reply);
                if ask {
                    self.server
                        .send(&ServerRequest::GetPeerAddress { username })
                        .await?;
                }
                Ok(())
            }
            Command::ConnectIndirect {
                token,
                username,
                kind,
                reply,
            } => {
                // Forget requests whose caller already gave up.
                self.pending_pierce.retain(|_, w| !w.is_closed());
                self.pending_pierce.insert(token, reply);
                self.server
                    .send(&ServerRequest::ConnectToPeer {
                        token,
                        username,
                        kind,
                    })
                    .await
            }
        }
    }

    async fn on_handshake(&mut self, handshake: Handshake) {
        let Handshake {
            init,
            stream,
            addr,
            slot,
        } = handshake;
        match init {
            PeerInit::PierceFirewall { token } => {
                if let Some(waiter) = self.pending_pierce.remove(&token) {
                    if waiter.send(Pierce::Connected(stream)).is_err() {
                        debug!(
                            token,
                            "indirect connection arrived after the direct one won"
                        );
                    }
                } else {
                    debug!(token, %addr, "ignoring PierceFirewall with unknown token");
                }
            }
            PeerInit::PeerInit {
                username,
                kind,
                token,
            } => {
                let peer = IncomingPeer {
                    username,
                    kind,
                    token,
                    addr,
                    stream,
                    _slot: slot,
                };
                self.emit(SessionEvent::Peer(peer)).await;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_non_public_peer_ips_by_default() {
        for ip in [
            [0, 0, 0, 0],
            [0, 1, 2, 3],
            [10, 0, 0, 1],
            [100, 64, 0, 1],
            [127, 0, 0, 1],
            [169, 254, 169, 254],
            [172, 16, 0, 1],
            [192, 0, 0, 1],
            [192, 0, 2, 1],
            [192, 168, 1, 1],
            [198, 18, 0, 1],
            [224, 0, 0, 1],
            [240, 0, 0, 1],
            [255, 255, 255, 255],
        ] {
            let ip = Ipv4Addr::from(ip);
            assert!(!is_allowed_peer_ip(ip, false), "{ip} should be blocked");
        }
        assert!(is_allowed_peer_ip(Ipv4Addr::new(91, 89, 1, 2), false));
        assert!(is_allowed_peer_ip(Ipv4Addr::LOCALHOST, true));
        assert!(!is_allowed_peer_ip(Ipv4Addr::UNSPECIFIED, true));
    }

    #[test]
    fn random_token_is_nonzero() {
        for _ in 0..32 {
            assert_ne!(random_token(), 0);
        }
    }
}
