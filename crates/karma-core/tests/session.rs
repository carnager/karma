//! Peer connection establishment through a session, against a fake server.

mod common;

use std::time::Duration;

use common::{FakeServer, TIMEOUT, closed_port, listen_addr, session};
use karma_core::{PeerConnectError, SessionEvent, peer};
use karma_proto::peer_init::PeerInit;
use karma_proto::server::code;
use karma_proto::types::ConnectionType;
use karma_proto::wire::Reader;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

/// Reads the token from a `ConnectToPeer` request.
fn connect_to_peer_token(payload: &[u8]) -> (u32, String) {
    let r = &mut Reader::new(payload);
    let token = r.u32().unwrap();
    let username = r.string().unwrap();
    assert_eq!(r.string().unwrap(), "P");
    (token, username)
}

#[tokio::test]
async fn announces_listen_port_after_login() {
    let mut server = FakeServer::start().await;
    let (session, _events) = session(&server).await;
    let payload = server.expect(code::SET_WAIT_PORT).await;
    let port = Reader::new(&payload).u32().unwrap();
    assert_eq!(port, u32::from(session.listen_port()));
    assert_ne!(port, 0);
}

#[tokio::test]
async fn direct_connection() {
    let mut server = FakeServer::start().await;
    let (session, _events) = session(&server).await;
    let bob = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let bob_addr = bob.local_addr().unwrap();

    let connect = tokio::spawn({
        let session = session.clone();
        async move { session.connect_peer("bob", ConnectionType::Peer).await }
    });

    let (_, username) = connect_to_peer_token(&server.expect(code::CONNECT_TO_PEER).await);
    assert_eq!(username, "bob");
    server.expect(code::GET_PEER_ADDRESS).await;
    server.send_peer_address("bob", bob_addr);

    let (mut sock, _) = bob.accept().await.unwrap();
    assert_eq!(
        peer::read_init(&mut sock).await.unwrap(),
        PeerInit::PeerInit {
            username: "tester".into(),
            kind: ConnectionType::Peer,
            token: 0
        }
    );
    assert!(connect.await.unwrap().is_ok());
}

#[tokio::test]
async fn indirect_connection_when_direct_fails() {
    let mut server = FakeServer::start().await;
    let (session, _events) = session(&server).await;

    let connect = tokio::spawn({
        let session = session.clone();
        async move { session.connect_peer("bob", ConnectionType::Peer).await }
    });

    let (token, _) = connect_to_peer_token(&server.expect(code::CONNECT_TO_PEER).await);
    server.expect(code::GET_PEER_ADDRESS).await;
    server.send_peer_address("bob", closed_port().await);

    // Bob, told by the server, connects to us with the token.
    let mut bob = TcpStream::connect(listen_addr(&session)).await.unwrap();
    bob.write_all(&PeerInit::PierceFirewall { token }.to_frame())
        .await
        .unwrap();

    let mut ours = tokio::time::timeout(TIMEOUT, connect)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    // It really is bob's socket.
    bob.write_all(b"ping").await.unwrap();
    let mut buf = [0; 4];
    ours.read_exact(&mut buf).await.unwrap();
    assert_eq!(&buf, b"ping");
}

#[tokio::test]
async fn offline_user() {
    let mut server = FakeServer::start().await;
    let (session, _events) = session(&server).await;

    let connect = tokio::spawn({
        let session = session.clone();
        async move { session.connect_peer("ghost", ConnectionType::Peer).await }
    });
    server.expect(code::GET_PEER_ADDRESS).await;
    server.send_peer_address("ghost", "0.0.0.0:0".parse().unwrap());

    let result = tokio::time::timeout(TIMEOUT, connect)
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(result, Err(PeerConnectError::Offline(name)) if name == "ghost"));
}

