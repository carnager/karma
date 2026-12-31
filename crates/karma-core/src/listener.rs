//! Accepting incoming peer connections.

use std::io;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use karma_proto::peer_init::PeerInit;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc};
use tracing::{debug, info, warn};

use crate::{net, peer};

/// Accepted connections nobody has taken over yet; the rest wait to be
/// accepted.
pub(crate) const MAX_HANDSHAKES: usize = 128;

/// Pause after a failed accept. The failure worth pausing for is running out
/// of file descriptors, which doesn't clear by retrying immediately.
const ACCEPT_BACKOFF: Duration = Duration::from_millis(100);

/// How often, and how far apart, we try to get a port that's in use.
const PORT_TRIES: u32 = 10;
const PORT_PAUSE: Duration = Duration::from_millis(50);

/// An accepted connection whose init message has been read.
pub(crate) struct Handshake {
    pub init: PeerInit,
    pub stream: TcpStream,
    pub addr: SocketAddr,
    /// Its place among the unfinished connections.
    pub slot: OwnedSemaphorePermit,
}

/// Binds the peer listener on all interfaces, or only `interface`. If `port` is taken (another
/// client on this machine), falls back to a port the OS picks; callers must
/// advertise [`TcpListener::local_addr`], not the configured port.
pub(crate) async fn bind(port: u16, interface: Option<&str>) -> io::Result<TcpListener> {
    let in_use = |e: &io::Error| e.kind() == io::ErrorKind::AddrInUse && port != 0;
    for _ in 0..PORT_TRIES {
        match net::listen(port, interface) {
            // Our last session may not have let go of it yet.
            Err(e) if in_use(&e) => tokio::time::sleep(PORT_PAUSE).await,
            result => return result,
        }
    }
    warn!(port, "listen port is in use; letting the OS pick one");
    net::listen(0, interface)
}

/// Accepts connections until `handshakes` is closed. `permits` limits the
/// unfinished ones, over all listeners that share it.
pub(crate) async fn run(
    listener: TcpListener,
    handshakes: mpsc::Sender<Handshake>,
    permits: Arc<Semaphore>,
) {
    if let Ok(addr) = listener.local_addr() {
        info!(%addr, "accepting peer connections");
    }
    loop {
        let Ok(permit) = permits.clone().acquire_owned().await else {
            return;
        };
        let (mut stream, addr) = tokio::select! {
            () = handshakes.closed() => return,
            accepted = listener.accept() => match accepted {
                Ok(accepted) => accepted,
                Err(error) => {
                    warn!(%error, "accepting a peer connection failed");
                    tokio::time::sleep(ACCEPT_BACKOFF).await;
                    continue;
                }
            },
        };
        let handshakes = handshakes.clone();
        tokio::spawn(async move {
            if let Err(error) = stream.set_nodelay(true) {
                debug!(%addr, %error, "could not set TCP_NODELAY");
            }
            let init = tokio::select! {
                () = handshakes.closed() => return,
                init = peer::read_init(&mut stream) => init,
            };
            match init {
                Ok(init) => {
                    debug!(%addr, ?init, "peer handshake");
                    let handshake = Handshake {
                        init,
                        stream,
                        addr,
                        slot: permit,
                    };
                    let _ = handshakes.send(handshake).await;
                }
                // Peers that connect and go away are routine.
                Err(error) => debug!(%addr, %error, "no usable init message"),
            }
        });
    }
}
