//! Which network adapters count as the local network, and dialing a device
//! over the right one, so LAN traffic stays on the LAN when a VPN carries the
//! rest.

use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4};
use std::time::Duration;

use if_addrs::{IfAddr, Interface};
use tokio::net::{TcpSocket, TcpStream};

/// An IPv4 address of one local-network adapter.
#[derive(Debug, Clone, PartialEq)]
pub struct LanAddr {
    pub name: String,
    pub ip: Ipv4Addr,
    pub netmask: Ipv4Addr,
    pub index: Option<u32>,
}

/// Adapter name prefixes (macOS) and parts (Windows) of VPNs, tunnels and
/// virtual switches. Most tunnels are also point-to-point, which is checked
/// separately; this catches the ones that aren't.
const TUNNEL_PREFIXES: &[&str] = &[
    "utun", "ipsec", "ppp", "tun", "tap", "gif", "stf", "awdl", "llw", "anpi",
];
const TUNNEL_PARTS: &[&str] = &[
    "vpn", "nordlynx", "wireguard", "wintun", "tap-", "openvpn", "tailscale", "zerotier",
    "vethernet",
];

pub fn is_tunnel_name(name: &str) -> bool {
    let name = name.to_lowercase();
    TUNNEL_PREFIXES.iter().any(|p| name.starts_with(p))
        || TUNNEL_PARTS.iter().any(|p| name.contains(p))
}

/// Whether LinkLane uses this adapter address for linked devices: IPv4, not
/// loopback, not a tunnel.
pub fn is_lan_interface(intf: &Interface) -> bool {
    matches!(intf.addr, IfAddr::V4(_))
        && !intf.is_loopback()
        && !intf.is_p2p()
        && !is_tunnel_name(&intf.name)
}

/// The local-network addresses of this computer right now.
pub fn lan_addrs() -> Vec<LanAddr> {
    if_addrs::get_if_addrs()
        .unwrap_or_default()
        .into_iter()
        .filter(is_lan_interface)
        .filter_map(|intf| match intf.addr {
            IfAddr::V4(v4) => Some(LanAddr {
                name: intf.name,
                ip: v4.ip,
                netmask: v4.netmask,
                index: intf.index,
            }),
            IfAddr::V6(_) => None,
        })
        .collect()
}

fn same_subnet(a: Ipv4Addr, b: Ipv4Addr, mask: Ipv4Addr) -> bool {
    let mask = u32::from(mask);
    u32::from(a) & mask == u32::from(b) & mask
}

/// The order to try a device's addresses in, each with the local adapter on
/// its subnet (if any). Addresses on a shared subnet come first; otherwise
/// the order is kept.
pub fn dial_plan(peer: &[SocketAddrV4], lan: &[LanAddr]) -> Vec<(SocketAddrV4, Option<LanAddr>)> {
    let mut plan: Vec<(SocketAddrV4, Option<LanAddr>)> = peer
        .iter()
        .map(|addr| {
            let via = lan
                .iter()
                .find(|l| same_subnet(*addr.ip(), l.ip, l.netmask))
                .cloned();
            (*addr, via)
        })
        .collect();
    plan.sort_by_key(|(_, via)| via.is_none());
    plan
}

/// Whether a connection that came in on `local` (our side of it) arrived over
/// a local-network adapter. Connections over a VPN tunnel are dropped.
pub fn accepts_local(local: IpAddr, lan: &[LanAddr]) -> bool {
    match local {
        IpAddr::V4(ip) => lan.iter().any(|l| l.ip == ip),
        IpAddr::V6(v6) => v6
            .to_ipv4_mapped()
            .is_some_and(|ip| lan.iter().any(|l| l.ip == ip)),
    }
}

/// Connects to `addr`, sending through the adapter `via` when given.
pub async fn connect(addr: SocketAddrV4, via: Option<&LanAddr>, timeout: Duration) -> io::Result<TcpStream> {
    let socket = bound_socket(via)?;
    tokio::time::timeout(timeout, socket.connect(SocketAddr::V4(addr)))
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "connect timed out"))?
}

fn bound_socket(via: Option<&LanAddr>) -> io::Result<TcpSocket> {
    let socket = socket2::Socket::new(socket2::Domain::IPV4, socket2::Type::STREAM, None)?;
    socket.set_nonblocking(true)?;
    if let Some(via) = via {
        // macOS: IP_BOUND_IF sends through that adapter whatever the routes say.
        #[cfg(target_os = "macos")]
        if let Some(index) = via.index.and_then(std::num::NonZeroU32::new) {
            socket.bind_device_by_index_v4(Some(index))?;
        }
        // Windows sends from an address only through the adapter that has it
        // (strong host model), so binding the address picks the adapter.
        socket.bind(&SocketAddr::V4(SocketAddrV4::new(via.ip, 0)).into())?;
    }
    let std: std::net::TcpStream = socket.into();
    Ok(TcpSocket::from_std_stream(std))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lan(name: &str, ip: [u8; 4], mask: [u8; 4]) -> LanAddr {
        LanAddr {
            name: name.into(),
            ip: ip.into(),
            netmask: mask.into(),
            index: Some(1),
        }
    }

    #[test]
    fn recognizes_tunnels_by_name() {
        for name in ["utun4", "ipsec0", "ppp0", "NordLynx", "OpenVPN Wintun", "Tailscale", "vEthernet (WSL)"] {
            assert!(is_tunnel_name(name), "{name}");
        }
        for name in ["en0", "en7", "Ethernet", "Wi-Fi", "bridge100"] {
            assert!(!is_tunnel_name(name), "{name}");
        }
    }

    #[test]
    fn tries_addresses_on_a_shared_subnet_first() {
        let wifi = lan("en0", [192, 168, 1, 20], [255, 255, 255, 0]);
        let eth = lan("en7", [10, 0, 0, 5], [255, 255, 0, 0]);
        let at = |ip: [u8; 4]| SocketAddrV4::new(ip.into(), 47821);
        let plan = dial_plan(
            &[at([172, 16, 0, 9]), at([10, 0, 3, 4]), at([192, 168, 1, 30])],
            &[wifi.clone(), eth.clone()],
        );
        assert_eq!(plan[0], (at([10, 0, 3, 4]), Some(eth)));
        assert_eq!(plan[1], (at([192, 168, 1, 30]), Some(wifi)));
        assert_eq!(plan[2], (at([172, 16, 0, 9]), None));
    }

    #[test]
    fn accepts_only_connections_on_a_lan_address() {
        let lans = [lan("en0", [192, 168, 1, 20], [255, 255, 255, 0])];
        assert!(accepts_local([192, 168, 1, 20].into(), &lans));
        assert!(!accepts_local([10, 5, 0, 2].into(), &lans)); // a VPN tunnel
        let mapped: IpAddr = Ipv4Addr::new(192, 168, 1, 20).to_ipv6_mapped().into();
        assert!(accepts_local(mapped, &lans));
    }
}
