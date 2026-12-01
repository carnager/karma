//! Blocked and preferred users, our profile, and limits that change.

mod common;

use std::collections::HashSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

use common::{FakeServer, TIMEOUT, client_with, listen_addr};
use karma_core::{Client, ClientConfig, PeerConnection, People, Profile, Slots, SpeedLimits};
use karma_proto::peer::{PeerMessage, TransferDirection};
use karma_proto::peer_init::PeerInit;
use karma_proto::server::code;
use karma_proto::types::ConnectionType;
use karma_proto::wire::Reader;
use karma_shares::{NoCache, ShareIndex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const SONG: &str = "Music\\song.mp3";
const SIZE: usize = 100_000;

fn share(client: &Client) -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    let music = tmp.path().join("Music");
    std::fs::create_dir(&music).unwrap();
    std::fs::write(music.join("song.mp3"), vec![7; SIZE]).unwrap();
    let index = ShareIndex::scan(&[music], &mut NoCache, |_| {});
    client.set_shares(Arc::new(index)).unwrap();
    tmp
}

async fn connect(client: &Client, username: &str) -> PeerConnection {
    let mut sock = TcpStream::connect(listen_addr(client.session()))
        .await
        .unwrap();
    let init = PeerInit::PeerInit {
        username: username.into(),
        kind: ConnectionType::Peer,
        token: 0,
    };
    sock.write_all(&init.to_frame()).await.unwrap();
    PeerConnection::new("", sock)
}

async fn recv(conn: &mut PeerConnection) -> PeerMessage {
    tokio::time::timeout(TIMEOUT, conn.recv())
        .await
        .expect("no message")
        .unwrap()
        .expect("closed")
}

async fn want_song(conn: &mut PeerConnection) {
    let path = SONG.to_owned();
    conn.send(&PeerMessage::QueueUpload { path }).await.unwrap();
}

async fn place(conn: &mut PeerConnection) -> u32 {
    let path = SONG.to_owned();
    conn.send(&PeerMessage::PlaceInQueueRequest { path })
        .await
        .unwrap();
    match recv(conn).await {
        PeerMessage::PlaceInQueueResponse { place, .. } => place,
        other => panic!("{other:?}"),
    }
}

fn people(blocked: &[&str], preferred: &[&str], watched: &[&str]) -> People {
    let set =
        |names: &[&str]| -> HashSet<String> { names.iter().map(|n| (*n).to_owned()).collect() };
    People {
        blocked: set(blocked),
        preferred: set(preferred),
        watched: set(watched),
    }
}

fn slots(uploads: usize) -> ClientConfig {
    ClientConfig {
        upload_slots: uploads,
        ..ClientConfig::default()
    }
}

#[tokio::test]
async fn blocked_users_get_nothing() {
    let server = FakeServer::start().await;
    let (client, _events) = client_with(&server, slots(0)).await;
    let _shares = share(&client);
    // Waiting already when blocked.
    let mut mallory = connect(&client, "mallory").await;
    want_song(&mut mallory).await;
    let path = SONG.to_owned();
    mallory
        .send(&PeerMessage::PlaceInQueueRequest { path: path.clone() })
        .await
        .unwrap();
    recv(&mut mallory).await;
    client.set_people(people(&["mallory"], &[], &[])).unwrap();
    assert!(matches!(
        recv(&mut mallory).await,
        PeerMessage::UploadDenied { .. }
    ));

    want_song(&mut mallory).await;
    let PeerMessage::UploadDenied { reason, .. } = recv(&mut mallory).await else {
        panic!("not denied");
    };
    assert_eq!(reason, "File not shared.", "as if it weren't there");
    mallory
        .send(&PeerMessage::SharedFileListRequest)
        .await
        .unwrap();
    let PeerMessage::SharedFileListResponse(list) = recv(&mut mallory).await else {
        panic!("no listing");
    };
    assert_eq!(list.folders, []);
    mallory
        .send(&PeerMessage::FolderContentsRequest {
            token: 1,
            folder: "Music".into(),
        })
        .await
        .unwrap();
    let PeerMessage::FolderContentsResponse { folders, .. } = recv(&mut mallory).await else {
        panic!("no folder");
    };
    assert_eq!(folders, []);
}

