//! Downloads against a fake server and a fake uploading peer.

mod common;

use std::path::Path;

use common::{FakeServer, TIMEOUT, client, listen_addr};
use karma_core::{ClientEvent, DownloadRequest, DownloadState, PeerConnection, download, peer};
use karma_proto::peer::{PeerMessage, TransferDirection};
use karma_proto::peer_init::PeerInit;
use karma_proto::server::code;
use karma_proto::types::ConnectionType;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;

const PATH: &str = "@@xyz\\Music\\Album\\01 - Song.flac";

fn content(len: usize) -> Vec<u8> {
    (0..len)
        .map(|i| u8::try_from(i * 7 % 251).unwrap())
        .collect()
}

/// Waits for the next download state.
async fn next_state(events: &mut mpsc::Receiver<ClientEvent>) -> DownloadState {
    loop {
        let event = tokio::time::timeout(TIMEOUT, events.recv())
            .await
            .expect("no download event")
            .expect("client ended");
        if let ClientEvent::Download(update) = event {
            assert_eq!(update.path, PATH);
            return update.state;
        }
    }
}

/// Waits until a state matching `want` arrives, returning it.
async fn wait_state(
    events: &mut mpsc::Receiver<ClientEvent>,
    want: impl Fn(&DownloadState) -> bool,
) -> DownloadState {
    loop {
        let state = next_state(events).await;
        if want(&state) {
            return state;
        }
        assert!(!state.is_finished(), "download ended early: {state:?}");
    }
}

/// Server side of the setup: route the client's connection to alice.
async fn connect_alice(server: &mut FakeServer, alice: &TcpListener) -> PeerConnection {
    server.expect(code::GET_PEER_ADDRESS).await;
    server.send_peer_address("alice", alice.local_addr().unwrap());
    let (mut sock, _) = tokio::time::timeout(TIMEOUT, alice.accept())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(
        peer::read_init(&mut sock).await.unwrap(),
        PeerInit::PeerInit {
            kind: ConnectionType::Peer,
            ..
        }
    ));
    PeerConnection::new("tester", sock)
}

async fn recv(conn: &mut PeerConnection) -> PeerMessage {
    tokio::time::timeout(TIMEOUT, conn.recv())
        .await
        .expect("no peer message")
        .unwrap()
        .expect("connection closed")
}

/// Alice uploads `data` from offset onwards over a new file connection,
/// returning the offset the client asked for.
async fn upload(client_addr: std::net::SocketAddr, token: u32, data: &[u8]) -> u64 {
    let mut file = TcpStream::connect(client_addr).await.unwrap();
    let init = PeerInit::PeerInit {
        username: "alice".into(),
        kind: ConnectionType::File,
        token: 0,
    };
    file.write_all(&init.to_frame()).await.unwrap();
    file.write_u32_le(token).await.unwrap();
    let offset = file.read_u64_le().await.unwrap();
    file.write_all(&data[usize::try_from(offset).unwrap()..])
        .await
        .unwrap();
    // The downloader closes once it has everything.
    let mut rest = Vec::new();
    tokio::time::timeout(TIMEOUT, file.read_to_end(&mut rest))
        .await
        .expect("client did not close the file connection")
        .unwrap();
    offset
}

fn alices_part(dir: &Path) -> std::path::PathBuf {
    download::part_path(&dir.join("01 - Song.flac"), "alice", PATH)
}

