//! Starting a VPN without root: desktops let their user have `NetworkManager`
//! do it.

use crate::wireguard::Tunnel;

#[cfg(target_os = "linux")]
pub use linux::NetworkManager;
#[cfg(not(target_os = "linux"))]
pub use other::NetworkManager;

#[cfg(target_os = "linux")]
mod linux {
    use std::collections::HashMap;
    use std::net::IpAddr;
    use std::time::Duration;

    use zbus::wire::DynamicDeserialize;
    use zbus::{Connection, DynamicType, OwnedObjectPath, OwnedVariant, Variant};

    use super::Tunnel;

    const SERVICE: &str = "org.freedesktop.NetworkManager";
    const ROOT: &str = "/org/freedesktop/NetworkManager";
    const SETTINGS: &str = "/org/freedesktop/NetworkManager/Settings";
    const SETTINGS_INTERFACE: &str = "org.freedesktop.NetworkManager.Settings";
    const CONNECTION_INTERFACE: &str = "org.freedesktop.NetworkManager.Settings.Connection";
    const ACTIVE_INTERFACE: &str = "org.freedesktop.NetworkManager.Connection.Active";

    /// Marks the connections we made: others are none of our business.
    const MARK: &str = "karma.vpn";

    const TIMEOUT: Duration = Duration::from_secs(10);

    /// `AddConnection2`: keep it across boots, and don't start it yet.
    const TO_DISK: u32 = 0x1;
    const BLOCK_AUTOCONNECT: u32 = 0x20;

    /// `NMActiveConnectionState`.
    const ACTIVATED: u32 = 2;
    const DEACTIVATING: u32 = 3;

    type Section<'a> = HashMap<&'a str, Variant<'a>>;
    type Saved = HashMap<String, HashMap<String, OwnedVariant>>;

    /// `NetworkManager`, where it lets us make connections without asking for
    /// a password.
    pub struct NetworkManager {
        bus: Connection,
        /// The user the connections are for, if not for everyone.
        owner: Option<String>,
    }

    impl NetworkManager {
        pub async fn connect() -> Option<Self> {
            let bus = tokio::time::timeout(TIMEOUT, Connection::system())
                .await
                .ok()?
                .ok()?;
            let mut manager = Self { bus, owner: None };
            let permissions: HashMap<String, String> = manager
                .call(ROOT, SERVICE, "GetPermissions", &())
                .await
                .ok()?;
            let may = |what: &str| {
                permissions
                    .get(&format!("org.freedesktop.NetworkManager.{what}"))
                    .is_some_and(|answer| answer == "yes")
            };
            if !may("network-control") {
                return None;
            }
            if !may("settings.modify.system") {
                if !may("settings.modify.own") {
                    return None;
                }
                manager.owner = Some(std::env::var("USER").ok().filter(|u| !u.is_empty())?);
            }
            Some(manager)
        }

        /// Names of the VPNs we made.
        pub async fn vpns(&self) -> Vec<String> {
            let mut names: Vec<String> = self
                .ours()
                .await
                .unwrap_or_default()
                .into_iter()
                .map(|(name, _)| name)
                .collect();
            names.sort_unstable();
            names.dedup();
            names
        }

        /// Makes a VPN and starts it, now and at every boot. It leaves routes
        /// and DNS alone, and replaces one of ours with the same name.
        pub async fn add(&self, name: &str, tunnel: &Tunnel) -> Result<(), String> {
            let old = self.ours().await?;
            let settings = self.settings(name, tunnel);
            let options: Section = HashMap::new();
            let (new, _): (OwnedObjectPath, HashMap<String, OwnedVariant>) = self
                .call(
                    SETTINGS,
                    SETTINGS_INTERFACE,
                    "AddConnection2",
                    &(settings, TO_DISK | BLOCK_AUTOCONNECT, options),
                )
                .await?;
            if let Err(error) = self.activate(&new).await {
                let _ = self.delete(&new).await;
                return Err(error);
            }
            for (_, old) in old.into_iter().filter(|(old, _)| old == name) {
                self.delete(&old).await?;
            }
            Ok(())
        }