#[tokio::test]
async fn preferred_users_come_first_and_slots_can_change() {
    let server = FakeServer::start().await;
    let (client, _events) = client_with(&server, slots(0)).await;
    let _shares = share(&client);
    client.set_people(people(&[], &["friend"], &[])).unwrap();
    let mut first = connect(&client, "first").await;
    want_song(&mut first).await;
    assert_eq!(place(&mut first).await, 1);
    let mut friend = connect(&client, "friend").await;
    want_song(&mut friend).await;
    assert_eq!(place(&mut friend).await, 1);
    assert_eq!(place(&mut first).await, 2);

    // One slot opens, for the friend.
    let slots = Slots {
        downloads: 1,
        uploads: 1,
    };
    client.set_slots(slots).unwrap();
    assert!(matches!(
        recv(&mut friend).await,
        PeerMessage::TransferRequest {
            direction: TransferDirection::Upload,
            ..
        }
    ));
    let other = tokio::time::timeout(Duration::from_millis(300), first.recv()).await;
    assert!(other.is_err(), "only one slot");
}

#[tokio::test]
async fn profile_and_buddies() {
    let mut server = FakeServer::start().await;
    let (client, _events) = client_with(&server, slots(1)).await;
    let profile = Profile {
        description: "hello".into(),
        picture: Some(Arc::new(vec![1, 2, 3])),
    };
    client.set_profile(profile).unwrap();
    let mut bob = connect(&client, "bob").await;
    bob.send(&PeerMessage::UserInfoRequest).await.unwrap();
    let PeerMessage::UserInfoResponse(info) = recv(&mut bob).await else {
        panic!("no info");
    };
    assert_eq!(info.description, "hello");
    assert_eq!(info.picture, Some(vec![1, 2, 3]));

    let name = |payload: Vec<u8>| Reader::new(&payload).string().unwrap();
    client.set_people(people(&[], &[], &["bob"])).unwrap();
    assert_eq!(name(server.expect(code::WATCH_USER).await), "bob");
    // Only what changes is told.
    client
        .set_people(people(&[], &[], &["bob", "eve"]))
        .unwrap();
    assert_eq!(name(server.expect(code::WATCH_USER).await), "eve");
    client.set_people(people(&[], &[], &["eve"])).unwrap();
    assert_eq!(name(server.expect(code::UNWATCH_USER).await), "bob");
}

#[tokio::test]
async fn uploads_keep_to_the_limit() {
    let mut server = FakeServer::start().await;
    let (client, _events) = client_with(&server, slots(1)).await;
    let _shares = share(&client);
    client.set_speed_limits(SpeedLimits {
        down: None,
        up: Some(100_000),
    });
    let mut bob = connect(&client, "bob").await;
    want_song(&mut bob).await;
    let PeerMessage::TransferRequest { token, .. } = recv(&mut bob).await else {
        panic!("not offered");
    };
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    bob.send(&PeerMessage::TransferResponse {
        token,
        allowed: true,
        size: None,
        reason: None,
    })
    .await
    .unwrap();
    server.expect(code::GET_PEER_ADDRESS).await;
    server.send_peer_address("bob", listener.local_addr().unwrap());
    let (mut file, _) = listener.accept().await.unwrap();
    karma_core::peer::read_init(&mut file).await.unwrap();
    file.read_u32_le().await.unwrap();
    file.write_u64_le(0).await.unwrap();

    let start = Instant::now();
    let mut half = vec![0; SIZE / 2];
    file.read_exact(&mut half).await.unwrap();
    let took = start.elapsed().as_secs_f64();
    assert!((0.3..1.5).contains(&took), "half of it took {took} s");
    // The rest comes at full speed once the limit is gone.
    client.set_speed_limits(SpeedLimits::default());
    let start = Instant::now();
    file.read_exact(&mut half).await.unwrap();
    assert!(start.elapsed() < Duration::from_millis(250));
}
