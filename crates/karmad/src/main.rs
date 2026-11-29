//! ```text
//! karmad [--config PATH] [--db PATH]          run the daemon
//! karmad token [--config PATH] [--db PATH]    print the API token
//! ```
//!
//! The token lives next to the database, in `api-token`.

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use karma_config::Config;
use karma_core::{ClientConfig, SessionConfig};
use karma_store::Store;
use karmad::{Daemon, DaemonConfig, api, token};
use tracing::info;

#[derive(Default)]
struct Args {
    token: bool,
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
            "--config" => args.config = Some(value()?.into()),
            "--db" => args.db = Some(value()?.into()),
            "-h" | "--help" => {
                println!(
                    "karmad [--config PATH] [--db PATH]        run the daemon\n\
                     karmad token [--config PATH] [--db PATH]  print the API token"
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

async fn run() -> Result<(), String> {
    let args = parse_args()?;
    let db = match args.db {
        Some(db) => db,
        None => Store::default_path().map_err(|e| e.to_string())?,
    };
    let token_path = db.with_file_name("api-token");
    let token =
        token::load_or_create(&token_path).map_err(|e| format!("{}: {e}", token_path.display()))?;
    if args.token {
        println!("{token}");
        return Ok(());
    }

    let config_path = match args.config {
        Some(path) => path,
        None => Config::default_path().map_err(|e| e.to_string())?,
    };
    let config = Config::load(&config_path).map_err(|e| e.to_string())?;
    let store = Store::open(&db).map_err(|e| e.to_string())?;
    let daemon = Daemon::new(
        DaemonConfig {
            session: SessionConfig {
                server: config.soulseek.server.clone(),
                username: config.soulseek.username.clone(),
                password: config.soulseek.password().map_err(|e| e.to_string())?,
                listen_port: config.network.listen_port,
                login_timeout: Duration::from_secs(30),
            },
            client: ClientConfig {
                max_active_downloads: config.downloads.max_active,
                max_peer_connections: config.network.max_peer_connections,
                ..ClientConfig::default()
            },
            download_dir: config.downloads.directory().map_err(|e| e.to_string())?,
        },
        store,
    );

    let listener = tokio::net::TcpListener::bind(config.api.listen)
        .await
        .map_err(|e| format!("cannot listen on {}: {e}", config.api.listen))?;
    info!(
        "API on http://{}{} (token: `karmad token`)",
        config.api.listen,
        karma_api::PREFIX
    );
    daemon.spawn();
    axum::serve(listener, api::router(daemon, &token))
        .with_graceful_shutdown(shutdown_signal())
        .await
        .map_err(|e| e.to_string())?;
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
