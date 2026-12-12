//! UPnP: finding routers (SSDP) and having them forward ports (SOAP).

use std::collections::HashSet;
use std::io;
use std::net::{Ipv4Addr, SocketAddr};
use std::time::Duration;

use socket2::{Domain, Protocol, Socket, Type};
use tokio::net::UdpSocket;
use tracing::debug;

use crate::http::{self, Url};
use crate::{DESCRIPTION, LEASE, MapError, xml};

pub(crate) const GROUP: Ipv4Addr = Ipv4Addr::new(239, 255, 255, 250);
pub(crate) const PORT: u16 = 1900;

/// Routers asked for their description.
const MAX_ROUTERS: usize = 8;

/// Maximum WAN connection services accepted from one router description.
const MAX_SERVICES_PER_ROUTER: usize = 4;

/// Maximum total WAN connection services tried across all discovered routers.
const MAX_TOTAL_SERVICES: usize = 8;

/// How long to keep listening once a router answered.
const SETTLE: Duration = Duration::from_millis(500);

const DEVICES: [&str; 2] = [
    "urn:schemas-upnp-org:device:InternetGatewayDevice:1",
    "urn:schemas-upnp-org:device:InternetGatewayDevice:2",
];

/// Services that forward ports, without their version.
const SERVICES: [&str; 2] = [
    "urn:schemas-upnp-org:service:WANIPConnection:",
    "urn:schemas-upnp-org:service:WANPPPConnection:",
];

/// SOAP errors with a meaning to us.
mod code {
    /// The router only allows some (or no) devices to open ports.
    pub const NOT_AUTHORIZED: u32 = 606;
    pub const NO_SUCH_ENTRY: u32 = 714;
    /// The external port is taken.
    pub const CONFLICT: u32 = 718;
    /// Leases have to be unlimited.
    pub const ONLY_PERMANENT: u32 = 725;
}

/// A router's port forwarding service.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Router {
    control: Url,
    /// Service type with its version.
    service: String,
    name: String,
}

/// A forward in the router.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Entry {
    client: Option<Ipv4Addr>,
    port: Option<u16>,
    enabled: bool,
    description: String,
}

impl Entry {
    pub(crate) fn leads_to(&self, ip: Ipv4Addr, port: u16) -> bool {
        self.enabled && self.client == Some(ip) && self.port == Some(port)
    }

    pub(crate) fn is_ours(&self) -> bool {
        self.description == DESCRIPTION
    }
}

/// Asks `targets` for routers and reads their descriptions.
pub(crate) async fn find(targets: &[SocketAddr], wait: Duration) -> Vec<Router> {
    if targets.is_empty() {
        return Vec::new();
    }
    let locations = match discover(targets, wait).await {
        Ok(locations) => locations,
        Err(error) => {
            debug!(%error, "could not look for UPnP routers");
            return Vec::new();
        }
    };
    let mut routers: Vec<Router> = Vec::new();
    for location in locations {
        if routers.len() >= MAX_TOTAL_SERVICES {
            break;
        }
        match http::get(&location).await {
            Ok(response) if response.status == 200 => {
                for router in describe(&location, &response.body)
                    .into_iter()
                    .take(MAX_SERVICES_PER_ROUTER)
                {
                    if routers.len() >= MAX_TOTAL_SERVICES {
                        break;
                    }
                    if !routers.contains(&router) {
                        routers.push(router);
                    }
                }
            }
            Ok(response) => debug!(status = response.status, "no router description"),
            Err(error) => debug!(%error, "no router description"),
        }
    }
    routers
}

/// Sends the search and collects where routers describe themselves.
async fn discover(targets: &[SocketAddr], wait: Duration) -> io::Result<Vec<Url>> {
    let socket = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    socket.set_nonblocking(true)?;
    // Keeps the search in the local network.
    socket.set_multicast_ttl_v4(2)?;
    if let Some(router) = targets.iter().find(|t| !t.ip().is_multicast())
        && let Ok(local) = crate::network::local_ip(*router)
    {
        // With several networks, search in the router's.
        socket.set_multicast_if_v4(&local)?;
    }
    socket.bind(&SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0)).into())?;
    let socket = UdpSocket::from_std(socket.into())?;

    // Datagrams get lost; ask twice.
    for _ in 0..2 {
        for target in targets {
            for device in DEVICES {
                let search = format!(
                    "M-SEARCH * HTTP/1.1\r\nHOST: {GROUP}:{PORT}\r\n\
                     MAN: \"ssdp:discover\"\r\nMX: 2\r\nST: {device}\r\n\r\n"
                );
                if let Err(error) = socket.send_to(search.as_bytes(), target).await {
                    debug!(%error, %target, "could not send a UPnP search");
                }
            }
        }
    }
    let gateway_ip = targets
        .iter()
        .find(|t| !t.ip().is_multicast())
        .map(SocketAddr::ip);
    let mut deadline = tokio::time::Instant::now() + wait;
    let mut locations = Vec::new();
    let mut seen_ips = HashSet::new();
    let mut buf = [0; 2048];
    while locations.len() < MAX_ROUTERS {
        let Ok(received) = tokio::time::timeout_at(deadline, socket.recv_from(&mut buf)).await
        else {
            break;
        };
        let Ok((len, from)) = received else {
            continue; // somebody doesn't listen there
        };
        // If we know the default gateway, ignore spoofed replies from other LAN hosts.
        if let Some(gw) = gateway_ip
            && from.ip() != gw
        {
            continue;
        }
        let answer = String::from_utf8_lossy(&buf[..len]);
        // A device speaks for itself only.
        let Some(url) = location(&answer).filter(|url| url.addr.ip() == from.ip()) else {
            continue;
        };
        if seen_ips.insert(from.ip()) {
            locations.push(url);
            deadline = deadline.min(tokio::time::Instant::now() + SETTLE);
        }
    }
    // The same order every time.
    locations.sort_by(|a, b| (a.addr, &a.path).cmp(&(b.addr, &b.path)));
    Ok(locations)
}

