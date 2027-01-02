//! Downloads from users who are offline, go offline, or don't exist.

mod common;

use common::{FakeServer, TIMEOUT, client};
use karma_core::{ClientEvent, DownloadRequest, DownloadState, PeerConnection, peer};
use karma_proto::peer::PeerMessage;
use karma_proto::server::code;
use karma_proto::types::UserStatus;
use karma_proto::wire::Reader;
use tokio::net::TcpListener;
use tokio::sync::mpsc;

const PATH: &str = "Music\\Album\\song.flac";

fn request() -> DownloadRequest {
    DownloadRequest {
        username: "alice".into(),
        path: PATH.into(),
        directory: std::env::temp_dir(),
        save_as: None,
        allow_size_change: false,
        size: None,
    }
}

/// Waits for a download state matching `want`.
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

fn username_of(payload: &[u8]) -> String {
    Reader::new(payload).string().unwrap()
}

/// Lets alice's listener take the client's connection and returns it.
async fn accept_alice(server: &mut FakeServer, alice: &TcpListener) -> PeerConnection {
    server.expect(code::GET_PEER_ADDRESS).await;
    server.send_peer_address("alice", alice.local_addr().unwrap());
    let (mut sock, _) = tokio::time::timeout(TIMEOUT, alice.accept())
        .await
        .unwrap()
        .unwrap();
    peer::read_init(&mut sock).await.unwrap();
    PeerConnection::new("tester", sock)
}

#[tokio::test]
async fn waits_for_offline_user_and_resumes_when_they_return() {
    let mut server = FakeServer::start().await;
    let (client, mut events) = client(&server).await;
    client.download(request()).unwrap();

    // The client watches alice, and the address lookup says she's offline.
    assert_eq!(username_of(&server.expect(code::WATCH_USER).await), "alice");
    server.send_watch_user("alice", Some(UserStatus::Offline));
    server.expect(code::GET_PEER_ADDRESS).await;
    server.send_peer_address("alice", "0.0.0.0:0".parse().unwrap());
    wait_state(&mut events, |s| *s == DownloadState::Offline).await;

    // She comes back: the download is requested again.
    let alice = TcpListener::bind("127.0.0.1:0").await.unwrap();
    server.send_user_status("alice", UserStatus::Online);
    let mut conn = accept_alice(&mut server, &alice).await;
    assert_eq!(
        conn.recv().await.unwrap().unwrap(),
        PeerMessage::QueueUpload { path: PATH.into() }
    );
    wait_state(&mut events, |s| matches!(s, DownloadState::Queued { .. })).await;
}

#[tokio::test]
async fn queued_download_is_requested_again_after_user_reconnects() {
    let mut server = FakeServer::start().await;
    let (client, mut events) = client(&server).await;
    let alice = TcpListener::bind("127.0.0.1:0").await.unwrap();
    client.download(request()).unwrap();
    server.expect(code::WATCH_USER).await;
    server.send_watch_user("alice", Some(UserStatus::Online));

    let mut conn = accept_alice(&mut server, &alice).await;
    conn.recv().await.unwrap(); // QueueUpload
    conn.recv().await.unwrap(); // PlaceInQueueRequest
    wait_state(&mut events, |s| matches!(s, DownloadState::Queued { .. })).await;

    // Alice restarts her client: her queue is gone, so we ask again.
    server.send_user_status("alice", UserStatus::Offline);
    wait_state(&mut events, |s| *s == DownloadState::Offline).await;
    drop(conn);
    server.send_user_status("alice", UserStatus::Away);
    let mut conn = accept_alice(&mut server, &alice).await;
    assert_eq!(
        conn.recv().await.unwrap().unwrap(),
        PeerMessage::QueueUpload { path: PATH.into() }
    );
}

#[tokio::test]
async fn offline_downloads_do_not_block_slots() {
    let mut server = FakeServer::start().await;
    let (client, mut events) = common::client_with(
        &server,
        karma_core::ClientConfig {
            max_active_downloads: 1,
            ..karma_core::ClientConfig::default()
        },
    )
    .await;
    client.download(request()).unwrap();
    server.expect(code::WATCH_USER).await;
    server.send_watch_user("alice", Some(UserStatus::Offline));
    server.expect(code::GET_PEER_ADDRESS).await;
    server.send_peer_address("alice", "0.0.0.0:0".parse().unwrap());
    wait_state(&mut events, |s| *s == DownloadState::Offline).await;

    // With alice offline, bob's download gets the only slot.
    client
        .download(DownloadRequest {
            username: "bob".into(),
            ..request()
        })
        .unwrap();
    let watched = username_of(&server.expect(code::WATCH_USER).await);
    assert_eq!(watched, "bob");
    let asked = username_of(&server.expect(code::GET_PEER_ADDRESS).await);
    assert_eq!(asked, "bob");
}

#[tokio::test]
async fn unknown_user_fails_and_is_unwatched() {
    let mut server = FakeServer::start().await;
    let (client, mut events) = client(&server).await;
    client.download(request()).unwrap();
    server.expect(code::WATCH_USER).await;
    server.send_watch_user("alice", None);

    let state = wait_state(&mut events, DownloadState::is_finished).await;
    assert_eq!(
        state,
        DownloadState::Failed {
            reason: "user does not exist".into()
        }
    );
    assert_eq!(
        username_of(&server.expect(code::UNWATCH_USER).await),
        "alice"
    );
}
