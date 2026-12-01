//! Just enough HTTP for what routers speak. Not meant for anything else.

use std::io;
use std::net::SocketAddr;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

const TIMEOUT: Duration = Duration::from_secs(5);

/// Device descriptions are a few kilobytes.
const MAX_RESPONSE: u64 = 256 * 1024;

#[derive(Debug)]
pub(crate) struct Response {
    pub status: u16,
    pub body: String,
}

/// An `http://` URL of a router, whose host is an IP address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Url {
    pub addr: SocketAddr,
    pub path: String,
}

impl Url {
    pub(crate) fn parse(url: &str) -> Option<Self> {
        let url = url.trim();
        url.get(..7)
            .filter(|scheme| scheme.eq_ignore_ascii_case("http://"))?;
        let rest = &url[7..];
        let (host, path) = match rest.find('/') {
            Some(slash) => (&rest[..slash], &rest[slash..]),
            None => (rest, "/"),
        };
        let addr = host
            .parse()
            .or_else(|_| host.parse().map(|ip| SocketAddr::new(ip, 80)))
            .ok()?;
        clean(path).then(|| Self {
            addr,
            path: path.to_owned(),
        })
    }

    /// Resolves a link found at this URL. It has to stay on the same device.
    pub(crate) fn join(&self, link: &str) -> Option<Self> {
        let link = link.trim();
        if link.contains("://") {
            return Self::parse(link).filter(|url| url.addr.ip() == self.addr.ip());
        }
        let path = if link.starts_with('/') {
            link.to_owned()
        } else {
            let folder = &self.path[..=self.path.rfind('/')?];
            format!("{folder}{link}")
        };
        clean(&path).then_some(Self {
            addr: self.addr,
            path,
        })
    }
}

/// Whether a path can be put into a request without changing what it asks.
fn clean(path: &str) -> bool {
    path.bytes().all(|b| b.is_ascii_graphic())
}

pub(crate) async fn get(url: &Url) -> io::Result<Response> {
    send(url, &format!("GET {} HTTP/1.1\r\n", url.path), "").await
}

pub(crate) async fn post(url: &Url, action: &str, body: &str) -> io::Result<Response> {
    let head = format!(
        "POST {} HTTP/1.1\r\nContent-Type: text/xml; charset=\"utf-8\"\r\n\
         SOAPAction: \"{action}\"\r\nContent-Length: {}\r\n",
        url.path,
        body.len()
    );
    send(url, &head, body).await
}

async fn send(url: &Url, head: &str, body: &str) -> io::Result<Response> {
    let request = format!(
        "{head}Host: {}\r\nConnection: close\r\n\r\n{body}",
        url.addr
    );
    let exchange = async {
        let mut stream = TcpStream::connect(url.addr).await?;
        stream.write_all(request.as_bytes()).await?;
        let mut response = Vec::new();
        let mut limited = stream.take(MAX_RESPONSE);
        let mut chunk = [0; 4096];
        loop {
            let read = limited.read(&mut chunk).await?;
            response.extend_from_slice(&chunk[..read]);
            // Some routers keep the connection open anyway.
            if read == 0 || is_complete(&response) {
                return io::Result::Ok(response);
            }
        }
    };
    let response = tokio::time::timeout(TIMEOUT, exchange)
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "the router didn't answer"))??;
    parse(&response).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "the router's answer makes no sense",
        )
    })
}

/// Headers and body, once the headers are complete.
fn split(response: &[u8]) -> Option<(&str, &[u8])> {
    let end = response.windows(4).position(|w| w == b"\r\n\r\n")?;
    let head = std::str::from_utf8(&response[..end]).ok()?;
    Some((head, &response[end + 4..]))
}

fn header<'a>(head: &'a str, name: &str) -> Option<&'a str> {
    head.lines().skip(1).find_map(|line| {
        let (key, value) = line.split_once(':')?;
        key.trim().eq_ignore_ascii_case(name).then(|| value.trim())
    })
}

fn is_chunked(head: &str) -> bool {
    header(head, "transfer-encoding").is_some_and(|v| v.eq_ignore_ascii_case("chunked"))
}

fn is_complete(response: &[u8]) -> bool {
    let Some((head, body)) = split(response) else {
        return false;
    };
    if is_chunked(head) {
        return dechunk(body).is_some();
    }
    header(head, "content-length")
        .and_then(|len| len.parse::<usize>().ok())
        .is_some_and(|len| body.len() >= len)
}

fn parse(response: &[u8]) -> Option<Response> {
    let (head, body) = split(response)?;
    let status = head.split_whitespace().nth(1)?.parse().ok()?;
    let body = if is_chunked(head) {
        dechunk(body)?
    } else {
        body.to_vec()
    };
    Some(Response {
        status,
        body: String::from_utf8_lossy(&body).into_owned(),
    })
}

/// Puts a chunked body together; `None` if it isn't complete.
fn dechunk(mut body: &[u8]) -> Option<Vec<u8>> {
    let mut whole = Vec::new();
    loop {
        let end = body.windows(2).position(|w| w == b"\r\n")?;
        let size = std::str::from_utf8(&body[..end]).ok()?;
        let size = usize::from_str_radix(size.split(';').next()?.trim(), 16).ok()?;
        body = &body[end + 2..];
        if size == 0 {
            return Some(whole);
        }
        whole.extend_from_slice(body.get(..size)?);
        body = body.get(size.checked_add(2)?..)?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls() {
        let url = Url::parse("http://192.168.0.1:49000/a/desc.xml").unwrap();
        assert_eq!(url.addr, "192.168.0.1:49000".parse().unwrap());
        assert_eq!(url.path, "/a/desc.xml");
        assert_eq!(url.join("/control").unwrap().path, "/control");
        assert_eq!(url.join("control").unwrap().path, "/a/control");
        assert_eq!(
            url.join("http://192.168.0.1:5000/c").unwrap().addr.port(),
            5000
        );
        // Not to other machines, and nothing that adds headers.
        assert_eq!(url.join("http://192.168.0.2/c"), None);
        assert_eq!(url.join("/a b"), None);
        assert_eq!(url.join("/a\r\nX: y"), None);
        assert_eq!(Url::parse("HTTP://10.0.0.1").unwrap().addr.port(), 80);
        for bad in [
            "",
            "https://10.0.0.1/",
            "http://example.com/",
            "http://",
            "ftp",
        ] {
            assert_eq!(Url::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn responses() {
        let plain = b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nhi";
        assert!(is_complete(plain));
        assert!(!is_complete(&plain[..plain.len() - 1]));
        assert_eq!(parse(plain).unwrap().body, "hi");

        let chunked = b"HTTP/1.1 500 No\r\nTransfer-Encoding: chunked\r\n\r\n2;x\r\nhi\r\n1\r\n!\r\n0\r\n\r\n";
        assert!(is_complete(chunked));
        let response = parse(chunked).unwrap();
        assert_eq!((response.status, response.body.as_str()), (500, "hi!"));
        assert_eq!(dechunk(b"ffffffffffffffff\r\nx"), None);
        assert!(parse(b"nonsense").is_none());
    }
}
