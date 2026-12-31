//! Makes a VPN provider's `WireGuard` config one that only Karma uses.
//!
//! As they come, these configs send everything on the machine through the
//! VPN. Starting it needs `NetworkManager`'s help, or root: then that's left
//! to the user.

use std::fmt::Write as _;
use std::io::Write as _;
use std::net::{IpAddr, Ipv4Addr};
use std::path::{Path, PathBuf};

use karma_config::Config;

pub use crate::network_manager::NetworkManager;

/// What the interface is called unless the user has a name for it.
const DEFAULT_NAME: &str = "karma0";

/// Where Proton VPN's servers answer NAT-PMP.
const PROTON_GATEWAY: Ipv4Addr = Ipv4Addr::new(10, 2, 0, 1);

/// Where Linux lists them.
const INTERFACES: &str = "/sys/class/net";

/// Commands `wg-quick` runs as root.
const HOOKS: [&str; 4] = ["PreUp", "PostUp", "PreDown", "PostDown"];

#[derive(Debug, PartialEq, Eq)]
struct Fixed {
    text: String,
    ports: Ports,
    /// Lines with commands, which may touch more than Karma.
    hooks: Vec<String>,
    /// Whether the VPN takes everything we send it.
    whole_internet: bool,
}

/// What the config says about port forwarding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ports {
    /// Proton's, on.
    NatPmp,
    /// Proton's, off.
    Off,
    Unknown,
}

/// Splits `Key = value`.
fn setting(line: &str) -> Option<(&str, &str)> {
    let line = line.split('#').next().unwrap_or_default();
    let (key, value) = line.split_once('=')?;
    Some((key.trim(), value.trim()))
}

/// Keeps the system's routes and DNS as they are; the rest of the config
/// stays.
fn fix(text: &str) -> Result<Fixed, String> {
    let mut fixed = Fixed {
        text: String::new(),
        ports: Ports::Unknown,
        hooks: Vec::new(),
        whole_internet: false,
    };
    let mut section = String::new();
    let (mut private_key, mut public_key) = (false, false);
    let mut allowed: Vec<&str> = Vec::new();
    for line in text.trim_start_matches('\u{feff}').lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            section = trimmed.to_ascii_lowercase();
            let _ = writeln!(fixed.text, "{line}");
            if section == "[interface]" {
                fixed.text.push_str("Table = off\n");
            }
            continue;
        }
        // Proton notes what was chosen on the website.
        if let Some(note) = trimmed.strip_prefix('#') {
            let note = note.to_ascii_lowercase();
            if let Some((key, value)) = note.split_once('=')
                && key.contains("nat-pmp")
            {
                fixed.ports = if value.trim() == "on" {
                    Ports::NatPmp
                } else {
                    Ports::Off
                };
            }
        }
        if let Some((key, value)) = setting(trimmed) {
            let is = |name: &str| key.eq_ignore_ascii_case(name);
            if section == "[interface]" {
                if is("DNS") || is("Table") {
                    continue;
                }
                private_key |= is("PrivateKey") && !value.is_empty();
                if HOOKS.iter().any(|hook| is(hook)) {
                    fixed.hooks.push(trimmed.to_owned());
                }
            } else if section == "[peer]" {
                public_key |= is("PublicKey") && !value.is_empty();
                if is("AllowedIPs") {
                    allowed.extend(value.split(',').map(str::trim));
                }
            }
        }
        let _ = writeln!(fixed.text, "{line}");
    }
    if !private_key || !public_key {
        return Err("this is no WireGuard config with a private key and a peer".into());
    }
    fixed.whole_internet = allowed.contains(&"0.0.0.0/0")
        || (allowed.contains(&"0.0.0.0/1") && allowed.contains(&"128.0.0.0/1"));
    Ok(fixed)
}

/// The names `wg-quick` takes.
fn is_name(name: &str) -> bool {
    (1..=15).contains(&name.len())
        && name != "."
        && name != ".."
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "_=+.-".contains(c))
}

