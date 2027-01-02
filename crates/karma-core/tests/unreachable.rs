//! Downloads from users who are online but can't be reached.

mod common;

use std::time::Duration;

use common::{FakeServer, TIMEOUT, client_with, closed_port};
use karma_core::{ClientConfig, ClientEvent, DownloadRequest, DownloadState, PeerConnection, peer};
use karma_proto::peer::PeerMessage;
use karma_proto::server::code;
use karma_proto::types::UserStatus;
use karma_proto::wire::Reader;
use tokio::net::TcpListener;
use tokio::sync::mpsc;

const PATH: &str = "Music\\song.flac";

fn config(max_connect_attempts: u32) -> ClientConfig {
    ClientConfig {
        retry_delay: Duration::from_millis(100),
        max_connect_attempts,
        ..ClientConfig::default()
    }
}

async fn wait_state(
    events: &mut mpsc::Receiver<ClientEvent>,
    want: impl Fn(&DownloadState) -> bool,
) -> DownloadState {
    loop {
        let event = tokio::time::timeout(TIMEOUT, events.recv())
            .await
            .expect("no event")
            .expect("client ended");
        if let ClientEvent::Download(update) = event
            && want(&update.state)
        {
            return update.state;
        }
    }
}

/// Lets one connection attempt fail: no direct route, and alice reports
/// that she can't connect to us either.
async fn fail_attempt(server: &mut FakeServer) {
    let payload = server.expect(code::CONNECT_TO_PEER).await;
    let token = Reader::new(&payload).u32().unwrap();
    server.expect(code::GET_PEER_ADDRESS).await;
    server.send_peer_address("alice", closed_port().await);
    server.send_cant_connect(token);
}

async fn start(
    server: &mut FakeServer,
    attempts: u32,
) -> (karma_core::Client, mpsc::Receiver<ClientEvent>) {
    let (client, events) = client_with(server, config(attempts)).await;
    client
        .download(DownloadRequest {
            username: "alice".into(),
            path: PATH.into(),
            directory: std::env::temp_dir(),
            save_as: None,
            allow_size_change: false,
            size: None,
        })
        .unwrap();
    server.expect(code::WATCH_USER).await;
    server.send_watch_user("alice", Some(UserStatus::Online));
    (client, events)
}

#[tokio::test]
async fn retries_an_unreachable_peer() {
    let mut server = FakeServer::start().await;
    let (_client, mut events) = start(&mut server, 5).await;

    fail_attempt(&mut server).await;
    let state = wait_state(&mut events, |s| {
        matches!(s, DownloadState::Unreachable { .. })
    })
    .await;
    assert!(matches!(state, DownloadState::Unreachable { reason } if reason.contains("alice")));

    // The retry finds a way through.
    let alice = TcpListener::bind("127.0.0.1:0").await.unwrap();
    server.expect(code::GET_PEER_ADDRESS).await;
    server.send_peer_address("alice", alice.local_addr().unwrap());
    let (mut sock, _) = tokio::time::timeout(TIMEOUT, alice.accept())
        .await
        .unwrap()
        .unwrap();
    peer::read_init(&mut sock).await.unwrap();
    let mut conn = PeerConnection::new("tester", sock);
    assert_eq!(
        conn.recv().await.unwrap().unwrap(),
        PeerMessage::QueueUpload { path: PATH.into() }
    );
    wait_state(&mut events, |s| matches!(s, DownloadState::Queued { .. })).await;
}

#[tokio::test]
async fn gives_up_after_too_many_attempts() {
    let mut server = FakeServer::start().await;
    let (_client, mut events) = start(&mut server, 2).await;

    fail_attempt(&mut server).await;
    wait_state(&mut events, |s| {
        matches!(s, DownloadState::Unreachable { .. })
    })
    .await;
    fail_attempt(&mut server).await;
    let state = wait_state(&mut events, DownloadState::is_finished).await;
    assert!(
        matches!(&state, DownloadState::Failed { reason } if reason.contains("could not reach")),
        "{state:?}"
    );
}
