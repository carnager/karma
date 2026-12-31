//! Having a (fake) router forward our port.

use std::net::SocketAddr;
use std::time::Duration;

use karma_core::{ClientConfig, SessionConfig};
use karma_portmap::Mapper;
use karma_proto::server::code;
use karma_proto::types::Secret;
use karma_proto::wire::Reader;
use karma_store::Store;
use karma_testkit::{FakeServer, TIMEOUT};
use karmad::{Daemon, DaemonConfig};
use serde_json::json;
use tokio::net::{TcpStream, UdpSocket};
use tokio::sync::mpsc;

/// A NAT-PMP gateway that forwards port 4000. Reports the lease of every
/// request.
async fn gateway() -> (SocketAddr, mpsc::UnboundedReceiver<u32>) {
    gateway_for(4000).await
}

async fn gateway_for(external: u16) -> (SocketAddr, mpsc::UnboundedReceiver<u32>) {
    let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let addr = socket.local_addr().unwrap();
    let (tx, rx) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        let mut buf = [0; 64];
        loop {
            let (_, from) = socket.recv_from(&mut buf).await.unwrap();
            let answer = if buf[1] == 0 {
                vec![0, 128, 0, 0, 0, 0, 0, 1, 127, 0, 0, 1]
            } else {
                let lease = u32::from_be_bytes(buf[8..12].try_into().unwrap());
                tx.send(lease).unwrap();
                let mut answer = vec![0, 130, 0, 0, 0, 0, 0, 1, buf[4], buf[5]];
                answer.extend_from_slice(&external.to_be_bytes());
                answer.extend_from_slice(&lease.to_be_bytes());
                answer
            };
            socket.send_to(&answer, from).await.unwrap();
        }
    });
    (addr, rx)
}

fn config(server: SocketAddr, gateway: Option<SocketAddr>) -> DaemonConfig {
    DaemonConfig {
        session: SessionConfig {
            server: server.to_string(),
            username: "tester".into(),
            password: Secret::new("pw"),
            listen_port: 0,
            interface: None,
            login_timeout: TIMEOUT,
            max_pending_peers: karma_core::session::DEFAULT_MAX_PENDING_PEERS,
            allow_private_peers: true,
        },
        client: ClientConfig::default(),
        port_mapping: true,
        network_manager: false,
        mapper: Mapper {
            gateway,
            ..Mapper::nowhere()
        },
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
        download_dir: std::env::temp_dir(),
        share_dirs: Vec::new(),
        config_path: None,
        cache_path: None,
    }
}

