//! Karma's configuration file (TOML).
//!
//! See `config.example.toml` in this crate for the documented format. Unknown
//! keys are rejected so typos don't silently fall back to defaults.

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
}

impl Default for DownloadsConfig {
    fn default() -> Self {
        Self {
            directory: None,
            max_active: default_max_active_downloads(),
        }
    }
}

fn default_max_active_downloads() -> usize {
    50
}

impl DownloadsConfig {
    /// The configured download directory, or `~/Downloads/karma`.
    pub fn directory(&self) -> Result<PathBuf, ConfigError> {
        let home = || {
            env::var_os("HOME")
                .map(PathBuf::from)
                .ok_or(ConfigError::NoHomeDir)
        };
        match &self.directory {
            Some(dir) => match dir.strip_prefix("~") {
                Ok(rest) => Ok(home()?.join(rest)),
                Err(_) => Ok(dir.clone()),
            },
            None => Ok(home()?.join("Downloads").join("karma")),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NetworkConfig {
    /// Port other peers connect to. Forward it in your router.
    #[serde(default = "default_listen_port")]
    pub listen_port: u16,
    /// Open peer connections; beyond this, idle ones are closed.
    #[serde(default = "default_max_peer_connections")]
    pub max_peer_connections: usize,
}

impl Default for NetworkConfig {
    fn default() -> Self {
        Self {
            listen_port: default_listen_port(),
            max_peer_connections: default_max_peer_connections(),
        }
    }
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
        self.soulseek.validate()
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
}
