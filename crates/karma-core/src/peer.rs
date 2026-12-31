//! Peer connections: the init handshake and `P` message connections.

use std::io;
use std::net::SocketAddr;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use karma_proto::frame::LEN_PREFIX;
use karma_proto::peer::PeerMessage;
use karma_proto::peer_init::{MAX_INIT_FRAME, PeerInit};
use karma_proto::types::ConnectionType;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio_util::codec::Framed;
use tracing::{debug, warn};

use crate::{MessageCodec, net};

/// How long a TCP connect to a peer may take.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// How long an accepted peer gets to send its init message.
pub const INIT_TIMEOUT: Duration = Duration::from_secs(10);

/// How long a peer connection may sit unused before we close it.
pub const IDLE_TIMEOUT: Duration = Duration::from_secs(60);

/// Opens a direct connection, over `interface` if given, and introduces
/// ourselves with `PeerInit`.
pub async fn connect_direct(
    addr: SocketAddr,
    own_username: &str,
    kind: &ConnectionType,
    interface: Option<&str>,
) -> io::Result<TcpStream> {
    let init = PeerInit::PeerInit {
        username: own_username.to_owned(),
        kind: kind.clone(),
        token: 0,
    };
    connect_with(addr, &init, interface).await
}

/// Answers a peer's indirect connection request by connecting to it with the
/// token the server relayed.
pub async fn pierce_firewall(
    addr: SocketAddr,
    token: u32,
    interface: Option<&str>,
) -> io::Result<TcpStream> {
    connect_with(addr, &PeerInit::PierceFirewall { token }, interface).await
}

async fn connect_with(
    addr: SocketAddr,
    init: &PeerInit,
    interface: Option<&str>,
) -> io::Result<TcpStream> {
    let mut stream = tokio::time::timeout(CONNECT_TIMEOUT, net::connect(addr, interface))
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "connect timed out"))??;
    stream.set_nodelay(true)?;
    stream.write_all(&init.to_frame()).await?;
    Ok(stream)
}

/// Reads the init message of an accepted connection.
///
/// Reads exactly one frame, so nothing that follows it is consumed.
pub async fn read_init(stream: &mut TcpStream) -> io::Result<PeerInit> {
    let read = async {
        let len = stream.read_u32_le().await? as usize;
        if len > MAX_INIT_FRAME - LEN_PREFIX {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("init message of {len} bytes is not a handshake"),
            ));
        }
        let mut body = vec![0; len];
        stream.read_exact(&mut body).await?;
        PeerInit::from_body(&body).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
    };
    tokio::time::timeout(INIT_TIMEOUT, read)
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "no init message"))?
}

/// An established `P` connection carrying peer messages.
pub struct PeerConnection {
    username: String,
    framed: Framed<TcpStream, MessageCodec>,
}

impl PeerConnection {
    /// Wraps a stream whose init handshake is already done.
    #[must_use]
    pub fn new(username: impl Into<String>, stream: TcpStream) -> Self {
        Self {
            username: username.into(),
            framed: Framed::new(stream, MessageCodec::peer()),
        }
    }

    #[must_use]
    pub fn username(&self) -> &str {
        &self.username
    }

    pub async fn send(&mut self, msg: &PeerMessage) -> io::Result<()> {
        debug!(peer = %self.username, code = msg.code(), "-> peer");
        self.framed.send(msg).await
    }

    /// Waits for the next message; `None` once the peer closed the
    /// connection. Malformed messages are logged and skipped.
    pub async fn recv(&mut self) -> io::Result<Option<PeerMessage>> {
        loop {
            let Some(raw) = self.framed.next().await.transpose()? else {
                return Ok(None);
            };
            match PeerMessage::decode(raw.code, &raw.payload) {
                Ok(msg) => {
                    debug!(peer = %self.username, code = raw.code, "<- peer");
                    return Ok(Some(msg));
                }
                Err(error) => {
                    warn!(peer = %self.username, code = raw.code, %error, "skipping malformed peer message");
                }
            }
        }
    }
}

/// A message and the peer it came from.
#[derive(Debug, Clone)]
pub struct PeerEnvelope {
    pub username: String,
    pub message: PeerMessage,
}

/// Reads messages from `conn` into `tx` until the peer closes the
/// connection, it sits idle for [`IDLE_TIMEOUT`], or `tx` is closed.
///
/// Meant for connections peers open to us, e.g. to deliver search results.
pub async fn forward_messages(mut conn: PeerConnection, tx: mpsc::Sender<PeerEnvelope>) {
    loop {
        let next = tokio::select! {
            () = tx.closed() => return,
            next = tokio::time::timeout(IDLE_TIMEOUT, conn.recv()) => next,
        };
        let message = match next {
            Ok(Ok(Some(message))) => message,
            Ok(Ok(None)) => return,
            Ok(Err(error)) => {
                debug!(peer = %conn.username, %error, "peer connection failed");
                return;
            }
            Err(_) => {
                debug!(peer = %conn.username, "closing idle peer connection");
                return;
            }
        };
        let envelope = PeerEnvelope {
            username: conn.username.clone(),
            message,
        };
        if tx.send(envelope).await.is_err() {
            return;
        }
    }
}
