//! Having the router forward our listening port.

use std::net::Ipv4Addr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use karma_api as api;
use karma_portmap::{MapError, Mapper, Mapping, Method};
use karma_proto::server::ServerRequest;
use tokio::sync::watch;
use tokio::time::Instant;
use tracing::{debug, info, warn};

use super::{Daemon, lock, unix_now};

/// Pause before asking a router again that didn't open the port. It may be
/// restarting, or someone changes its settings.
const RETRY: Duration = Duration::from_secs(300);

/// How long shutting down waits for the router to take a forward back.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(3);

/// Overall upper bound on one port-mapping attempt (NAT-PMP + UPnP).
const MAP_TIMEOUT: Duration = Duration::from_secs(30);

pub(super) struct Ports {
    enabled: AtomicBool,
    /// The port to have forwarded, and by whom.
    wanted: watch::Sender<Option<(u16, Mapper)>>,
    state: Mutex<api::PortMapping>,
    /// Port peers have to connect to, if it's not the one we listen on.
    external: Mutex<Option<u16>>,
    /// Our address as the Soulseek server sees it.
    own_ip: Mutex<Option<Ipv4Addr>>,
    /// Whether there's a forward of ours to take back.
    held: watch::Sender<bool>,
}

impl Ports {
    pub(super) fn new(enabled: bool) -> Self {
        Self {
            enabled: AtomicBool::new(enabled),
            wanted: watch::Sender::new(None),
            state: Mutex::new(idle(enabled)),
            external: Mutex::new(None),
            own_ip: Mutex::new(None),
            held: watch::Sender::new(false),
        }
    }

    pub(super) fn is_enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }

    pub(super) fn state(&self) -> api::PortMapping {
        lock(&self.state).clone()
    }

    fn want(&self, port: Option<(u16, Mapper)>) {
        self.wanted.send_if_modified(|wanted| {
            let changed = *wanted != port;
            *wanted = port;
            changed
        });
    }
}

/// The state without anything forwarded.
fn idle(enabled: bool) -> api::PortMapping {
    if enabled {
        api::PortMapping::Pending
    } else {
        api::PortMapping::Disabled
    }
}

impl Daemon {
    /// Who opens our port: the VPN if we use one, or else the router.
    pub(super) fn mapper(&self) -> Mapper {
        let options = self.runtime.options();
        if options.interface.is_some() || options.nat_pmp_gateway.is_some() {
            Mapper::vpn(options.nat_pmp_gateway, options.interface)
        } else {
            self.config.mapper.clone()
        }
    }

    /// Whether to have the port opened. Not if there's nobody to ask: then the
    /// VPN's port is fixed, or there is none.
    fn asks_for_port(&self) -> bool {
        let mapper = self.mapper();
        self.ports.is_enabled() && !(mapper.vpn && mapper.gateway.is_none())
    }

    /// Takes the forwarded port back until we connect anew.
    pub(super) fn release_port(&self) {
        *lock(&self.ports.state) = idle(self.asks_for_port());
        self.ports.want(None);
    }

    /// We're connected and listen on `port`.
    pub(super) fn listening(&self, port: u16, own_ip: Ipv4Addr) {
        *lock(&self.ports.own_ip) = Some(own_ip);
        if self.asks_for_port() {
            self.ports.want(Some((port, self.mapper())));
            // The login announced the port we listen on.
            self.announce_port();
        }
    }

    /// Turns forwarding on or off.
    pub(super) fn set_port_mapping(&self, enabled: bool) {
        if self.ports.enabled.swap(enabled, Ordering::Relaxed) == enabled {
            return;
        }
        let port = lock(&self.connection).1;
        let asks = self.asks_for_port();
        *lock(&self.ports.state) = idle(asks);
        self.ports
            .want(port.filter(|_| asks).map(|port| (port, self.mapper())));
        self.publish(api::Event::Status(self.status()));
    }

    /// Takes the forwarded port back before the daemon ends.
    pub async fn close_port(&self) {
        self.ports.want(None);
        let mut held = self.ports.held.subscribe();
        let _ = tokio::time::timeout(CLOSE_TIMEOUT, held.wait_for(|held| !held)).await;
    }

