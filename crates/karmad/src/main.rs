//! ```text
//! karmad [--config PATH] [--db PATH]                run the daemon
//! karmad token [--url] [--config PATH] [--db PATH]  print the API token, or a
//!                                                   link that logs the web UI in
//! karmad vpn FILE [--name NAME] [--config PATH]     have only Karma use the VPN of
//!                                                   a WireGuard config
//! karmad openapi                                    print the API description
//! ```
//!
//! The token lives next to the database, in `api-token`.

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use karma_config::Config;
use karma_core::{ClientConfig, SessionConfig};
use karma_portmap::Mapper;
use karma_store::Store;
use karmad::wireguard::NetworkManager;
use karmad::{
    Daemon, DaemonConfig, Options, Patience, ShareWatch, api, open_files, token, wireguard,
};
use tracing::info;

#[derive(Default)]
struct Args {
    token: bool,
    url: bool,
    openapi: bool,
    /// A `WireGuard` config, and what to call the VPN.
    vpn: Option<PathBuf>,
    name: Option<String>,
    config: Option<PathBuf>,
    db: Option<PathBuf>,
}

fn parse_args() -> Result<Args, String> {
    let mut args = Args::default();
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        let mut value = || it.next().ok_or_else(|| format!("{arg} needs a value"));
        match arg.as_str() {
            "token" => args.token = true,
            "openapi" => args.openapi = true,
            "vpn" => args.vpn = Some(value()?.into()),
            "--name" => args.name = Some(value()?),
            "--url" => args.url = true,
            "--config" => args.config = Some(value()?.into()),
            "--db" => args.db = Some(value()?.into()),
            "-h" | "--help" => {
                println!(
                    "karmad [--config PATH] [--db PATH]                run the daemon\n\
                     karmad token [--url] [--config PATH] [--db PATH]  print the API token (or a login link)\n\
                     karmad vpn FILE [--name NAME] [--config PATH]     have only Karma use the VPN of a WireGuard config\n\
                     karmad openapi                                    print the API description"
                );
                std::process::exit(0);
            }
            _ => return Err(format!("unknown argument {arg}")),
        }
    }
    Ok(args)
}

async fn shutdown_signal() {
    let ctrl_c = tokio::signal::ctrl_c();
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut term = signal(SignalKind::terminate()).expect("can listen for SIGTERM");
        tokio::select! {
            _ = ctrl_c => {}
            _ = term.recv() => {}
        }
    }
    #[cfg(not(unix))]
    let _ = ctrl_c.await;
}

fn config_path(given: Option<PathBuf>) -> Result<PathBuf, String> {
    given.map_or_else(|| Config::default_path().map_err(|e| e.to_string()), Ok)
}

async fn set_up_vpn(source: &Path, name: Option<&str>, config: &Path) -> Result<(), String> {
    let manager = NetworkManager::connect().await;
    let steps = wireguard::set_up(source, name, config, manager).await?;
    println!("{steps}");
    Ok(())
}

async fn run() -> Result<(), String> {
    let args = parse_args()?;
    if args.openapi {
        use utoipa::OpenApi;
        let spec = api::ApiDoc::openapi()
            .to_pretty_json()
            .map_err(|e| e.to_string())?;
        println!("{spec}");
        return Ok(());
    }
    if let Some(source) = args.vpn {
        return set_up_vpn(&source, args.name.as_deref(), &config_path(args.config)?).await;
    }
    let db = match args.db {
        Some(db) => db,
        None => Store::default_path().map_err(|e| e.to_string())?,
    };
    let token_path = db.with_file_name("api-token");
    let token =
        token::load_or_create(&token_path).map_err(|e| format!("{}: {e}", token_path.display()))?;
    if args.token && !args.url {
        println!("{token}");
        return Ok(());
    }

    let config_path = config_path(args.config)?;
    let config = Config::load(&config_path).map_err(|e| e.to_string())?;
    if args.token {
        // The fragment never reaches the server or its logs.
        println!("http://{}/#token={token}", config.api.listen);
        return Ok(());
    }
    let store = Store::open(&db).map_err(|e| e.to_string())?;
    let limits = open_files::limits(open_files::raise(), config.network.max_peer_connections);
    let daemon = Daemon::new(
        DaemonConfig {
            session: SessionConfig {
                server: config.soulseek.server.clone(),
                username: config.soulseek.username.clone(),
                password: config.soulseek.password().map_err(|e| e.to_string())?,
                listen_port: config.network.listen_port,
                interface: config.network.interface.clone(),
                login_timeout: Duration::from_secs(30),
                max_pending_peers: limits.max_pending_peers,
                allow_private_peers: false,
            },
            client: ClientConfig {
                max_active_downloads: config.downloads.max_active,
                max_peer_connections: limits.max_peer_connections,
                upload_slots: config.shares.upload_slots,
                ..ClientConfig::default()
            },
            port_mapping: config.network.port_mapping,
            network_manager: true,
            mapper: Mapper::network(),
            switch_sources: config.downloads.switch_sources,
            patience: Patience::default(),
            options: Options {
                max_active_downloads: config.downloads.max_active,
                upload_slots: config.shares.upload_slots,
                download_limit: config.network.download_limit,
                upload_limit: config.network.upload_limit,
                listen_port: config.network.listen_port,
                interface: config.network.interface.clone(),
                nat_pmp_gateway: config.network.nat_pmp_gateway,
                description: config.profile.description.clone(),
            },
            picture_path: Some(db.with_file_name("profile-picture")),
            share_watch: ShareWatch {
                live: config.shares.watch,
                every: (config.shares.rescan_minutes > 0)
                    .then(|| Duration::from_mins(config.shares.rescan_minutes.into())),
                ..ShareWatch::default()
            },
            download_dir: config.downloads.directory().map_err(|e| e.to_string())?,
            share_dirs: config.shares.directories().map_err(|e| e.to_string())?,
            config_path: Some(config_path.clone()),
            cache_path: Some(db.clone()),
        },
        store,
    );

    let listener = tokio::net::TcpListener::bind(config.api.listen)
        .await
        .map_err(|e| format!("cannot listen on {}: {e}", config.api.listen))?;
    info!(
        "web UI and API on http://{} (log in with the link from `karmad token --url`)",
        config.api.listen
    );
    daemon.spawn();
    axum::serve(listener, karmad::app(Arc::clone(&daemon), &token))
        .with_graceful_shutdown(shutdown_signal())
        .await
        .map_err(|e| e.to_string())?;
    daemon.close_port().await;
    info!("stopped");
    Ok(())
}

#[tokio::main]
async fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "karmad=info,karma_core=warn".into()),
        )
        .init();
    match run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}
