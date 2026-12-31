//! Karma's configuration file (TOML).
//!
//! See `config.example.toml` in this crate for the documented format. Unknown
//! keys are rejected so typos don't silently fall back to defaults.

use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::str::FromStr;
use std::{env, fs, io};

use karma_proto::DEFAULT_SERVER_ADDRESS;
use karma_proto::types::Secret;
use serde::{Deserialize, Deserializer};
use thiserror::Error;
use tracing::warn;

/// The documented example configuration.
pub const EXAMPLE: &str = include_str!("../config.example.toml");

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub soulseek: SoulseekConfig,
    #[serde(default)]
    pub network: NetworkConfig,
    #[serde(default)]
    pub downloads: DownloadsConfig,
    #[serde(default)]
    pub api: ApiConfig,
    #[serde(default)]
    pub shares: SharesConfig,
    #[serde(default)]
    pub profile: ProfileConfig,
}

/// What others see about us.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProfileConfig {
    #[serde(default)]
    pub description: String,
}

/// Folders shared with the network.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SharesConfig {
    /// A leading `~/` means the home directory.
    #[serde(default)]
    directories: Vec<PathBuf>,
    /// Uploads running at once.
    #[serde(default = "default_upload_slots")]
    pub upload_slots: usize,
    /// Whether to notice changes in the folders as they happen.
    #[serde(default = "default_watch")]
    pub watch: bool,
    /// Scan the folders this often in any case; 0 for never.
    #[serde(default = "default_rescan_minutes")]
    pub rescan_minutes: u32,
}

impl Default for SharesConfig {
    fn default() -> Self {
        Self {
            directories: Vec::new(),
            upload_slots: default_upload_slots(),
            watch: default_watch(),
            rescan_minutes: default_rescan_minutes(),
        }
    }
}

fn default_watch() -> bool {
    true
}

fn default_rescan_minutes() -> u32 {
    60
}

fn default_upload_slots() -> usize {
    2
}

impl SharesConfig {
    /// The shared folders, with `~/` expanded.
    pub fn directories(&self) -> Result<Vec<PathBuf>, ConfigError> {
        self.directories.iter().map(|d| expand_home(d)).collect()
    }
}

/// Expands a leading `~` to the home directory.
pub fn expand_home(path: &Path) -> Result<PathBuf, ConfigError> {
    match path.strip_prefix("~") {
        Ok(rest) => Ok(home()?.join(rest)),
        Err(_) => Ok(path.to_owned()),
    }
}

/// Writes paths under the home directory as `~/…`, as people would.
#[must_use]
pub fn collapse_home(path: &Path) -> String {
    if let Ok(home) = home()
        && let Ok(rest) = path.strip_prefix(&home)
    {
        return if rest.as_os_str().is_empty() {
            "~".to_owned()
        } else {
            format!("~/{}", rest.display())
        };
    }
    path.display().to_string()
}

