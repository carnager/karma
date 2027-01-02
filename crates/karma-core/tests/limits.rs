//! The client's resource limits.

mod common;

use std::time::Duration;

use common::{FakeServer, TIMEOUT, client_with, listen_addr};
use karma_core::{ClientConfig, ClientEvent, DownloadRequest, DownloadState, PeerConnection, peer};
use karma_proto::peer::{FileAttributes, FileEntry, PeerMessage, SearchResponse};
use karma_proto::peer_init::PeerInit;
use karma_proto::server::code;
use karma_proto::types::ConnectionType;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;

fn config() -> ClientConfig {
    ClientConfig::default()
}

/// Opens a `P` connection to the client as `username`.
async fn connect_as(addr: std::net::SocketAddr, username: &str) -> TcpStream {
    let mut sock = TcpStream::connect(addr).await.unwrap();
    let init = PeerInit::PeerInit {
        username: username.into(),
        kind: ConnectionType::Peer,
        token: 0,
    };
    sock.write_all(&init.to_frame()).await.unwrap();
    sock
}

/// Whether the client closes `sock` within a short while.
async fn gets_closed(sock: &mut TcpStream) -> bool {
    let mut buf = [0; 64];
    matches!(
        tokio::time::timeout(Duration::from_millis(500), sock.read(&mut buf)).await,
        Ok(Ok(0) | Err(_))
    )
}

async fn download_state(
    events: &mut mpsc::Receiver<ClientEvent>,
    id: u64,
    want: impl Fn(&DownloadState) -> bool,
) -> DownloadState {
    loop {
        let event = tokio::time::timeout(TIMEOUT, events.recv())
            .await
            .expect("no event")
            .expect("client ended");
        if let ClientEvent::Download(update) = event
            && update.id == id
            && want(&update.state)
        {
            return update.state;
        }
    }
}

fn request(path: &str) -> DownloadRequest {
    DownloadRequest {
        username: "alice".into(),
        path: path.into(),
        directory: std::env::temp_dir(),
        save_as: None,
        allow_size_change: false,
        size: None,
    }
}

#[tokio::test]
async fn downloads_wait_for_a_free_slot() {
    let mut server = FakeServer::start().await;
    let (client, mut events) = client_with(
        &server,
        ClientConfig {
            max_active_downloads: 1,
            ..config()
        },
    )
    .await;
    let alice = TcpListener::bind("127.0.0.1:0").await.unwrap();

    let first = client.download(request("first.flac")).unwrap();
    let second = client.download(request("second.flac")).unwrap();

    server.expect(code::GET_PEER_ADDRESS).await;
    server.send_peer_address("alice", alice.local_addr().unwrap());
    let (mut sock, _) = alice.accept().await.unwrap();
    peer::read_init(&mut sock).await.unwrap();
    let mut conn = PeerConnection::new("tester", sock);

    // Only the first is requested.
    assert_eq!(
        conn.recv().await.unwrap().unwrap(),
        PeerMessage::QueueUpload {
            path: "first.flac".into()
        }
    );
    conn.recv().await.unwrap(); // PlaceInQueueRequest
    assert!(
        tokio::time::timeout(Duration::from_millis(300), conn.recv())
            .await
            .is_err(),
        "second download was requested too early"
    );

    // Once the first finishes, the second goes out.
    conn.send(&PeerMessage::UploadDenied {
        path: "first.flac".into(),
        reason: "File not shared.".into(),
    })
    .await
    .unwrap();
    download_state(&mut events, first, DownloadState::is_finished).await;
    download_state(&mut events, second, |s| {
        matches!(s, DownloadState::Queued { .. })
    })
    .await;
    assert_eq!(
        conn.recv().await.unwrap().unwrap(),
        PeerMessage::QueueUpload {
            path: "second.flac".into()
        }
    );
}

#[tokio::test]
async fn idle_connections_make_room_for_new_ones() {
    let server = FakeServer::start().await;
    let (client, _events) = client_with(
        &server,
        ClientConfig {
            max_peer_connections: 1,
            ..config()
        },
    )
    .await;
    let addr = listen_addr(client.session());

    let mut carol = connect_as(addr, "carol").await;
    let hello = PeerMessage::FolderContentsResponse {
        token: 0,
        folder: String::new(),
        folders: Vec::new(),
    };
    carol.write_all(&hello.to_frame()).await.unwrap();
    // Give the client a moment to hear carol before dave arrives.
    tokio::time::sleep(Duration::from_millis(100)).await;
    let mut dave = connect_as(addr, "dave").await;

    assert!(
        gets_closed(&mut carol).await,
        "carol should have been evicted"
    );
    assert!(!gets_closed(&mut dave).await, "dave should stay connected");
}

