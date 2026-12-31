//! Log in to a Soulseek server and print what it sends for a while.
//!
//! ```sh
//! cargo run -p karma-core --example login -- [--config PATH] [--seconds N]
//! ```
//!
//! Server and account come from the config file (default
//! `~/.config/karma/config.toml`). Set `RUST_LOG=debug` to see every frame.

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use karma_config::Config;
use karma_core::ServerConnection;
use karma_proto::server::{ServerRequest, ServerResponse};
use karma_proto::types::UserStatus;

struct Args {
    config: Option<PathBuf>,
    seconds: u64,
}

fn parse_args() -> Result<Args, String> {
    let mut args = Args {
        config: None,
        seconds: 20,
    };
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        let mut value = || it.next().ok_or_else(|| format!("{arg} needs a value"));
        match arg.as_str() {
            "--config" => args.config = Some(value()?.into()),
            "--seconds" => {
                args.seconds = value()?.parse().map_err(|e| format!("--seconds: {e}"))?;
            }
            _ => return Err(format!("unknown argument {arg}")),
        }
    }
    Ok(args)
}

/// One line per message; long lists are summarized.
fn describe(msg: &ServerResponse) -> String {
    match msg {
        ServerResponse::RoomList(list) => format!(
            "room list: {} public, {} private",
            list.public.len(),
            list.private.len() + list.owned_private.len()
        ),
        ServerResponse::PrivilegedUsers(users) => format!("privileged users: {}", users.len()),
        ServerResponse::ExcludedSearchPhrases(p) => format!("excluded search phrases: {}", p.len()),
        ServerResponse::PossibleParents(p) => format!("possible distributed parents: {}", p.len()),
        ServerResponse::Unknown { code, payload } => {
            format!("unhandled message {code} ({} bytes)", payload.len())
        }
        other => {
            let mut s = format!("{other:?}");
            if s.len() > 200 {
                s.truncate(s.floor_char_boundary(200));
                s.push('…');
            }
            s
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
    let interface = config.network.interface.as_deref();
    let config = config.soulseek;
    let username = &config.username;
    let password = config.password().map_err(|e| e.to_string())?;

    println!("connecting to {}", config.server);
    let mut conn = ServerConnection::connect_over(&config.server, interface)
        .await
        .map_err(|e| e.to_string())?;
    let info = conn
        .login(username, password, Duration::from_secs(15))
        .await
        .map_err(|e| e.to_string())?;
    println!(
        "logged in as {username}; public IP {}, supporter: {}",
        info.own_ip, info.is_supporter
    );
    println!("motd: {}", info.motd.trim());

    // Announce ourselves like a minimal client: online, no shares, and no
    // part in the distributed network (we can't serve it yet).
    for req in [
        ServerRequest::SetStatus {
            status: UserStatus::Online,
        },
        ServerRequest::SharedFoldersFiles {
            folders: 0,
            files: 0,
        },
        ServerRequest::HaveNoParent { no_parent: true },
        ServerRequest::AcceptChildren { accept: false },
    ] {
        conn.send(&req).await.map_err(|e| e.to_string())?;
    }

    println!("listening for {}s…", args.seconds);
    let deadline = tokio::time::sleep(Duration::from_secs(args.seconds));
    tokio::pin!(deadline);
    loop {
        tokio::select! {
            () = &mut deadline => break,
            msg = conn.recv() => match msg {
                Ok(ServerResponse::Relogged) => {
                    return Err("logged out: someone else logged in with this username".into());
                }
                Ok(msg) => println!("  {}", describe(&msg)),
                Err(e) => return Err(e.to_string()),
            },
        }
    }
    println!("done");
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
