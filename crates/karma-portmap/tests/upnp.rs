//! Opening ports in a fake UPnP router.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use karma_portmap::{MapError, Mapper, Method};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream, UdpSocket};

const DESCRIPTION: &str = include_str!("fixtures/fritzbox.xml");

#[derive(Debug, Clone, PartialEq, Eq)]
struct Entry {
    client: String,
    port: String,
    description: String,
    lease: String,
}

fn entry(client: &str, port: u16, description: &str) -> Entry {
    Entry {
        client: client.into(),
        port: port.to_string(),
        description: description.into(),
        lease: "0".into(),
    }
}

#[derive(Default)]
struct State {
    /// By external port.
    entries: HashMap<String, Entry>,
    /// Answers adding with this error.
    refuse: Option<u32>,
    permanent_only: bool,
    calls: Vec<String>,
}

/// A router that answers searches and forwards (that is, remembers) ports.
struct FakeRouter {
    state: Arc<Mutex<State>>,
    mapper: Mapper,
}

impl FakeRouter {
    async fn start(state: State) -> Self {
        let http = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = http.local_addr().unwrap();
        let ssdp = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let ssdp_addr = ssdp.local_addr().unwrap();
        let state = Arc::new(Mutex::new(state));
        tokio::spawn(answer_searches(ssdp, addr));
        let shared = Arc::clone(&state);
        tokio::spawn(async move {
            loop {
                let (sock, _) = http.accept().await.unwrap();
                tokio::spawn(serve(sock, Arc::clone(&shared)));
            }
        });
        Self {
            state,
            mapper: Mapper {
                gateway: None,
                ssdp: vec![ssdp_addr],
                wait: Duration::from_secs(2),
                ..Mapper::nowhere()
            },
        }
    }

    fn entry(&self, port: u16) -> Option<Entry> {
        let state = self.state.lock().unwrap();
        state.entries.get(&port.to_string()).cloned()
    }

    fn count(&self, action: &str) -> usize {
        let state = self.state.lock().unwrap();
        state.calls.iter().filter(|c| *c == action).count()
    }
}

async fn answer_searches(socket: UdpSocket, router: SocketAddr) {
    let mut buf = [0; 1024];
    loop {
        let (len, from) = socket.recv_from(&mut buf).await.unwrap();
        let search = String::from_utf8_lossy(&buf[..len]);
        assert!(search.starts_with("M-SEARCH * HTTP/1.1\r\n"), "{search}");
        for url in [
            // Somebody else's router isn't asked.
            "http://192.0.2.1/desc.xml".to_owned(),
            format!("http://{router}/igddesc.xml"),
        ] {
            let answer = format!("HTTP/1.1 200 OK\r\nEXT:\r\nLOCATION: {url}\r\n\r\n");
            let _ = socket.send_to(answer.as_bytes(), from).await;
        }
    }
}

