//! NAT-PMP (RFC 6886): a twelve byte question to the gateway.

use std::net::{Ipv4Addr, SocketAddr};
use std::time::Duration;

use tokio::net::UdpSocket;

use crate::{MapError, network};

pub(crate) const PORT: u16 = 5351;

const EXTERNAL_IP: u8 = 0;
const MAP_TCP: u8 = 2;
/// Set in the operation of every answer.
const ANSWER: u8 = 128;

/// How long to wait for an answer before asking again.
const PATIENCE: [Duration; 3] = [
    Duration::from_millis(250),
    Duration::from_millis(500),
    Duration::from_millis(1000),
];

pub(crate) struct Mapped {
    pub external_port: u16,
    pub lease: Duration,
}

/// A router or VPN to ask.
#[derive(Debug, Clone)]
pub(crate) struct Gateway {
    pub addr: SocketAddr,
    /// Network interface it's asked over; `None` leaves it to the system.
    pub interface: Option<String>,
}

/// Forwards `external` (or another port, if it's taken; 0 for any) to our
/// `port`. No lease takes the forward back.
pub(crate) async fn map(
    gateway: &Gateway,
    port: u16,
    external: u16,
    lease: Duration,
) -> Result<Mapped, MapError> {
    let mut request = vec![0, MAP_TCP, 0, 0];
    request.extend_from_slice(&port.to_be_bytes());
    request.extend_from_slice(&external.to_be_bytes());
    let seconds = u32::try_from(lease.as_secs()).unwrap_or(u32::MAX);
    request.extend_from_slice(&seconds.to_be_bytes());
    let answer = ask(gateway, &request, 16).await?;
    if answer[8..10] != port.to_be_bytes() {
        return Err(MapError::Failed(
            "the router answered for another port".into(),
        ));
    }
    let lease = u32::from_be_bytes([answer[12], answer[13], answer[14], answer[15]]);
    Ok(Mapped {
        external_port: u16::from_be_bytes([answer[10], answer[11]]),
        lease: Duration::from_secs(lease.into()),
    })
}

pub(crate) async fn external_ip(gateway: &Gateway) -> Result<Ipv4Addr, MapError> {
    let answer = ask(gateway, &[0, EXTERNAL_IP], 12).await?;
    Ok(Ipv4Addr::new(answer[8], answer[9], answer[10], answer[11]))
}

/// Sends a request until it's answered, and checks the answer for success.
async fn ask(gateway: &Gateway, request: &[u8], len: usize) -> Result<Vec<u8>, MapError> {
    let failed = |e: std::io::Error| MapError::Failed(e.to_string());
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))
        .await
        .map_err(failed)?;
    if let Some(interface) = &gateway.interface {
        network::bind_device(&socket, interface)
            .map_err(|e| MapError::Failed(format!("network interface {interface}: {e}")))?;
    }
    // Only the gateway may answer.
    socket.connect(gateway.addr).await.map_err(failed)?;
    for patience in PATIENCE {
        socket.send(request).await.map_err(|_| MapError::NoRouter)?;
        let deadline = tokio::time::Instant::now() + patience;
        let mut answer = vec![0; 64];
        loop {
            let received = tokio::time::timeout_at(deadline, socket.recv(&mut answer)).await;
            let Ok(received) = received else {
                break; // ask again
            };
            // A closed port is reported as a refused connection.
            let received = received.map_err(|_| MapError::NoRouter)?;
            let answer = &answer[..received];
            // Routers that only know the successor, PCP, answer with its
            // version.
            if answer.first().is_some_and(|version| *version != 0) {
                return Err(MapError::NoRouter);
            }
            if answer.len() < 4 || answer[1] != request[1] | ANSWER {
                continue; // a late answer to something else
            }
            match u16::from_be_bytes([answer[2], answer[3]]) {
                0 if answer.len() >= len => return Ok(answer.to_vec()),
                0 => return Err(MapError::Failed("the router's answer is cut off".into())),
                1 | 5 => return Err(MapError::NoRouter), // unsupported
                2 => return Err(MapError::Refused),
                3 => return Err(MapError::Failed("the router has no connection".into())),
                4 => return Err(MapError::Failed("the router has no room".into())),
                code => return Err(MapError::Failed(format!("NAT-PMP error {code}"))),
            }
        }
    }
    Err(MapError::NoRouter)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A gateway that answers every request with `answer` of it.
    async fn gateway(answer: impl Fn(&[u8]) -> Vec<u8> + Send + 'static) -> Gateway {
        let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let addr = socket.local_addr().unwrap();
        tokio::spawn(async move {
            let mut buf = [0; 64];
            loop {
                let (len, from) = socket.recv_from(&mut buf).await.unwrap();
                socket.send_to(&answer(&buf[..len]), from).await.unwrap();
            }
        });
        Gateway {
            addr,
            interface: None,
        }
    }

    #[tokio::test]
    async fn maps_to_the_port_the_gateway_picks() {
        let gateway = gateway(|request| {
            assert_eq!(request[..2], [0, 2]);
            assert_eq!(request[4..8], [8, 187, 8, 187]); // 2235 twice
            vec![0, 130, 0, 0, 0, 0, 0, 1, 8, 187, 8, 188, 0, 0, 2, 88]
        })
        .await;
        let mapped = map(&gateway, 2235, 2235, Duration::from_secs(3600))
            .await
            .unwrap();
        assert_eq!(mapped.external_port, 2236);
        assert_eq!(mapped.lease, Duration::from_secs(600));
    }

    #[tokio::test]
    async fn external_address() {
        let gateway = gateway(|_| vec![0, 128, 0, 0, 0, 0, 0, 1, 91, 89, 1, 2]).await;
        assert_eq!(external_ip(&gateway).await, Ok(Ipv4Addr::new(91, 89, 1, 2)));
    }

    #[tokio::test]
    async fn refusals_and_nonsense() {
        let refuses = gateway(|_| vec![0, 130, 0, 2]).await;
        assert_eq!(
            map(&refuses, 1, 1, Duration::ZERO).await.err(),
            Some(MapError::Refused)
        );
        // What a FRITZ!Box sends: it only speaks PCP.
        let pcp = gateway(|_| vec![2, 128]).await;
        assert_eq!(external_ip(&pcp).await, Err(MapError::NoRouter));
        let short = gateway(|_| vec![0, 130, 0, 0, 1]).await;
        assert!(map(&short, 1, 1, Duration::ZERO).await.is_err());
        let empty = gateway(|_| Vec::new()).await;
        assert_eq!(external_ip(&empty).await, Err(MapError::NoRouter));
    }
}
