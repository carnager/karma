//! Search the network and print results as they arrive.
//!
//! ```sh
//! cargo run -p karma-core --example search -- "QUERY" [--seconds N] [--config PATH]
//! ```
//!
//! Results arrive as peers connect to us, so the listen port must be
//! reachable from the internet for most of them to get through.

mod common;

use std::collections::HashSet;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use karma_core::{Client, ClientEvent};
use karma_proto::peer::FileEntry;

struct Args {
    config: Option<PathBuf>,
    query: String,
    seconds: u64,
}

fn parse_args() -> Result<Args, String> {
    let mut config = None;
    let mut query = None;
    let mut seconds = 15;
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        let mut value = || it.next().ok_or_else(|| format!("{arg} needs a value"));
        match arg.as_str() {
            "--config" => config = Some(value()?.into()),
            "--seconds" => seconds = value()?.parse().map_err(|e| format!("--seconds: {e}"))?,
            _ if arg.starts_with("--") => return Err(format!("unknown argument {arg}")),
            _ => query = Some(arg),
        }
    }
    Ok(Args {
        config,
        query: query.ok_or("a search query is required")?,
        seconds,
    })
}

fn describe(file: &FileEntry) -> String {
    let a = &file.attributes;
    let quality = match (a.bitrate, a.sample_rate, a.bit_depth) {
        (_, Some(rate), Some(bits)) => format!("{bits}/{:.1}", f64::from(rate) / 1000.0),
        (Some(kbps), ..) => format!("{kbps} kbps"),
        _ => String::new(),
    };
    #[allow(clippy::cast_precision_loss, reason = "display only")]
    let mib = file.size as f64 / f64::from(1 << 20);
    format!("{}  ({mib:.1} MiB {quality})", file.name)
}

async fn run() -> Result<(), String> {
    let args = parse_args()?;
    let loaded = common::load(args.config)?;
    let max_results = loaded.client.max_search_results;
    let (client, _, mut events) = Client::start(loaded.session, loaded.client)
        .await
        .map_err(|e| e.to_string())?;
    println!(
        "logged in as {}; listening on port {}",
        client.session().username(),
        client.session().listen_port()
    );

    let token = client.search(&args.query).map_err(|e| e.to_string())?;
    println!("searching for {:?} for {}s…\n", args.query, args.seconds);
    let started = Instant::now();

    let deadline = tokio::time::sleep(Duration::from_secs(args.seconds));
    tokio::pin!(deadline);
    let (mut users, mut files) = (HashSet::new(), 0usize);
    loop {
        tokio::select! {
            () = &mut deadline => break,
            event = events.recv() => match event.ok_or("client ended")? {
                ClientEvent::SearchResult { username, response } if response.token == token => {
                    files += response.files.len();
                    users.insert(username.clone());
                    println!(
                        "[{:>5.1}s] {username} — {} files, slot {}, queue {}, {} KiB/s",
                        started.elapsed().as_secs_f64(),
                        response.files.len(),
                        if response.slot_free { "free" } else { "busy" },
                        response.queue_length,
                        response.upload_speed / 1024,
                    );
                    for file in response.files.iter().take(2) {
                        println!("          {}", describe(file));
                    }
                }
                ClientEvent::Closed(e) => return Err(e.to_string()),
                _ => {}
            },
        }
    }
    println!(
        "\n{files} files from {} users (results are capped at about {max_results} files)",
        users.len()
    );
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