async fn serve(mut sock: TcpStream, state: Arc<Mutex<State>>) {
    let mut request = String::new();
    let mut buf = [0; 4096];
    loop {
        let n = sock.read(&mut buf).await.unwrap();
        request.push_str(std::str::from_utf8(&buf[..n]).unwrap());
        let Some((head, body)) = request.split_once("\r\n\r\n") else {
            continue;
        };
        let len = head
            .lines()
            .find_map(|l| l.strip_prefix("Content-Length: "))
            .map_or(0, |l| l.parse().unwrap());
        if body.len() >= len {
            break;
        }
    }
    let (status, body) = if request.starts_with("GET /igddesc.xml ") {
        (200, DESCRIPTION.to_owned())
    } else {
        assert!(
            request.starts_with("POST /igdupnp/control/WANIPConn1 HTTP/1.1\r\n"),
            "{request}"
        );
        act(&request, &mut state.lock().unwrap())
    };
    let response = format!(
        "HTTP/1.1 {status} X\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    sock.write_all(response.as_bytes()).await.unwrap();
    // Doesn't close the connection, like many routers.
    tokio::time::sleep(Duration::from_secs(10)).await;
}

fn act(request: &str, state: &mut State) -> (u16, String) {
    let argument = |name: &str| {
        let from = request.find(&format!("<{name}>")).unwrap() + name.len() + 2;
        request[from..from + request[from..].find('<').unwrap()].to_owned()
    };
    let error = |code: u32| {
        let body = format!(
            "<s:Envelope><s:Body><s:Fault><detail><UPnPError><errorCode>{code}</errorCode>\
             <errorDescription>no</errorDescription></UPnPError></detail></s:Fault></s:Body></s:Envelope>"
        );
        (500, body)
    };
    let action = request
        .lines()
        .find_map(|l| l.strip_prefix("SOAPAction: "))
        .unwrap()
        .trim_matches('"')
        .strip_prefix("urn:schemas-upnp-org:service:WANIPConnection:1#")
        .unwrap()
        .to_owned();
    state.calls.push(action.clone());
    let mut answer = String::new();
    match action.as_str() {
        "GetExternalIPAddress" => {
            answer.push_str("<NewExternalIPAddress>91.89.1.2</NewExternalIPAddress>");
        }
        "GetSpecificPortMappingEntry" => {
            let Some(e) = state.entries.get(&argument("NewExternalPort")) else {
                return error(714);
            };
            let _ = write!(
                answer,
                "<NewInternalPort>{}</NewInternalPort><NewInternalClient>{}</NewInternalClient>\
                 <NewEnabled>1</NewEnabled>\
                 <NewPortMappingDescription>{}</NewPortMappingDescription>",
                e.port, e.client, e.description
            );
        }
        "AddPortMapping" => {
            if let Some(code) = state.refuse {
                return error(code);
            }
            if state.permanent_only && argument("NewLeaseDuration") != "0" {
                return error(725);
            }
            let entry = Entry {
                client: argument("NewInternalClient"),
                port: argument("NewInternalPort"),
                description: argument("NewPortMappingDescription"),
                lease: argument("NewLeaseDuration"),
            };
            state.entries.insert(argument("NewExternalPort"), entry);
        }
        "DeletePortMapping" => {
            if state.entries.remove(&argument("NewExternalPort")).is_none() {
                return error(714);
            }
        }
        other => panic!("unexpected action {other}"),
    }
    let body = format!(
        "<?xml version=\"1.0\"?><s:Envelope><s:Body><u:{action}Response>{answer}\
         </u:{action}Response></s:Body></s:Envelope>"
    );
    (200, body)
}

#[tokio::test]
async fn opens_renews_and_closes_a_port() {
    let router = FakeRouter::start(State::default()).await;
    let mapping = router.mapper.map(2235).await.unwrap();
    assert_eq!(mapping.external_port, 2235);
    assert_eq!(mapping.method(), Method::Upnp);
    assert_eq!(mapping.external_ip, Some([91, 89, 1, 2].into()));
    assert!(mapping.is_public() && !mapping.existed());
    assert_eq!(mapping.renew_after(), Duration::from_mins(30));
    let ours = Entry {
        lease: "3600".into(),
        ..entry("127.0.0.1", 2235, "Karma")
    };
    assert_eq!(router.entry(2235), Some(ours.clone()));

    // Mapping again renews our own forward, under the same port.
    let again = router.mapper.map(2235).await.unwrap();
    assert_eq!(again.external_port, 2235);
    assert!(!again.existed());
    assert_eq!(router.count("AddPortMapping"), 2);

    again.remove().await;
    assert_eq!(router.entry(2235), None);
}

#[tokio::test]
async fn leaves_forwards_made_by_others_alone() {
    let manual = entry("127.0.0.1", 2235, "Soulseek");
    let router = FakeRouter::start(State {
        entries: HashMap::from([("2235".into(), manual.clone())]),
        ..State::default()
    })
    .await;
    let mapping = router.mapper.map(2235).await.unwrap();
    assert_eq!(mapping.external_port, 2235);
    assert!(mapping.existed());
    assert_eq!(router.count("AddPortMapping"), 0);

    mapping.remove().await;
    assert_eq!(router.count("DeletePortMapping"), 0);
    assert_eq!(router.entry(2235), Some(manual));
}

#[tokio::test]
async fn evades_ports_that_lead_elsewhere() {
    let other = entry("192.168.0.99", 2235, "Other");
    let other_karma = entry("192.168.0.98", 2236, "Karma");
    let router = FakeRouter::start(State {
        entries: HashMap::from([
            ("2235".into(), other.clone()),
            ("2236".into(), other_karma.clone()),
        ]),
        ..State::default()
    })
    .await;
    let mapping = router.mapper.map(2235).await.unwrap();
    assert_eq!(mapping.external_port, 2237);
    assert_eq!(router.entry(2237).unwrap().port, "2235");
    assert_eq!(router.entry(2235), Some(other));
    assert_eq!(router.entry(2236), Some(other_karma));
    mapping.remove().await;
    assert_eq!(router.entry(2237), None);
    assert!(router.entry(2235).is_some());
}

#[tokio::test]
async fn routers_that_only_know_unlimited_forwards() {
    let router = FakeRouter::start(State {
        permanent_only: true,
        ..State::default()
    })
    .await;
    let mapping = router.mapper.map(2235).await.unwrap();
    assert_eq!(mapping.lease, None);
    assert_eq!(router.entry(2235).unwrap().lease, "0");
    mapping.remove().await;
    assert_eq!(router.entry(2235), None);
}

#[tokio::test]
async fn refusals_are_told_apart() {
    for (code, want) in [
        (606, MapError::Refused),
        (718, MapError::Taken),
        (
            501,
            MapError::Failed("the router reported error 501: no".into()),
        ),
    ] {
        let router = FakeRouter::start(State {
            refuse: Some(code),
            ..State::default()
        })
        .await;
        assert_eq!(router.mapper.map(2235).await.unwrap_err(), want);
    }
    // Near the end of the ports there are fewer to try.
    let router = FakeRouter::start(State {
        refuse: Some(718),
        ..State::default()
    })
    .await;
    assert_eq!(router.mapper.map(65535).await.unwrap_err(), MapError::Taken);
    assert_eq!(router.count("AddPortMapping"), 1);
}

#[tokio::test]
async fn no_router() {
    let nowhere = Mapper::nowhere();
    assert_eq!(nowhere.map(1).await.unwrap_err(), MapError::NoRouter);
    let silent = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let mapper = Mapper {
        gateway: Some(silent.local_addr().unwrap()),
        ssdp: vec![silent.local_addr().unwrap()],
        wait: Duration::from_millis(100),
        ..Mapper::nowhere()
    };
    assert_eq!(mapper.map(1).await.unwrap_err(), MapError::NoRouter);
}
