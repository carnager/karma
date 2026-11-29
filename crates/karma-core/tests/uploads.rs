//! Serving files to peers.

mod common;

use std::sync::Arc;

use common::{FakeServer, TIMEOUT, client_with, listen_addr};
use karma_core::{ClientConfig, ClientEvent, PeerConnection, UploadState, peer};
use karma_proto::peer::{PeerMessage, TransferDirection};
use karma_proto::peer_init::PeerInit;
use karma_proto::server::code;
use karma_proto::types::ConnectionType;
use karma_proto::wire::Reader;
use karma_shares::{NoCache, ShareIndex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;

const SONG: &str = "Music\\Album\\01 - Song.flac";
const OTHER: &str = "Music\\Album\\02 - Other.flac";

fn content(len: usize) -> Vec<u8> {
    (0..len).map(|i| u8::try_from(i % 251).unwrap()).collect()
}

struct Setup {
    _tmp: tempfile::TempDir,
    server: FakeServer,
    client: karma_core::Client,
    events: mpsc::Receiver<ClientEvent>,
}

async fn setup(slots: usize) -> Setup {
    let tmp = tempfile::tempdir().unwrap();
    let album = tmp.path().join("Music/Album");
    std::fs::create_dir_all(&album).unwrap();
    std::fs::write(album.join("01 - Song.flac"), content(200_000)).unwrap();
    std::fs::write(album.join("02 - Other.flac"), content(1000)).unwrap();
    let shares = ShareIndex::scan(&[tmp.path().join("Music")], &mut NoCache, |_| {});

    let server = FakeServer::start().await;
    let config = ClientConfig {
        upload_slots: slots,
        ..ClientConfig::default()
    };
    let (client, events) = client_with(&server, config).await;
    client.set_shares(Arc::new(shares)).unwrap();
    Setup {
        _tmp: tmp,
        server,
        client,
        events,
    }
}

async fn connect_as(addr: std::net::SocketAddr, username: &str) -> PeerConnection {
    let mut sock = TcpStream::connect(addr).await.unwrap();
    let init = PeerInit::PeerInit {
        username: username.into(),
        kind: ConnectionType::Peer,
        token: 0,
    };
    sock.write_all(&init.to_frame()).await.unwrap();
    PeerConnection::new("tester", sock)
}

async fn recv(conn: &mut PeerConnection) -> PeerMessage {
    tokio::time::timeout(TIMEOUT, conn.recv())
        .await
        .expect("no message")
        .unwrap()
        .expect("closed")
}

/// Skips messages until one matches.
async fn recv_matching(
    conn: &mut PeerConnection,
    want: impl Fn(&PeerMessage) -> bool,
) -> PeerMessage {
    loop {
        let msg = recv(conn).await;
        if want(&msg) {
            return msg;
        }
    }
}

async fn upload_state(
    events: &mut mpsc::Receiver<ClientEvent>,
    want: impl Fn(&UploadState) -> bool,
) -> UploadState {
    loop {
        let event = tokio::time::timeout(TIMEOUT, events.recv())
            .await
            .expect("no event")
            .expect("client ended");
        if let ClientEvent::Upload(update) = event
            && want(&update.state)
        {
            return update.state;
        }
    }
}

/// Our offer to upload, as the peer sees it: (token, size).
async fn expect_offer(conn: &mut PeerConnection, path: &str) -> (u32, u64) {
    let msg = recv_matching(conn, |m| matches!(m, PeerMessage::TransferRequest { .. })).await;
    let PeerMessage::TransferRequest {
        direction: TransferDirection::Upload,
        token,
        path: offered,
        size: Some(size),
    } = msg
    else {
        panic!("unexpected offer {msg:?}");
    };
    assert_eq!(offered, path);
    (token, size)
}

#[tokio::test]
async fn uploads_a_file_resuming_where_the_peer_stopped() {
    let mut s = setup(2).await;
    let mut bob = connect_as(listen_addr(s.client.session()), "bob").await;
    bob.send(&PeerMessage::QueueUpload { path: SONG.into() })
        .await
        .unwrap();
    upload_state(&mut s.events, |st| *st == UploadState::Queued).await;

    let (token, size) = expect_offer(&mut bob, SONG).await;
    assert_eq!(size, 200_000);
    bob.send(&PeerMessage::TransferResponse {
        token,
        allowed: true,
        size: None,
        reason: None,
    })
    .await
    .unwrap();

    // We connect to bob for the file transfer.
    let bob_files = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let payload = s.server.expect(code::CONNECT_TO_PEER).await;
    let r = &mut Reader::new(&payload);
    r.u32().unwrap();
    assert_eq!(r.string().unwrap(), "bob");
    assert_eq!(r.string().unwrap(), "F");
    s.server.expect(code::GET_PEER_ADDRESS).await;
    s.server
        .send_peer_address("bob", bob_files.local_addr().unwrap());
    let (mut file, _) = tokio::time::timeout(TIMEOUT, bob_files.accept())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(
        peer::read_init(&mut file).await.unwrap(),
        PeerInit::PeerInit {
            kind: ConnectionType::File,
            ..
        }
    ));
    assert_eq!(file.read_u32_le().await.unwrap(), token);
    // Bob has the first 50 000 bytes already.
    file.write_u64_le(50_000).await.unwrap();
    let mut received = vec![0; 150_000];
    tokio::time::timeout(TIMEOUT, file.read_exact(&mut received))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(received, content(200_000)[50_000..]);
    drop(file); // the downloader closes when done

    let state = upload_state(&mut s.events, UploadState::is_finished).await;
    assert_eq!(state, UploadState::Completed { size: 200_000 });
    s.server.expect(code::SEND_UPLOAD_SPEED).await;
}