/// What a config says about the tunnel itself.
#[derive(Debug, PartialEq, Eq)]
pub struct Tunnel {
    pub private_key: String,
    pub addresses: Vec<(IpAddr, u8)>,
    pub listen_port: Option<u16>,
    pub mtu: Option<u32>,
    pub peers: Vec<Peer>,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Peer {
    pub public_key: String,
    pub preshared_key: Option<String>,
    pub endpoint: Option<String>,
    pub allowed_ips: Vec<String>,
    pub keepalive: Option<u16>,
}

fn tunnel(text: &str) -> Result<Tunnel, String> {
    let mut tunnel = Tunnel {
        private_key: String::new(),
        addresses: Vec::new(),
        listen_port: None,
        mtu: None,
        peers: Vec::new(),
    };
    let mut in_peer = false;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_peer = line.eq_ignore_ascii_case("[peer]");
            if in_peer {
                tunnel.peers.push(Peer::default());
            }
            continue;
        }
        let Some((key, value)) = setting(line) else {
            continue;
        };
        let bad = |_| format!("{key} = {value} makes no sense");
        let list = || value.split(',').map(str::trim).filter(|v| !v.is_empty());
        let peer = tunnel.peers.last_mut().filter(|_| in_peer);
        match (key.to_ascii_lowercase().as_str(), peer) {
            ("privatekey", None) => value.clone_into(&mut tunnel.private_key),
            ("address", None) => {
                for address in list() {
                    tunnel.addresses.push(
                        parse_address(address).ok_or_else(|| format!("{address} is no address"))?,
                    );
                }
            }
            ("listenport", None) => tunnel.listen_port = Some(value.parse().map_err(bad)?),
            ("mtu", None) => tunnel.mtu = Some(value.parse().map_err(bad)?),
            ("publickey", Some(peer)) => value.clone_into(&mut peer.public_key),
            ("presharedkey", Some(peer)) => peer.preshared_key = Some(value.to_owned()),
            ("endpoint", Some(peer)) => peer.endpoint = Some(value.to_owned()),
            ("allowedips", Some(peer)) => peer.allowed_ips.extend(list().map(str::to_owned)),
            ("persistentkeepalive", Some(peer)) if !value.eq_ignore_ascii_case("off") => {
                peer.keepalive = Some(value.parse().map_err(bad)?);
            }
            _ => {}
        }
    }
    let keys = tunnel
        .peers
        .iter()
        .flat_map(|peer| std::iter::once(&peer.public_key).chain(&peer.preshared_key));
    if !std::iter::once(&tunnel.private_key)
        .chain(keys)
        .all(|key| is_key(key))
    {
        return Err("a key in the config is broken".into());
    }
    if tunnel.addresses.is_empty() {
        return Err("the config has no Address".into());
    }
    Ok(tunnel)
}

/// 32 bytes in base64.
fn is_key(text: &str) -> bool {
    text.len() == 44
        && text.strip_suffix('=').is_some_and(|text| {
            text.chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '+' || c == '/')
        })
}

/// An address, maybe with the length of its network.
fn parse_address(text: &str) -> Option<(IpAddr, u8)> {
    let (ip, prefix) = match text.split_once('/') {
        Some((ip, prefix)) => (ip, Some(prefix)),
        None => (text, None),
    };
    let ip: IpAddr = ip.parse().ok()?;
    let most = if ip.is_ipv4() { 32 } else { 128 };
    let prefix = prefix.map_or(Some(most), |prefix| prefix.parse().ok())?;
    (prefix <= most).then_some((ip, prefix))
}

/// A VPN for Karma.
pub struct Vpn {
    /// Name of its network interface.
    pub interface: String,
    /// Whom to ask for a port, if the config tells.
    pub gateway: Option<Ipv4Addr>,
    /// What to know about it, for people.
    pub notes: Vec<String>,
    /// Shell commands that install and start it; none if it's up already.
    pub commands: Vec<String>,
    made: Made,
}

enum Made {
    /// The config, for the commands.
    File(PathBuf),
    Connection(NetworkManager),
}

impl Vpn {
    /// Takes back what [`install`] did.
    pub async fn undo(&self) {
        match &self.made {
            Made::File(file) => _ = std::fs::remove_file(file),
            Made::Connection(manager) => _ = manager.remove(&self.interface).await,
        }
    }
}