fn location(answer: &str) -> Option<Url> {
    if !answer.starts_with("HTTP/1.1 200") {
        return None;
    }
    let value = answer.lines().find_map(|line| {
        let (key, value) = line.split_once(':')?;
        key.trim().eq_ignore_ascii_case("location").then_some(value)
    })?;
    Url::parse(value)
}

/// The port forwarding services in a device description.
fn describe(location: &Url, description: &str) -> Vec<Router> {
    let base = xml::text(description, "URLBase")
        .and_then(|base| location.join(&base))
        .unwrap_or_else(|| location.clone());
    let name = xml::text(description, "friendlyName").unwrap_or_default();
    xml::elements(description, "service")
        .into_iter()
        .filter_map(|service| {
            let kind = xml::text(service, "serviceType")?;
            let version = SERVICES.iter().find_map(|s| kind.strip_prefix(s))?;
            // Goes into requests as it is.
            version.parse::<u8>().ok()?;
            Some(Router {
                control: base.join(&xml::text(service, "controlURL")?)?,
                service: kind,
                name: name.clone(),
            })
        })
        .collect()
}

enum CallError {
    /// The router's error code.
    Code(u32, String),
    Other(String),
}

impl From<CallError> for MapError {
    fn from(error: CallError) -> Self {
        match error {
            CallError::Code(code::NOT_AUTHORIZED, _) => Self::Refused,
            CallError::Code(code::CONFLICT, _) => Self::Taken,
            CallError::Code(code, text) if text.is_empty() => {
                Self::Failed(format!("the router reported error {code}"))
            }
            CallError::Code(code, text) => {
                Self::Failed(format!("the router reported error {code}: {text}"))
            }
            CallError::Other(text) => Self::Failed(text),
        }
    }
}

impl Router {
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    pub(crate) fn addr(&self) -> SocketAddr {
        self.control.addr
    }

    async fn call(&self, action: &str, arguments: &[(&str, &str)]) -> Result<String, CallError> {
        use std::fmt::Write as _;
        let service = &self.service;
        let mut body = format!(
            "<?xml version=\"1.0\"?>\r\n\
             <s:Envelope xmlns:s=\"http://schemas.xmlsoap.org/soap/envelope/\" \
             s:encodingStyle=\"http://schemas.xmlsoap.org/soap/encoding/\">\
             <s:Body><u:{action} xmlns:u=\"{service}\">"
        );
        for (name, value) in arguments {
            // Values are numbers, addresses and our own name: nothing to escape.
            let _ = write!(body, "<{name}>{value}</{name}>");
        }
        let _ = write!(body, "</u:{action}></s:Body></s:Envelope>\r\n");
        let response = http::post(&self.control, &format!("{service}#{action}"), &body)
            .await
            .map_err(|e| CallError::Other(e.to_string()))?;
        if let Some(code) = xml::text(&response.body, "errorCode").and_then(|c| c.parse().ok()) {
            let text = xml::text(&response.body, "errorDescription").unwrap_or_default();
            return Err(CallError::Code(code, text.chars().take(100).collect()));
        }
        if response.status != 200 {
            return Err(CallError::Other(format!(
                "the router answered with HTTP status {}",
                response.status
            )));
        }
        Ok(response.body)
    }

