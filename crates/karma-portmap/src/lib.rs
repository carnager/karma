//! Asks the router to forward a TCP port to this machine, so peers behind
//! routers of their own can connect to us. Speaks NAT-PMP and UPnP.
//!
//! A forward someone else set up is never changed or removed: one that
//! already leads to our port is used as it is, and one that leads elsewhere
//! makes us pick another external port.

mod http;
mod natpmp;
mod network;
pub mod upnp;
mod xml;

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::time::Duration;

use thiserror::Error;
use tracing::debug;

/// How long the router keeps a forward unless we renew it. It goes away by
/// itself if we can't remove it.
pub(crate) const LEASE: Duration = Duration::from_secs(3600);

/// The same for VPNs. Proton's example asks for this long, and it's what one
/// gets.
const VPN_LEASE: Duration = Duration::from_secs(60);

/// How long to wait before asking again for a forward we don't have.
const RETRY: Duration = Duration::from_secs(300);

/// External ports tried if the wanted one is taken.
const PORTS_TO_TRY: u16 = 10;

/// What forwards made by us are called in the router.
pub(crate) const DESCRIPTION: &str = "Karma";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    Upnp,
    NatPmp,
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum MapError {
    /// Nothing that speaks UPnP or NAT-PMP answered.
    #[error("no router that can open ports answered")]
    NoRouter,
    /// The router won't let us.
    #[error("the router doesn't allow it")]
    Refused,
    #[error("the port and those after it are taken in the router")]
    Taken,
    #[error("{0}")]
    Failed(String),
}

/// Where to look for routers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mapper {
    /// Asked over NAT-PMP.
    pub gateway: Option<SocketAddr>,
    /// Asked for UPnP routers; one may be the multicast group.
    pub ssdp: Vec<SocketAddr>,
    /// How long UPnP routers get to answer.
    pub wait: Duration,
    /// Network interface the gateway is asked over; `None` leaves it to the
    /// system. Not for UPnP.
    pub interface: Option<String>,
    /// Whether the gateway is a VPN's, which forwards a port of its choice,
    /// and not for long.
    pub vpn: bool,
}

impl Mapper {
    /// The network this machine is in.
    #[must_use]
    pub fn network() -> Self {
        let gateway = network::gateway();
        let mut ssdp = vec![SocketAddr::from((upnp::GROUP, upnp::PORT))];
        // Answers to a multicast don't get through some firewalls.
        ssdp.extend(gateway.map(|ip| SocketAddr::from((ip, upnp::PORT))));
        Self {
            gateway: gateway.map(|ip| SocketAddr::from((ip, natpmp::PORT))),
            ssdp,
            wait: Duration::from_secs(3),
            interface: None,
            vpn: false,
        }
    }

    /// Only a VPN's gateway, over the VPN's interface if given. The router at
    /// home is left alone: a port open there leads around the VPN.
    #[must_use]
    pub fn vpn(gateway: Option<Ipv4Addr>, interface: Option<String>) -> Self {
        Self {
            gateway: gateway.map(|ip| SocketAddr::from((ip, natpmp::PORT))),
            interface,
            vpn: true,
            ..Self::nowhere()
        }
    }

    /// Finds nothing, for tests.
    #[must_use]
    pub fn nowhere() -> Self {
        Self {
            gateway: None,
            ssdp: Vec::new(),
            wait: Duration::ZERO,
            interface: None,
            vpn: false,
        }
    }

