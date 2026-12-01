//! Joining the distributed network and answering searches from our shares.

mod common;

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use common::{FakeServer, TIMEOUT, client};
use karma_core::{Client, ClientEvent, PeerConnection};
use karma_proto::distributed::{DistributedMessage, DistributedSearch};
use karma_proto::peer::{PeerMessage, SearchResponse};
use karma_proto::peer_init::PeerInit;
use karma_proto::server::code;
use karma_proto::types::{ConnectionType, UserStats};
use karma_proto::wire::{Reader, Writer};
use karma_shares::{NoCache, ShareIndex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;

/// Long enough for something unwanted to happen.
const QUIET: Duration = Duration::from_millis(300);

fn share(client: &Client) -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    let music = tmp.path().join("Music");
    for path in ["Marlow Quay/Salt.mp3", "Marlow Quay/Undertow.mp3"] {
        let file = music.join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, [0; 10]).unwrap();
    }
    let index = ShareIndex::scan(&[music], &mut NoCache, |_| {});
    client.set_shares(Arc::new(index)).unwrap();
    tmp
}

async fn listener() -> (TcpListener, SocketAddr) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    (listener, addr)
}

/// Waits for our connection to `listener` and checks it's of `kind`.
async fn accept(listener: &TcpListener, kind: &ConnectionType) -> TcpStream {
    let (mut sock, _) = tokio::time::timeout(TIMEOUT, listener.accept())
        .await
        .expect("no connection")
        .unwrap();
    let len = sock.read_u32_le().await.unwrap();
    let mut body = vec![0; len as usize];
    sock.read_exact(&mut body).await.unwrap();
    let PeerInit::PeerInit {
        username,
        kind: got,
        ..
    } = PeerInit::from_body(&body).unwrap()
    else {
        panic!("expected PeerInit");
    };
    assert_eq!((username.as_str(), &got), ("tester", kind));
    sock
}

fn send_possible_parents(server: &FakeServer, names: &[&str]) {
    let mut w = Writer::frame_u32(code::POSSIBLE_PARENTS);
    w.list(names, |w, name| {
        w.string(name).ipv4([127, 0, 0, 1].into()).u32(1);
    });
    server.send(w.finish());
}

fn search(username: &str, token: u32, query: &str) -> DistributedMessage {
    DistributedMessage::Search(DistributedSearch {
        username: username.into(),
        token,
        query: query.into(),
    })
}

/// A search sent by the server itself.
fn send_embedded(server: &FakeServer, message: &DistributedMessage) {
    let mut w = Writer::frame_u32(code::EMBEDDED_MESSAGE);
    w.raw(&message.to_frame()[4..]);
    server.send(w.finish());
}

async fn send(sock: &mut TcpStream, message: &DistributedMessage) {
    sock.write_all(&message.to_frame()).await.unwrap();
}

/// Answers address lookups until `username` is asked for.
async fn expect_lookup(server: &mut FakeServer, username: &str, addr: SocketAddr) {
    loop {
        let payload = server.expect(code::GET_PEER_ADDRESS).await;
        let asked = Reader::new(&payload).string().unwrap();
        if asked == username {
            return server.send_peer_address(username, addr);
        }
    }
}

/// Waits for our answer to a search by `username`.
async fn expect_answer(server: &mut FakeServer, username: &str) -> SearchResponse {
    let (searcher, addr) = listener().await;
    expect_lookup(server, username, addr).await;
    let sock = accept(&searcher, &ConnectionType::Peer).await;
    let mut conn = PeerConnection::new("tester", sock);
    let message = tokio::time::timeout(TIMEOUT, conn.recv())
        .await
        .expect("no answer")
        .unwrap()
        .expect("closed");
    let PeerMessage::FileSearchResponse(response) = message else {
        panic!("expected a search response, got {message:?}");
    };
    response
}