    /// Keeps the wanted port forwarded.
    pub(super) async fn forward_port(self: Arc<Self>) {
        let mut wanted = self.ports.wanted.subscribe();
        let mut mapping: Option<Mapping> = None;
        let mut mapped_by: Option<Mapper> = None;
        // When it expires unless renewed, if that's soon.
        let mut expires: Option<Instant> = None;
        loop {
            let port = wanted.borrow_and_update().clone();
            let Some((port, mapper)) = port else {
                self.timers.set_port_mapping(None);
                if let Some(mapping) = mapping.take() {
                    self.unmap(&mapping).await;
                }
                self.set_port_state(idle(self.asks_for_port()));
                if wanted.changed().await.is_err() {
                    return;
                }
                continue;
            };
            self.timers.set_port_mapping(None);
            if mapped_by.as_ref() != Some(&mapper) {
                if let Some(old) = mapping.take() {
                    self.unmap(&old).await;
                }
                expires = None;
                mapped_by = Some(mapper.clone());
            }
            // Also renews a forward we have; abort promptly if port mapping is
            // turned off or the daemon is shutting down.
            let mapped = tokio::select! {
                result = tokio::time::timeout(MAP_TIMEOUT, mapper.map(port)) => {
                    result.unwrap_or_else(|_| Err(MapError::Failed("timed out asking the router".into())))
                }
                changed = wanted.changed() => {
                    if changed.is_err() {
                        return;
                    }
                    continue;
                }
            };
            let (again, kind) = match mapped {
                Ok(new) => {
                    if let Some(old) = mapping.take()
                        && !old.replaced_by(&new)
                    {
                        old.remove().await;
                    }
                    let again = new.renew_after();
                    expires = (new.retry_after() < RETRY)
                        .then_some(new.lease)
                        .flatten()
                        .map(|lease| Instant::now() + lease);
                    self.ports.held.send_replace(!new.existed());
                    self.mapped(port, &new);
                    mapping = Some(new);
                    (again, "renew")
                }
                Err(error) => {
                    // A forward we had stays to be taken back: the router
                    // may just not answer right now.
                    if expires.is_some_and(|at| Instant::now() < at) {
                        debug!(port, %error, "could not renew the forwarded port yet");
                    } else {
                        self.not_mapped(port, &error);
                    }
                    (
                        mapping.as_ref().map_or(RETRY, Mapping::retry_after),
                        "retry",
                    )
                }
            };
            self.timers
                .set_port_mapping(Some((unix_now().saturating_add(again.as_secs()), kind)));
            tokio::select! {
                () = tokio::time::sleep(again) => {}
                changed = wanted.changed() => if changed.is_err() {
                    self.timers.set_port_mapping(None);
                    return;
                },
            }
            self.timers.set_port_mapping(None);
        }
    }

    fn mapped(&self, port: u16, mapping: &Mapping) {
        let own_ip = *lock(&self.ports.own_ip);
        // With a second router, or a VPN, the server sees us elsewhere.
        let same = mapping
            .external_ip
            .zip(own_ip)
            .is_none_or(|(router, server)| router == server);
        let state = api::PortMapping::Open {
            method: match mapping.method() {
                Method::Upnp => api::PortMethod::Upnp,
                Method::NatPmp => api::PortMethod::NatPmp,
            },
            port: mapping.external_port,
            existing: mapping.existed(),
            reachable: mapping.is_public() && same,
        };
        if self.ports.state() != state {
            info!(port, external = mapping.external_port, method = ?mapping.method(),
                existing = mapping.existed(), "the router forwards our port");
        }
        self.set_external((mapping.external_port != port).then_some(mapping.external_port));
        self.set_port_state(state);
    }

    fn not_mapped(&self, port: u16, error: &MapError) {
        let reason = match error {
            MapError::NoRouter => api::PortFailure::NoRouter,
            MapError::Refused => api::PortFailure::Refused,
            MapError::Taken => api::PortFailure::Taken,
            MapError::Failed(_) => api::PortFailure::Other,
        };
        let state = api::PortMapping::Closed {
            reason,
            detail: error.to_string(),
        };
        if self.ports.state() == state {
            debug!(port, %error, "the router still doesn't forward our port");
        } else {
            warn!(port, %error, "the router doesn't forward our port");
        }
        self.set_external(None);
        self.set_port_state(state);
    }

    async fn unmap(&self, mapping: &Mapping) {
        mapping.remove().await;
        if !mapping.existed() {
            info!(
                external = mapping.external_port,
                "took back the forwarded port"
            );
        }
        self.set_external(None);
        self.ports.held.send_replace(false);
    }

    fn set_port_state(&self, state: api::PortMapping) {
        {
            let mut current = lock(&self.ports.state);
            if *current == state {
                return;
            }
            *current = state;
        }
        self.publish(api::Event::Status(self.status()));
    }

    fn set_external(&self, external: Option<u16>) {
        let before = std::mem::replace(&mut *lock(&self.ports.external), external);
        if before != external {
            self.announce_port();
        }
    }

    /// Tells the server which port peers have to use, and listens there.
    fn announce_port(&self) {
        let Ok(client) = self.client() else {
            return;
        };
        let external = *lock(&self.ports.external);
        // Routers hand connections over on the port we listen on; VPNs may
        // leave them on the one they assigned.
        let second = external.filter(|_| self.mapper().vpn);
        if let Err(error) = client.session().also_listen(second) {
            warn!(port = second, %error, "could not listen on the VPN's port");
        }
        let port = external.unwrap_or(client.session().listen_port());
        let _ = client.session().send(ServerRequest::SetWaitPort {
            port: u32::from(port),
        });
    }
}