        pub async fn start(&self, name: &str) -> Result<(), String> {
            let ours = self.ours().await?;
            let Some((_, path)) = ours.iter().find(|(ours, _)| ours == name) else {
                return Err(format!("Karma didn't set up a VPN {name}"));
            };
            self.activate(path).await
        }

        /// Stops a VPN of ours and forgets it, key and all.
        pub async fn remove(&self, name: &str) -> Result<(), String> {
            let mut found = false;
            for (_, path) in self.ours().await?.iter().filter(|(ours, _)| ours == name) {
                self.delete(path).await?;
                found = true;
            }
            if found {
                Ok(())
            } else {
                Err(format!("Karma didn't set up a VPN {name}"))
            }
        }

        async fn ours(&self) -> Result<Vec<(String, OwnedObjectPath)>, String> {
            let all: Vec<OwnedObjectPath> = self
                .call(SETTINGS, SETTINGS_INTERFACE, "ListConnections", &())
                .await?;
            let mut ours = Vec::new();
            for path in all {
                // It may be gone by now, or not for us to see.
                let Ok(saved) = self
                    .call::<_, Saved>(path.as_str(), CONNECTION_INTERFACE, "GetSettings", &())
                    .await
                else {
                    continue;
                };
                let marked = saved
                    .get("user")
                    .and_then(|user| user.get("data"))
                    .and_then(|data| HashMap::<String, String>::try_from(data.clone()).ok())
                    .is_some_and(|data| data.contains_key(MARK));
                let name = saved
                    .get("connection")
                    .and_then(|connection| connection.get("interface-name"))
                    .and_then(|name| String::try_from(name.clone()).ok());
                if let (true, Some(name)) = (marked, name) {
                    ours.push((name, path));
                }
            }
            Ok(ours)
        }