/// Waits until we joined or left the network.
async fn expect_joined(events: &mut mpsc::Receiver<ClientEvent>, want: bool) {
    tokio::time::timeout(TIMEOUT, async {
        loop {
            match events.recv().await.expect("client ended") {
                ClientEvent::SearchNetwork { joined } if joined == want => return,
                _ => {}
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("joined never became {want}"));
}

/// Suggests `name` as a parent and returns our connection to them.
async fn connect_parent(server: &mut FakeServer, name: &str) -> TcpStream {
    let (parent, addr) = listener().await;
    send_possible_parents(server, &[name]);
    expect_lookup(server, name, addr).await;
    accept(&parent, &ConnectionType::Distributed).await
}

async fn expect_place(server: &mut FakeServer, root: &str, level: u32) {
    let payload = server.expect(code::BRANCH_ROOT).await;
    assert_eq!(Reader::new(&payload).string().unwrap(), root);
    let payload = server.expect(code::BRANCH_LEVEL).await;
    assert_eq!(Reader::new(&payload).u32().unwrap(), level);
}

#[tokio::test]
async fn adopts_a_parent_and_answers_searches() {
    let mut server = FakeServer::start().await;
    let (client, mut events) = client(&server).await;
    let _shares = share(&client);
    assert_eq!(server.expect(code::HAVE_NO_PARENT).await, [1]);
    expect_place(&mut server, "tester", 0).await;
    assert_eq!(server.expect(code::ACCEPT_CHILDREN).await, [0]);

    // Our speed, as the server remembers it.
    let mut w = Writer::frame_u32(code::GET_USER_STATS);
    w.string("tester");
    UserStats {
        upload_speed: 123_456,
        ..UserStats::default()
    }
    .write(&mut w);
    server.send(w.finish());

    let mut parent = connect_parent(&mut server, "parent").await;
    send(&mut parent, &DistributedMessage::BranchLevel(1)).await;
    send(&mut parent, &DistributedMessage::BranchRoot("root".into())).await;
    send(&mut parent, &search("bob", 77, "marlow salt")).await;

    assert_eq!(server.expect(code::HAVE_NO_PARENT).await, [0]);
    expect_place(&mut server, "root", 2).await;
    expect_joined(&mut events, true).await;

    let answer = expect_answer(&mut server, "bob").await;
    assert_eq!((answer.username.as_str(), answer.token), ("tester", 77));
    assert!(answer.slot_free);
    assert_eq!(answer.upload_speed, 123_456);
    let names: Vec<&str> = answer.files.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(names, ["Music\\Marlow Quay\\Salt.mp3"]);

    // The parent moves in the network, and we with it.
    send(&mut parent, &DistributedMessage::BranchLevel(4)).await;
    expect_place(&mut server, "root", 5).await;

    // Without the parent we need a new one.
    drop(parent);
    expect_joined(&mut events, false).await;
    assert_eq!(server.expect(code::HAVE_NO_PARENT).await, [1]);
    expect_place(&mut server, "tester", 0).await;
    let _second = connect_parent(&mut server, "parent").await;
}

#[tokio::test]
async fn searches_before_the_branch_information_are_not_trusted() {
    let mut server = FakeServer::start().await;
    let (client, mut events) = client(&server).await;
    let _shares = share(&client);
    let mut parent = connect_parent(&mut server, "parent").await;
    send(&mut parent, &search("early", 1, "marlow salt")).await;
    // A level of 0 means the parent is the root, even if it doesn't say so.
    send(&mut parent, &DistributedMessage::BranchLevel(0)).await;
    send(&mut parent, &search("later", 2, "marlow salt")).await;
    expect_joined(&mut events, true).await;
    // The first lookup is for the second search.
    let payload = server.expect(code::GET_PEER_ADDRESS).await;
    assert_eq!(Reader::new(&payload).string().unwrap(), "later");
}

#[tokio::test]
async fn refuses_a_parent_below_ourselves() {
    let mut server = FakeServer::start().await;
    let (client, _events) = client(&server).await;
    let _shares = share(&client);
    let mut parent = connect_parent(&mut server, "parent").await;
    send(&mut parent, &DistributedMessage::BranchLevel(3)).await;
    send(
        &mut parent,
        &DistributedMessage::BranchRoot("tester".into()),
    )
    .await;
    let closed = tokio::time::timeout(TIMEOUT, parent.read_u8()).await;
    assert!(closed.expect("connection stays open").is_err());
}

#[tokio::test]
async fn one_parent_at_a_time() {
    let mut server = FakeServer::start().await;
    let (client, mut events) = client(&server).await;
    let _shares = share(&client);
    let mut slow = connect_parent(&mut server, "slow").await;
    send(&mut slow, &DistributedMessage::BranchLevel(0)).await;
    let mut fast = connect_parent(&mut server, "fast").await;
    send(&mut fast, &DistributedMessage::BranchLevel(0)).await;
    send(&mut fast, &search("bob", 1, "no such song")).await;
    expect_joined(&mut events, true).await;
    let closed = tokio::time::timeout(TIMEOUT, slow.read_u8()).await;
    assert!(closed.expect("connection stays open").is_err());

    // More suggestions aren't followed while we have a parent.
    while tokio::time::timeout(QUIET, server.expect(code::GET_PEER_ADDRESS))
        .await
        .is_ok()
    {}
    send_possible_parents(&server, &["another"]);
    let asked = tokio::time::timeout(QUIET, server.expect(code::GET_PEER_ADDRESS)).await;
    assert!(asked.is_err(), "looked up another parent");
}

#[tokio::test]
async fn answers_searches_sent_by_the_server() {
    let mut server = FakeServer::start().await;
    let (client, mut events) = client(&server).await;
    let _shares = share(&client);
    // A branch root's searches come embedded in server messages.
    send_embedded(&server, &search("bob", 5, "undertow"));
    expect_joined(&mut events, true).await;
    let answer = expect_answer(&mut server, "bob").await;
    assert_eq!((answer.token, answer.files.len()), (5, 1));

    // User and room searches come as they are.
    let mut w = Writer::frame_u32(code::FILE_SEARCH);
    w.string("carol").u32(6).string("MARLOW -salt");
    server.send(w.finish());
    let answer = expect_answer(&mut server, "carol").await;
    assert_eq!(answer.token, 6);
    assert_eq!(answer.files[0].name, "Music\\Marlow Quay\\Undertow.mp3");
}

#[tokio::test]
async fn keeps_quiet_when_it_should() {
    let mut server = FakeServer::start().await;
    let (client, _events) = client(&server).await;
    let _shares = share(&client);
    let mut w = Writer::frame_u32(code::EXCLUDED_SEARCH_PHRASES);
    w.list(&["Under", ""], |w, phrase| {
        w.string(phrase);
    });
    server.send(w.finish());
    // Our own search, one without matches, and a phrase the server excludes.
    send_embedded(&server, &search("tester", 1, "marlow salt"));
    send_embedded(&server, &search("nobody", 2, "something else"));
    send_embedded(&server, &search("excluded", 3, "undertow"));
    // Matches are found in order, so this one comes after any other.
    send_embedded(&server, &search("bob", 4, "marlow quay"));
    let payload = server.expect(code::GET_PEER_ADDRESS).await;
    assert_eq!(Reader::new(&payload).string().unwrap(), "bob");
}

#[tokio::test]
async fn starts_over_when_the_server_says_so() {
    let mut server = FakeServer::start().await;
    let (client, mut events) = client(&server).await;
    let _shares = share(&client);
    let mut parent = connect_parent(&mut server, "parent").await;
    send(&mut parent, &DistributedMessage::BranchLevel(0)).await;
    send(&mut parent, &search("bob", 1, "no such song")).await;
    expect_joined(&mut events, true).await;
    server.send(Writer::frame_u32(code::RESET_DISTRIBUTED).finish());
    expect_joined(&mut events, false).await;
    let closed = tokio::time::timeout(TIMEOUT, parent.read_u8()).await;
    assert!(closed.expect("connection stays open").is_err());
    let _again = connect_parent(&mut server, "parent").await;
}