#[tokio::test]
async fn unreachable_when_both_paths_fail() {
    let mut server = FakeServer::start().await;
    let (session, _events) = session(&server).await;

    let connect = tokio::spawn({
        let session = session.clone();
        async move { session.connect_peer("bob", ConnectionType::Peer).await }
    });
    let (token, _) = connect_to_peer_token(&server.expect(code::CONNECT_TO_PEER).await);
    server.expect(code::GET_PEER_ADDRESS).await;
    server.send_peer_address("bob", closed_port().await);
    server.send_cant_connect(token);

    let result = tokio::time::timeout(TIMEOUT, connect)
        .await
        .unwrap()
        .unwrap();
    assert!(
        matches!(result, Err(PeerConnectError::Unreachable { .. })),
        "{result:?}"
    );
}

#[tokio::test]
async fn unknown_pierce_token_is_ignored() {
    let server = FakeServer::start().await;
    let (session, mut events) = session(&server).await;

    let mut stranger = TcpStream::connect(listen_addr(&session)).await.unwrap();
    stranger
        .write_all(&PeerInit::PierceFirewall { token: 12345 }.to_frame())
        .await
        .unwrap();
    // The session drops the socket and reports nothing.
    let mut buf = [0; 1];
    assert_eq!(stranger.read(&mut buf).await.unwrap(), 0);
    assert!(events.try_recv().is_err());
}

#[tokio::test]
async fn incoming_direct_connection() {
    let server = FakeServer::start().await;
    let (session, mut events) = session(&server).await;

    let mut carol = TcpStream::connect(listen_addr(&session)).await.unwrap();
    let init = PeerInit::PeerInit {
        username: "carol".into(),
        kind: ConnectionType::Peer,
        token: 0,
    };
    carol.write_all(&init.to_frame()).await.unwrap();

    let event = tokio::time::timeout(TIMEOUT, events.recv())
        .await
        .unwrap()
        .unwrap();
    let SessionEvent::Peer(peer) = event else {
        panic!("unexpected event {event:?}");
    };
    assert_eq!(peer.username, "carol");
    assert_eq!(peer.kind, ConnectionType::Peer);
}

#[tokio::test]
async fn answers_indirect_request_from_firewalled_peer() {
    let server = FakeServer::start().await;
    let (_session, mut events) = session(&server).await;
    let dave = TcpListener::bind("127.0.0.1:0").await.unwrap();

    server.send_connect_to_peer("dave", dave.local_addr().unwrap(), 77);

    let (mut sock, _) = tokio::time::timeout(TIMEOUT, dave.accept())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        peer::read_init(&mut sock).await.unwrap(),
        PeerInit::PierceFirewall { token: 77 }
    );
    let event = tokio::time::timeout(TIMEOUT, events.recv())
        .await
        .unwrap()
        .unwrap();
    let SessionEvent::Peer(peer) = event else {
        panic!("unexpected event {event:?}");
    };
    assert_eq!((peer.username.as_str(), peer.token), ("dave", 77));
}

#[tokio::test]
async fn reports_failed_indirect_answer_to_server() {
    let mut server = FakeServer::start().await;
    let (_session, _events) = session(&server).await;

    server.send_connect_to_peer("erin", closed_port().await, 88);

    let payload = server.expect(code::CANT_CONNECT_TO_PEER).await;
    let r = &mut Reader::new(&payload);
    assert_eq!(r.u32().unwrap(), 88);
    assert_eq!(r.string().unwrap(), "erin");
}

#[tokio::test]
async fn user_without_port_is_reached_indirectly() {
    let mut server = FakeServer::start().await;
    let (session, _events) = session(&server).await;

    let connect = tokio::spawn({
        let session = session.clone();
        async move { session.connect_peer("bob", ConnectionType::Peer).await }
    });
    let (token, _) = connect_to_peer_token(&server.expect(code::CONNECT_TO_PEER).await);
    server.expect(code::GET_PEER_ADDRESS).await;
    // Online (real IP) but no port announced yet: not offline.
    server.send_peer_address("bob", "127.0.0.1:0".parse().unwrap());

    let mut bob = TcpStream::connect(listen_addr(&session)).await.unwrap();
    bob.write_all(&PeerInit::PierceFirewall { token }.to_frame())
        .await
        .unwrap();
    let result = tokio::time::timeout(TIMEOUT, connect)
        .await
        .unwrap()
        .unwrap();
    assert!(result.is_ok(), "{result:?}");
}

