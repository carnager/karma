//! Login against an in-process fake server.

use std::net::Ipv4Addr;
use std::time::Duration;

use karma_core::{ServerConnection, ServerError};
use karma_proto::server::{LoginRejection, ServerResponse, code, md5_hex};
use karma_proto::types::Secret;
use karma_proto::wire::{Reader, Writer};
use karma_proto::{MAJOR_VERSION, MINOR_VERSION};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const TIMEOUT: Duration = Duration::from_secs(5);

async fn read_frame(sock: &mut TcpStream) -> (u32, Vec<u8>) {
    let len = sock.read_u32_le().await.unwrap() as usize;
    let mut body = vec![0; len];
    sock.read_exact(&mut body).await.unwrap();
    let payload = body.split_off(4);
    (u32::from_le_bytes(body.try_into().unwrap()), payload)
}

/// Starts a fake server that checks the login request, then sends `replies`.
async fn fake_server(replies: Vec<Vec<u8>>) -> std::net::SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        let (code, payload) = read_frame(&mut sock).await;
        assert_eq!(code, code::LOGIN);

        let r = &mut Reader::new(&payload);
        let username = r.string().unwrap();
        let password = r.string().unwrap();
        assert_eq!((username.as_str(), password.as_str()), ("tester", "secret"));
        assert_eq!(r.u32().unwrap(), MAJOR_VERSION);
        assert_eq!(r.string().unwrap(), md5_hex(b"testersecret"));
        assert_eq!(r.u32().unwrap(), MINOR_VERSION);
        assert!(r.is_empty());

        for reply in replies {
            sock.write_all(&reply).await.unwrap();
        }
        // Keep the socket open until the client is done.
        let _ = sock.read_u8().await;
    });
    addr
}

fn login_ok() -> Vec<u8> {
    let mut w = Writer::frame_u32(code::LOGIN);
    w.bool(true)
        .string("Welcome to Soulseek")
        .ipv4(Ipv4Addr::new(203, 0, 113, 9))
        .string(&md5_hex(b"secret"))
        .bool(false);
    w.finish()
}

#[tokio::test]
async fn login_succeeds_and_messages_follow() {
    let mut privileged = Writer::frame_u32(code::PRIVILEGED_USERS);
    privileged.list(&["alice", "bob"], |w, s| {
        w.string(s);
    });
    let mut unknown = Writer::frame_u32(4242);
    unknown.u8(1);
    // A malformed message must be skipped without killing the connection.
    let mut truncated = Writer::frame_u32(code::SAY_CHATROOM);
    truncated.string("only-a-room");

    let addr = fake_server(vec![
        login_ok(),
        truncated.finish(),
        privileged.finish(),
        unknown.finish(),
    ])
    .await;

    let mut conn = ServerConnection::connect(addr).await.unwrap();
    let info = conn
        .login("tester", Secret::new("secret"), TIMEOUT)
        .await
        .unwrap();
    assert_eq!(info.motd, "Welcome to Soulseek");
    assert_eq!(info.own_ip, Ipv4Addr::new(203, 0, 113, 9));

    assert_eq!(
        conn.recv().await.unwrap(),
        ServerResponse::PrivilegedUsers(vec!["alice".into(), "bob".into()])
    );
    assert!(matches!(
        conn.recv().await.unwrap(),
        ServerResponse::Unknown { code: 4242, .. }
    ));
}

#[tokio::test]
async fn login_rejected() {
    let mut w = Writer::frame_u32(code::LOGIN);
    w.bool(false).string("INVALIDPASS");
    let addr = fake_server(vec![w.finish()]).await;

    let mut conn = ServerConnection::connect(addr).await.unwrap();
    let err = conn
        .login("tester", Secret::new("secret"), TIMEOUT)
        .await
        .unwrap_err();
    assert!(matches!(
        err,
        ServerError::LoginRejected {
            reason: LoginRejection::InvalidPassword,
            detail: None
        }
    ));
}

#[tokio::test]
async fn login_times_out() {
    let addr = fake_server(vec![]).await;
    let mut conn = ServerConnection::connect(addr).await.unwrap();
    let err = conn
        .login("tester", Secret::new("secret"), Duration::from_millis(200))
        .await
        .unwrap_err();
    assert!(matches!(err, ServerError::LoginTimeout(_)));
}
