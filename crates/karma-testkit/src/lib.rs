//! Test fixtures: a scriptable fake Soulseek server and helpers to start
//! sessions and clients against it.

#![allow(
    clippy::missing_panics_doc,
    clippy::must_use_candidate,
    reason = "test fixtures panic on purpose"
)]

use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use karma_core::{Session, SessionConfig, SessionEvent};
use karma_proto::server::code;
use karma_proto::types::{Secret, UserStats, UserStatus};
use karma_proto::wire::Writer;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::mpsc;

pub const TIMEOUT: Duration = Duration::from_secs(5);

/// Accepts one client, approves any login, and lets the test see every
/// other request and push arbitrary frames.
pub struct FakeServer {
    pub addr: SocketAddr,
    requests: mpsc::UnboundedReceiver<(u32, Vec<u8>)>,
    replies: mpsc::UnboundedSender<Vec<u8>>,
}

impl FakeServer {
    pub async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        Self::on_listener(Arc::new(listener))
    }

    /// Accept one login on an existing listener.
    pub fn on_listener(listener: Arc<TcpListener>) -> Self {
        let addr = listener.local_addr().unwrap();
        let (req_tx, requests) = mpsc::unbounded_channel();
        let (replies, mut reply_rx) = mpsc::unbounded_channel::<Vec<u8>>();
        tokio::spawn(async move {
            let (sock, _) = listener.accept().await.unwrap();
            let (mut read, mut write) = sock.into_split();
            let login_tx = replies_for_login();
            tokio::spawn(async move {
                write.write_all(&login_tx).await.ok();
                while let Some(frame) = reply_rx.recv().await {
                    if write.write_all(&frame).await.is_err() {
                        return;
                    }
                }
            });
            // The login reply is queued above, before any other reply.
            loop {
                let Ok(len) = read.read_u32_le().await else {
                    return;
                };
                let mut body = vec![0; len as usize];
                if read.read_exact(&mut body).await.is_err() {
                    return;
                }
                let payload = body.split_off(4);
                let code = u32::from_le_bytes(body.try_into().unwrap());
                if code != code::LOGIN {
                    let _ = req_tx.send((code, payload));
                }
            }
        });
        Self {
            addr,
            requests,
            replies,
        }
    }

    /// Wait until the client closes its server connection.
    pub async fn wait_closed(&mut self) {
        tokio::time::timeout(TIMEOUT, async {
            while self.requests.recv().await.is_some() {}
        })
        .await
        .expect("client did not disconnect");
    }

    /// Waits for the next request with `code`, skipping others.
    pub async fn expect(&mut self, want: u32) -> Vec<u8> {
        tokio::time::timeout(TIMEOUT, async {
            loop {
                let (code, payload) = self.requests.recv().await.expect("server task ended");
                if code == want {
                    return payload;
                }
            }
        })
        .await
        .unwrap_or_else(|_| panic!("no request with code {want}"))
    }

    pub fn send(&self, frame: Vec<u8>) {
        self.replies.send(frame).unwrap();
    }

    pub fn send_peer_address(&self, username: &str, addr: SocketAddr) {
        let SocketAddr::V4(addr) = addr else {
            panic!("IPv4 only")
        };
        let mut w = Writer::frame_u32(code::GET_PEER_ADDRESS);
        w.string(username)
            .ipv4(*addr.ip())
            .u32(u32::from(addr.port()))
            .u32(0)
            .u16(0);
        self.send(w.finish());
    }

    pub fn send_connect_to_peer(&self, username: &str, addr: SocketAddr, token: u32) {
        self.send_connect_to_peer_as(username, addr, token, "P");
    }

    /// Like [`Self::send_connect_to_peer`], for any kind of connection.
    pub fn send_connect_to_peer_as(
        &self,
        username: &str,
        addr: SocketAddr,
        token: u32,
        kind: &str,
    ) {
        let SocketAddr::V4(addr) = addr else {
            panic!("IPv4 only")
        };
        let mut w = Writer::frame_u32(code::CONNECT_TO_PEER);
        w.string(username)
            .string(kind)
            .ipv4(*addr.ip())
            .u32(u32::from(addr.port()))
            .u32(token)
            .bool(false)
            .u32(0)
            .u32(0);
        self.send(w.finish());
    }

    /// Answers a `WatchUser`: `None` means the user doesn't exist.
    pub fn send_watch_user(&self, username: &str, status: Option<UserStatus>) {
        let mut w = Writer::frame_u32(code::WATCH_USER);
        w.string(username).bool(status.is_some());
        if let Some(status) = status {
            w.u32(status.into());
            UserStats::default().write(&mut w);
            if status != UserStatus::Offline {
                w.string("DE");
            }
        }
        self.send(w.finish());
    }

    /// Pushes a watched user's status change.
    pub fn send_user_status(&self, username: &str, status: UserStatus) {
        let mut w = Writer::frame_u32(code::GET_USER_STATUS);
        w.string(username).u32(status.into()).bool(false);
        self.send(w.finish());
    }

    /// Delivers a private message.
    pub fn send_message(&self, id: u32, at: u32, username: &str, text: &str) {
        let mut w = Writer::frame_u32(code::MESSAGE_USER);
        w.u32(id).u32(at).string(username).string(text).bool(true);
        self.send(w.finish());
    }

    /// Lets us into a room.
    pub fn send_joined_room(&self, room: &str, users: &[&str]) {
        let mut w = Writer::frame_u32(code::JOIN_ROOM);
        w.string(room);
        w.list(users, |w, user| {
            w.string(user);
        });
        w.list(users, |w, _| {
            w.u32(2);
        });
        w.list(users, |w, _| UserStats::default().write(w));
        w.list(users, |w, _| {
            w.u32(0);
        });
        w.list(users, |w, _| {
            w.string("DE");
        });
        self.send(w.finish());
    }

    pub fn send_room_message(&self, room: &str, username: &str, text: &str) {
        let mut w = Writer::frame_u32(code::SAY_CHATROOM);
        w.string(room).string(username).string(text);
        self.send(w.finish());
    }

    pub fn send_user_left_room(&self, room: &str, username: &str) {
        let mut w = Writer::frame_u32(code::USER_LEFT_ROOM);
        w.string(room).string(username);
        self.send(w.finish());
    }

    /// Lists public rooms with how many users they have.
    pub fn send_room_list(&self, rooms: &[(&str, u32)]) {
        let mut w = Writer::frame_u32(code::ROOM_LIST);
        w.list(rooms, |w, (name, _)| {
            w.string(name);
        });
        w.list(rooms, |w, (_, users)| {
            w.u32(*users);
        });
        // No private rooms of any kind.
        for _ in 0..5 {
            w.u32(0);
        }
        self.send(w.finish());
    }

    pub fn send_wishlist_interval(&self, seconds: u32) {
        let mut w = Writer::frame_u32(code::WISHLIST_INTERVAL);
        w.u32(seconds);
        self.send(w.finish());
    }

    pub fn send_cant_connect(&self, token: u32) {
        let mut w = Writer::frame_u32(code::CANT_CONNECT_TO_PEER);
        w.u32(token);
        self.send(w.finish());
    }
}

