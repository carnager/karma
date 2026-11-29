//! A search from request to result, against a fake server and a fake peer.

mod common;

use common::{FakeServer, TIMEOUT, listen_addr, session};
use karma_core::{PeerConnection, SessionEvent, peer};
use karma_proto::peer::{FileAttributes, FileEntry, PeerMessage, SearchResponse};
use karma_proto::peer_init::PeerInit;
use karma_proto::server::code;
use karma_proto::types::ConnectionType;
use karma_proto::wire::Reader;
use tokio::io::AsyncWriteExt;
use tokio::net::TcpStream;
use tokio::sync::mpsc;

#[tokio::test]
async fn search_result_arrives_on_incoming_connection() {
    let mut server = FakeServer::start().await;
    let (session, mut events) = session(&server).await;

    let token = session.search("aphex twin").unwrap();
    let payload = server.expect(code::FILE_SEARCH).await;
    let r = &mut Reader::new(&payload);
    assert_eq!(r.u32().unwrap(), token);
    assert_eq!(r.string().unwrap(), "aphex twin");

    // A peer with a match connects to us and sends its result.
    let result = SearchResponse {
        username: "alice".into(),
        token,
        files: vec![FileEntry {
            name: "@@music\\Aphex Twin\\Xtal.flac".into(),
            size: 40_000_000,
            attributes: FileAttributes {
                duration: Some(293),
                ..FileAttributes::default()
            },
        }],
        slot_free: true,
        upload_speed: 500_000,
        queue_length: 0,
        private_files: vec![],
    };
    let mut alice = TcpStream::connect(listen_addr(&session)).await.unwrap();
    let init = PeerInit::PeerInit {
        username: "alice".into(),
        kind: ConnectionType::Peer,
        token: 0,
    };
    alice.write_all(&init.to_frame()).await.unwrap();
    alice
        .write_all(&PeerMessage::FileSearchResponse(result.clone()).to_frame())
        .await
        .unwrap();

    let event = tokio::time::timeout(TIMEOUT, events.recv())
        .await
        .unwrap()
        .unwrap();
    let SessionEvent::Peer(incoming) = event else {
        panic!("unexpected event {event:?}");
    };
    let (tx, mut rx) = mpsc::channel(8);
    tokio::spawn(peer::forward_messages(
        PeerConnection::new(incoming.username, incoming.stream),
        tx,
    ));

    let envelope = tokio::time::timeout(TIMEOUT, rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(envelope.username, "alice");
    assert_eq!(envelope.message, PeerMessage::FileSearchResponse(result));

    // Closing the connection ends the forwarding.
    drop(alice);
    assert!(
        tokio::time::timeout(TIMEOUT, rx.recv())
            .await
            .unwrap()
            .is_none()
    );
}
