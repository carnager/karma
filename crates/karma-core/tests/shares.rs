//! Answering browse requests from our share index.

mod common;

use std::sync::Arc;

use common::{FakeServer, TIMEOUT, client, listen_addr};
use karma_core::PeerConnection;
use karma_proto::peer::PeerMessage;
use karma_proto::peer_init::PeerInit;
use karma_proto::server::code;
use karma_proto::types::ConnectionType;
use karma_proto::wire::Reader;
use karma_shares::{NoCache, ShareIndex};
use tokio::io::AsyncWriteExt;
use tokio::net::TcpStream;

fn index() -> (tempfile::TempDir, Arc<ShareIndex>) {
    let tmp = tempfile::tempdir().unwrap();
    let music = tmp.path().join("Music");
    for (path, size) in [
        ("Artist/Album/01.mp3", 10),
        ("Artist/Album/02.mp3", 20),
        ("Other/x.flac", 5),
    ] {
        let file = music.join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, vec![0; size]).unwrap();
    }
    let index = ShareIndex::scan(&[music], &mut NoCache, |_| {});
    (tmp, Arc::new(index))
}

async fn connect_as_peer(addr: std::net::SocketAddr, username: &str) -> PeerConnection {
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
        .expect("no answer")
        .unwrap()
        .expect("closed")
}

#[tokio::test]
async fn announces_counts_and_answers_browse() {
    let (_tmp, shares) = index();
    let mut server = FakeServer::start().await;
    let (client, _events) = client(&server).await;
    client.set_shares(Arc::clone(&shares)).unwrap();

    // The login announces nothing shared; the index brings the real counts.
    let counts = loop {
        let payload = server.expect(code::SHARED_FOLDERS_FILES).await;
        let r = &mut Reader::new(&payload);
        let counts = (r.u32().unwrap(), r.u32().unwrap());
        if counts != (0, 0) {
            break counts;
        }
    };
    assert_eq!(counts, (2, 3));

    let mut bob = connect_as_peer(listen_addr(client.session()), "bob").await;
    bob.send(&PeerMessage::SharedFileListRequest).await.unwrap();
    let PeerMessage::SharedFileListResponse(list) = recv(&mut bob).await else {
        panic!("expected a share listing");
    };
    assert_eq!(list, shares.listing());
    assert_eq!(list.folders[0].path, "Music\\Artist\\Album");

    bob.send(&PeerMessage::FolderContentsRequest {
        token: 9,
        folder: "Music\\Other".into(),
    })
    .await
    .unwrap();
    let PeerMessage::FolderContentsResponse {
        token,
        folder,
        folders,
    } = recv(&mut bob).await
    else {
        panic!("expected folder contents");
    };
    assert_eq!((token, folder.as_str()), (9, "Music\\Other"));
    assert_eq!(folders.len(), 1);
    assert_eq!(folders[0].files[0].name, "x.flac");
}

#[tokio::test]
async fn browse_right_after_a_change_gets_the_new_listing() {
    let (_tmp, shares) = index();
    let server = FakeServer::start().await;
    let (client, _events) = client(&server).await;
    // No wait between setting the shares and the request: if the listing
    // is still being built, the request waits for it.
    client.set_shares(Arc::clone(&shares)).unwrap();
    let mut bob = connect_as_peer(listen_addr(client.session()), "bob").await;
    bob.send(&PeerMessage::SharedFileListRequest).await.unwrap();
    let PeerMessage::SharedFileListResponse(list) = recv(&mut bob).await else {
        panic!("expected a share listing");
    };
    assert_eq!(list.folders.len(), 2);
}