#[tokio::test]
async fn a_flood_of_connection_requests_waits_its_turn() {
    async fn accepted(listener: &TcpListener) -> Vec<TcpStream> {
        let mut all = Vec::new();
        while let Ok(conn) =
            tokio::time::timeout(Duration::from_millis(300), listener.accept()).await
        {
            all.push(conn.unwrap().0);
        }
        all
    }

    let server = FakeServer::start().await;
    let (_session, mut events) = common::session_with(&server, 3).await;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    for token in 0..10 {
        server.send_connect_to_peer("results", addr, token);
    }
    // Nobody takes over the first ones yet.
    let mut open = accepted(&listener).await;
    assert_eq!(open.len(), 3);

    // Transfers don't wait behind them.
    server.send_connect_to_peer_as("transfer", addr, 99, "F");
    assert_eq!(accepted(&listener).await.len(), 1);

    // Taking them over makes room for the others.
    let mut taken = Vec::new();
    while taken.len() < 11 {
        let event = tokio::time::timeout(TIMEOUT, events.recv()).await.unwrap();
        if let Some(SessionEvent::Peer(peer)) = event {
            taken.push(peer.username.clone());
        }
    }
    open.extend(accepted(&listener).await);
    assert_eq!(open.len(), 10);
}

#[tokio::test]
async fn listens_on_a_second_port() {
    let server = FakeServer::start().await;
    let (session, mut events) = session(&server).await;
    let second = closed_port().await;
    session.also_listen(Some(second.port())).unwrap();
    // Asking again changes nothing.
    session.also_listen(Some(second.port())).unwrap();
    for addr in [second, listen_addr(&session)] {
        let mut bob = TcpStream::connect(addr).await.unwrap();
        let init = PeerInit::PeerInit {
            username: "bob".into(),
            kind: ConnectionType::Peer,
            token: 0,
        };
        bob.write_all(&init.to_frame()).await.unwrap();
        loop {
            let event = tokio::time::timeout(TIMEOUT, events.recv()).await.unwrap();
            if let SessionEvent::Peer(peer) = event.unwrap() {
                assert_eq!(peer.username, "bob");
                break;
            }
        }
    }

    session.also_listen(None).unwrap();
    tokio::time::timeout(TIMEOUT, async {
        while TcpStream::connect(second).await.is_ok() {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("still listening");
    assert!(TcpStream::connect(listen_addr(&session)).await.is_ok());
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn uses_only_the_given_interface() {
    let server = FakeServer::start().await;
    let config = |interface: &str| karma_core::SessionConfig {
        server: server.addr.to_string(),
        username: "tester".into(),
        password: karma_proto::types::Secret::new("pw"),
        listen_port: 0,
        interface: Some(interface.into()),
        login_timeout: TIMEOUT,
        max_pending_peers: 10,
        allow_private_peers: true,
    };
    let (session, _, _events) = karma_core::Session::connect(config("lo")).await.unwrap();
    assert!(TcpStream::connect(listen_addr(&session)).await.is_ok());

    // A VPN that's down is no reason to go around it.
    let error = karma_core::Session::connect(config("karma-none"))
        .await
        .err()
        .unwrap()
        .to_string();
    assert!(error.contains("karma-none"), "{error}");
}

#[tokio::test]
async fn gets_its_port_back_when_reconnecting() {
    let server = FakeServer::start().await;
    let (first, _events) = session(&server).await;
    let port = first.listen_port();
    let server = FakeServer::start().await;
    let config = karma_core::SessionConfig {
        server: server.addr.to_string(),
        username: "tester".into(),
        password: karma_proto::types::Secret::new("pw"),
        listen_port: port,
        interface: None,
        login_timeout: TIMEOUT,
        max_pending_peers: 10,
        allow_private_peers: true,
    };
    first.disconnect();
    let (second, _, _events) = karma_core::Session::connect(config).await.unwrap();
    assert_eq!(second.listen_port(), port);
}