    /// Has the router forward `port` to this machine.
    pub async fn map(&self, port: u16) -> Result<Mapping, MapError> {
        let mut error = MapError::NoRouter;
        if let Some(addr) = self.gateway {
            let gateway = natpmp::Gateway {
                addr,
                interface: self.interface.clone(),
            };
            let (external, lease) = if self.vpn {
                (0, VPN_LEASE)
            } else {
                (port, LEASE)
            };
            match natpmp::map(&gateway, port, external, lease).await {
                Ok(mapped) => {
                    return Ok(Mapping {
                        port,
                        external_port: mapped.external_port,
                        external_ip: natpmp::external_ip(&gateway).await.ok(),
                        lease: Some(mapped.lease),
                        forward: Forward::NatPmp { gateway },
                    });
                }
                Err(natpmp_error) => {
                    debug!(error = %natpmp_error, "NAT-PMP didn't work");
                    error = natpmp_error;
                }
            }
        }
        for router in upnp::find(&self.ssdp, self.wait).await {
            match self.map_upnp(&router, port).await {
                Ok(mapping) => return Ok(mapping),
                Err(upnp_error) => {
                    debug!(error = %upnp_error, router = router.name(), "UPnP didn't work");
                    // A router that says no tells more than one that's silent.
                    error = upnp_error;
                }
            }
        }
        Err(error)
    }

    async fn map_upnp(&self, router: &upnp::Router, port: u16) -> Result<Mapping, MapError> {
        let local =
            network::local_ip(router.addr()).map_err(|e| MapError::Failed(e.to_string()))?;
        for external in (port..=u16::MAX).take(usize::from(PORTS_TO_TRY)) {
            let lease = match router.lookup(external).await? {
                // Someone set this up for us, in the router itself.
                Some(entry) if entry.leads_to(local, port) && !entry.is_ours() => None,
                Some(entry) if !entry.leads_to(local, port) => continue,
                _ => match router.add(local, port, external).await {
                    Ok(lease) => Some(lease),
                    Err(MapError::Taken) => continue,
                    Err(error) => return Err(error),
                },
            };
            return Ok(Mapping {
                port,
                external_port: external,
                external_ip: router.external_ip().await.ok(),
                lease: lease.flatten(),
                forward: match lease {
                    Some(_) => Forward::Upnp {
                        router: Box::new(router.clone()),
                    },
                    None => Forward::Existing,
                },
            });
        }
        Err(MapError::Taken)
    }
}

/// A port the router forwards to us.
#[derive(Debug, Clone)]
pub struct Mapping {
    port: u16,
    /// The port peers connect to; not always the one we asked for.
    pub external_port: u16,
    /// The router's address, if it tells.
    pub external_ip: Option<Ipv4Addr>,
    /// How long the router keeps it; `None` if it doesn't expire.
    pub lease: Option<Duration>,
    forward: Forward,
}

#[derive(Debug, Clone)]
enum Forward {
    NatPmp {
        gateway: natpmp::Gateway,
    },
    Upnp {
        router: Box<upnp::Router>,
    },
    /// Set up in the router by someone else.
    Existing,
}

impl Mapping {
    #[must_use]
    pub fn method(&self) -> Method {
        match self.forward {
            Forward::NatPmp { .. } => Method::NatPmp,
            Forward::Upnp { .. } | Forward::Existing => Method::Upnp,
        }
    }

    /// Whether the forward existed already, made by someone else.
    #[must_use]
    pub fn existed(&self) -> bool {
        matches!(self.forward, Forward::Existing)
    }

    /// Whether the router's address is confirmed to be one the internet can
    /// reach. If not (or unknown), there may be another router in front of it.
    #[must_use]
    pub fn is_public(&self) -> bool {
        self.external_ip.is_some_and(network::is_public)
    }

    /// When to call [`Mapper::map`] again to keep the forward (or notice that
    /// it's gone, if it doesn't expire).
    #[must_use]
    pub fn renew_after(&self) -> Duration {
        self.lease
            .map_or(LEASE, |lease| lease / 2)
            .clamp(Duration::from_secs(30), LEASE)
    }

    /// When to try again if renewing failed: a few times before it expires,
    /// if it expires soon.
    #[must_use]
    pub fn retry_after(&self) -> Duration {
        self.lease
            .map_or(RETRY, |lease| lease / 12)
            .clamp(Duration::from_secs(5), RETRY)
    }