#[tokio::test]
async fn refuses_files_we_do_not_share() {
    let s = setup(2).await;
    let mut bob = connect_as(listen_addr(s.client.session()), "bob").await;
    for path in [
        "Music\\Album\\nope.flac",
        "Music\\Album\\..\\..\\etc\\passwd",
    ] {
        bob.send(&PeerMessage::QueueUpload { path: path.into() })
            .await
            .unwrap();
        assert_eq!(
            recv(&mut bob).await,
            PeerMessage::UploadDenied {
                path: path.into(),
                reason: "File not shared.".into()
            }
        );
    }
}

#[tokio::test]
async fn legacy_download_request_is_queued() {
    let s = setup(2).await;
    let mut carol = connect_as(listen_addr(s.client.session()), "carol").await;
    carol
        .send(&PeerMessage::TransferRequest {
            direction: TransferDirection::Download,
            token: 5,
            path: OTHER.into(),
            size: None,
        })
        .await
        .unwrap();
    assert_eq!(
        recv(&mut carol).await,
        PeerMessage::TransferResponse {
            token: 5,
            allowed: false,
            size: None,
            reason: Some("Queued".into())
        }
    );
    // …and then offered the normal way.
    expect_offer(&mut carol, OTHER).await;
}

#[tokio::test]
async fn one_slot_serves_one_user_at_a_time() {
    let mut s = setup(1).await;
    let addr = listen_addr(s.client.session());
    let mut bob = connect_as(addr, "bob").await;
    let mut carol = connect_as(addr, "carol").await;
    bob.send(&PeerMessage::QueueUpload { path: SONG.into() })
        .await
        .unwrap();
    let (token, _) = expect_offer(&mut bob, SONG).await;
    carol
        .send(&PeerMessage::QueueUpload { path: OTHER.into() })
        .await
        .unwrap();
    carol
        .send(&PeerMessage::PlaceInQueueRequest { path: OTHER.into() })
        .await
        .unwrap();
    assert_eq!(
        recv(&mut carol).await,
        PeerMessage::PlaceInQueueResponse {
            path: OTHER.into(),
            place: 1
        }
    );

    // The only slot is taken, and our user info says so.
    carol.send(&PeerMessage::UserInfoRequest).await.unwrap();
    let PeerMessage::UserInfoResponse(info) = recv(&mut carol).await else {
        panic!("expected user info");
    };
    assert_eq!(
        (info.upload_slots, info.queue_length, info.slot_free),
        (1, 1, false)
    );

    // Bob declines, which frees the slot for carol.
    bob.send(&PeerMessage::TransferResponse {
        token,
        allowed: false,
        size: None,
        reason: Some("Cancelled".into()),
    })
    .await
    .unwrap();
    let state = upload_state(&mut s.events, UploadState::is_finished).await;
    assert_eq!(
        state,
        UploadState::Failed {
            reason: "Cancelled".into()
        }
    );
    expect_offer(&mut carol, OTHER).await;
}