fn home() -> Result<PathBuf, ConfigError> {
    env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .map(PathBuf::from)
        .ok_or(ConfigError::NoHomeDir)
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApiConfig {
    /// Address karmad's HTTP API listens on.
    #[serde(default = "default_api_listen")]
    pub listen: std::net::SocketAddr,
}

impl Default for ApiConfig {
    fn default() -> Self {
        Self {
            listen: default_api_listen(),
        }
    }
}

fn default_api_listen() -> std::net::SocketAddr {
    std::net::SocketAddr::from(([127, 0, 0, 1], 5030))
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DownloadsConfig {
    /// Where finished downloads go. A leading `~/` means the home directory.
    #[serde(default)]
    directory: Option<PathBuf>,
    /// Downloads requested from peers at once; the rest wait their turn.
    #[serde(default = "default_max_active_downloads")]
    pub max_active: usize,
    /// Whether to get files from someone else if their source keeps us
    /// waiting.
    #[serde(default = "default_switch_sources")]
    pub switch_sources: bool,
}

impl Default for DownloadsConfig {
    fn default() -> Self {
        Self {
            directory: None,
            max_active: default_max_active_downloads(),
            switch_sources: default_switch_sources(),
        }
    }
}

fn default_switch_sources() -> bool {
    true
}

fn default_max_active_downloads() -> usize {
    50
}

impl DownloadsConfig {
    /// The configured download directory, or `~/Downloads/karma`.
    pub fn directory(&self) -> Result<PathBuf, ConfigError> {
        match &self.directory {
            Some(dir) => expand_home(dir),
            None => Ok(home()?.join("Downloads").join("karma")),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NetworkConfig {
    /// Port other peers connect to. Opened in the router, if it
    /// lets us, or to be forwarded there by hand.
    #[serde(default = "default_listen_port")]
    pub listen_port: u16,
    /// Network interface Soulseek is used over, like a VPN's: nothing goes
    /// around it, even if it's down. `None` leaves it to the system.
    #[serde(default)]
    pub interface: Option<String>,
    /// Gateway of a VPN that forwards ports over NAT-PMP. Asked instead of
    /// the router.
    #[serde(default)]
    pub nat_pmp_gateway: Option<Ipv4Addr>,
    /// Open peer connections; beyond this, idle ones are closed.
    #[serde(default = "default_max_peer_connections")]
    pub max_peer_connections: usize,
    /// Whether to have the router forward the port.
    #[serde(default = "default_port_mapping")]
    pub port_mapping: bool,
    /// Total speed of downloads in KB/s; 0 for no limit.
    #[serde(default)]
    pub download_limit: u32,
    /// Total speed of uploads in KB/s; 0 for no limit.
    #[serde(default)]
    pub upload_limit: u32,
}

impl Default for NetworkConfig {
    fn default() -> Self {
        Self {
            listen_port: default_listen_port(),
            interface: None,
            nat_pmp_gateway: None,
            max_peer_connections: default_max_peer_connections(),
            port_mapping: default_port_mapping(),
            download_limit: 0,
            upload_limit: 0,
        }
    }
}

fn default_port_mapping() -> bool {
    true
}

fn default_max_peer_connections() -> usize {
    500
}

/// The port Soulseek clients traditionally listen on.
pub const DEFAULT_LISTEN_PORT: u16 = 2234;

fn default_listen_port() -> u16 {
    DEFAULT_LISTEN_PORT
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SoulseekConfig {
    /// Server address as `host:port`.
    #[serde(default = "default_server")]
    pub server: String,
    pub username: String,
    #[serde(default, deserialize_with = "secret")]
    password: Option<Secret>,
    #[serde(default)]
    password_command: Option<String>,
}

fn default_server() -> String {
    DEFAULT_SERVER_ADDRESS.to_owned()
}

fn secret<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Secret>, D::Error> {
    Ok(Option::<String>::deserialize(d)?.map(Secret::new))
}

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error(
        "no config file at {}; create one from the example (`karma-config/config.example.toml`)",
        .0.display()
    )]
    NotFound(PathBuf),
    #[error("could not read {}: {source}", path.display())]
    Read { path: PathBuf, source: io::Error },
    #[error("invalid config{}: {source}", path.as_ref().map(|p| format!(" {}", p.display())).unwrap_or_default())]
    Parse {
        path: Option<PathBuf>,
        source: Box<toml::de::Error>,
    },
    #[error("invalid config: {0}")]
    Invalid(String),
    #[error("password_command `{command}` failed: {reason}")]
    PasswordCommand { command: String, reason: String },
    #[error("could not determine the config directory: neither XDG_CONFIG_HOME nor HOME is set")]
    NoConfigDir,
    #[error("HOME is not set")]
    NoHomeDir,
    #[error("could not write {}: {source}", path.display())]
    Write { path: PathBuf, source: io::Error },
}

impl Config {
    /// `$XDG_CONFIG_HOME/karma/config.toml`, falling back to `~/.config`.
    pub fn default_path() -> Result<PathBuf, ConfigError> {
        let base = env::var_os("XDG_CONFIG_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
            .ok_or(ConfigError::NoConfigDir)?;
        Ok(base.join("karma").join("config.toml"))
    }

    /// Reads and validates the config file at `path`.
    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        let text = fs::read_to_string(path).map_err(|source| match source.kind() {
            io::ErrorKind::NotFound => ConfigError::NotFound(path.to_owned()),
            _ => ConfigError::Read {
                path: path.to_owned(),
                source,
            },
        })?;
        let config = text.parse::<Self>().map_err(|e| match e {
            ConfigError::Parse { source, .. } => ConfigError::Parse {
                path: Some(path.to_owned()),
                source,
            },
            other => other,
        })?;
        if config.soulseek.password.is_some() && readable_by_others(path) {
            warn!(
                path = %path.display(),
                "config file contains a password and is readable by other users; run `chmod 600` on it"
            );
        }
        Ok(config)
    }

    fn validate(&self) -> Result<(), ConfigError> {
        self.soulseek.validate()?;
        self.network.validate()
    }
}

/// Changes the config file in place, keeping its comments and layout.
pub mod edit {
    use std::fs;
    use std::io::Write as _;
    use std::net::Ipv4Addr;
    use std::path::{Path, PathBuf};

    use toml_edit::{Array, DocumentMut, Item, Table, value};

    use super::{Config, ConfigError, collapse_home};

    /// Sets `[downloads] directory`.
    pub fn set_download_directory(config: &Path, dir: &Path) -> Result<(), ConfigError> {
        update(config, |doc| {
            table(doc, "downloads")["directory"] = value(collapse_home(dir));
        })
    }

    /// Settings changed together.
    #[derive(Debug, Clone)]
    pub struct Options {
        pub max_active_downloads: usize,
        pub upload_slots: usize,
        pub download_limit: u32,
        pub upload_limit: u32,
        pub listen_port: u16,
        pub description: String,
    }

    /// Saves the options that differ from what they were `before`.
    pub fn set_options(
        config: &Path,
        before: &Options,
        options: &Options,
    ) -> Result<(), ConfigError> {
        let number = |n: usize| i64::try_from(n).unwrap_or(i64::MAX);
        update(config, |doc| {
            let mut set = |section: &str, key: &str, old: i64, new: i64| {
                if old != new {
                    table(doc, section)[key] = value(new);
                }
            };
            let (old, new) = (before, options);
            set(
                "downloads",
                "max_active",
                number(old.max_active_downloads),
                number(new.max_active_downloads),
            );
            set(
                "shares",
                "upload_slots",
                number(old.upload_slots),
                number(new.upload_slots),
            );
            set(
                "network",
                "download_limit",
                old.download_limit.into(),
                new.download_limit.into(),
            );
            set(
                "network",
                "upload_limit",
                old.upload_limit.into(),
                new.upload_limit.into(),
            );
            set(
                "network",
                "listen_port",
                old.listen_port.into(),
                new.listen_port.into(),
            );
            if old.description != new.description {
                table(doc, "profile")["description"] = value(new.description.as_str());
            }
        })
    }

    /// Sets `[downloads] switch_sources`.
    pub fn set_switch_sources(config: &Path, enabled: bool) -> Result<(), ConfigError> {
        update(config, |doc| {
            table(doc, "downloads")["switch_sources"] = value(enabled);
        })
    }

    /// Sets `[shares] directories`.
    pub fn set_share_directories(config: &Path, dirs: &[PathBuf]) -> Result<(), ConfigError> {
        update(config, |doc| {
            let mut array: Array = dirs.iter().map(|d| collapse_home(d)).collect();
            if array.len() > 1 {
                for item in array.iter_mut() {
                    item.decor_mut().set_prefix("\n    ");
                }
                array.set_trailing(",\n");
            }
            table(doc, "shares")["directories"] = value(array);
        })
    }

    /// Sets `[network] port_mapping`.
    pub fn set_port_mapping(config: &Path, enabled: bool) -> Result<(), ConfigError> {
        update(config, |doc| {
            table(doc, "network")["port_mapping"] = value(enabled);
        })
    }

    /// Sets or removes `[network] interface` and `nat_pmp_gateway`.
    pub fn set_vpn(
        config: &Path,
        interface: Option<&str>,
        gateway: Option<Ipv4Addr>,
    ) -> Result<(), ConfigError> {
        update(config, |doc| {
            let network = table(doc, "network");
            let gateway = gateway.map(|ip| ip.to_string());
            for (key, new) in [
                ("interface", interface),
                ("nat_pmp_gateway", gateway.as_deref()),
            ] {
                match new {
                    Some(new) => network[key] = value(new),
                    None => _ = network.remove(key),
                }
            }
        })
    }

    fn table<'a>(doc: &'a mut DocumentMut, name: &str) -> &'a mut Table {
        let item = doc.entry(name).or_insert_with(|| Item::Table(Table::new()));
        if !item.is_table() {
            *item = Item::Table(Table::new());
        }
        item.as_table_mut().expect("just made it a table")
    }

    /// Reads, edits, checks and atomically rewrites the file, keeping its
    /// permissions (it may hold a password).
    fn update(path: &Path, change: impl FnOnce(&mut DocumentMut)) -> Result<(), ConfigError> {
        let write_err = |source| ConfigError::Write {
            path: path.to_owned(),
            source,
        };
        let text = fs::read_to_string(path).map_err(write_err)?;
        let mut doc: DocumentMut = text.parse().map_err(|e: toml_edit::TomlError| {
            ConfigError::Invalid(format!("{} no longer parses: {e}", path.display()))
        })?;
        change(&mut doc);
        let new = doc.to_string();
        // Never write a file the daemon couldn't start with.
        new.parse::<Config>()?;

        let permissions = fs::metadata(path).map_err(write_err)?.permissions();
        let (tmp, mut file) = create_temp_file(path, &permissions).map_err(write_err)?;
        let result = (|| {
            file.write_all(new.as_bytes())?;
            file.sync_all()?;
            drop(file);
            fs::rename(&tmp, path)
        })();
        if let Err(error) = result {
            let _ = fs::remove_file(&tmp);
            return Err(write_err(error));
        }
        Ok(())
    }

    fn create_temp_file(
        path: &Path,
        permissions: &fs::Permissions,
    ) -> std::io::Result<(PathBuf, fs::File)> {
        let dir = path.parent().unwrap_or_else(|| Path::new("."));
        let stem = path
            .file_name()
            .map_or_else(|| "config.toml".to_owned(), |n| n.to_string_lossy().into_owned());
        for _ in 0..16 {
            let mut raw = [0u8; 8];
            getrandom::fill(&mut raw).map_err(std::io::Error::other)?;
            let mut suffix = String::with_capacity(16);
            for b in raw {
                use std::fmt::Write;
                let _ = write!(suffix, "{b:02x}");
            }
            let tmp = dir.join(format!(".{stem}.{suffix}.tmp"));
            let mut opts = fs::OpenOptions::new();
            opts.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
                // Never create the temp file with group/other access.
                let mode = permissions.mode() & 0o600;
                opts.mode(if mode == 0 { 0o600 } else { mode });
            }
            match opts.open(&tmp) {
                Ok(file) => {
                    #[cfg(not(unix))]
                    let _ = fs::set_permissions(&tmp, permissions.clone());
                    return Ok((tmp, file));
                }
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(err) => return Err(err),
            }
        }
        Err(std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            "could not allocate a unique temporary config file",
        ))
    }
}

