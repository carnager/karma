//! Config loading shared by the example tools.

#![allow(dead_code)]

use std::path::PathBuf;
use std::time::Duration;

use karma_config::Config;
use karma_core::{ClientConfig, SessionConfig};

pub struct Loaded {
    pub config: Config,
    pub session: SessionConfig,
    pub client: ClientConfig,
}

/// Loads the config file (`path` or the default location) and derives the
/// session and client settings from it.
pub fn load(path: Option<PathBuf>) -> Result<Loaded, String> {
    let path = match path {
        Some(path) => path,
        None => Config::default_path().map_err(|e| e.to_string())?,
    };
    let config = Config::load(&path).map_err(|e| e.to_string())?;
    let session = SessionConfig {
        server: config.soulseek.server.clone(),
        username: config.soulseek.username.clone(),
        password: config.soulseek.password().map_err(|e| e.to_string())?,
        listen_port: config.network.listen_port,
        interface: config.network.interface.clone(),
        login_timeout: Duration::from_secs(15),
        max_pending_peers: karma_core::session::DEFAULT_MAX_PENDING_PEERS,
        allow_private_peers: false,
    };
    let client = ClientConfig {
        max_active_downloads: config.downloads.max_active,
        max_peer_connections: config.network.max_peer_connections,
        ..ClientConfig::default()
    };
    Ok(Loaded {
        config,
        session,
        client,
    })
}

pub fn init_logging() {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .with_writer(std::io::stderr)
        .init();
}
