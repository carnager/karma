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
        }
    }

    /// Finds nothing, for tests.
    #[must_use]
    pub fn nowhere() -> Self {
        Self {
            gateway: None,
            ssdp: Vec::new(),
            wait: Duration::ZERO,
        }
    }

    /// Has the router forward `port` to this machine.
    pub async fn map(&self, port: u16) -> Result<Mapping, MapError> {
        let mut error = MapError::NoRouter;
        if let Some(gateway) = self.gateway {
            match natpmp::map(gateway, port, port, LEASE).await {
                Ok(mapped) => {
                    return Ok(Mapping {
                        port,
                        external_port: mapped.external_port,
                        external_ip: natpmp::external_ip(gateway).await.ok(),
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
        gateway: SocketAddr,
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

    /// Takes the forward back, unless it isn't ours.
    pub async fn remove(&self) {
        let result = match &self.forward {
            Forward::Existing => Ok(()),
            Forward::NatPmp { gateway } => natpmp::map(*gateway, self.port, 0, Duration::ZERO)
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