    /// Whether `new` took the place of this forward, so that there's nothing
    /// left to take back. NAT-PMP knows forwards by our port: removing the old
    /// one would remove the new one.
    #[must_use]
    pub fn replaced_by(&self, new: &Self) -> bool {
        self.external_port == new.external_port
            || match (&self.forward, &new.forward) {
                (
                    Forward::NatPmp { gateway: old },
                    Forward::NatPmp {
                        gateway: new_gateway,
                    },
                ) => self.port == new.port && old.addr == new_gateway.addr,
                _ => false,
            }
    }

    /// Takes the forward back, unless it isn't ours.
    pub async fn remove(&self) {
        let result = match &self.forward {
            Forward::Existing => Ok(()),
            Forward::NatPmp { gateway } => natpmp::map(gateway, self.port, 0, Duration::ZERO)
                .await
                .map(drop),
            Forward::Upnp { router } => router.remove(self.external_port).await,
        };
        if let Err(error) = result {
            debug!(%error, "could not take back the forwarded port");
        }
    }
}

/// IPv4 only: the protocols here are, and so is Soulseek.
pub(crate) fn v4(addr: SocketAddr) -> Option<Ipv4Addr> {
    match addr.ip() {
        IpAddr::V4(ip) => Some(ip),
        IpAddr::V6(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use tokio::net::UdpSocket;

    use super::*;

    /// A VPN's gateway: forwards port 4000, then 4001 and so on, for as long
    /// as asked. Reports what it was asked for.
    async fn vpn() -> (Mapper, tokio::sync::mpsc::UnboundedReceiver<(u16, u32)>) {
        let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let gateway = Some(socket.local_addr().unwrap());
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        tokio::spawn(async move {
            let mut buf = [0; 64];
            let mut external = 4000_u16;
            loop {
                let (_, from) = socket.recv_from(&mut buf).await.unwrap();
                let mut answer = vec![0, 128 + buf[1], 0, 0, 0, 0, 0, 1];
                if buf[1] == 0 {
                    answer.extend_from_slice(&[91, 89, 1, 2]);
                } else {
                    let lease = u32::from_be_bytes(buf[8..12].try_into().unwrap());
                    let _ = tx.send((u16::from_be_bytes([buf[6], buf[7]]), lease));
                    answer.extend_from_slice(&buf[4..6]);
                    answer.extend_from_slice(&external.to_be_bytes());
                    answer.extend_from_slice(&buf[8..12]);
                    external += 1;
                }
                socket.send_to(&answer, from).await.unwrap();
            }
        });
        let mapper = Mapper {
            gateway,
            ..Mapper::vpn(None, None)
        };
        (mapper, rx)
    }

    #[tokio::test]
    async fn vpns_pick_a_port_for_a_short_time() {
        let (mapper, mut asked) = vpn().await;
        let first = mapper.map(2234).await.unwrap();
        assert_eq!(asked.recv().await, Some((0, 60)));
        assert_eq!(first.external_port, 4000);
        assert_eq!(first.renew_after(), Duration::from_secs(30));
        assert_eq!(first.retry_after(), Duration::from_secs(5));

        // Another port for the same one of ours: taking the old forward back
        // would hit the new one.
        let second = mapper.map(2234).await.unwrap();
        assert_eq!(second.external_port, 4001);
        assert!(first.replaced_by(&second));
        let other = mapper.map(2235).await.unwrap();
        assert!(!second.replaced_by(&other));
    }

    #[test]
    fn vpns_leave_the_router_alone() {
        let mapper = Mapper::vpn(Some(Ipv4Addr::new(10, 2, 0, 1)), None);
        assert_eq!(mapper.gateway, Some(([10, 2, 0, 1], 5351).into()));
        assert_eq!(mapper.ssdp, []);
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn asks_over_the_interface() {
        let (mut mapper, _asked) = vpn().await;
        mapper.interface = Some("lo".into());
        assert!(mapper.map(2234).await.is_ok());
        mapper.interface = Some("karma-none".into());
        let error = mapper.map(2234).await.unwrap_err().to_string();
        assert!(error.contains("karma-none"), "{error}");
    }
}