/// Makes a VPN only Karma uses from a config, if `manager` can, or else
/// writes what's needed next to Karma's config file. `configured` is the
/// interface Karma uses now: it's fine to replace, others aren't.
pub async fn install(
    text: &str,
    name: Option<&str>,
    configured: Option<&str>,
    config_path: &Path,
    manager: Option<NetworkManager>,
) -> Result<Vpn, String> {
    let name = name.unwrap_or(DEFAULT_NAME);
    if !is_name(name) {
        return Err(format!(
            "{name:?} can't be the name of the VPN: up to 15 letters, digits and _=+.- are fine"
        ));
    }
    let fixed = fix(text)?;
    let tunnel = tunnel(text)?;
    let exists = Path::new(INTERFACES).join(name).exists();
    let ours = match &manager {
        Some(manager) => manager.vpns().await.iter().any(|vpn| vpn == name),
        None => false,
    };
    if exists && !ours && configured != Some(name) {
        return Err(format!(
            "there is a network interface {name} already; choose another name for the VPN"
        ));
    }
    let mut vpn = Vpn {
        interface: name.to_owned(),
        gateway: (fixed.ports == Ports::NatPmp).then_some(PROTON_GATEWAY),
        notes: notes(&fixed),
        commands: Vec::new(),
        made: Made::File(target(config_path, name).map_err(|e| e.to_string())?),
    };
    // One that wg-quick started stays with it.
    if let Some(manager) = manager.filter(|_| ours || !exists) {
        match manager.add(name, &tunnel).await {
            Ok(()) => {
                if !fixed.hooks.is_empty() {
                    vpn.notes.push(format!(
                        "This config comes with commands, which are left out: {}",
                        fixed.hooks.join("; ")
                    ));
                }
                vpn.made = Made::Connection(manager);
                return Ok(vpn);
            }
            Err(error) => vpn
                .notes
                .push(format!("NetworkManager couldn't start the VPN: {error}")),
        }
    }
    if !fixed.hooks.is_empty() {
        vpn.notes.push(format!(
            "This config runs commands as root, which may affect everything on the machine. \
             Remove them if you don't need them: {}",
            fixed.hooks.join("; ")
        ));
    }
    if let Made::File(file) = &vpn.made {
        write_private(file, &fixed.text).map_err(|e| format!("{}: {e}", file.display()))?;
        let path = quoted(file);
        vpn.commands = vec![
            format!("sudo install -m600 {path} /etc/wireguard/{name}.conf && rm {path}"),
            format!("sudo systemctl enable wg-quick@{name}"),
            format!("sudo systemctl restart wg-quick@{name}"),
        ];
    }
    Ok(vpn)
}

/// `karmad vpn`: installs the VPN, points Karma's config file to it, and
/// tells what's left to do.
pub async fn set_up(
    source: &Path,
    name: Option<&str>,
    config_path: &Path,
    manager: Option<NetworkManager>,
) -> Result<String, String> {
    let in_file = |path: &Path, e: &dyn std::fmt::Display| format!("{}: {e}", path.display());
    let network = Config::load(config_path)
        .map_err(|e| e.to_string())?
        .network;
    let configured = network.interface.as_deref();
    let text = std::fs::read_to_string(source).map_err(|e| in_file(source, &e))?;
    let own = target(config_path, name.unwrap_or(DEFAULT_NAME));
    if own.is_ok_and(|own| same_file(source, &own)) {
        return Err(in_file(
            source,
            &"move it elsewhere first, the result goes here",
        ));
    }
    let vpn = install(&text, name, configured, config_path, manager)
        .await
        .map_err(|e| in_file(source, &e))?;
    let gateway = vpn.gateway.or(network.nat_pmp_gateway);
    if let Err(error) = karma_config::edit::set_vpn(config_path, Some(&vpn.interface), gateway) {
        vpn.undo().await;
        return Err(error.to_string());
    }

    let mut out = format!(
        "{} now has Karma use the VPN {}, and nothing else.\n",
        config_path.display(),
        vpn.interface
    );
    if let Some(gateway) = gateway {
        let _ = writeln!(out, "Karma will ask {gateway} for a port.");
    }
    for note in &vpn.notes {
        let _ = writeln!(out, "\nNote: {note}");
    }
    if vpn.commands.is_empty() {
        out.push_str("\nNetworkManager started the VPN, and does so at every boot.\n");
    } else {
        out.push_str("\nTo start the VPN now and at every boot, run:\n\n");
        for command in &vpn.commands {
            let _ = writeln!(out, "  {command}");
        }
    }
    out.push_str("\nThen restart karmad.");
    Ok(out)
}