async fn full_download(
    listed: u64,
    existing_part: Option<&[u8]>,
) -> (u64, Vec<u8>, tempfile::TempDir) {
    let data = content(300_000);
    let dir = tempfile::tempdir().unwrap();
    if let Some(part) = existing_part {
        std::fs::write(alices_part(dir.path()), part).unwrap();
    }
    let mut server = FakeServer::start().await;
    let (client, mut events) = client(&server).await;
    let alice = TcpListener::bind("127.0.0.1:0").await.unwrap();

    client
        .download(DownloadRequest {
            username: "alice".into(),
            path: PATH.into(),
            directory: dir.path().to_owned(),
            save_as: None,
            allow_size_change: true,
            size: Some(listed),
        })
        .unwrap();
    assert_eq!(next_state(&mut events).await, DownloadState::Waiting);
    assert_eq!(next_state(&mut events).await, DownloadState::Connecting);

    let mut conn = connect_alice(&mut server, &alice).await;
    assert_eq!(
        recv(&mut conn).await,
        PeerMessage::QueueUpload { path: PATH.into() }
    );
    assert_eq!(
        recv(&mut conn).await,
        PeerMessage::PlaceInQueueRequest { path: PATH.into() }
    );
    conn.send(&PeerMessage::PlaceInQueueResponse {
        path: PATH.into(),
        place: 3,
    })
    .await
    .unwrap();
    wait_state(&mut events, |s| {
        *s == DownloadState::Queued { place: Some(3) }
    })
    .await;

    conn.send(&PeerMessage::TransferRequest {
        direction: TransferDirection::Upload,
        token: 99,
        path: PATH.into(),
        size: Some(data.len() as u64),
    })
    .await
    .unwrap();
    assert_eq!(
        recv(&mut conn).await,
        PeerMessage::TransferResponse {
            token: 99,
            allowed: true,
            size: None,
            reason: None
        }
    );
    wait_state(&mut events, |s| matches!(s, DownloadState::Starting { .. })).await;

    let offset = upload(listen_addr(client.session()), 99, &data).await;
    let DownloadState::Completed { path, size } = wait_state(&mut events, |s| {
        matches!(s, DownloadState::Completed { .. })
    })
    .await
    else {
        unreachable!()
    };
    assert_eq!(size, data.len() as u64);
    assert_eq!(path, dir.path().join("01 - Song.flac"));
    let written = std::fs::read(&path).unwrap();
    assert!(!alices_part(dir.path()).exists());
    assert_eq!(written, data);
    (offset, written, dir)
}

#[tokio::test]
async fn downloads_a_file() {
    let (offset, _, _dir) = full_download(301800, None).await;
    assert_eq!(offset, 0);
}

#[tokio::test]
async fn resumes_a_partial_file() {
    let data = content(300_000);
    let (offset, written, _dir) = full_download(300000, Some(&data[..123_456])).await;
    assert_eq!(offset, 123_456);
    assert_eq!(written, data);
}

#[tokio::test]
async fn denied_download_fails_with_reason() {
    let dir = tempfile::tempdir().unwrap();
    let mut server = FakeServer::start().await;
    let (client, mut events) = client(&server).await;
    let alice = TcpListener::bind("127.0.0.1:0").await.unwrap();
    client
        .download(DownloadRequest {
            username: "alice".into(),
            path: PATH.into(),
            directory: dir.path().to_owned(),
            save_as: None,
            allow_size_change: false,
            size: None,
        })
        .unwrap();
    let mut conn = connect_alice(&mut server, &alice).await;
    recv(&mut conn).await;
    conn.send(&PeerMessage::UploadDenied {
        path: PATH.into(),
        reason: "Too many files".into(),
    })
    .await
    .unwrap();
    let state = wait_state(&mut events, DownloadState::is_finished).await;
    assert_eq!(
        state,
        DownloadState::Failed {
            reason: "Too many files".into()
        }
    );
}

#[tokio::test]
async fn refuses_requests_for_files_we_do_not_share() {
    let dir = tempfile::tempdir().unwrap();
    let mut server = FakeServer::start().await;
    let (client, _events) = client(&server).await;
    let alice = TcpListener::bind("127.0.0.1:0").await.unwrap();
    client
        .download(DownloadRequest {
            username: "alice".into(),
            path: PATH.into(),
            directory: dir.path().to_owned(),
            save_as: None,
            allow_size_change: false,
            size: None,
        })
        .unwrap();
    let mut conn = connect_alice(&mut server, &alice).await;
    recv(&mut conn).await;
    recv(&mut conn).await;

    // An upload offer for something we never asked for.
    conn.send(&PeerMessage::TransferRequest {
        direction: TransferDirection::Upload,
        token: 5,
        path: "other.mp3".into(),
        size: Some(10),
    })
    .await
    .unwrap();
    assert_eq!(
        recv(&mut conn).await,
        PeerMessage::TransferResponse {
            token: 5,
            allowed: false,
            size: None,
            reason: Some("Cancelled".into())
        }
    );

    // Alice wants a file from us; we share nothing.
    conn.send(&PeerMessage::QueueUpload {
        path: "ours.flac".into(),
    })
    .await
    .unwrap();
    assert_eq!(
        recv(&mut conn).await,
        PeerMessage::UploadDenied {
            path: "ours.flac".into(),
            reason: "File not shared.".into()
        }
    );
}

#[tokio::test]
async fn stale_listing_restarts_partial_file() {
    let (offset, _, _dir) = full_download(301800, Some(b"stale")).await;
    assert_eq!(offset, 0);
}
