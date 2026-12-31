//! Sockets that may be tied to one network interface, like a VPN's.
//!
//! A socket tied to an interface uses it whatever the routes say, and fails
//! if it's gone: nothing leaks around a VPN that's down.

use std::io;
use std::net::{Ipv4Addr, SocketAddr};

use tokio::net::{TcpListener, TcpSocket, TcpStream, ToSocketAddrs, lookup_host};

/// Connections the system accepts for us ahead of time.
const BACKLOG: u32 = 1024;

/// Connects to the first address that answers.
pub(crate) async fn connect(
    addr: impl ToSocketAddrs,
    interface: Option<&str>,
) -> io::Result<TcpStream> {
    let Some(interface) = interface else {
        return TcpStream::connect(addr).await;
    };
    let mut error = io::Error::new(io::ErrorKind::InvalidInput, "no address to connect to");
    for addr in lookup_host(addr).await? {
        match socket(addr, Some(interface))?.connect(addr).await {
            Ok(stream) => return Ok(stream),
            Err(e) => error = e,
        }
    }
    Err(error)
}

/// Listens on `port` of every address, or only for what comes in over
/// `interface`.
pub(crate) fn listen(port: u16, interface: Option<&str>) -> io::Result<TcpListener> {
    let addr = SocketAddr::from((Ipv4Addr::UNSPECIFIED, port));
    let socket = socket(addr, interface)?;
    // Unix only: elsewhere it lets others take the port.
    #[cfg(unix)]
    socket.set_reuseaddr(true)?;
    socket.bind(addr)?;
    socket.listen(BACKLOG)
}

fn socket(addr: SocketAddr, interface: Option<&str>) -> io::Result<TcpSocket> {
    let socket = if addr.is_ipv4() {
        TcpSocket::new_v4()?
    } else {
        TcpSocket::new_v6()?
    };
    if let Some(interface) = interface {
        bind_device(&socket, interface).map_err(|e| {
            let reason = if is_missing(&e) {
                format!("there is no network interface {interface}; is the VPN up?")
            } else {
                format!("network interface {interface}: {e}")
            };
            io::Error::new(e.kind(), reason)
        })?;
    }
    Ok(socket)
}

#[cfg(target_os = "linux")]
fn bind_device(socket: &TcpSocket, interface: &str) -> io::Result<()> {
    socket.bind_device(Some(interface.as_bytes()))
}

#[cfg(unix)]
fn is_missing(error: &io::Error) -> bool {
    error.raw_os_error() == Some(rustix::io::Errno::NODEV.raw_os_error())
}

#[cfg(not(unix))]
fn is_missing(_: &io::Error) -> bool {
    false
}

#[cfg(not(target_os = "linux"))]
fn bind_device(_: &TcpSocket, _: &str) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "choosing one only works on Linux",
    ))
}