    /// The forward of an external port, if there is one.
    pub(crate) async fn lookup(&self, external: u16) -> Result<Option<Entry>, MapError> {
        let port = external.to_string();
        let arguments = [
            ("NewRemoteHost", ""),
            ("NewExternalPort", port.as_str()),
            ("NewProtocol", "TCP"),
        ];
        let answer = match self.call("GetSpecificPortMappingEntry", &arguments).await {
            Ok(answer) => answer,
            Err(CallError::Code(code::NO_SUCH_ENTRY, _)) => return Ok(None),
            // Not every router tells, or says the right thing if there's
            // none. Adding will show whether it's taken.
            Err(CallError::Code(code, _)) if code != code::NOT_AUTHORIZED => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        let get = |name| xml::text(&answer, name);
        Ok(Some(Entry {
            client: get("NewInternalClient").and_then(|ip| ip.parse().ok()),
            port: get("NewInternalPort").and_then(|port| port.parse().ok()),
            enabled: get("NewEnabled").is_none_or(|v| v == "1" || v.eq_ignore_ascii_case("true")),
            description: get("NewPortMappingDescription").unwrap_or_default(),
        }))
    }

    /// Forwards `external` to `port` at `local`. Returns how long it lasts;
    /// `None` if it doesn't expire.
    pub(crate) async fn add(
        &self,
        local: Ipv4Addr,
        port: u16,
        external: u16,
    ) -> Result<Option<Duration>, MapError> {
        match self.add_for(local, port, external, LEASE).await {
            Ok(()) => Ok(Some(LEASE)),
            Err(CallError::Code(code::ONLY_PERMANENT, _)) => {
                self.add_for(local, port, external, Duration::ZERO).await?;
                Ok(None)
            }
            Err(error) => Err(error.into()),
        }
    }

    async fn add_for(
        &self,
        local: Ipv4Addr,
        port: u16,
        external: u16,
        lease: Duration,
    ) -> Result<(), CallError> {
        let (port, external) = (port.to_string(), external.to_string());
        let (local, lease) = (local.to_string(), lease.as_secs().to_string());
        let arguments = [
            ("NewRemoteHost", ""),
            ("NewExternalPort", external.as_str()),
            ("NewProtocol", "TCP"),
            ("NewInternalPort", port.as_str()),
            ("NewInternalClient", local.as_str()),
            ("NewEnabled", "1"),
            ("NewPortMappingDescription", DESCRIPTION),
            ("NewLeaseDuration", lease.as_str()),
        ];
        self.call("AddPortMapping", &arguments).await.map(drop)
    }

    pub(crate) async fn remove(&self, external: u16) -> Result<(), MapError> {
        let port = external.to_string();
        let arguments = [
            ("NewRemoteHost", ""),
            ("NewExternalPort", port.as_str()),
            ("NewProtocol", "TCP"),
        ];
        match self.call("DeletePortMapping", &arguments).await {
            Ok(_) | Err(CallError::Code(code::NO_SUCH_ENTRY, _)) => Ok(()),
            Err(error) => Err(error.into()),
        }
    }

    pub(crate) async fn external_ip(&self) -> Result<Ipv4Addr, MapError> {
        let answer = self.call("GetExternalIPAddress", &[]).await?;
        xml::text(&answer, "NewExternalIPAddress")
            .and_then(|ip| ip.parse().ok())
            .ok_or_else(|| MapError::Failed("the router doesn't tell its address".into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locations() {
        let answer = "HTTP/1.1 200 OK\r\nCache-Control: max-age=1800\r\n\
                      Location: http://192.168.0.1:49000/igddesc.xml\r\n\r\n";
        assert_eq!(location(answer).unwrap().addr.port(), 49000);
        assert_eq!(
            location("NOTIFY * HTTP/1.1\r\nLocation: http://1.2.3.4/\r\n"),
            None
        );
        assert_eq!(location("HTTP/1.1 200 OK\r\n\r\n"), None);
    }

    #[test]
    fn descriptions() {
        let location = Url::parse("http://192.168.0.1:49000/igddesc.xml").unwrap();
        let fritz = include_str!("../tests/fixtures/fritzbox.xml");
        let routers = describe(&location, fritz);
        assert_eq!(routers.len(), 1);
        assert_eq!(
            routers[0].service,
            "urn:schemas-upnp-org:service:WANIPConnection:1"
        );
        assert_eq!(routers[0].control.path, "/igdupnp/control/WANIPConn1");

        // A description can't send us somewhere else, or sneak in headers.
        let evil = |service: &str, control: &str| {
            let xml = format!(
                "<service><serviceType>{service}</serviceType>\
                 <controlURL>{control}</controlURL></service>"
            );
            describe(&location, &xml)
        };
        let service = "urn:schemas-upnp-org:service:WANPPPConnection:1";
        assert_eq!(evil(service, "/ok").len(), 1);
        assert_eq!(evil(service, "http://10.0.0.1/x"), []);
        assert_eq!(evil(&format!("{service}\"\r\nX: y"), "/ok"), []);
        assert_eq!(evil("urn:other:1", "/ok"), []);
    }
}