fn notes(fixed: &Fixed) -> Vec<String> {
    let mut notes = Vec::new();
    match fixed.ports {
        Ports::NatPmp => {}
        Ports::Off => notes.push(
            "Port forwarding is off in this config, so many people can't reach you. Make a new \
             one with \"NAT-PMP (port forwarding)\" turned on."
                .to_owned(),
        ),
        Ports::Unknown => notes.push(
            "If the VPN gives you a fixed port, set it as the port in Karma's settings.".to_owned(),
        ),
    }
    if !fixed.whole_internet {
        notes.push(
            "AllowedIPs in this config isn't 0.0.0.0/0, so Karma may reach only some addresses."
                .to_owned(),
        );
    }
    notes
}

/// The network interfaces of this machine, but for the one to itself.
#[must_use]
pub fn interfaces() -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(INTERFACES)
        .into_iter()
        .flatten()
        .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
        .filter(|name| name != "lo" && karma_config::is_interface_name(name))
        // Not one: a setting for all bonds.
        .filter(|name| name != "bonding_masters")
        .collect();
    names.sort_unstable();
    names
}

fn target(config_path: &Path, name: &str) -> std::io::Result<PathBuf> {
    Ok(std::path::absolute(config_path)?.with_file_name(format!("{name}.conf")))
}

fn same_file(a: &Path, b: &Path) -> bool {
    let real = |path: &Path| -> Option<PathBuf> { path.canonicalize().ok() };
    real(a).is_some_and(|a| real(b) == Some(a))
}

/// The path as one word for a shell.
fn quoted(path: &Path) -> String {
    let path = path.display().to_string();
    let plain = |c: char| c.is_alphanumeric() || "/._-+".contains(c);
    if path.chars().all(plain) {
        path
    } else {
        format!("'{}'", path.replace('\'', r"'\''"))
    }
}

