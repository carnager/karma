//! Getting a download from another source.

mod common;

use std::path::{Path, PathBuf};

use common::{FakeServer, TIMEOUT, client, listen_addr};
use karma_core::{Client, ClientEvent, DownloadRequest, DownloadState, PeerConnection, download};
use karma_proto::peer::{PeerMessage, TransferDirection};
use karma_proto::peer_init::PeerInit;
use karma_proto::server::code;
use karma_proto::types::ConnectionType;
use karma_proto::wire::Reader;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::mpsc;

const ALICES: &str = "A\\Album\\01 Song.flac";
const BOBS: &str = "B\\Other\\song.flac";

async fn connect(client: &Client, username: &str, kind: ConnectionType) -> TcpStream {
    let mut sock = TcpStream::connect(listen_addr(client.session()))
        .await
        .unwrap();
    let init = PeerInit::PeerInit {
        username: username.into(),
        kind,
        token: 0,
    };
    sock.write_all(&init.to_frame()).await.unwrap();
    sock
}

/// Skips messages until we're asked for `path`.
async fn expect_queued(conn: &mut PeerConnection, path: &str) {
    loop {
        let message = tokio::time::timeout(TIMEOUT, conn.recv())
            .await
            .expect("not asked for the file")
            .unwrap()
            .expect("closed");
        if message == (PeerMessage::QueueUpload { path: path.into() }) {
            return;
        }
    }
}

/// Offers a file and returns whether it was accepted.
async fn offer(conn: &mut PeerConnection, token: u32, path: &str, size: u64) -> bool {
    conn.send(&PeerMessage::TransferRequest {
        direction: TransferDirection::Upload,
        token,
        path: path.into(),
        size: Some(size),
    })
    .await
    .unwrap();
    loop {
        let message = tokio::time::timeout(TIMEOUT, conn.recv()).await;
        if let PeerMessage::TransferResponse { allowed, .. } = message.unwrap().unwrap().unwrap() {
            return allowed;
        }
    }
}

/// Opens the file connection and returns it with the offset asked for.
async fn file_connection(client: &Client, username: &str, token: u32) -> (TcpStream, u64) {
    let mut file = connect(client, username, ConnectionType::File).await;
    file.write_u32_le(token).await.unwrap();
    let offset = file.read_u64_le().await.unwrap();
    (file, offset)
}

async fn wait_for(
    events: &mut mpsc::Receiver<ClientEvent>,
    username: &str,
    want: impl Fn(&DownloadState) -> bool,
) -> DownloadState {
    tokio::time::timeout(TIMEOUT, async {
        loop {
            if let Some(ClientEvent::Download(update)) = events.recv().await
                && update.username == username
                && want(&update.state)
            {
                return update.state;
            }
        }
    })
    .await
    .expect("state never came")
}

fn bobs(dir: &Path, size: u64) -> DownloadRequest {
    DownloadRequest {
        save_as: Some("01 Song.flac".into()),
        allow_size_change: false,
        size: Some(size),
        ..DownloadRequest::new("bob", BOBS, dir)
    }
}

fn parts(dir: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "part"))
        .collect()
}

#[tokio::test]
async fn starts_over_with_the_new_source() {
    let dir = tempfile::tempdir().unwrap();
    let mut server = FakeServer::start().await;
    let (client, mut events) = client(&server).await;
    let mut alice = PeerConnection::new("", connect(&client, "alice", ConnectionType::Peer).await);
    let mut bob = PeerConnection::new("", connect(&client, "bob", ConnectionType::Peer).await);
    // Both are known before they're needed.
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;

    let id = client
        .download(DownloadRequest::new("alice", ALICES, dir.path()))
        .unwrap();
    expect_queued(&mut alice, ALICES).await;
    assert!(offer(&mut alice, 1, ALICES, 1000).await);
    let (mut file, offset) = file_connection(&client, "alice", 1).await;
    assert_eq!(offset, 0);
    file.write_all(&[b'a'; 600]).await.unwrap();
    let part = download::part_path(&dir.path().join("01 Song.flac"), "alice", ALICES);
    tokio::time::timeout(TIMEOUT, async {
        while !part.exists() {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();

    client.replace_download(id, bobs(dir.path(), 1000)).unwrap();
    wait_for(&mut events, "bob", |s| *s == DownloadState::Waiting).await;
    assert!(!part.exists(), "alice's part is of no use");
    // We don't wait for alice anymore, and she's told if she still offers.
    let payload = server.expect(code::UNWATCH_USER).await;
    assert_eq!(Reader::new(&payload).string().unwrap(), "alice");
    assert!(!offer(&mut alice, 2, ALICES, 1000).await);

    expect_queued(&mut bob, BOBS).await;
    assert!(offer(&mut bob, 3, BOBS, 1000).await);
    let (mut file, offset) = file_connection(&client, "bob", 3).await;
    assert_eq!(offset, 0, "nothing of alice's is kept");
    file.write_all(&[b'b'; 1000]).await.unwrap();
    let done = wait_for(&mut events, "bob", DownloadState::is_finished).await;
    let path = dir.path().join("01 Song.flac");
    assert_eq!(
        done,
        DownloadState::Completed {
            path: path.clone(),
            size: 1000
        }
    );
    assert_eq!(std::fs::read(path).unwrap(), [b'b'; 1000]);
    assert_eq!(parts(dir.path()), [] as [PathBuf; 0]);

    // Too late to get it from elsewhere.
    client.replace_download(id, bobs(dir.path(), 1000)).unwrap();
    wait_for(&mut events, "bob", |s| {
        matches!(s, DownloadState::Completed { .. })
    })
    .await;
}

#[tokio::test]
async fn another_file_by_that_name_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let server = FakeServer::start().await;
    let (client, mut events) = client(&server).await;
    let mut bob = PeerConnection::new("", connect(&client, "bob", ConnectionType::Peer).await);
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    // Replacing one the client doesn't know (it failed in an earlier
    // session) starts it.
    client.replace_download(7, bobs(dir.path(), 1000)).unwrap();
    expect_queued(&mut bob, BOBS).await;
    assert!(!offer(&mut bob, 1, BOBS, 999).await);
    let state = wait_for(&mut events, "bob", DownloadState::is_finished).await;
    let DownloadState::Failed { reason } = state else {
        panic!("{state:?}");
    };
    assert!(!download::is_local_failure(&reason), "others may have it");
}

#[tokio::test]
async fn a_full_disk_is_not_the_sources_fault() {
    let dir = tempfile::tempdir().unwrap();
    // A file where the folder should be.
    let blocked = dir.path().join("blocked");
    std::fs::write(&blocked, "").unwrap();
    let server = FakeServer::start().await;
    let (client, mut events) = client(&server).await;
    let mut bob = PeerConnection::new("", connect(&client, "bob", ConnectionType::Peer).await);
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    client
        .download(DownloadRequest::new("bob", BOBS, blocked))
        .unwrap();
    expect_queued(&mut bob, BOBS).await;
    assert!(offer(&mut bob, 1, BOBS, 10).await);
    let _file = connect(&client, "bob", ConnectionType::File)
        .await
        .write_u32_le(1)
        .await;
    let state = wait_for(&mut events, "bob", DownloadState::is_finished).await;
    let DownloadState::Failed { reason } = state else {
        panic!("{state:?}");
    };
    assert!(download::is_local_failure(&reason), "{reason}");
}
