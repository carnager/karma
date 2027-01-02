//! A persistent download queue on the command line.
//!
//! ```sh
//! # Add files and run the queue until it's empty:
//! cargo run -p karma-core --example download -- --user NAME --path 'Remote\Path\a.flac' [--path …]
//! # Resume whatever is left from earlier runs:
//! cargo run -p karma-core --example download
//! # Show everything the queue remembers:
//! cargo run -p karma-core --example download -- --list
//! ```
//!
//! Options: `--dir DIR` (default: the configured download directory),
//! `--db PATH` (default: `~/.local/state/karma/karma.db`), `--config PATH`.
//! Files land in a subfolder named after their remote folder. Interrupted
//! downloads resume from their partial file.

mod common;

use std::collections::HashSet;
use std::path::PathBuf;
use std::process::ExitCode;

use karma_core::client::download::safe_folder_name;
use karma_core::{Client, ClientEvent, DownloadRequest, DownloadState};
use karma_store::Store;

#[derive(Default)]
struct Args {
    config: Option<PathBuf>,
    db: Option<PathBuf>,
    user: Option<String>,
    paths: Vec<String>,
    dir: Option<PathBuf>,
    list: bool,
}

fn parse_args() -> Result<Args, String> {
    let mut args = Args::default();
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        let mut value = || it.next().ok_or_else(|| format!("{arg} needs a value"));
        match arg.as_str() {
            "--config" => args.config = Some(value()?.into()),
            "--db" => args.db = Some(value()?.into()),
            "--user" => args.user = Some(value()?),
            "--path" => args.paths.push(value()?),
            "--dir" => args.dir = Some(value()?.into()),
            "--list" => args.list = true,
            _ => return Err(format!("unknown argument {arg}")),
        }
    }
    if args.user.is_some() == args.paths.is_empty() {
        return Err("--user and --path go together".into());
    }
    Ok(args)
}

#[allow(clippy::cast_precision_loss, reason = "display only")]
fn mib(bytes: u64) -> f64 {
    bytes as f64 / f64::from(1 << 20)
}

fn describe(state: &DownloadState) -> String {
    match state {
        DownloadState::Waiting => "waiting".into(),
        DownloadState::Offline => "user offline; waiting for them to return".into(),
        DownloadState::Unreachable { reason } => format!("unreachable ({reason}); retrying later"),
        DownloadState::Connecting => "connecting".into(),
        DownloadState::Queued { place: None } => "queued".into(),
        DownloadState::Queued { place: Some(p) } => format!("queued, place {p}"),
        DownloadState::Starting { size } => format!("starting ({:.1} MiB)", mib(*size)),
        DownloadState::Transferring { bytes, size } => {
            #[allow(clippy::cast_precision_loss, reason = "display only")]
            let pct = if *size == 0 {
                100.0
            } else {
                *bytes as f64 * 100.0 / *size as f64
            };
            format!("{:.1} / {:.1} MiB ({pct:.0}%)", mib(*bytes), mib(*size))
        }
        DownloadState::Completed { path, size } => {
            format!("done: {} ({:.1} MiB)", path.display(), mib(*size))
        }
        DownloadState::Failed { reason } => format!("failed: {reason}"),
        DownloadState::Cancelled => "cancelled".into(),
    }
}

async fn run() -> Result<(), String> {
    let args = parse_args()?;
    let db = match args.db {
        Some(db) => db,
        None => Store::default_path().map_err(|e| e.to_string())?,
    };
    let store = Store::open(&db).map_err(|e| e.to_string())?;

    if args.list {
        for d in store.downloads().map_err(|e| e.to_string())? {
            println!(
                "#{:<4} {} {}  [{}]",
                d.id,
                d.request.username,
                d.request.path,
                describe(&d.state)
            );
        }
        return Ok(());
    }

    let loaded = common::load(args.config)?;
    let base_dir = match args.dir {
        Some(dir) => dir,
        None => loaded
            .config
            .downloads
            .directory()
            .map_err(|e| e.to_string())?,
    };
    if let Some(user) = &args.user {
        for path in &args.paths {
            let mut directory = base_dir.clone();
            if let Some(folder) = safe_folder_name(path) {
                directory.push(folder);
            }
            let request = DownloadRequest {
                username: user.clone(),
                path: path.clone(),
                directory,
                save_as: None,
                allow_size_change: false,
                size: None,
            };
            let id = store.add_download(&request).map_err(|e| e.to_string())?;
            println!("#{id} added: {path}");
        }
    }

    let queue = store.unfinished().map_err(|e| e.to_string())?;
    if queue.is_empty() {
        println!("nothing to download");
        return Ok(());
    }

    let (client, _, mut events) = Client::start(loaded.session, loaded.client)
        .await
        .map_err(|e| e.to_string())?;
    println!(
        "logged in as {}; listening on port {}; {} in the queue",
        client.session().username(),
        client.session().listen_port(),
        queue.len()
    );
    let mut pending: HashSet<_> = queue.iter().map(|d| d.id).collect();
    for d in queue {
        client
            .download_with_id(d.id, d.request)
            .map_err(|e| e.to_string())?;
    }

    let started = std::time::Instant::now();
    let mut failed = 0;
    while !pending.is_empty() {
        tokio::select! {
            event = events.recv() => match event.ok_or("client ended")? {
                ClientEvent::Download(update) => {
                    store.record(&update).map_err(|e| e.to_string())?;
                    let t = started.elapsed().as_secs_f64();
                    let name = update.path.rsplit('\\').next().unwrap_or(&update.path);
                    println!("[{t:>6.1}s] #{} {name}: {}", update.id, describe(&update.state));
                    if update.state.is_finished() {
                        pending.remove(&update.id);
                        failed += usize::from(!matches!(update.state, DownloadState::Completed { .. }));
                    }
                }
                ClientEvent::Closed(e) => return Err(e.to_string()),
                _ => {}
            },
            _ = tokio::signal::ctrl_c() => {
                println!("\ninterrupted; {} download(s) stay queued for next time", pending.len());
                return Ok(());
            }
        }
    }
    if failed > 0 {
        return Err(format!("{failed} download(s) did not complete"));
    }
    Ok(())
}

#[tokio::main]
async fn main() -> ExitCode {
    common::init_logging();
    match run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}