impl FromStr for Config {
    type Err = ConfigError;

    fn from_str(text: &str) -> Result<Self, ConfigError> {
        let config: Self = toml::from_str(text).map_err(|source| ConfigError::Parse {
            path: None,
            source: Box::new(source),
        })?;
        config.validate()?;
        Ok(config)
    }
}

/// Whether Linux takes this as the name of a network interface.
#[must_use]
pub fn is_interface_name(name: &str) -> bool {
    (1..=15).contains(&name.len())
        && !name.contains(|c: char| c == '/' || c == ':' || c.is_whitespace() || c == '\0')
}

impl NetworkConfig {
    /// Whether peers come in over a VPN, not through the router.
    #[must_use]
    pub fn uses_vpn(&self) -> bool {
        self.interface.is_some() || self.nat_pmp_gateway.is_some()
    }

    fn validate(&self) -> Result<(), ConfigError> {
        let Some(name) = &self.interface else {
            return Ok(());
        };
        if is_interface_name(name) {
            Ok(())
        } else {
            Err(ConfigError::Invalid(format!(
                "network.interface: {name:?} is no name of a network interface"
            )))
        }
    }
}

impl SoulseekConfig {
    fn validate(&self) -> Result<(), ConfigError> {
        let invalid = |msg: &str| Err(ConfigError::Invalid(format!("soulseek.{msg}")));
        let name = &self.username;
        if name.is_empty() {
            return invalid("username is empty");
        }
        // Limits enforced by the server; checking here gives a clearer error.
        if name.chars().count() > 30 {
            return invalid("username is longer than 30 characters");
        }
        if !name.chars().all(|c| c.is_ascii() && !c.is_ascii_control()) {
            return invalid("username may only contain printable ASCII characters");
        }
        if name.trim() != name {
            return invalid("username must not start or end with a space");
        }
        match (&self.password, &self.password_command) {
            (Some(_), Some(_)) => invalid("set either password or password_command, not both"),
            (None, None) => invalid("password or password_command is required"),
            (Some(p), None) if p.expose().is_empty() => invalid("password is empty"),
            _ => Ok(()),
        }
    }