async fn wait_for(daemon: &Daemon, state: &str) -> serde_json::Value {
    tokio::time::timeout(TIMEOUT, async {
        loop {
            let status = serde_json::to_value(daemon.status().port_mapping).unwrap();
            if status["state"] == state {
                return status;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("port never {state}: {:?}", daemon.status()))
}

fn port_mapping(enabled: bool) -> karma_api::SettingsUpdate {
    karma_api::SettingsUpdate {
        port_mapping: Some(enabled),
        ..karma_api::SettingsUpdate::default()
    }
}

async fn announced(server: &mut FakeServer) -> u32 {
    Reader::new(&server.expect(code::SET_WAIT_PORT).await)
        .u32()
        .unwrap()
}

#[tokio::test]
async fn opens_announces_and_closes_the_port() {
    let mut server = FakeServer::start().await;
    let (gateway, mut leases) = gateway().await;
    let daemon = Daemon::new(
        config(server.addr, Some(gateway)),
        Store::open_in_memory().unwrap(),
    );
    daemon.spawn();
    let state = wait_for(&daemon, "open").await;
    assert_eq!(
        state,
        // The server sees us at a loopback address: nothing can reach that.
        json!({"state": "open", "method": "nat_pmp", "port": 4000, "existing": false,
               "reachable": false})
    );
    assert_eq!(leases.recv().await, Some(3600));
    // Peers are told the router's port instead of ours.
    let ours = u32::from(daemon.status().listen_port.unwrap());
    loop {
        match announced(&mut server).await {
            4000 => break,
            port => assert_eq!(port, ours),
        }
    }

    // Turned off, the router takes it back.
    let off = port_mapping(false);
    assert!(!daemon.update_settings(&off).unwrap().port_mapping);
    wait_for(&daemon, "disabled").await;
    assert_eq!(leases.recv().await, Some(0));
    assert_eq!(announced(&mut server).await, ours);

    // And on again, until we quit.
    daemon.update_settings(&port_mapping(true)).unwrap();
    wait_for(&daemon, "open").await;
    assert_eq!(leases.recv().await, Some(3600));
    daemon.close_port().await;
    assert_eq!(leases.try_recv(), Ok(0), "quit before taking it back");
}

#[tokio::test]
async fn tells_why_it_is_closed() {
    let server = FakeServer::start().await;
    let daemon = Daemon::new(config(server.addr, None), Store::open_in_memory().unwrap());
    assert_eq!(
        daemon.status().port_mapping,
        karma_api::PortMapping::Pending
    );
    daemon.spawn();
    let state = wait_for(&daemon, "closed").await;
    assert_eq!(state["reason"], "no_router");
    // Nothing to take back, nothing to wait for.
    let quick = tokio::time::timeout(Duration::from_millis(500), daemon.close_port()).await;
    assert!(quick.is_ok());
}

#[tokio::test]
async fn listens_on_the_port_a_vpn_assigns() {
    let server = FakeServer::start().await;
    let assigned = karma_testkit::closed_port().await;
    let (gateway, mut leases) = gateway_for(assigned.port()).await;
    let mut config = config(server.addr, Some(gateway));
    config.mapper.vpn = true;
    let daemon = Daemon::new(config, Store::open_in_memory().unwrap());
    daemon.spawn();
    let state = wait_for(&daemon, "open").await;
    assert_eq!(state["port"], assigned.port());
    assert_eq!(leases.recv().await, Some(60));
    let status = daemon.status();
    assert!(status.vpn);
    let own = SocketAddr::from(([127, 0, 0, 1], status.listen_port.unwrap()));
    for addr in [assigned, own] {
        assert!(TcpStream::connect(addr).await.is_ok(), "{addr}");
    }

    daemon.update_settings(&port_mapping(false)).unwrap();
    wait_for(&daemon, "disabled").await;
    tokio::time::timeout(TIMEOUT, async {
        while TcpStream::connect(assigned).await.is_ok() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("still listening on the VPN's port");
}

fn vpn(interface: &str, gateway: &str) -> karma_api::SettingsUpdate {
    karma_api::SettingsUpdate {
        interface: Some(interface.into()),
        nat_pmp_gateway: Some(gateway.into()),
        ..karma_api::SettingsUpdate::default()
    }
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn switches_to_a_vpn_and_back() {
    use std::sync::Arc;

    let listener = Arc::new(tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap());
    let mut server = FakeServer::on_listener(Arc::clone(&listener));
    let (gateway, mut leases) = gateway().await;
    let daemon = Daemon::new(
        config(server.addr, Some(gateway)),
        Store::open_in_memory().unwrap(),
    );
    daemon.spawn();
    wait_for(&daemon, "open").await;
    assert_eq!(leases.recv().await, Some(3600));

    for (interface, gateway) in [("a b", ""), ("", "proton")] {
        assert!(daemon.update_settings(&vpn(interface, gateway)).is_err());
    }

    // One that isn't up: we leave, and the router's port is given back.
    let settings = daemon.update_settings(&vpn("karma-none", "")).unwrap();
    assert_eq!(settings.interface.as_deref(), Some("karma-none"));
    server.wait_closed().await;
    assert_eq!(leases.recv().await, Some(0));
    tokio::time::timeout(TIMEOUT, async {
        loop {
            if let karma_api::Connection::Disconnected { reason, .. } = daemon.status().connection {
                assert!(reason.contains("karma-none"), "{reason}");
                return;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    assert!(daemon.status().vpn);

    // One that is, without waiting for the next try. There's nobody to ask
    // for a port.
    let server = FakeServer::on_listener(Arc::clone(&listener));
    daemon.update_settings(&vpn("lo", "")).unwrap();
    let connected = tokio::time::timeout(Duration::from_secs(3), async {
        while daemon.status().connection != karma_api::Connection::Connected {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    });
    connected.await.unwrap();
    wait_for(&daemon, "disabled").await;
    assert!(daemon.settings().port_mapping);
    assert!(leases.try_recv().is_err());
    drop(server);

    // And none at all: the router is asked again.
    let _server = FakeServer::on_listener(listener);
    daemon.update_settings(&vpn("", "")).unwrap();
    wait_for(&daemon, "open").await;
    assert_eq!(leases.recv().await, Some(3600));
    assert!(!daemon.status().vpn);
}
