//! Connect to a user and ask for their info and/or share listing.
//!
//! ```sh
//! cargo run -p karma-core --example peer -- --user NAME [--info] [--browse] [--addr IP:PORT] [--config PATH]
//! ```
//!
//! Without `--info` or `--browse`, both are requested. `--addr` connects to
//! that address directly instead of asking the server where the user is (for
//! a peer on your own network). Uses the server and account from the config
//! file.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use karma_config::Config;
use karma_core::{PeerConnection, Session, SessionConfig, SessionEvent, peer};
use karma_proto::peer::{PeerMessage, SharedFileList};
use karma_proto::types::ConnectionType;

const RESPONSE_TIMEOUT: Duration = Duration::from_secs(60);

struct Args {
    config: Option<PathBuf>,
    user: String,
    addr: Option<SocketAddr>,
    info: bool,
    browse: bool,
}

fn parse_args() -> Result<Args, String> {
    let mut config = None;
    let mut user = None;
    let mut addr = None;
    let (mut info, mut browse) = (false, false);
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        let mut value = || it.next().ok_or_else(|| format!("{arg} needs a value"));
        match arg.as_str() {
            "--config" => config = Some(value()?.into()),
            "--user" => user = Some(value()?),
            "--addr" => addr = Some(value()?.parse().map_err(|e| format!("--addr: {e}"))?),
            "--info" => info = true,
            "--browse" => browse = true,
            _ => return Err(format!("unknown argument {arg}")),
        }
    }
    if !info && !browse {
        (info, browse) = (true, true);
    }
    Ok(Args {
        config,
        user: user.ok_or("--user is required")?,
        addr,
        info,
        browse,
    })
}

fn summarize(list: &SharedFileList) {
    let files: usize = list.folders.iter().map(|f| f.files.len()).sum();
    let bytes: u64 = list
        .folders
        .iter()
        .flat_map(|f| &f.files)
        .map(|f| f.size)
        .sum();
    #[allow(clippy::cast_precision_loss, reason = "display only")]
    let gib = bytes as f64 / (1u64 << 30) as f64;
    println!(
        "shares: {} folders, {files} files, {gib:.1} GiB ({} private folders)",
        list.folders.len(),
        list.private_folders.len()
    );
    for folder in list.folders.iter().filter(|f| !f.files.is_empty()).take(5) {
        println!("  {} ({} files)", folder.path, folder.files.len());
        if let Some(file) = folder.files.first() {
            let a = &file.attributes;
            println!(
                "    e.g. {} ({} bytes, bitrate {:?}, duration {:?}s, {:?} Hz/{:?} bit)",
                file.name, file.size, a.bitrate, a.duration, a.sample_rate, a.bit_depth
            );
        }
    }
}

async fn run() -> Result<(), String> {
    let args = parse_args()?;
    let path = match args.config {
        Some(path) => path,
        None => Config::default_path().map_err(|e| e.to_string())?,
    };
    let config = Config::load(&path).map_err(|e| e.to_string())?;
    let session_config = SessionConfig {
        server: config.soulseek.server.clone(),
        username: config.soulseek.username.clone(),
        password: config.soulseek.password().map_err(|e| e.to_string())?,
        listen_port: config.network.listen_port,
        interface: config.network.interface.clone(),
        login_timeout: Duration::from_secs(15),
        max_pending_peers: karma_core::session::DEFAULT_MAX_PENDING_PEERS,
        allow_private_peers: false,
    };

    let (session, _, mut events) = Session::connect(session_config)
        .await
        .map_err(|e| e.to_string())?;
    println!(
        "logged in as {}; listening on port {}",
        session.username(),
        session.listen_port()
    );

    println!("connecting to {}…", args.user);
    let (kind, interface) = (ConnectionType::Peer, config.network.interface.as_deref());
    let stream = match args.addr {
        Some(addr) => peer::connect_direct(addr, session.username(), &kind, interface)
            .await
            .map_err(|e| format!("{addr}: {e}"))?,
        None => session
            .connect_peer(&args.user, kind)
            .await
            .map_err(|e| e.to_string())?,
    };
    let mut conn = PeerConnection::new(&args.user, stream);
    println!("connected");

    let mut pending = 0;
    if args.info {
        conn.send(&PeerMessage::UserInfoRequest)
            .await
            .map_err(|e| e.to_string())?;
        pending += 1;
    }
    if args.browse {
        conn.send(&PeerMessage::SharedFileListRequest)
            .await
            .map_err(|e| e.to_string())?;
        pending += 1;
    }

    // Answers usually come back on our connection, but a peer may open its
    // own connection to us instead.
    let mut extra: Vec<PeerConnection> = Vec::new();
    let deadline = tokio::time::sleep(RESPONSE_TIMEOUT);
    tokio::pin!(deadline);
    while pending > 0 {
        let msg = tokio::select! {
            () = &mut deadline => return Err("timed out waiting for the peer".into()),
            msg = conn.recv() => msg.map_err(|e| e.to_string())?.ok_or("peer closed the connection")?,
            event = events.recv() => {
                match event {
                    Some(SessionEvent::Peer(p)) if p.kind == ConnectionType::Peer => {
                        println!("({} opened a connection to us)", p.username);
                        extra.push(PeerConnection::new(p.username, p.stream));
                    }
                    Some(SessionEvent::Closed(e)) => return Err(e.to_string()),
                    _ => {}
                }
                continue;
            }
            Some(msg) = async {
                match extra.last_mut() {
                    Some(c) => c.recv().await.ok().flatten(),
                    None => std::future::pending().await,
                }
            } => msg,
        };
        match msg {
            PeerMessage::UserInfoResponse(info) => {
                println!(
                    "info: {:?}, {} upload slots, {} queued, slot free: {}, picture: {}",
                    info.description.trim(),
                    info.upload_slots,
                    info.queue_length,
                    info.slot_free,
                    info.picture.as_ref().map_or(0, Vec::len)
                );
                pending -= 1;
            }
            PeerMessage::SharedFileListResponse(list) => {
                summarize(&list);
                pending -= 1;
            }
            PeerMessage::UserInfoRequest => println!("(peer asked for our info; not answered yet)"),
            other => println!("(ignoring message {})", other.code()),
        }
    }
    Ok(())
}

#[tokio::main]
async fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .with_writer(std::io::stderr)
        .init();
    match run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}