    /// The account password, running `password_command` if configured.
    pub fn password(&self) -> Result<Secret, ConfigError> {
        if let Some(password) = &self.password {
            return Ok(password.clone());
        }
        let command = self.password_command.as_deref().ok_or_else(|| {
            ConfigError::Invalid("soulseek.password or password_command is required".into())
        })?;
        let fail = |reason: String| ConfigError::PasswordCommand {
            command: command.to_owned(),
            reason,
        };
        let output = Command::new("sh")
            .arg("-c")
            .arg(command)
            .output()
            .map_err(|e| fail(e.to_string()))?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(fail(format!("{} {}", output.status, stderr.trim())));
        }
        let stdout = String::from_utf8(output.stdout)
            .map_err(|_| fail("output is not valid UTF-8".into()))?;
        // Like `pass`, the password is the first line; later lines are notes.
        match stdout.lines().next() {
            Some(line) if !line.is_empty() => Ok(Secret::new(line)),
            _ => Err(fail("printed no password".into())),
        }
    }
}

#[cfg(unix)]
fn readable_by_others(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    fs::metadata(path).is_ok_and(|m| m.permissions().mode() & 0o077 != 0)
}

#[cfg(not(unix))]
fn readable_by_others(_: &Path) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> Result<Config, ConfigError> {
        text.parse()
    }

    fn invalid_reason(text: &str) -> String {
        match parse(text) {
            Err(ConfigError::Invalid(msg)) => msg,
            other => panic!("expected an invalid config, got {other:?}"),
        }
    }

    #[test]
    fn example_parses() {
        let config = parse(EXAMPLE).unwrap();
        assert_eq!(config.soulseek.username, "your-username");
        assert_eq!(config.soulseek.server, DEFAULT_SERVER_ADDRESS);
        assert_eq!(
            config.soulseek.password().unwrap().expose(),
            "your-password"
        );
        assert_eq!(config.network.listen_port, DEFAULT_LISTEN_PORT);
        assert_eq!(config.network.max_peer_connections, 500);
        assert_eq!(config.downloads.max_active, 50);
        assert_eq!(config.api.listen.to_string(), "127.0.0.1:5030");
    }

    #[test]
    fn download_directory() {
        let home = PathBuf::from(env::var_os("HOME").unwrap());
        let base = "[soulseek]\nusername = \"me\"\npassword = \"x\"\n";
        let dir = |extra: &str| {
            parse(&format!("{base}{extra}"))
                .unwrap()
                .downloads
                .directory()
                .unwrap()
        };
        assert_eq!(dir(""), home.join("Downloads/karma"));
        assert_eq!(
            dir("[downloads]\ndirectory = \"~/Music/new\"\n"),
            home.join("Music/new")
        );
        assert_eq!(
            dir("[downloads]\ndirectory = \"/srv/dl\"\n"),
            PathBuf::from("/srv/dl")
        );
    }

    #[test]
    fn share_directories_expand_home() {
        let home = PathBuf::from(env::var_os("HOME").unwrap());
        let text = "[soulseek]\nusername = \"me\"\npassword = \"x\"\n[shares]\ndirectories = [\"~/Music\", \"/srv/media\"]\n";
        assert_eq!(
            parse(text).unwrap().shares.directories().unwrap(),
            [home.join("Music"), PathBuf::from("/srv/media")]
        );
        assert_eq!(
            parse(EXAMPLE).unwrap().shares.directories().unwrap(),
            Vec::<PathBuf>::new()
        );
    }

    #[test]
    fn edits_keep_comments_and_permissions() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        fs::write(&path, EXAMPLE).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        }
        let home = PathBuf::from(env::var_os("HOME").unwrap());

        edit::set_download_directory(&path, &home.join("Music/incoming")).unwrap();
        edit::set_share_directories(&path, &[home.join("Music"), PathBuf::from("/srv/flac")])
            .unwrap();

        let text = fs::read_to_string(&path).unwrap();
        assert!(
            text.contains("# Your existing Soulseek account."),
            "comments kept"
        );
        assert!(text.contains("directory = \"~/Music/incoming\""), "{text}");
        let config = Config::load(&path).unwrap();
        assert_eq!(
            config.downloads.directory().unwrap(),
            home.join("Music/incoming")
        );
        assert_eq!(
            config.shares.directories().unwrap(),
            [home.join("Music"), PathBuf::from("/srv/flac")]
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }

        // Editing again replaces, not appends.
        edit::set_share_directories(&path, &[]).unwrap();
        assert_eq!(
            Config::load(&path).unwrap().shares.directories().unwrap(),
            Vec::<PathBuf>::new()
        );
    }

    #[test]
    fn collapses_home() {
        let home = PathBuf::from(env::var_os("HOME").unwrap());
        assert_eq!(collapse_home(&home.join("Music")), "~/Music");
        assert_eq!(collapse_home(&home), "~");
        assert_eq!(collapse_home(Path::new("/srv/x")), "/srv/x");
    }

    #[test]
    fn network_section() {
        let text =
            "[soulseek]\nusername = \"me\"\npassword = \"x\"\n[network]\nlisten_port = 50000\n";
        assert_eq!(parse(text).unwrap().network.listen_port, 50000);
    }

    #[test]
    fn debug_hides_password() {
        let config = parse(EXAMPLE).unwrap();
        assert!(!format!("{config:?}").contains("your-password"));
    }

    #[test]
    fn unknown_keys_are_rejected() {
        let err = parse("[soulseek]\nusername = \"me\"\npasword = \"x\"\n").unwrap_err();
        assert!(matches!(err, ConfigError::Parse { .. }), "{err}");
        assert!(err.to_string().contains("pasword"), "{err}");
    }

    #[test]
    fn password_is_required() {
        assert!(invalid_reason("[soulseek]\nusername = \"me\"\n").contains("required"));
    }

    #[test]
    fn both_password_sources_are_rejected() {
        let text = "[soulseek]\nusername = \"me\"\npassword = \"a\"\npassword_command = \"b\"\n";
        assert!(invalid_reason(text).contains("not both"));
    }

    #[test]
    fn username_rules() {
        for (name, reason) in [
            ("", "empty"),
            (" me", "space"),
            ("nämé", "ASCII"),
            ("a-very-long-username-over-thirty", "30"),
        ] {
            let text = format!("[soulseek]\nusername = \"{name}\"\npassword = \"x\"\n");
            assert!(invalid_reason(&text).contains(reason), "{name:?}");
        }
    }

    #[test]
    fn password_command_uses_first_line() {
        let text =
            "[soulseek]\nusername = \"me\"\npassword_command = \"printf 'hunter2\\\\nurl: x'\"\n";
        let config = parse(text).unwrap();
        assert_eq!(config.soulseek.password().unwrap().expose(), "hunter2");
    }

    #[test]
    fn failing_password_command() {
        let text = "[soulseek]\nusername = \"me\"\npassword_command = \"echo nope >&2; exit 3\"\n";
        let err = parse(text).unwrap().soulseek.password().unwrap_err();
        assert!(err.to_string().contains("nope"), "{err}");
    }

    #[test]
    fn missing_file() {
        let err = Config::load(Path::new("/nonexistent/karma/config.toml")).unwrap_err();
        assert!(matches!(err, ConfigError::NotFound(_)));
    }

    #[test]
    fn vpn() {
        let with = |network: &str| {
            parse(&format!(
                "[soulseek]\nusername = \"me\"\npassword = \"x\"\n[network]\n{network}\n"
            ))
        };
        assert!(!with("").unwrap().network.uses_vpn());
        let network = with("interface = \"proton0\"\nnat_pmp_gateway = \"10.2.0.1\"")
            .unwrap()
            .network;
        assert!(network.uses_vpn());
        assert_eq!(network.interface.as_deref(), Some("proton0"));
        assert_eq!(network.nat_pmp_gateway, Some(Ipv4Addr::new(10, 2, 0, 1)));
        assert!(with("nat_pmp_gateway = \"proton\"").is_err());
        for name in ["", "a b", "a/b", "sixteen-letters-"] {
            assert!(with(&format!("interface = {name:?}")).is_err(), "{name:?}");
        }
    }
}
