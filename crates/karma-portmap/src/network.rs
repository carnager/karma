//! Where we are: the router and our own address.

use std::io;
use std::net::{Ipv4Addr, SocketAddr, UdpSocket};

/// The default gateway, where the system tells.
pub(crate) fn gateway() -> Option<Ipv4Addr> {
    default_route(&std::fs::read_to_string("/proc/net/route").ok()?)
}

/// The gateway of the default route with the lowest metric, from Linux's
/// table of routes: little-endian hex numbers in columns.
fn default_route(table: &str) -> Option<Ipv4Addr> {
    table
        .lines()
        .skip(1)
        .filter_map(|line| {
            let columns: Vec<&str> = line.split_whitespace().collect();
            let &[_, destination, gateway, flags, _, _, metric, mask, ..] = columns.as_slice()
            else {
                return None;
            };
            let up_and_gateway = u32::from_str_radix(flags, 16).ok()? & 3 == 3;
            if destination != "00000000" || mask != "00000000" || !up_and_gateway {
                return None;
            }
            let gateway = u32::from_str_radix(gateway, 16).ok()?;
            Some((metric.parse::<u32>().ok()?, gateway))
        })
        .min()
        .map(|(_, gateway)| Ipv4Addr::from(gateway.to_le_bytes()))
}

/// Our address on the way to `target`. Sends nothing.
pub(crate) fn local_ip(target: SocketAddr) -> io::Result<Ipv4Addr> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?;
    socket.connect(target)?;
    crate::v4(socket.local_addr()?)
        .ok_or_else(|| io::Error::new(io::ErrorKind::Unsupported, "no IPv4 address"))
}

/// Ties a socket to an interface, whatever the routes say.
#[cfg(target_os = "linux")]
pub(crate) fn bind_device(socket: &tokio::net::UdpSocket, interface: &str) -> io::Result<()> {
    socket.bind_device(Some(interface.as_bytes()))
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn bind_device(_: &tokio::net::UdpSocket, _: &str) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "choosing one only works on Linux",
    ))
}

pub(crate) fn is_public(ip: Ipv4Addr) -> bool {
    let [a, b, ..] = ip.octets();
    // Shared between a provider's customers.
    let carrier = a == 100 && (64..128).contains(&b);
    !(ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_unspecified()
        || ip.is_documentation()
        || carrier)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TABLE: &str = "\
Iface\tDestination\tGateway \tFlags\tRefCnt\tUse\tMetric\tMask\t\tMTU\tWindow\tIRTT
wlan0\t00000000\t0101A8C0\t0003\t0\t0\t600\t00000000\t0\t0\t0
eth0\t00000000\t0100A8C0\t0003\t0\t0\t100\t00000000\t0\t0\t0
eth0\t0000A8C0\t00000000\t0001\t0\t0\t100\t00FFFFFF\t0\t0\t0
";

    #[test]
    fn finds_the_best_default_route() {
        assert_eq!(default_route(TABLE), Some(Ipv4Addr::new(192, 168, 0, 1)));
        // A VPN without a gateway, and no table at all.
        let vpn = "header\nwg0\t00000000\t00000000\t0001\t0\t0\t0\t00000000\t0\t0\t0\n";
        assert_eq!(default_route(vpn), None);
        assert_eq!(default_route(""), None);
    }

    #[test]
    fn public_addresses() {
        assert!(is_public(Ipv4Addr::new(91, 89, 1, 1)));
        assert!(is_public(Ipv4Addr::new(100, 128, 0, 1)));
        for ip in [
            [192, 168, 0, 1],
            [10, 0, 0, 1],
            [100, 64, 0, 1],
            [100, 127, 0, 1],
            [0, 0, 0, 0],
        ] {
            assert!(!is_public(ip.into()), "{ip:?}");
        }
    }
}
