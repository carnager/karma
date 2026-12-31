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
use karma_portmap::Mapper;
use karma_proto::peer::{FileAttributes, FileEntry, PeerMessage, SearchResponse};
use karma_proto::peer_init::PeerInit;
use karma_proto::server::code;
use karma_proto::types::{ConnectionType, Secret, UserStatus};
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
            max_pending_peers: karma_core::session::DEFAULT_MAX_PENDING_PEERS,
            allow_private_peers: true,
            interface: None,
        },
        client: ClientConfig::default(),
        port_mapping: false,
        network_manager: false,
        mapper: Mapper::nowhere(),
        switch_sources: true,
        patience: karmad::Patience::default(),
        options: karmad::Options {
            max_active_downloads: 50,
            upload_slots: 2,
            download_limit: 0,
            upload_limit: 0,
            listen_port: 0,
            interface: None,
            nat_pmp_gateway: None,
            description: String::new(),
        },
        picture_path: None,
        share_watch: karmad::ShareWatch {
            live: false,
            ..karmad::ShareWatch::default()
        },
        download_dir: download_dir.to_owned(),
        share_dirs: Vec::new(),
        config_path: None,
        cache_path: None,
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
    connect_to(FakeServer::start().await).await
}

async fn connect_to(server: FakeServer) -> Harness {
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
        Some(
            json!({"username": "alice", "files": ["@@x\\Music\\Album\\01.flac"],
                    "sizes": [31_457_280]}),
        ),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let id = added[0]["id"].as_u64().unwrap();
    // Its size is told before the peer offers it.
    assert_eq!(added[0]["size"], 31_457_280);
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
async fn manual_disconnect_stops_retries_and_connect_restores_downloads() {
    let listener = Arc::new(tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap());
    let mut h = connect_to(FakeServer::on_listener(listener.clone())).await;
    let port = h.daemon.status().listen_port.unwrap();
    let (status, _) = authed(&h.router, "POST", "/api/v1/disconnect", None).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    wait_for(&h.daemon, "offline").await;
    assert_eq!(h.daemon.status().listen_port, None);
    assert!(TcpStream::connect(("127.0.0.1", port)).await.is_err());

    h.server.wait_closed().await;
    let mut server = FakeServer::on_listener(listener);
    let (status, _) = authed(
        &h.router,
        "POST",
        "/api/v1/downloads",
        Some(json!({"username": "alice", "files": ["a.flac"]})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let (status, _) = authed(&h.router, "POST", "/api/v1/connect", None).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    wait_for(&h.daemon, "connected").await;
    let payload = server.expect(code::WATCH_USER).await;
    assert_eq!(Reader::new(&payload).string().unwrap(), "alice");
}

#[tokio::test]
async fn disconnect_interrupts_login_and_retry_waits() {
    let dir = tempfile::tempdir().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let daemon = Daemon::new(
        config(listener.local_addr().unwrap(), dir.path()),
        Store::open_in_memory().unwrap(),
    );
    daemon.spawn();
    let (pending, _) = tokio::time::timeout(TIMEOUT, listener.accept())
        .await
        .unwrap()
        .unwrap();
    daemon.disconnect();
    wait_for(&daemon, "offline").await;
    drop(pending);
    drop(listener);
    daemon.connect_now();
    wait_for(&daemon, "disconnected").await;
    daemon.disconnect();
    wait_for(&daemon, "offline").await;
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

async fn wait_download_state(router: &Router, id: u64, state: &str) {
    tokio::time::timeout(TIMEOUT, async {
        loop {
            let (_, list) = authed(router, "GET", "/api/v1/downloads", None).await;
            let found = list
                .as_array()
                .unwrap()
                .iter()
                .any(|d| d["id"] == id && d["state"]["state"] == state);
            if found {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("download {id} never got {state}"));
}

#[tokio::test]
async fn clear_and_retry_downloads() {
    let mut h = connected().await;
    let (_, added) = authed(
        &h.router,
        "POST",
        "/api/v1/downloads",
        Some(json!({"username": "alice", "files": ["a.flac"]})),
    )
    .await;
    let id = added[0]["id"].as_u64().unwrap();
    h.server.expect(code::WATCH_USER).await;
    h.server.send_watch_user("alice", None);
    wait_download_state(&h.router, id, "failed").await;

    // An active download can't be retried.
    let (_, other) = authed(
        &h.router,
        "POST",
        "/api/v1/downloads",
        Some(json!({"username": "bob", "files": ["b.flac"]})),
    )
    .await;
    let other = other[0]["id"].as_u64().unwrap();
    let payload = h.server.expect(code::WATCH_USER).await;
    assert_eq!(Reader::new(&payload).string().unwrap(), "bob");
    let (status, _) = authed(
        &h.router,
        "POST",
        &format!("/api/v1/downloads/{other}/retry"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    let (status, _) = authed(&h.router, "POST", "/api/v1/downloads/999/retry", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // Retrying hands it to the client again, which watches alice again.
    let (status, retried) = authed(
        &h.router,
        "POST",
        &format!("/api/v1/downloads/{id}/retry"),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(retried["state"]["state"], "waiting");
    let payload = h.server.expect(code::WATCH_USER).await;
    assert_eq!(Reader::new(&payload).string().unwrap(), "alice");
    h.server.send_watch_user("alice", None);
    wait_download_state(&h.router, id, "failed").await;

    // Bulk removal needs an explicit state.
    let (status, _) = authed(&h.router, "DELETE", "/api/v1/downloads", None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, removed) =
        authed(&h.router, "DELETE", "/api/v1/downloads?state=failed", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(removed, json!({"ids": [id]}));
    let (_, list) = authed(&h.router, "GET", "/api/v1/downloads", None).await;
    assert_eq!(list.as_array().unwrap().len(), 1, "bob's download stays");
}

/// Lets alice's listener take the daemon's peer connection.
async fn accept_alice(
    server: &mut FakeServer,
    alice: &tokio::net::TcpListener,
) -> karma_core::PeerConnection {
    server.expect(code::GET_PEER_ADDRESS).await;
    server.send_peer_address("alice", alice.local_addr().unwrap());
    let (mut sock, _) = tokio::time::timeout(TIMEOUT, alice.accept())
        .await
        .unwrap()
        .unwrap();
    karma_core::peer::read_init(&mut sock).await.unwrap();
    karma_core::PeerConnection::new("tester", sock)
}

#[tokio::test]
async fn browses_a_user() {
    let mut h = connected().await;
    let alice = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let router = h.router.clone();
    let request =
        tokio::spawn(
            async move { authed(&router, "GET", "/api/v1/users/alice/shares", None).await },
        );

    let mut conn = accept_alice(&mut h.server, &alice).await;
    assert_eq!(
        conn.recv().await.unwrap().unwrap(),
        PeerMessage::SharedFileListRequest
    );
    let list = karma_proto::peer::SharedFileList {
        folders: vec![karma_proto::peer::SharedFolder {
            path: "Music\\Album".into(),
            files: vec![FileEntry {
                name: "01.flac".into(),
                size: 1234,
                attributes: FileAttributes {
                    bit_depth: Some(24),
                    ..FileAttributes::default()
                },
            }],
        }],
        private_folders: vec![],
    };
    conn.send(&PeerMessage::SharedFileListResponse(list))
        .await
        .unwrap();

    let (status, shares) = request.await.unwrap();
    assert_eq!(status, StatusCode::OK);
    assert_eq!(shares["username"], "alice");
    assert_eq!(shares["folders"][0]["path"], "Music\\Album");
    assert_eq!(
        shares["folders"][0]["files"][0]["path"],
        "Music\\Album\\01.flac"
    );
    assert_eq!(shares["folders"][0]["files"][0]["bit_depth"], 24);
}

#[tokio::test]
async fn user_info_and_picture() {
    let mut h = connected().await;
    let alice = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let png = vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 1, 2, 3];
    let info = karma_proto::peer::UserInfo {
        description: "hello".into(),
        picture: Some(png.clone()),
        upload_slots: 3,
        queue_length: 2,
        slot_free: false,
        upload_permission: Some(1),
    };

    let router = h.router.clone();
    let request =
        tokio::spawn(async move { authed(&router, "GET", "/api/v1/users/alice/info", None).await });
    let mut conn = accept_alice(&mut h.server, &alice).await;
    assert_eq!(
        conn.recv().await.unwrap().unwrap(),
        PeerMessage::UserInfoRequest
    );
    conn.send(&PeerMessage::UserInfoResponse(info.clone()))
        .await
        .unwrap();
    let (status, body) = request.await.unwrap();
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        body,
        json!({"username": "alice", "description": "hello", "has_picture": true,
               "upload_slots": 3, "queue_length": 2, "slot_free": false})
    );

    // The picture is a second request over the same connection.
    let router = h.router.clone();
    let request = tokio::spawn(async move {
        let request = Request::get("/api/v1/users/alice/picture")
            .header("authorization", format!("Bearer {TOKEN}"))
            .body(Body::empty())
            .unwrap();
        router.oneshot(request).await.unwrap()
    });
    assert_eq!(
        conn.recv().await.unwrap().unwrap(),
        PeerMessage::UserInfoRequest
    );
    conn.send(&PeerMessage::UserInfoResponse(info))
        .await
        .unwrap();
    let response = request.await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()["content-type"], "image/png");
    assert_eq!(response.headers()["x-content-type-options"], "nosniff");
    assert_eq!(response.headers()["cache-control"], "no-store");
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(bytes.to_vec(), png);
}

#[tokio::test]
async fn offline_user_is_a_bad_gateway() {
    let mut h = connected().await;
    let router = h.router.clone();
    let request =
        tokio::spawn(async move { authed(&router, "GET", "/api/v1/users/ghost/info", None).await });
    h.server.expect(code::GET_PEER_ADDRESS).await;
    h.server
        .send_peer_address("ghost", "0.0.0.0:0".parse().unwrap());
    let (status, body) = request.await.unwrap();
    assert_eq!(status, StatusCode::BAD_GATEWAY);
    assert_eq!(body["error"], "user is offline");
}

#[tokio::test]
async fn serves_the_web_ui_next_to_the_api() {
    let h = connected().await;
    let app = karmad::app(h.daemon.clone(), TOKEN);
    let get = |uri: &'static str| {
        let app = app.clone();
        async move {
            app.oneshot(Request::get(uri).body(Body::empty()).unwrap())
                .await
                .unwrap()
        }
    };
    // The UI needs no token (it asks for one itself); client-side routes
    // render the same page as `/`.
    let root = get("/").await;
    let route = get("/transfers").await;
    assert_eq!(root.status(), route.status());
    let root_type = root.headers()["content-type"].to_str().unwrap().to_owned();
    assert!(root_type.starts_with("text/html"), "{root_type}");
    assert_eq!(root.headers()["x-frame-options"], "DENY");
    assert_eq!(
        root.headers()["content-security-policy"],
        "frame-ancestors 'none'"
    );
    assert_eq!(root.headers()["x-content-type-options"], "nosniff");
    assert_eq!(
        get("/assets/missing-1234.js").await.status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(get("/../Cargo.toml").await.status(), StatusCode::NOT_FOUND);
    // The API still requires the token.
    assert_eq!(
        get("/api/v1/status").await.status(),
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn settings_are_checked_saved_and_applied() {
    let server = FakeServer::start().await;
    let dir = tempfile::tempdir().unwrap();
    let config_path = dir.path().join("config.toml");
    std::fs::write(&config_path, karma_config::EXAMPLE).unwrap();
    let music = dir.path().join("Music");
    std::fs::create_dir(&music).unwrap();

    let mut config = config(server.addr, &dir.path().join("dl"));
    config.config_path = Some(config_path.clone());
    let daemon = Daemon::new(config, Store::open_in_memory().unwrap());
    daemon.spawn();
    wait_for(&daemon, "connected").await;
    let router = api::router(daemon.clone(), TOKEN);

    let (_, settings) = authed(&router, "GET", "/api/v1/settings", None).await;
    assert_eq!(settings["share_directories"], json!([]));
    assert_eq!(settings["sharing_active"], false);

    // Bad input changes nothing.
    for bad in [
        json!({"download_directory": "relative/path"}),
        json!({"share_directories": [dir.path().join("missing")]}),
    ] {
        let (status, _) = authed(&router, "PUT", "/api/v1/settings", Some(bad)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }

    let new_dl = dir.path().join("new/downloads");
    let (status, settings) = authed(
        &router,
        "PUT",
        "/api/v1/settings",
        Some(json!({"download_directory": new_dl, "share_directories": [music, music]})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(settings["download_directory"], new_dl.to_str().unwrap());
    assert_eq!(
        settings["share_directories"],
        json!([music.to_str().unwrap()])
    );
    assert!(new_dl.is_dir(), "download folder created");

    // Saved to the config file…
    let saved = karma_config::Config::load(&config_path).unwrap();
    assert_eq!(saved.downloads.directory().unwrap(), new_dl);
    assert_eq!(
        saved.shares.directories().unwrap(),
        std::slice::from_ref(&music)
    );
    // …and used by new downloads.
    let (_, added) = authed(
        &router,
        "POST",
        "/api/v1/downloads",
        Some(json!({"username": "alice", "files": ["Music\\Album\\01.flac"]})),
    )
    .await;
    assert_eq!(
        added[0]["directory"],
        new_dl.join("Album").to_str().unwrap()
    );

    // Turning port mapping on is saved as well.
    assert_eq!(settings["port_mapping"], false);
    assert!(
        saved.network.port_mapping,
        "on unless the file says otherwise"
    );
    for enabled in [true, false] {
        let (_, settings) = authed(
            &router,
            "PUT",
            "/api/v1/settings",
            Some(json!({"port_mapping": enabled})),
        )
        .await;
        assert_eq!(settings["port_mapping"], enabled);
        let saved = karma_config::Config::load(&config_path).unwrap();
        assert_eq!(saved.network.port_mapping, enabled);
    }

    // Only what was sent changes.
    let (_, settings) = authed(
        &router,
        "PUT",
        "/api/v1/settings",
        Some(json!({"share_directories": []})),
    )
    .await;
    assert_eq!(settings["download_directory"], new_dl.to_str().unwrap());
    assert_eq!(settings["share_directories"], json!([]));
}

#[tokio::test]
async fn lists_directories() {
    let h = connected().await;
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("Music")).unwrap();
    let uri = format!("/api/v1/directories?path={}", dir.path().display());
    let (status, listing) = authed(&h.router, "GET", &uri, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(listing["directories"], json!(["Music"]));
    let (status, _) = authed(&h.router, "GET", "/api/v1/directories?path=relative", None).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

async fn wait_scanned(router: &Router, files: u64) -> Value {
    tokio::time::timeout(TIMEOUT, async {
        loop {
            let (_, status) = authed(router, "GET", "/api/v1/shares", None).await;
            if status["scanning"] == false && status["files"] == files {
                return status;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("shares never reached {files} files"))
}

#[tokio::test]
async fn scans_shares_and_tells_the_server() {
    let mut server = FakeServer::start().await;
    let dir = tempfile::tempdir().unwrap();
    let music = dir.path().join("Music");
    for f in ["A/1.mp3", "A/2.mp3", "B/3.flac"] {
        let path = music.join(f);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, b"12345").unwrap();
    }
    let mut config = config(server.addr, &dir.path().join("dl"));
    config.share_dirs = vec![music.clone()];
    let daemon = Daemon::new(config, Store::open_in_memory().unwrap());
    daemon.spawn();
    let router = api::router(daemon.clone(), TOKEN);

    let status = wait_scanned(&router, 3).await;
    assert_eq!(status["folders"], 2);
    assert_eq!(status["size"], 15);
    assert!(status["scanned_at"].is_u64());
    let counts = loop {
        let payload = server.expect(code::SHARED_FOLDERS_FILES).await;
        let r = &mut Reader::new(&payload);
        let counts = (r.u32().unwrap(), r.u32().unwrap());
        if counts != (0, 0) {
            break counts;
        }
    };
    assert_eq!(counts, (2, 3));

    // Sharing just one folder rescans.
    let (status, _) = authed(
        &router,
        "PUT",
        "/api/v1/settings",
        Some(json!({"share_directories": [music.join("B")]})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    wait_scanned(&router, 1).await;

    // A manual rescan sees new files.
    std::fs::write(music.join("B/4.flac"), b"1").unwrap();
    let (status, _) = authed(&router, "POST", "/api/v1/shares/rescan", None).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    wait_scanned(&router, 2).await;
}

#[tokio::test]
async fn uploads_show_up_and_can_be_cancelled() {
    let server = FakeServer::start().await;
    let dir = tempfile::tempdir().unwrap();
    let music = dir.path().join("Music");
    std::fs::create_dir_all(music.join("Album")).unwrap();
    std::fs::write(music.join("Album/01.flac"), vec![1u8; 4096]).unwrap();
    let mut config = config(server.addr, &dir.path().join("dl"));
    config.share_dirs = vec![music];
    let daemon = Daemon::new(config, Store::open_in_memory().unwrap());
    daemon.spawn();
    wait_for(&daemon, "connected").await;
    let router = api::router(daemon.clone(), TOKEN);
    wait_scanned(&router, 1).await;

    // A peer queues one of our files.
    let port = daemon.status().listen_port.unwrap();
    let mut sock = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let init = PeerInit::PeerInit {
        username: "bob".into(),
        kind: ConnectionType::Peer,
        token: 0,
    };
    sock.write_all(&init.to_frame()).await.unwrap();
    let mut bob = karma_core::PeerConnection::new("tester", sock);
    bob.send(&PeerMessage::QueueUpload {
        path: "Music\\Album\\01.flac".into(),
    })
    .await
    .unwrap();
    // The offer arrives: the upload is running.
    let offer = tokio::time::timeout(TIMEOUT, bob.recv())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(
        matches!(offer, PeerMessage::TransferRequest { .. }),
        "{offer:?}"
    );

    let (_, uploads) = authed(&router, "GET", "/api/v1/uploads", None).await;
    assert_eq!(uploads[0]["username"], "bob");
    assert_eq!(uploads[0]["path"], "Music\\Album\\01.flac");
    assert_eq!(uploads[0]["state"]["state"], "starting");
    assert_eq!(uploads[0]["state"]["size"], 4096);

    let id = uploads[0]["id"].as_u64().unwrap();
    let uri = format!("/api/v1/uploads/{id}");
    assert_eq!(
        authed(&router, "DELETE", &uri, None).await.0,
        StatusCode::NO_CONTENT
    );
    let denied = tokio::time::timeout(TIMEOUT, bob.recv())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(
        denied,
        PeerMessage::UploadDenied {
            path: "Music\\Album\\01.flac".into(),
            reason: "Cancelled".into()
        }
    );
    let (_, uploads) = authed(&router, "GET", "/api/v1/uploads", None).await;
    assert_eq!(uploads, json!([]));
    assert_eq!(
        authed(&router, "DELETE", &uri, None).await.0,
        StatusCode::NOT_FOUND
    );
}

/// Waits until `uri` answers with something `ready`.
async fn poll(router: &Router, uri: &str, ready: impl Fn(&Value) -> bool) -> Value {
    tokio::time::timeout(TIMEOUT, async {
        loop {
            let (_, body) = authed(router, "GET", uri, None).await;
            if ready(&body) {
                return body;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{uri} never got there"))
}

#[tokio::test]
async fn private_messages() {
    let mut h = connected().await;
    let mut events = h.daemon.subscribe();
    h.server.send_message(7, 1000, "bob", "hello");
    // Saved before the server is told to forget it.
    let payload = h.server.expect(code::MESSAGE_ACKED).await;
    assert_eq!(Reader::new(&payload).u32().unwrap(), 7);
    let (_, list) = authed(&h.router, "GET", "/api/v1/conversations", None).await;
    assert_eq!(list[0]["username"], "bob");
    assert_eq!(list[0]["unread"], 1);
    assert_eq!(list[0]["last"]["text"], "hello");
    assert_eq!(list[0]["last"]["at"], 1000);

    // Repeated if our acknowledgement got lost; acknowledged again, saved
    // once. Version queries aren't for people.
    h.server.send_message(7, 1000, "bob", "hello");
    h.server.send_message(8, 1001, "eve", "\u{1}VERSION\u{1}");
    for id in [7, 8] {
        let payload = h.server.expect(code::MESSAGE_ACKED).await;
        assert_eq!(Reader::new(&payload).u32().unwrap(), id);
    }
    let uri = "/api/v1/conversations/bob";
    let (_, messages) = authed(&h.router, "GET", uri, None).await;
    assert_eq!(messages.as_array().unwrap().len(), 1);
    let (_, list) = authed(&h.router, "GET", "/api/v1/conversations", None).await;
    assert_eq!(list.as_array().unwrap().len(), 1);

    // Answering.
    let (status, sent) = authed(
        &h.router,
        "POST",
        uri,
        Some(json!({"text": "  hi\nthere\u{7} "})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(sent["outgoing"], true);
    let payload = h.server.expect(code::MESSAGE_USER).await;
    let r = &mut Reader::new(&payload);
    assert_eq!(r.string().unwrap(), "bob");
    assert_eq!(r.string().unwrap(), "hi there");
    for (uri, text) in [(uri, " \n "), ("/api/v1/conversations/tester", "me")] {
        let (status, _) = authed(&h.router, "POST", uri, Some(json!({"text": text}))).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }

    let read = format!("{uri}/read");
    assert_eq!(
        authed(&h.router, "POST", &read, None).await.0,
        StatusCode::NO_CONTENT
    );
    let (_, list) = authed(&h.router, "GET", "/api/v1/conversations", None).await;
    assert_eq!(list[0]["unread"], 0);
    assert_eq!(
        authed(&h.router, "DELETE", uri, None).await.0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        authed(&h.router, "DELETE", uri, None).await.0,
        StatusCode::NOT_FOUND
    );

    let mut seen = Vec::new();
    while let Ok(event) = events.try_recv() {
        match event {
            karma_api::Event::Message(m) => seen.push(format!("{}:{}", m.username, m.text)),
            karma_api::Event::ConversationRead { username } => {
                seen.push(format!("read {username}"));
            }
            karma_api::Event::ConversationRemoved { username } => {
                seen.push(format!("removed {username}"));
            }
            _ => {}
        }
    }
    assert_eq!(
        seen,
        ["bob:hello", "bob:hi there", "read bob", "removed bob"]
    );
}

#[tokio::test]
async fn usernames_with_odd_characters_have_conversations() {
    let mut h = connected().await;
    h.server.send_message(1, 1, "a/b ?#%", "hi");
    h.server.expect(code::MESSAGE_ACKED).await;
    let uri = "/api/v1/conversations/a%2Fb%20%3F%23%25";
    let (_, messages) = authed(&h.router, "GET", uri, None).await;
    assert_eq!(messages[0]["username"], "a/b ?#%");
}

fn answer(username: &str, token: u32, files: &[&str]) -> Vec<u8> {
    PeerMessage::FileSearchResponse(SearchResponse {
        username: username.into(),
        token,
        files: files
            .iter()
            .map(|name| FileEntry {
                name: (*name).into(),
                size: 1,
                attributes: FileAttributes::default(),
            })
            .collect(),
        slot_free: true,
        upload_speed: 5,
        queue_length: 0,
        private_files: Vec::new(),
    })
    .to_frame()
}

/// Delivers a search answer like a peer would.
async fn deliver(h: &Harness, username: &str, token: u32, files: &[&str]) -> TcpStream {
    let port = h.daemon.status().listen_port.unwrap();
    let mut sock = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let init = PeerInit::PeerInit {
        username: username.into(),
        kind: ConnectionType::Peer,
        token: 0,
    };
    sock.write_all(&init.to_frame()).await.unwrap();
    sock.write_all(&answer(username, token, files))
        .await
        .unwrap();
    sock
}

async fn searched(server: &mut FakeServer, code: u32) -> (u32, String) {
    let payload = server.expect(code).await;
    let r = &mut Reader::new(&payload);
    (r.u32().unwrap(), r.string().unwrap())
}

#[tokio::test]
async fn wishlist() {
    let mut h = connected().await;
    let (status, wish) = authed(
        &h.router,
        "POST",
        "/api/v1/wishes",
        Some(json!({"query": " rare   song ", "lossless": true})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(wish["query"], "rare song");
    let uri = format!("/api/v1/wishes/{}", wish["id"]);
    for (body, want) in [
        (json!({"query": "Rare Song"}), StatusCode::CONFLICT),
        (json!({"query": " "}), StatusCode::BAD_REQUEST),
    ] {
        let (status, _) = authed(&h.router, "POST", "/api/v1/wishes", Some(body)).await;
        assert_eq!(status, want);
    }

    // Searched for at once, like any search.
    let (token, query) = searched(&mut h.server, code::FILE_SEARCH).await;
    assert_eq!(query, "rare song");
    let _bob = deliver(&h, "bob", token, &["M\\rare song.flac", "M\\rare song.mp3"]).await;
    let _eve = deliver(&h, "eve", token, &["M\\rare song.mp3"]).await;
    let body = poll(&h.router, &uri, |b| b["wish"]["fresh"] == 1).await;
    let files = body["results"][0]["result"]["files"].as_array().unwrap();
    assert_eq!(files.len(), 1, "only lossless files count");
    assert_eq!(files[0]["path"], "M\\rare song.flac");
    // Not mixed up with other searches.
    let (_, searches) = authed(&h.router, "GET", "/api/v1/searches", None).await;
    assert_eq!(searches, json!([]));

    let seen = format!("{uri}/seen");
    authed(&h.router, "POST", &seen, None).await;
    poll(&h.router, &uri, |b| b["wish"]["fresh"] == 0).await;

    // Searched for again at the server's pace, as a wishlist search.
    h.server.send_wishlist_interval(1);
    let (token, query) = searched(&mut h.server, code::WISHLIST_SEARCH).await;
    assert_eq!(query, "rare song");
    let _bob = deliver(&h, "bob", token, &["M\\rare song.flac"]).await;
    let _amy = deliver(&h, "amy", token, &["N\\RARE song.FLAC"]).await;
    let body = poll(&h.router, &uri, |b| b["wish"]["users"] == 2).await;
    assert_eq!(body["wish"]["fresh"], 1, "bob had nothing new");
    let fresh: Vec<_> = body["results"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["fresh"] == true)
        .map(|r| r["result"]["username"].clone())
        .collect();
    assert_eq!(fresh, ["amy"]);

    assert_eq!(
        authed(&h.router, "DELETE", &uri, None).await.0,
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        authed(&h.router, "GET", &uri, None).await.0,
        StatusCode::NOT_FOUND
    );
    let (_, wishes) = authed(&h.router, "GET", "/api/v1/wishes", None).await;
    assert_eq!(wishes, json!([]));
}

#[tokio::test]
async fn wishes_keep_the_pace_and_take_turns() {
    let server = FakeServer::start().await;
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open_in_memory().unwrap();
    for query in ["first", "second"] {
        store.add_wish(query, false, false).unwrap();
    }
    store.add_wish("paused one", false, true).unwrap();
    let daemon = Daemon::new(config(server.addr, dir.path()), store);
    daemon.spawn();
    let mut server = server;
    // Due since forever, so one is searched for right after connecting…
    assert_eq!(
        searched(&mut server, code::WISHLIST_SEARCH).await.1,
        "first"
    );
    // …but the other waits for the interval.
    server.send_wishlist_interval(600);
    let early = tokio::time::timeout(
        Duration::from_millis(1500),
        server.expect(code::WISHLIST_SEARCH),
    );
    assert!(early.await.is_err(), "searched too early");
    server.send_wishlist_interval(1);
    for query in ["second", "first"] {
        assert_eq!(searched(&mut server, code::WISHLIST_SEARCH).await.1, query);
    }
}

#[tokio::test]
async fn paused_wish_skips_background_search_until_resumed() {
    let mut h = connected().await;
    h.server.send_wishlist_interval(1);

    let (status, wish) = authed(
        &h.router,
        "POST",
        "/api/v1/wishes",
        Some(json!({"query": "bookmark album", "paused": true})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    assert_eq!(wish["paused"], true);
    assert!(wish["searched_at"].is_null());

    // Neither an immediate FileSearch nor a background WishlistSearch is sent.
    let no_file_search = tokio::time::timeout(
        Duration::from_millis(400),
        h.server.expect(code::FILE_SEARCH),
    );
    assert!(no_file_search.await.is_err(), "paused wish searched immediately");
    let no_wish_search = tokio::time::timeout(
        Duration::from_millis(1200),
        h.server.expect(code::WISHLIST_SEARCH),
    );
    assert!(no_wish_search.await.is_err(), "paused wish searched in background");

    // Resuming picks it up in the background loop.
    let uri = format!("/api/v1/wishes/{}", wish["id"]);
    let (status, resumed) = authed(
        &h.router,
        "PUT",
        &uri,
        Some(json!({"paused": false})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(resumed["paused"], false);
    assert_eq!(
        searched(&mut h.server, code::WISHLIST_SEARCH).await.1,
        "bookmark album"
    );

    // Pausing again stops further background searches.
    let (status, paused) = authed(
        &h.router,
        "PUT",
        &uri,
        Some(json!({"paused": true})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(paused["paused"], true);
    let stopped = tokio::time::timeout(
        Duration::from_millis(1500),
        h.server.expect(code::WISHLIST_SEARCH),
    );
    assert!(stopped.await.is_err(), "re-paused wish kept searching");

    assert_eq!(
        authed(
            &h.router,
            "PUT",
            "/api/v1/wishes/99999",
            Some(json!({"paused": true})),
        )
        .await
        .0,
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn timers_endpoint_reports_schedule_and_rotation() {
    let mut h = connected().await;
    h.server.send_wishlist_interval(600);
    authed(
        &h.router,
        "POST",
        "/api/v1/wishes",
        Some(json!({"query": "active one"})),
    )
    .await;
    let _ = searched(&mut h.server, code::FILE_SEARCH).await;
    authed(
        &h.router,
        "POST",
        "/api/v1/wishes",
        Some(json!({"query": "paused one", "paused": true})),
    )
    .await;

    let (status, body) = authed(&h.router, "GET", "/api/v1/timers", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["active_wishes"], 1);
    assert_eq!(body["paused_wishes"], 1);
    assert_eq!(body["wishlist_interval_secs"], 600);
    assert_eq!(body["wishlist_interval_from_server"], true);
    let upcoming = body["upcoming_wishes"].as_array().unwrap();
    assert_eq!(upcoming.len(), 1);
    assert_eq!(upcoming[0]["query"], "active one");
    assert!(upcoming[0]["next_at"].as_u64().is_some());
    let ids: Vec<_> = body["timers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["id"].as_str().unwrap())
        .collect();
    assert!(ids.contains(&"wishlist"));
    assert!(ids.contains(&"share_rescan"));
    assert!(ids.contains(&"port_mapping"));
    assert!(ids.contains(&"source_switching"));
}

/// Starts a search that `results` answer, and waits for the answers.
async fn search_with(h: &mut Harness, results: &[(&str, &[&str])]) -> Vec<TcpStream> {
    let (_, search) = authed(
        &h.router,
        "POST",
        "/api/v1/searches",
        Some(json!({"query": "song"})),
    )
    .await;
    let (token, _) = searched(&mut h.server, code::FILE_SEARCH).await;
    let mut peers = Vec::new();
    for (username, files) in results {
        peers.push(deliver(h, username, token, files).await);
    }
    let uri = format!("/api/v1/searches/{}", search["id"]);
    let count = results.len();
    poll(&h.router, &uri, |b| b["search"]["responses"] == count).await;
    peers
}

async fn download_from(h: &Harness, username: &str, path: &str) -> String {
    let (status, added) = authed(
        &h.router,
        "POST",
        "/api/v1/downloads",
        Some(json!({"username": username, "files": [path]})),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    added[0]["id"].to_string()
}

/// Waits for the only download to be at `username`.
async fn at_source(h: &Harness, username: &str) -> Value {
    let list = poll(&h.router, "/api/v1/downloads", |b| {
        b[0]["username"] == username
    })
    .await;
    list[0].clone()
}

const SONG: &[&str] = &["A\\Album\\1 Song.flac"];

#[tokio::test]
async fn gets_files_from_someone_else_when_a_source_fails() {
    let mut h = connected().await;
    let mut peers = search_with(
        &mut h,
        &[
            ("alice", SONG),
            ("bob", &["B\\1 song.flac"]),
            ("carol", &["C\\other.flac"]),
        ],
    )
    .await;
    let id = download_from(&h, "alice", SONG[0]).await;
    let (_, sources) = authed(
        &h.router,
        "GET",
        &format!("/api/v1/downloads/{id}/sources"),
        None,
    )
    .await;
    assert_eq!(sources.as_array().unwrap().len(), 1);
    assert_eq!(sources[0]["username"], "bob");
    assert_eq!(sources[0]["tried"], false);

    // Alice doesn't have it after all.
    let denied = |path: &str| {
        PeerMessage::UploadDenied {
            path: path.into(),
            reason: "File not shared.".into(),
        }
        .to_frame()
    };
    peers[0].write_all(&denied(SONG[0])).await.unwrap();
    let d = at_source(&h, "bob").await;
    assert_eq!(d["path"], "B\\1 song.flac");
    assert_eq!(d["origin"], json!({"username": "alice", "path": SONG[0]}));
    assert!(d["directory"].as_str().unwrap().ends_with("/Album"));

    // Neither does bob, and alice was asked a moment ago: that's it.
    peers[1].write_all(&denied("B\\1 song.flac")).await.unwrap();
    let list = poll(&h.router, "/api/v1/downloads", |b| {
        b[0]["state"]["state"] == "failed"
    })
    .await;
    assert_eq!(list[0]["username"], "bob");

    // By hand it can go back to her.
    let (status, switched) = authed(
        &h.router,
        "POST",
        "/api/v1/downloads/switch",
        Some(json!({"ids": [list[0]["id"], 999], "username": "alice"})),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(switched[0]["username"], "alice");
    assert_eq!(switched[0]["origin"], Value::Null);
    let (_, switched) = authed(
        &h.router,
        "POST",
        "/api/v1/downloads/switch",
        Some(json!({"ids": [list[0]["id"]], "username": "nobody"})),
    )
    .await;
    assert_eq!(switched, json!([]));
}

#[tokio::test]
async fn loses_patience_with_users_who_are_offline() {
    let server = FakeServer::start().await;
    let dir = tempfile::tempdir().unwrap();
    let mut config = config(server.addr, dir.path());
    config.patience.gone = Duration::from_millis(300);
    config.patience.tick = Duration::from_millis(50);
    let daemon = Daemon::new(config, Store::open_in_memory().unwrap());
    daemon.spawn();
    wait_for(&daemon, "connected").await;
    let router = api::router(daemon.clone(), TOKEN);
    let mut h = Harness {
        daemon,
        router,
        server,
        _dir: dir,
    };
    let peers = search_with(&mut h, &[("alice", SONG), ("bob", &["B\\1 song.flac"])]).await;
    // Off by request, nothing happens.
    let off = json!({"switch_sources": false});
    let (_, settings) = authed(&h.router, "PUT", "/api/v1/settings", Some(off)).await;
    assert_eq!(settings["switch_sources"], false);
    download_from(&h, "alice", SONG[0]).await;
    h.server.send_user_status("alice", UserStatus::Offline);
    poll(&h.router, "/api/v1/downloads", |b| {
        b[0]["state"]["state"] == "offline"
    })
    .await;
    tokio::time::sleep(Duration::from_millis(600)).await;
    at_source(&h, "alice").await;

    let on = json!({"switch_sources": true});
    authed(&h.router, "PUT", "/api/v1/settings", Some(on)).await;
    let d = at_source(&h, "bob").await;
    assert_eq!(d["origin"]["username"], "alice");
    drop(peers);
}

#[tokio::test]
async fn sizes_have_to_match_the_files() {
    let h = connected().await;
    let (status, _) = authed(
        &h.router,
        "POST",
        "/api/v1/downloads",
        Some(json!({"username": "alice", "files": ["a", "b"], "sizes": [1]})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn options_are_checked_saved_and_applied() {
    let server = FakeServer::start().await;
    let dir = tempfile::tempdir().unwrap();
    let config_path = dir.path().join("config.toml");
    std::fs::write(&config_path, karma_config::EXAMPLE).unwrap();
    let mut config = config(server.addr, dir.path());
    config.config_path = Some(config_path.clone());
    let daemon = Daemon::new(config, Store::open_in_memory().unwrap());
    daemon.spawn();
    wait_for(&daemon, "connected").await;
    let router = api::router(daemon.clone(), TOKEN);
    let put = async |body: Value| authed(&router, "PUT", "/api/v1/settings", Some(body)).await;

    for bad in [
        json!({"max_active_downloads": 0}),
        json!({"upload_slots": 101}),
        json!({"listen_port": 80}),
        json!({"description": "x".repeat(5000)}),
    ] {
        assert!(put(bad.clone()).await.0.is_client_error(), "{bad}");
    }
    let (status, settings) = put(json!({
        "max_active_downloads": 7, "upload_slots": 3, "upload_limit": 250,
        "description": "  hi\r\nthere  ",
    }))
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(settings["max_active_downloads"], 7);
    assert_eq!(settings["upload_limit"], 250);
    assert_eq!(settings["description"], "hi\nthere");
    let saved = karma_config::Config::load(&config_path).unwrap();
    assert_eq!(saved.downloads.max_active, 7);
    assert_eq!(saved.shares.upload_slots, 3);
    assert_eq!(saved.network.upload_limit, 250);
    assert_eq!(saved.network.download_limit, 0);
    assert_eq!(saved.profile.description, "hi\nthere");
    // What didn't change isn't written.
    let text = std::fs::read_to_string(&config_path).unwrap();
    assert!(!text.contains("\ndownload_limit"), "{text}");
    assert!(!text.contains("\nlisten_port"), "{text}");
}

#[tokio::test]
async fn another_port_connects_anew() {
    // Two servers' worth of connections, one after the other.
    let first = FakeServer::start().await;
    let dir = tempfile::tempdir().unwrap();
    let daemon = Daemon::new(
        config(first.addr, dir.path()),
        Store::open_in_memory().unwrap(),
    );
    daemon.spawn();
    wait_for(&daemon, "connected").await;
    let before = daemon.status().listen_port.unwrap();
    let free = closed_port().await.port();
    let update = karma_api::SettingsUpdate {
        listen_port: Some(free),
        ..karma_api::SettingsUpdate::default()
    };
    daemon.update_settings(&update).unwrap();
    // The fake server takes only one connection; that we tried again is
    // what counts.
    tokio::time::timeout(TIMEOUT, async {
        while daemon.status().listen_port == Some(before) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("still on the old port");
}

#[tokio::test]
async fn own_picture() {
    let h = connected().await;
    let uri = "/api/v1/profile/picture";
    assert_eq!(
        authed(&h.router, "GET", uri, None).await.0,
        StatusCode::NOT_FOUND
    );
    let put = async |body: Vec<u8>| {
        let request = Request::builder()
            .method("PUT")
            .uri(uri)
            .header("authorization", format!("Bearer {TOKEN}"))
            .body(Body::from(body))
            .unwrap();
        h.router.clone().oneshot(request).await.unwrap().status()
    };
    let mut png = vec![0x89, b'P', b'N', b'G'];
    assert_eq!(put(b"<svg>".to_vec()).await, StatusCode::BAD_REQUEST);
    assert_eq!(put(png.clone()).await, StatusCode::NO_CONTENT);
    let (_, settings) = authed(&h.router, "GET", "/api/v1/settings", None).await;
    assert_eq!(settings["has_picture"], true);
    let response = h
        .router
        .clone()
        .oneshot(
            Request::builder()
                .uri(uri)
                .header("authorization", format!("Bearer {TOKEN}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.headers()["content-type"], "image/png");
    png.resize(600 * 1024, 0);
    assert_eq!(put(png).await, StatusCode::BAD_REQUEST);
    authed(&h.router, "DELETE", uri, None).await;
    let (_, settings) = authed(&h.router, "GET", "/api/v1/settings", None).await;
    assert_eq!(settings["has_picture"], false);
}

#[tokio::test]
async fn whole_trees_keep_their_folders() {
    let h = connected().await;
    let (_, added) = authed(
        &h.router,
        "POST",
        "/api/v1/downloads",
        Some(json!({
            "username": "alice",
            "files": ["@@x\\Music\\Artist\\Album\\CD1\\1.flac", "@@x\\Music\\Artist\\info.txt"],
            "root": "@@x\\Music\\Artist",
        })),
    )
    .await;
    let ends = |i: usize, end: &str| {
        let dir = added[i]["directory"].as_str().unwrap().to_owned();
        assert!(dir.ends_with(end), "{dir}");
    };
    ends(0, "/Artist/Album/CD1");
    ends(1, "/Artist");
}

#[tokio::test]
async fn buddies_and_blocked_users() {
    let mut h = connected().await;
    let put = async |h: &Harness, name: &str, body: Value| {
        let uri = format!("/api/v1/users/{name}");
        authed(&h.router, "PUT", &uri, Some(body)).await
    };
    let (status, user) = put(&h, "bob", json!({"buddy": true, "note": " nice "})).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(user["note"], "nice");
    assert_eq!(user["presence"], Value::Null);
    let payload = h.server.expect(code::WATCH_USER).await;
    assert_eq!(Reader::new(&payload).string().unwrap(), "bob");
    h.server.send_watch_user("bob", Some(UserStatus::Online));
    let list = poll(&h.router, "/api/v1/users", |b| b[0]["presence"] == "online").await;
    assert_eq!(list[0]["files"], 0);
    h.server.send_user_status("bob", UserStatus::Away);
    poll(&h.router, "/api/v1/users", |b| b[0]["presence"] == "away").await;

    // Nobody hears from blocked users, but the server may forget their
    // messages.
    put(&h, "mallory", json!({"blocked": true})).await;
    h.server.send_message(1, 1, "mallory", "grr");
    h.server.expect(code::MESSAGE_ACKED).await;
    let (_, list) = authed(&h.router, "GET", "/api/v1/conversations", None).await;
    assert_eq!(list, json!([]));
    let (_, search) = authed(
        &h.router,
        "POST",
        "/api/v1/searches",
        Some(json!({"query": "song"})),
    )
    .await;
    let (token, _) = searched(&mut h.server, code::FILE_SEARCH).await;
    let _m = deliver(&h, "mallory", token, SONG).await;
    let _b = deliver(&h, "bob", token, SONG).await;
    let uri = format!("/api/v1/searches/{}", search["id"]);
    let found = poll(&h.router, &uri, |b| b["search"]["responses"] == 1).await;
    assert_eq!(found["results"][0]["username"], "bob");

    // Forgotten once there's nothing to keep.
    put(&h, "bob", json!({"buddy": false, "note": ""})).await;
    put(&h, "mallory", json!({"blocked": false})).await;
    let (_, list) = authed(&h.router, "GET", "/api/v1/users", None).await;
    assert_eq!(list, json!([]));
    let (status, _) = put(&h, "tester", json!({"buddy": true})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn chat_rooms() {
    let mut h = connected().await;
    let uri = "/api/v1/rooms/joined/indie%20%2F%20rock";
    let name = "indie / rock";
    assert_eq!(
        authed(&h.router, "GET", uri, None).await.0,
        StatusCode::NOT_FOUND
    );
    let (status, room) = authed(&h.router, "PUT", uri, None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(room["joined"], false);
    let say = json!({"text": "hello\nall"});
    let (status, _) = authed(&h.router, "POST", uri, Some(say.clone())).await;
    assert_eq!(status, StatusCode::CONFLICT, "not let in yet");
    let payload = h.server.expect(code::JOIN_ROOM).await;
    assert_eq!(Reader::new(&payload).string().unwrap(), name);
    h.server.send_joined_room(name, &["tester", "bob"]);
    poll(&h.router, uri, |b| b["room"]["users"] == 2).await;

    let (status, _) = authed(&h.router, "POST", uri, Some(say)).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    let payload = h.server.expect(code::SAY_CHATROOM).await;
    let r = &mut Reader::new(&payload);
    assert_eq!(r.string().unwrap(), name);
    assert_eq!(r.string().unwrap(), "hello all");

    authed(
        &h.router,
        "PUT",
        "/api/v1/users/mallory",
        Some(json!({"blocked": true})),
    )
    .await;
    // Our own comes back, and doesn't count as unread.
    h.server.send_room_message(name, "tester", "hello all");
    h.server.send_room_message(name, "mallory", "tester!!");
    h.server.send_room_message(name, "bob", "hi Tester");
    h.server.send_room_message("elsewhere", "bob", "x");
    let body = poll(&h.router, uri, |b| b["room"]["unread"] == 1).await;
    assert_eq!(body["room"]["mentioned"], true);
    let texts: Vec<_> = body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["text"].clone())
        .collect();
    assert_eq!(texts, ["hello all", "hi Tester"]);
    authed(&h.router, "POST", &format!("{uri}/read"), None).await;
    h.server.send_user_left_room(name, "bob");
    let body = poll(&h.router, uri, |b| b["users"] == json!(["tester"])).await;
    assert_eq!(body["room"]["unread"], 0);

    h.server.send_room_list(&[("small", 3), ("big", 300)]);
    let list = poll(&h.router, "/api/v1/rooms/public", |b| b != &json!([])).await;
    assert_eq!(list[0], json!({"name": "big", "users": 300}));

    assert_eq!(
        authed(&h.router, "DELETE", uri, None).await.0,
        StatusCode::NO_CONTENT
    );
    h.server.expect(code::LEAVE_ROOM).await;
    let (_, rooms) = authed(&h.router, "GET", "/api/v1/rooms", None).await;
    assert_eq!(rooms, json!([]));
    for bad in ["%20", "a%20%20b", "%C3%BC", "waytoolongforaroomnameyes"] {
        let uri = format!("/api/v1/rooms/joined/{bad}");
        let (status, _) = authed(&h.router, "PUT", &uri, None).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{bad}");
    }
}

#[tokio::test]
async fn goes_back_into_rooms_and_to_buddies() {
    let mut server = FakeServer::start().await;
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open_in_memory().unwrap();
    store.add_room("indie").unwrap();
    let mut bob = store.user("bob").unwrap();
    bob.buddy = true;
    store.save_user(&bob).unwrap();
    let daemon = Daemon::new(config(server.addr, dir.path()), store);
    daemon.spawn();
    let payload = server.expect(code::JOIN_ROOM).await;
    assert_eq!(Reader::new(&payload).string().unwrap(), "indie");
    let payload = server.expect(code::WATCH_USER).await;
    assert_eq!(Reader::new(&payload).string().unwrap(), "bob");
}

#[tokio::test]
async fn new_files_are_shared_by_themselves() {
    let server = FakeServer::start().await;
    let dir = tempfile::tempdir().unwrap();
    let music = dir.path().join("Music");
    std::fs::create_dir(&music).unwrap();
    std::fs::write(music.join("a.mp3"), "a").unwrap();
    let mut config = config(server.addr, dir.path());
    config.share_dirs = vec![music.clone()];
    config.share_watch = karmad::ShareWatch {
        live: true,
        quiet: Duration::from_millis(200),
        longest: Duration::from_secs(2),
        every: None,
    };
    let daemon = Daemon::new(config, Store::open_in_memory().unwrap());
    daemon.spawn();
    let files = async |want: u32| {
        let reached = tokio::time::timeout(TIMEOUT, async {
            while daemon.share_status().files != want || daemon.share_status().scanning {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await;
        assert!(reached.is_ok(), "never {want}: {:?}", daemon.share_status());
    };
    files(1).await;
    // Until it's watched.
    tokio::time::sleep(Duration::from_millis(300)).await;
    let album = music.join("Artist/Album");
    std::fs::create_dir_all(&album).unwrap();
    std::fs::write(album.join("b.mp3"), "b").unwrap();
    std::fs::write(album.join("c.mp3.1a2b3c4d.part"), "c").unwrap();
    files(2).await;
    // Inside a folder that's new itself.
    std::fs::write(album.join("d.mp3"), "d").unwrap();
    files(3).await;
    std::fs::remove_dir_all(music.join("Artist")).unwrap();
    files(1).await;
    // Scanning doesn't cause another scan.
    let scanned = daemon.share_status().scanned_at;
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(daemon.share_status().scanned_at, scanned);
    // Folders added later are watched too.
    let more = dir.path().join("More");
    std::fs::create_dir(&more).unwrap();
    let update = karma_api::SettingsUpdate {
        share_directories: Some(vec![
            music.to_string_lossy().into_owned(),
            more.to_string_lossy().into_owned(),
        ]),
        ..karma_api::SettingsUpdate::default()
    };
    daemon.update_settings(&update).unwrap();
    tokio::time::sleep(Duration::from_millis(500)).await;
    std::fs::write(more.join("e.mp3"), "e").unwrap();
    files(2).await;
}

#[tokio::test]
async fn sets_up_a_vpn() {
    let dir = tempfile::tempdir().unwrap();
    let config_path = dir.path().join("config.toml");
    let original = "# mine\n[soulseek]\nusername = \"tester\"\npassword = \"pw\"\n";
    std::fs::write(&config_path, original).unwrap();
    let daemon = Daemon::new(
        DaemonConfig {
            config_path: Some(config_path.clone()),
            ..config("127.0.0.1:1".parse().unwrap(), dir.path())
        },
        Store::open_in_memory().unwrap(),
    );
    let router = api::router(daemon, TOKEN);
    let network = || karma_config::Config::load(&config_path).unwrap().network;

    let (status, _) = authed(
        &router,
        "POST",
        "/api/v1/vpn",
        Some(json!({"config": "hi"})),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(std::fs::read_to_string(&config_path).unwrap(), original);

    let wireguard = "[Interface]\n# NAT-PMP (Port Forwarding) = on\nPrivateKey = cHJpdmF0ZXByaXZhdGVwcml2YXRlcHJpdmF0ZXByaTE=\nAddress = 10.2.0.2/32\n\
                     DNS = 10.2.0.1\n[Peer]\nPublicKey = cHVibGljcHVibGljcHVibGljcHVibGljcHVibGljcHU=\nAllowedIPs = 0.0.0.0/0\n";
    let new = json!({"config": wireguard, "name": "karma-test"});
    let (status, setup) = authed(&router, "POST", "/api/v1/vpn", Some(new)).await;
    assert_eq!(status, StatusCode::OK, "{setup}");
    assert_eq!(setup["interface"], "karma-test");
    assert_eq!(setup["notes"], json!([]));
    assert_eq!(setup["commands"].as_array().unwrap().len(), 3);
    let file = std::fs::read_to_string(dir.path().join("karma-test.conf")).unwrap();
    assert!(
        file.contains("Table = off") && !file.contains("DNS"),
        "{file}"
    );
    assert_eq!(network().interface.as_deref(), Some("karma-test"));
    let (_, settings) = authed(&router, "GET", "/api/v1/settings", None).await;
    assert_eq!(settings["interface"], "karma-test");
    assert_eq!(settings["nat_pmp_gateway"], "10.2.0.1");
    let (_, status) = authed(&router, "GET", "/api/v1/status", None).await;
    assert_eq!(status["vpn"], true);

    // And without it again.
    let none = json!({"interface": "", "nat_pmp_gateway": ""});
    let (_, settings) = authed(&router, "PUT", "/api/v1/settings", Some(none)).await;
    assert_eq!(settings["interface"], Value::Null);
    assert!(!network().uses_vpn());
    let (status, found) = authed(&router, "GET", "/api/v1/network-interfaces", None).await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        !found["interfaces"]
            .as_array()
            .unwrap()
            .contains(&json!("lo"))
    );
}