#[tokio::test]
async fn new_connections_may_deliver_first() {
    let server = FakeServer::start().await;
    let (client, mut events) = client_with(
        &server,
        ClientConfig {
            max_peer_connections: 1,
            ..config()
        },
    )
    .await;
    let token = client.search("anything").unwrap();
    let addr = listen_addr(client.session());
    let mut carol = connect_as(addr, "carol").await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    let mut dave = connect_as(addr, "dave").await;
    tokio::time::sleep(Duration::from_millis(100)).await;

    // Both are over the limit, but neither said anything yet.
    let mut eve = connect_as(addr, "eve").await;
    assert!(
        gets_closed(&mut eve).await,
        "there's an end to the overdraft"
    );
    for (name, sock) in [("carol", &mut carol), ("dave", &mut dave)] {
        let response = PeerMessage::FileSearchResponse(SearchResponse {
            username: name.into(),
            token,
            files: Vec::new(),
            slot_free: true,
            upload_speed: 0,
            queue_length: 0,
            private_files: Vec::new(),
        });
        sock.write_all(&response.to_frame()).await.unwrap();
        loop {
            let event = tokio::time::timeout(TIMEOUT, events.recv()).await;
            match event.expect("result lost").expect("client ended") {
                ClientEvent::SearchResult { username, .. } if username == name => break,
                _ => {}
            }
        }
    }
    // Now they can be closed again.
    let mut frank = connect_as(addr, "frank").await;
    assert!(gets_closed(&mut carol).await);
    assert!(!gets_closed(&mut frank).await);
}

#[tokio::test]
async fn connections_with_downloads_are_kept() {
    let mut server = FakeServer::start().await;
    let (client, _events) = client_with(
        &server,
        ClientConfig {
            max_peer_connections: 1,
            ..config()
        },
    )
    .await;
    let alice = TcpListener::bind("127.0.0.1:0").await.unwrap();
    client.download(request("song.flac")).unwrap();
    server.expect(code::GET_PEER_ADDRESS).await;
    server.send_peer_address("alice", alice.local_addr().unwrap());
    let (mut alice_sock, _) = alice.accept().await.unwrap();
    peer::read_init(&mut alice_sock).await.unwrap();
    let mut alice_conn = PeerConnection::new("tester", alice_sock);
    alice_conn.recv().await.unwrap();

    // The only slot belongs to alice's download: carol is turned away.
    let mut carol = connect_as(listen_addr(client.session()), "carol").await;
    assert!(
        gets_closed(&mut carol).await,
        "carol should have been refused"
    );
    alice_conn.recv().await.unwrap(); // still connected: PlaceInQueueRequest
}

#[tokio::test]
async fn search_results_are_capped() {
    let mut server = FakeServer::start().await;
    let (client, mut events) = client_with(
        &server,
        ClientConfig {
            max_search_results: 3,
            ..config()
        },
    )
    .await;
    let token = client.search("anything").unwrap();
    server.expect(code::FILE_SEARCH).await;

    let response = |username: &str| {
        PeerMessage::FileSearchResponse(SearchResponse {
            username: username.into(),
            token,
            files: vec![
                FileEntry {
                    name: "a.mp3".into(),
                    size: 1,
                    attributes: FileAttributes::default(),
                };
                2
            ],
            slot_free: true,
            upload_speed: 0,
            queue_length: 0,
            private_files: vec![],
        })
    };
    let mut peers = Vec::new();
    for name in ["p1", "p2", "p3"] {
        let mut sock = connect_as(listen_addr(client.session()), name).await;
        sock.write_all(&response(name).to_frame()).await.unwrap();
        peers.push(sock);
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    let mut got = 0;
    while let Ok(Some(event)) =
        tokio::time::timeout(Duration::from_millis(500), events.recv()).await
    {
        if matches!(event, ClientEvent::SearchResult { .. }) {
            got += 1;
        }
    }
    // 2 files, then 4 (over the cap of 3): the third response is dropped.
    assert_eq!(got, 2);
}
