//! Browsing users, asking for their info, and restarting downloads.

mod common;

use common::{FakeServer, TIMEOUT, client};
use karma_core::{ClientEvent, DownloadRequest, DownloadState, PeerConnection, RequestError, peer};
use karma_proto::peer::{
    FileAttributes, FileEntry, PeerMessage, SharedFileList, SharedFolder, UserInfo,
};
use karma_proto::server::code;
use tokio::net::TcpListener;
use tokio::sync::mpsc;

fn shares() -> SharedFileList {
    SharedFileList {
        folders: vec![SharedFolder {
            path: "Music\\Album".into(),
            files: vec![FileEntry {
                name: "01.flac".into(),
                size: 1000,
                attributes: FileAttributes::default(),
            }],
        }],
        private_folders: vec![],
    }
}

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
async fn browse_shares_one_request_between_callers() {
    let mut server = FakeServer::start().await;
    let (client, _events) = client(&server).await;
    let alice = TcpListener::bind("127.0.0.1:0").await.unwrap();

    let first = tokio::spawn({
        let client = client.clone();
        async move { client.browse("alice").await }
    });
    let second = tokio::spawn({
        let client = client.clone();
        async move { client.browse("alice").await }
    });

    let mut conn = accept_alice(&mut server, &alice).await;
    assert_eq!(
        conn.recv().await.unwrap().unwrap(),
        PeerMessage::SharedFileListRequest
    );
    conn.send(&PeerMessage::SharedFileListResponse(shares()))
        .await
        .unwrap();

    assert_eq!(first.await.unwrap().unwrap(), shares());
    assert_eq!(second.await.unwrap().unwrap(), shares());
    // Only one request went out.
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(200), conn.recv())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn browse_offline_user_fails() {
    let mut server = FakeServer::start().await;
    let (client, _events) = client(&server).await;
    let browse = tokio::spawn({
        let client = client.clone();
        async move { client.browse("ghost").await }
    });
    server.expect(code::GET_PEER_ADDRESS).await;
    server.send_peer_address("ghost", "0.0.0.0:0".parse().unwrap());
    let result = tokio::time::timeout(TIMEOUT, browse)
        .await
        .unwrap()
        .unwrap();
    assert!(
        matches!(&result, Err(RequestError::Peer(reason)) if reason == "user is offline"),
        "{result:?}"
    );
}

#[tokio::test]
async fn user_info() {
    let mut server = FakeServer::start().await;
    let (client, _events) = client(&server).await;
    let alice = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let info = tokio::spawn({
        let client = client.clone();
        async move { client.user_info("alice").await }
    });
    let mut conn = accept_alice(&mut server, &alice).await;
    assert_eq!(
        conn.recv().await.unwrap().unwrap(),
        PeerMessage::UserInfoRequest
    );
    let answer = UserInfo {
        description: "hi".into(),
        picture: None,
        upload_slots: 2,
        queue_length: 1,
        slot_free: true,
        upload_permission: None,
    };
    conn.send(&PeerMessage::UserInfoResponse(answer.clone()))
        .await
        .unwrap();
    assert_eq!(info.await.unwrap().unwrap(), answer);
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

#[tokio::test]
async fn finished_download_can_be_started_again() {
    let mut server = FakeServer::start().await;
    let (client, mut events) = client(&server).await;
    let alice = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let request = DownloadRequest {
        username: "alice".into(),
        path: "a.flac".into(),
        directory: std::env::temp_dir(),
        save_as: None,
        allow_size_change: false,
        size: None,
    };
    client.download_with_id(7, request.clone()).unwrap();
    let mut conn = accept_alice(&mut server, &alice).await;
    conn.recv().await.unwrap(); // QueueUpload
    conn.recv().await.unwrap(); // PlaceInQueueRequest
    conn.send(&PeerMessage::UploadDenied {
        path: "a.flac".into(),
        reason: "Queue full".into(),
    })
    .await
    .unwrap();
    wait_state(&mut events, DownloadState::is_finished).await;

    // Same id again: it starts over.
    client.download_with_id(7, request).unwrap();
    wait_state(&mut events, |s| *s == DownloadState::Waiting).await;
    assert_eq!(
        conn.recv().await.unwrap().unwrap(),
        PeerMessage::QueueUpload {
            path: "a.flac".into()
        }
    );
}