fn replies_for_login() -> Vec<u8> {
    let mut w = Writer::frame_u32(code::LOGIN);
    w.bool(true)
        .string("hi")
        .ipv4(Ipv4Addr::LOCALHOST)
        .string("")
        .bool(false);
    w.finish()
}

pub async fn session(server: &FakeServer) -> (Session, mpsc::Receiver<SessionEvent>) {
    session_with(server, karma_core::session::DEFAULT_MAX_PENDING_PEERS).await
}

pub async fn session_with(
    server: &FakeServer,
    max_pending_peers: usize,
) -> (Session, mpsc::Receiver<SessionEvent>) {
    let (session, _, events) = Session::connect(SessionConfig {
        server: server.addr.to_string(),
        username: "tester".into(),
        password: Secret::new("pw"),
        listen_port: 0,
        interface: None,
        login_timeout: TIMEOUT,
        max_pending_peers,
        allow_private_peers: true,
    })
    .await
    .unwrap();
    (session, events)
}

/// An address nothing listens on.
pub async fn closed_port() -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    listener.local_addr().unwrap()
}

pub fn listen_addr(session: &Session) -> SocketAddr {
    SocketAddr::from((Ipv4Addr::LOCALHOST, session.listen_port()))
}

pub async fn client(
    server: &FakeServer,
) -> (karma_core::Client, mpsc::Receiver<karma_core::ClientEvent>) {
    client_with(server, karma_core::ClientConfig::default()).await
}

pub async fn client_with(
    server: &FakeServer,
    config: karma_core::ClientConfig,
) -> (karma_core::Client, mpsc::Receiver<karma_core::ClientEvent>) {
    let (client, _, events) = karma_core::Client::start(
        SessionConfig {
            server: server.addr.to_string(),
            username: "tester".into(),
            password: Secret::new("pw"),
            listen_port: 0,
            interface: None,
            login_timeout: TIMEOUT,
            max_pending_peers: karma_core::session::DEFAULT_MAX_PENDING_PEERS,
            allow_private_peers: true,
        },
        config,
    )
    .await
    .unwrap();
    (client, events)
}