        fn settings<'a>(&self, name: &'a str, tunnel: &'a Tunnel) -> HashMap<&'a str, Section<'a>> {
            let mut connection: Section = HashMap::from([
                ("id", format!("Karma ({name})").into()),
                ("type", "wireguard".into()),
                ("interface-name", name.into()),
                ("autoconnect", true.into()),
            ]);
            if let Some(owner) = &self.owner {
                connection.insert("permissions", vec![format!("user:{owner}:")].into());
            }
            let peers: Vec<Section> = tunnel
                .peers
                .iter()
                .map(|peer| {
                    let mut section: Section = HashMap::from([
                        ("public-key", peer.public_key.as_str().into()),
                        ("allowed-ips", peer.allowed_ips.clone().into()),
                    ]);
                    if let Some(key) = &peer.preshared_key {
                        section.insert("preshared-key", key.as_str().into());
                        section.insert("preshared-key-flags", 0_u32.into());
                    }
                    if let Some(endpoint) = &peer.endpoint {
                        section.insert("endpoint", endpoint.as_str().into());
                    }
                    if let Some(seconds) = peer.keepalive {
                        section.insert("persistent-keepalive", u32::from(seconds).into());
                    }
                    section
                })
                .collect();
            let mut wireguard: Section = HashMap::from([
                ("private-key", tunnel.private_key.as_str().into()),
                ("peers", peers.into()),
                // Only Karma goes this way.
                ("peer-routes", false.into()),
                ("ip4-auto-default-route", 0_i32.into()),
                ("ip6-auto-default-route", 0_i32.into()),
            ]);
            if let Some(port) = tunnel.listen_port {
                wireguard.insert("listen-port", u32::from(port).into());
            }
            if let Some(mtu) = tunnel.mtu {
                wireguard.insert("mtu", mtu.into());
            }
            let ip = |wanted: fn(&IpAddr) -> bool| -> Section<'a> {
                let addresses: Vec<Section> = tunnel
                    .addresses
                    .iter()
                    .filter(|(ip, _)| wanted(ip))
                    .map(|(ip, prefix)| {
                        HashMap::from([
                            ("address", ip.to_string().into()),
                            ("prefix", u32::from(*prefix).into()),
                        ])
                    })
                    .collect();
                if addresses.is_empty() {
                    return HashMap::from([("method", "disabled".into())]);
                }
                HashMap::from([
                    ("method", "manual".into()),
                    ("address-data", addresses.into()),
                    ("never-default", true.into()),
                ])
            };
            HashMap::from([
                ("connection", connection),
                ("wireguard", wireguard),
                ("ipv4", ip(IpAddr::is_ipv4)),
                ("ipv6", ip(IpAddr::is_ipv6)),
                (
                    "user",
                    HashMap::from([(
                        "data",
                        HashMap::from([(MARK.to_owned(), "yes".to_owned())]).into(),
                    )]),
                ),
            ])
        }

        /// Starts a connection and waits until it's up.
        async fn activate(&self, connection: &OwnedObjectPath) -> Result<(), String> {
            let none = OwnedObjectPath::try_from("/").map_err(|e| e.to_string())?;
            let active: OwnedObjectPath = self
                .call(
                    ROOT,
                    SERVICE,
                    "ActivateConnection",
                    &(connection, &none, &none),
                )
                .await?;
            let wait = async {
                loop {
                    let state: Result<OwnedVariant, String> = self
                        .call(
                            active.as_str(),
                            "org.freedesktop.DBus.Properties",
                            "Get",
                            &(ACTIVE_INTERFACE, "State"),
                        )
                        .await;
                    match state.ok().and_then(|state| u32::try_from(state).ok()) {
                        Some(ACTIVATED) => return Ok(()),
                        Some(state) if state < DEACTIVATING => {}
                        // It goes away once it failed.
                        _ => return Err("the connection didn't come up".to_owned()),
                    }
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            };
            tokio::time::timeout(TIMEOUT, wait)
                .await
                .unwrap_or_else(|_| Err("the connection takes too long to come up".to_owned()))
        }

        async fn delete(&self, connection: &OwnedObjectPath) -> Result<(), String> {
            self.call(connection.as_str(), CONNECTION_INTERFACE, "Delete", &())
                .await
        }

        async fn call<B, R>(
            &self,
            path: &str,
            interface: &str,
            method: &str,
            body: &B,
        ) -> Result<R, String>
        where
            B: serde::Serialize + DynamicType,
            R: for<'d> DynamicDeserialize<'d>,
        {
            let call = self
                .bus
                .call_method(Some(SERVICE), path, Some(interface), method, body);
            let reply = tokio::time::timeout(TIMEOUT, call)
                .await
                .map_err(|_| "NetworkManager doesn't answer".to_owned())?
                .map_err(|error| match error {
                    zbus::Error::MethodError(_, Some(message), _) => message,
                    error => error.to_string(),
                })?;
            reply.body().deserialize().map_err(|e| e.to_string())
        }
    }
}

#[cfg(not(target_os = "linux"))]
mod other {
    use std::convert::Infallible;

    use super::Tunnel;

    /// There's none here.
    pub struct NetworkManager(Infallible);

    #[allow(clippy::unused_async, reason = "the same as on Linux")]
    impl NetworkManager {
        pub async fn connect() -> Option<Self> {
            None
        }

        pub async fn vpns(&self) -> Vec<String> {
            match self.0 {}
        }

        pub async fn add(&self, _: &str, _: &Tunnel) -> Result<(), String> {
            match self.0 {}
        }

        pub async fn start(&self, _: &str) -> Result<(), String> {
            match self.0 {}
        }

        pub async fn remove(&self, _: &str) -> Result<(), String> {
            match self.0 {}
        }
    }
}