/// It holds a private key. Replaces what an earlier run left there.
fn write_private(path: &Path, text: &str) -> std::io::Result<()> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)?.write_all(text.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    const PROTON: &str = "\
[Interface]
# Key for karma
# NAT-PMP (Port Forwarding) = on
# VPN Accelerator = on
PrivateKey = cHJpdmF0ZXByaXZhdGVwcml2YXRlcHJpdmF0ZXByaTE=
Address = 10.2.0.2/32
DNS = 10.2.0.1

[Peer]
# NL#123
PublicKey = cHVibGljcHVibGljcHVibGljcHVibGljcHVibGljcHU=
AllowedIPs = 0.0.0.0/0
Endpoint = 192.0.2.1:51820
";

    #[test]
    fn leaves_routes_and_dns_alone() {
        let fixed = fix(PROTON).unwrap();
        let expected = PROTON
            .replace("[Interface]\n", "[Interface]\nTable = off\n")
            .replace("DNS = 10.2.0.1\n", "");
        assert_eq!(fixed.text, expected);
        assert_eq!(fixed.ports, Ports::NatPmp);
        assert!(fixed.whole_internet);
        assert_eq!(fixed.hooks, [] as [String; 0]);
        // Again, nothing changes.
        assert_eq!(fix(&fixed.text).unwrap().text, fixed.text);
    }

    #[test]
    fn reads_what_others_write() {
        let text = "[interface]\r\nprivatekey=a=\r\ndns=1.1.1.1 # theirs\r\ntable = auto\r\n\
                    PostUp = iptables -I OUTPUT -j REJECT\r\n[peer]\r\npublickey=b=\r\n\
                    allowedips = 10.0.0.0/8, ::/0\r\n";
        let fixed = fix(text).unwrap();
        assert_eq!(
            fixed.text,
            "[interface]\nTable = off\nprivatekey=a=\nPostUp = iptables -I OUTPUT -j REJECT\n\
             [peer]\npublickey=b=\nallowedips = 10.0.0.0/8, ::/0\n"
        );
        assert_eq!(fixed.ports, Ports::Unknown);
        assert!(!fixed.whole_internet);
        assert_eq!(fixed.hooks, ["PostUp = iptables -I OUTPUT -j REJECT"]);
        let off = PROTON.replace("Forwarding) = on", "Forwarding) = off");
        assert_eq!(fix(&off).unwrap().ports, Ports::Off);
        for text in [
            "",
            "hello",
            "[Interface]\n#PrivateKey = a\n[Peer]\nPublicKey = b",
        ] {
            assert!(fix(text).is_err(), "{text:?}");
        }
    }

    #[tokio::test]
    async fn points_karma_to_it() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.toml");
        std::fs::write(
            &config,
            "# mine\n[soulseek]\nusername = \"me\"\npassword = \"x\"\n",
        )
        .unwrap();
        let source = dir.path().join("proton.conf");
        std::fs::write(&source, PROTON).unwrap();

        let steps = set_up(&source, Some("karma-test"), &config, None)
            .await
            .unwrap();
        assert!(steps.contains("wg-quick@karma-test"), "{steps}");
        let network = Config::load(&config).unwrap().network;
        assert_eq!(network.interface.as_deref(), Some("karma-test"));
        assert_eq!(network.nat_pmp_gateway, Some(PROTON_GATEWAY));
        assert!(std::fs::read_to_string(&config).unwrap().contains("# mine"));
        let target = dir.path().join("karma-test.conf");
        assert!(
            std::fs::read_to_string(&target)
                .unwrap()
                .contains("Table = off")
        );
        assert_eq!(std::fs::read_to_string(&source).unwrap(), PROTON);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&target).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }

        // Another run.
        assert!(
            set_up(&source, Some("karma-test"), &config, None)
                .await
                .unwrap()
                .contains("wg-quick@karma-test")
        );
        // Its own result, names that lead elsewhere, or interfaces in use.
        assert!(
            set_up(&target, Some("karma-test"), &config, None)
                .await
                .is_err()
        );
        assert!(set_up(&source, Some("../x"), &config, None).await.is_err());
        // Not listed in every sandbox.
        if Path::new(INTERFACES).join("lo").exists() {
            assert!(set_up(&source, Some("lo"), &config, None).await.is_err());
        }
        assert_eq!(
            Config::load(&config).unwrap().network.interface.as_deref(),
            Some("karma-test")
        );
    }

    #[test]
    fn reads_the_tunnel() {
        let text = PROTON
            .replace("DNS", "MTU = 1380\nListenPort=51821\nDNS")
            .replace("/32\n", "/32, fd00::2\n")
            + "PresharedKey = c2hhcmVkc2hhcmVkc2hhcmVkc2hhcmVkc2hhcmVkc2g=\nPersistentKeepalive = 25\n[Peer]\nPublicKey = b3RoZXJvdGhlcm90aGVyb3RoZXJvdGhlcm90aGVybzE=\n\
             PersistentKeepalive = off\nAllowedIPs = 10.0.0.0/8, ::/0\n";
        assert_eq!(
            tunnel(&text).unwrap(),
            Tunnel {
                private_key: "cHJpdmF0ZXByaXZhdGVwcml2YXRlcHJpdmF0ZXByaTE=".into(),
                addresses: vec![
                    ([10, 2, 0, 2].into(), 32),
                    ("fd00::2".parse().unwrap(), 128)
                ],
                listen_port: Some(51821),
                mtu: Some(1380),
                peers: vec![
                    Peer {
                        public_key: "cHVibGljcHVibGljcHVibGljcHVibGljcHVibGljcHU=".into(),
                        preshared_key: Some("c2hhcmVkc2hhcmVkc2hhcmVkc2hhcmVkc2hhcmVkc2g=".into()),
                        endpoint: Some("192.0.2.1:51820".into()),
                        allowed_ips: vec!["0.0.0.0/0".into()],
                        keepalive: Some(25),
                    },
                    Peer {
                        public_key: "b3RoZXJvdGhlcm90aGVyb3RoZXJvdGhlcm90aGVybzE=".into(),
                        allowed_ips: vec!["10.0.0.0/8".into(), "::/0".into()],
                        ..Peer::default()
                    },
                ],
            }
        );
        for (from, to) in [
            ("Address", "#"),
            ("10.2.0.2/32", "10.2.0.2/33"),
            ("10.2.0.2/32", "ten"),
            ("DNS = 10.2.0.1", "MTU = big"),
            ("PrivateKey = c", "PrivateKey = "),
        ] {
            assert!(tunnel(&PROTON.replace(from, to)).is_err(), "{from} {to}");
        }
    }

    #[test]
    fn quotes_paths() {
        assert_eq!(quoted(Path::new("/a/b-c.conf")), "/a/b-c.conf");
        assert_eq!(quoted(Path::new("/a b/it's")), r"'/a b/it'\''s'");
    }
}
