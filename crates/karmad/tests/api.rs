//! karmad's API against a fake Soulseek server.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use futures_util::StreamExt;
use http_body_util::BodyExt;
use karma_core::{ClientConfig, SessionConfig};
use karma_proto::peer::{FileAttributes, FileEntry, PeerMessage, SearchResponse};
use karma_proto::peer_init::PeerInit;
use karma_proto::server::code;
use karma_proto::types::{ConnectionType, Secret};
use karma_proto::wire::Reader;
use karma_store::Store;
use karma_testkit::{FakeServer, TIMEOUT, closed_port};
use karmad::{Daemon, DaemonConfig, api};
use serde_json::{Value, json};
use tokio::io::AsyncWriteExt;
use tokio::net::TcpStream;
use tower::ServiceExt;

const TOKEN: &str = "test-token";

fn config(server: SocketAddr, download_dir: &std::path::Path) -> DaemonConfig {
    DaemonConfig {
        session: SessionConfig {
            server: server.to_string(),
            username: "tester".into(),
            password: Secret::new("pw"),
            listen_port: 0,
            login_timeout: TIMEOUT,
        },
        client: ClientConfig::default(),
        download_dir: download_dir.to_owned(),
    }
}

async fn wait_for(daemon: &Daemon, state: &str) {
    tokio::time::timeout(TIMEOUT, async {
        loop {
            let status = serde_json::to_value(daemon.status()).unwrap();
            if status["connection"]["state"] == state {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("daemon never got {state}: {:?}", daemon.status()));
}

/// A daemon connected to a fake server, with its API.
struct Harness {
    daemon: Arc<Daemon>,
    router: Router,
    server: FakeServer,
    _dir: tempfile::TempDir,
}

async fn connected() -> Harness {
    let server = FakeServer::start().await;
    let dir = tempfile::tempdir().unwrap();
    let daemon = Daemon::new(
        config(server.addr, dir.path()),
        Store::open_in_memory().unwrap(),
    );
    daemon.spawn();
    wait_for(&daemon, "connected").await;
    let router = api::router(daemon.clone(), TOKEN);
    Harness {
        daemon,
        router,
        server,
        _dir: dir,
    }
}

async fn call(
    router: &Router,
    method: &str,
    uri: &str,
    body: Option<Value>,
    token: Option<&str>,
) -> (StatusCode, Value) {
    let mut request = Request::builder().method(method).uri(uri);
    if let Some(token) = token {
        request = request.header("authorization", format!("Bearer {token}"));
    }
    let body = match body {
        Some(body) => {
            request = request.header("content-type", "application/json");
            Body::from(body.to_string())
        }
        None => Body::empty(),
    };
    let response = router
        .clone()
        .oneshot(request.body(body).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let json = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap()
    };
    (status, json)
}

async fn authed(
    router: &Router,
    method: &str,
    uri: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    call(router, method, uri, body, Some(TOKEN)).await
}

#[tokio::test]
async fn requires_the_token() {
    let h = connected().await;
    let (status, body) = call(&h.router, "GET", "/api/v1/status", None, None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body["error"], "missing or wrong token");
    let (status, _) = call(&h.router, "GET", "/api/v1/status", None, Some("nope")).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _) = call(
        &h.router,
        "GET",
        "/api/v1/status?token=test-token",
        None,
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    let (status, body) = authed(&h.router, "GET", "/api/v1/status", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["username"], "tester");
    assert_eq!(body["connection"]["state"], "connected");
    assert!(body["listen_port"].as_u64().unwrap() > 0);
}

#[tokio::test]
async fn serves_openapi_without_token() {
    let h = connected().await;
    let (status, body) = call(&h.router, "GET", "/api/v1/openapi.json", None, None).await;
    assert_eq!(status, StatusCode::OK);
    for path in [
        "/api/v1/downloads",
        "/api/v1/searches/{id}",
        "/api/v1/events",
    ] {
        assert!(body["paths"].get(path).is_some(), "missing {path}");
    }
    assert!(body["components"]["schemas"].get("DownloadState").is_some());
    let (status, _) = authed(&h.router, "GET", "/api/v1/nope", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn download_lifecycle() {
    let mut h = connected().await;
    let (status, added) = authed(
        &h.router,
        "POST",
        "/api/v1/downloads",
        Some(json!({"username": "alice", "files": ["@@x\\Music\\Album\\01.flac"]})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let id = added[0]["id"].as_u64().unwrap();
    assert!(added[0]["directory"].as_str().unwrap().ends_with("/Album"));

    // The client got it: it watches alice.
    let payload = h.server.expect(code::WATCH_USER).await;
    assert_eq!(Reader::new(&payload).string().unwrap(), "alice");

    let (_, list) = authed(&h.router, "GET", "/api/v1/downloads", None).await;
    assert_eq!(list.as_array().unwrap().len(), 1);
    assert_eq!(list[0]["path"], "@@x\\Music\\Album\\01.flac");

    let uri = format!("/api/v1/downloads/{id}");
    assert_eq!(
        authed(&h.router, "DELETE", &uri, None).await.0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        authed(&h.router, "DELETE", &uri, None).await.0,
        StatusCode::NOT_FOUND
    );
    let (_, list) = authed(&h.router, "GET", "/api/v1/downloads", None).await;
    assert_eq!(list, json!([]));
}

#[tokio::test]
async fn rejects_bad_requests() {
    let h = connected().await;
    let (status, body) = authed(
        &h.router,
        "POST",
        "/api/v1/searches",
        Some(json!({"query": "  "})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], "the search query is empty");
    let (status, _) = authed(
        &h.router,
        "POST",
        "/api/v1/downloads",
        Some(json!({"username": "alice", "files": []})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        authed(&h.router, "GET", "/api/v1/searches/999", None)
            .await
            .0,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn search_results_arrive_over_the_websocket() {
    let mut h = connected().await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(axum::serve(listener, h.router.clone()).into_future());

    let url = format!("ws://{addr}/api/v1/events?token={TOKEN}");
    let (mut ws, _) = tokio_tungstenite::connect_async(url).await.unwrap();
    let mut next_event = async || -> Value {
        let msg = tokio::time::timeout(TIMEOUT, ws.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        serde_json::from_str(msg.to_text().unwrap()).unwrap()
    };
    let first = next_event().await;
    assert_eq!(first["type"], "status");

    let (status, search) = authed(
        &h.router,
        "POST",
        "/api/v1/searches",
        Some(json!({"query": "aphex twin"})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let id = search["id"].as_u64().unwrap();
    let payload = h.server.expect(code::FILE_SEARCH).await;
    assert_eq!(u64::from(Reader::new(&payload).u32().unwrap()), id);

    // A peer with a match connects to the daemon's listener.
    let port = h.daemon.status().listen_port.unwrap();
    let mut peer = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let init = PeerInit::PeerInit {
        username: "alice".into(),
        kind: ConnectionType::Peer,
        token: 0,
    };
    peer.write_all(&init.to_frame()).await.unwrap();
    let response = PeerMessage::FileSearchResponse(SearchResponse {
        username: "alice".into(),
        token: u32::try_from(id).unwrap(),
        files: vec![FileEntry {
            name: "Music\\Xtal.flac".into(),
            size: 40_000_000,
            attributes: FileAttributes {
                duration: Some(293),
                sample_rate: Some(44_100),
                bit_depth: Some(16),
                ..FileAttributes::default()
            },
        }],
        slot_free: true,
        upload_speed: 1_000_000,
        queue_length: 0,
        private_files: vec![],
    });
    peer.write_all(&response.to_frame()).await.unwrap();

    let event = next_event().await;
    assert_eq!(event["type"], "search_result");
    assert_eq!(event["search_id"], id);
    assert_eq!(event["result"]["username"], "alice");
    assert_eq!(event["result"]["files"][0]["sample_rate"], 44_100);

    let (_, results) = authed(&h.router, "GET", &format!("/api/v1/searches/{id}"), None).await;
    assert_eq!(results["search"]["responses"], 1);
    assert_eq!(results["search"]["files"], 1);
    assert_eq!(
        results["results"][0]["files"][0]["path"],
        "Music\\Xtal.flac"
    );
}

#[tokio::test]
async fn works_offline_and_restores_the_queue_on_connect() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("karma.db");

    // Server unreachable: searching needs a connection, queueing doesn't.
    let daemon = Daemon::new(
        config(closed_port().await, dir.path()),
        Store::open(&db).unwrap(),
    );
    daemon.spawn();
    wait_for(&daemon, "disconnected").await;
    let router = api::router(daemon.clone(), TOKEN);
    let (status, _) = authed(
        &router,
        "POST",
        "/api/v1/searches",
        Some(json!({"query": "x"})),
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    let (status, _) = authed(
        &router,
        "POST",
        "/api/v1/downloads",
        Some(json!({"username": "alice", "files": ["a.flac"]})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    drop(router);
    drop(daemon);

    // A new daemon on the same database picks the download up.
    let mut server = FakeServer::start().await;
    let daemon = Daemon::new(config(server.addr, dir.path()), Store::open(&db).unwrap());
    daemon.spawn();
    wait_for(&daemon, "connected").await;
    let payload = server.expect(code::WATCH_USER).await;
    assert_eq!(Reader::new(&payload).string().unwrap(), "alice");
}
