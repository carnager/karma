//! Connection to the Soulseek server.

use std::io;
use std::net::Ipv4Addr;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use karma_proto::server::{LoginRejection, LoginResponse, ServerRequest, ServerResponse};
use karma_proto::types::Secret;
use socket2::{SockRef, TcpKeepalive};
use thiserror::Error;
use tokio::net::{TcpStream, ToSocketAddrs};
use tokio_util::codec::Framed;
use tracing::{debug, warn};

use crate::{MessageCodec, net};

/// Details the server hands us on a successful login.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoginInfo {
    pub motd: String,
    /// Our public IP address as seen by the server.
    pub own_ip: Ipv4Addr,
    pub is_supporter: bool,
}

#[derive(Debug, Error)]
pub enum ServerError {
    #[error("could not connect to the server: {0}")]
    Connect(#[source] io::Error),
    #[error("login rejected: {reason}{}", detail.as_deref().map(|d| format!(" ({d})")).unwrap_or_default())]
    LoginRejected {
        reason: LoginRejection,
        detail: Option<String>,
    },
    #[error("server did not answer the login within {0:?}")]
    LoginTimeout(Duration),
    #[error("server closed the connection")]
    Closed,
    #[error(transparent)]
    Io(#[from] io::Error),
}

/// A TCP connection to the server speaking the server message protocol.
///
/// This is deliberately low level: it sends requests and yields responses.
/// Session logic (reconnects, routing responses to searches and peers) lives
/// a layer above.
pub struct ServerConnection {
    framed: Framed<TcpStream, MessageCodec>,
}

impl ServerConnection {
    pub async fn connect(addr: impl ToSocketAddrs) -> Result<Self, ServerError> {
        Self::connect_over(addr, None).await
    }

    /// Connects over the network interface with this name, if given.
    pub async fn connect_over(
        addr: impl ToSocketAddrs,
        interface: Option<&str>,
    ) -> Result<Self, ServerError> {
        let stream = net::connect(addr, interface)
            .await
            .map_err(ServerError::Connect)?;
        stream.set_nodelay(true)?;
        // The server drops idle clients; keepalive saves us a ping timer.
        let keepalive = TcpKeepalive::new()
            .with_time(Duration::from_secs(60))
            .with_interval(Duration::from_secs(10))
            .with_retries(6);
        SockRef::from(&stream).set_tcp_keepalive(&keepalive)?;
        // Keepalive doesn't notice while something is unanswered; without
        // this, a VPN that was restarted keeps us for a quarter of an hour.
        #[cfg(target_os = "linux")]
        SockRef::from(&stream).set_tcp_user_timeout(Some(Duration::from_secs(120)))?;
        Ok(Self {
            framed: Framed::new(stream, MessageCodec::server()),
        })
    }

    /// Logs in and waits for the server's verdict.
    pub async fn login(
        &mut self,
        username: &str,
        password: Secret,
        timeout: Duration,
    ) -> Result<LoginInfo, ServerError> {
        self.send(&ServerRequest::login(username, password)).await?;
        let reply = tokio::time::timeout(timeout, async {
            loop {
                match self.recv().await? {
                    ServerResponse::Login(reply) => return Ok::<_, ServerError>(reply),
                    other => debug!(?other, "ignoring message received before login reply"),
                }
            }
        })
        .await
        .map_err(|_| ServerError::LoginTimeout(timeout))??;

        match reply {
            LoginResponse::Success {
                motd,
                own_ip,
                is_supporter,
                ..
            } => Ok(LoginInfo {
                motd,
                own_ip,
                is_supporter,
            }),
            LoginResponse::Failure { reason, detail } => {
                Err(ServerError::LoginRejected { reason, detail })
            }
        }
    }

    pub async fn send(&mut self, req: &ServerRequest) -> Result<(), ServerError> {
        debug!(code = req.code(), "-> server");
        self.framed.send(req).await?;
        Ok(())
    }

    /// Waits for the next message from the server.
    ///
    /// Malformed messages are logged and skipped rather than returned as
    /// errors, since the connection itself is still usable.
    pub async fn recv(&mut self) -> Result<ServerResponse, ServerError> {
        loop {
            let raw = self.framed.next().await.ok_or(ServerError::Closed)??;
            match ServerResponse::decode(raw.code, &raw.payload) {
                Ok(msg) => {
                    debug!(code = raw.code, "<- server");
                    return Ok(msg);
                }
                Err(error) => warn!(code = raw.code, %error, "skipping malformed server message"),
            }
        }
    }
}
