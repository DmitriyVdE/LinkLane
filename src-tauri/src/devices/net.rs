//! Which network adapters count as the local network, and dialing a device
//! over the right one, so LAN traffic stays on the LAN when a VPN carries the
//! rest.

use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4};
use std::time::Duration;

use if_addrs::{IfAddr, Interface};
use tokio::net::{TcpListener, TcpSocket, TcpStream};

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
/// separately; this catches the ones that aren't. On Windows adapters are
/// also checked by type and description (`windows_tunnels`), as a VPN
/// adapter's name is often just "Ethernet 3". `feth` is ZeroTier on macOS.
const TUNNEL_PREFIXES: &[&str] = &[
    "utun", "ipsec", "ppp", "tun", "tap", "gif", "stf", "awdl", "llw", "anpi", "feth",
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
    if !matches!(intf.addr, IfAddr::V4(_)) || intf.is_loopback() || intf.is_p2p() || is_tunnel_name(&intf.name) {
        return false;
    }
    // Last, as it may have to ask Windows for its adapter list.
    #[cfg(windows)]
    if windows_tunnels::is_tunnel(&intf.adapter_name) {
        return false;
    }
    true
}

/// Descriptions of Windows VPN and virtual adapters whose type says
/// "Ethernet" (TAP-based VPNs, ZeroTier, Hyper-V's virtual switch, ...).
#[cfg_attr(not(windows), allow(dead_code))]
const TUNNEL_DESCRIPTIONS: &[&str] = &[
    "tap-windows", "wintun", "wireguard", "tailscale", "zerotier", "openvpn", "nordlynx", "vpn",
    "anyconnect", "fortinet", "pangp", "hyper-v virtual ethernet",
];

/// Whether a Windows adapter is a VPN or tunnel, by its type (`IfType`),
/// tunnel type and description rather than its name.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn is_tunnel_adapter(if_type: u32, is_tunnel_type: bool, description: &str) -> bool {
    const IF_TYPE_PROP_VIRTUAL: u32 = 53; // WireGuard, Wintun (Tailscale, NordLynx)
    const IF_TYPE_PPP: u32 = 23;
    const IF_TYPE_TUNNEL: u32 = 131;
    let description = description.to_lowercase();
    matches!(if_type, IF_TYPE_PROP_VIRTUAL | IF_TYPE_PPP | IF_TYPE_TUNNEL)
        || is_tunnel_type
        || TUNNEL_DESCRIPTIONS.iter().any(|d| description.contains(d))
}

#[cfg(windows)]
mod windows_tunnels {
    use std::collections::HashMap;
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    use windows::Win32::Foundation::{ERROR_BUFFER_OVERFLOW, NO_ERROR};
    use windows::Win32::NetworkManagement::IpHelper::{
        GetAdaptersAddresses, GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER, GAA_FLAG_SKIP_MULTICAST,
        IP_ADAPTER_ADDRESSES_LH,
    };
    use windows::Win32::NetworkManagement::Ndis::TUNNEL_TYPE_NONE;

    /// Every adapter by GUID name, and whether it is a tunnel. mDNS asks
    /// about every adapter every few seconds, so the list is kept for a
    /// moment; an adapter it doesn't know yet (one that just appeared, such
    /// as a VPN that connected) makes it look again at once.
    static CACHE: Mutex<Option<(Instant, HashMap<String, bool>)>> = Mutex::new(None);

    /// Whether the adapter (by its GUID name, `Interface::adapter_name`) is
    /// a VPN or tunnel.
    /// Only asked for adapters with an IPv4 address (`is_lan_interface`
    /// checks that first), which Windows lists.
    pub fn is_tunnel(adapter_name: &str) -> bool {
        lookup(adapter_name).unwrap_or(false)
    }

    /// The adapter's entry in the list, which is looked at again when it is
    /// old or doesn't have `name` (at most every 200 ms, as an adapter
    /// Windows doesn't list would otherwise make it look every time).
    fn lookup(name: &str) -> Option<bool> {
        let mut cache = CACHE.lock().unwrap();
        let stale = match cache.as_ref() {
            None => true,
            Some((at, names)) => {
                at.elapsed() >= Duration::from_secs(5)
                    || (!names.contains_key(name) && at.elapsed() >= Duration::from_millis(200))
            }
        };
        if stale {
            *cache = Some((Instant::now(), scan()));
        }
        cache.as_ref().and_then(|(_, names)| names.get(name).copied())
    }

    #[cfg(test)]
    pub fn knows(adapter_name: &str) -> bool {
        lookup(adapter_name).is_some()
    }

    fn scan() -> HashMap<String, bool> {
        const AF_INET: u32 = 2;
        let flags = GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER;
        let mut size: u32 = 16 * 1024;
        for _ in 0..3 {
            // u64s keep the buffer aligned for the structs in it.
            let mut buf = vec![0u64; (size as usize).div_ceil(8)];
            let first = buf.as_mut_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
            let result = unsafe { GetAdaptersAddresses(AF_INET, flags, None, Some(first), &mut size) };
            if result == ERROR_BUFFER_OVERFLOW.0 {
                continue;
            }
            if result != NO_ERROR.0 {
                log::debug!("devices: GetAdaptersAddresses failed ({result})");
                return HashMap::new();
            }
            let mut adapters = HashMap::new();
            let mut next = first.cast_const();
            while !next.is_null() {
                // SAFETY: a list Windows just wrote into `buf`, which outlives this loop.
                let adapter = unsafe { &*next };
                let description = unsafe { adapter.Description.to_string() }.unwrap_or_default();
                let tunnel =
                    super::is_tunnel_adapter(adapter.IfType, adapter.TunnelType != TUNNEL_TYPE_NONE, &description);
                if let Ok(name) = unsafe { adapter.AdapterName.to_string() } {
                    adapters.insert(name, tunnel);
                }
                next = adapter.Next;
            }
            return adapters;
        }
        HashMap::new()
    }
}

/// The local-network addresses of this computer right now.
pub fn lan_addrs() -> Vec<LanAddr> {
    adapters().lan
}

/// This computer's IPv4 adapter addresses (not loopback), split into the
/// local network and the ones skipped as tunnels, VPNs or virtual adapters.
#[derive(Debug, Default)]
pub struct Adapters {
    pub lan: Vec<LanAddr>,
    pub skipped: Vec<LanAddr>,
}

pub fn adapters() -> Adapters {
    let mut found = Adapters::default();
    for intf in if_addrs::get_if_addrs().unwrap_or_default() {
        let IfAddr::V4(v4) = &intf.addr else {
            continue;
        };
        if intf.is_loopback() {
            continue;
        }
        let addr = LanAddr {
            name: intf.name.clone(),
            ip: v4.ip,
            netmask: v4.netmask,
            index: intf.index,
        };
        if is_lan_interface(&intf) {
            found.lan.push(addr);
        } else {
            found.skipped.push(addr);
        }
    }
    found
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

fn v4(ip: IpAddr) -> Option<Ipv4Addr> {
    match ip {
        IpAddr::V4(ip) => Some(ip),
        IpAddr::V6(v6) => v6.to_ipv4_mapped(),
    }
}

/// The order to try a device's addresses in, from all its mDNS records
/// (`records`, each a list of addresses). The record with the address that
/// worked last (`last`) goes first, with that address first; then records
/// whose best address is on a shared subnet; otherwise the given order. The
/// records take turns, with at most `per_record` addresses each when there
/// are several (a lone record may use all `max`), so one record with
/// made-up addresses can't crowd out the real one.
pub fn dial_plan_records(
    records: &[Vec<SocketAddrV4>],
    last: Option<SocketAddrV4>,
    lan: &[LanAddr],
    per_record: usize,
    max: usize,
) -> Vec<(SocketAddrV4, Option<LanAddr>)> {
    let per_record = if records.len() > 1 { per_record } else { max };
    let mut plans: Vec<Vec<(SocketAddrV4, Option<LanAddr>)>> = records
        .iter()
        .map(|addrs| {
            let mut plan = dial_plan(addrs, lan);
            if let Some(i) = plan.iter().position(|(a, _)| Some(*a) == last) {
                let worked = plan.remove(i);
                plan.insert(0, worked);
            }
            plan.truncate(per_record);
            plan
        })
        .collect();
    // Stable, so records keep their order otherwise.
    plans.sort_by_key(|plan| {
        let worked = plan.first().is_some_and(|(a, _)| Some(*a) == last);
        let shared = plan.first().is_some_and(|(_, via)| via.is_some());
        (!worked, !shared)
    });
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    let longest = plans.iter().map(Vec::len).max().unwrap_or(0);
    for turn in 0..longest {
        for plan in &plans {
            if let Some(entry) = plan.get(turn) {
                if seen.insert(entry.0) {
                    out.push(entry.clone());
                }
            }
        }
    }
    out.truncate(max);
    out
}

/// Whether a connection from `remote` that came in on `local` (our side of
/// it) may be handled. It must have come in on a local-network adapter's
/// address, and come from that adapter's subnet or from another private
/// network (10/8, 172.16/12, 192.168/16, or link-local 169.254/16), so a
/// peer on another subnet routed over the LAN gets in. Refused: public
/// addresses and 100.64/10 (CGNAT, which Tailscale uses), and any address on
/// the subnet of an adapter skipped as a tunnel or VPN (`skipped`), which
/// covers a VPN that uses private addresses, also on macOS, where a
/// connection over a tunnel can arrive on the LAN address.
pub fn accepts(local: IpAddr, remote: IpAddr, lan: &[LanAddr], skipped: &[LanAddr]) -> bool {
    let (Some(local), Some(remote)) = (v4(local), v4(remote)) else {
        return false;
    };
    let Some(adapter) = lan.iter().find(|l| l.ip == local) else {
        return false;
    };
    if same_subnet(remote, adapter.ip, adapter.netmask) {
        return true;
    }
    (remote.is_private() || remote.is_link_local())
        && !skipped.iter().any(|s| same_subnet(remote, s.ip, s.netmask))
}

/// Listens on `lan`'s address only. On macOS the socket is also bound to the
/// adapter (`IP_BOUND_IF`): macOS accepts packets for an address on any
/// adapter, so without it a connection over a VPN tunnel to the LAN address
/// would get in. Windows only accepts them on the adapter that has the
/// address.
pub fn listen_on(lan: &LanAddr, port: u16) -> io::Result<TcpListener> {
    let socket = socket2::Socket::new(socket2::Domain::IPV4, socket2::Type::STREAM, None)?;
    #[cfg(not(windows))]
    socket.set_reuse_address(true)?;
    #[cfg(target_os = "macos")]
    if let Some(index) = lan.index.and_then(std::num::NonZeroU32::new) {
        socket.bind_device_by_index_v4(Some(index))?;
    }
    socket.bind(&SocketAddr::V4(SocketAddrV4::new(lan.ip, port)).into())?;
    socket.listen(128)?;
    socket.set_nonblocking(true)?;
    TcpListener::from_std(socket.into())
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
    fn recognizes_windows_tunnels_by_type_and_description() {
        assert!(is_tunnel_adapter(53, false, "WireGuard Tunnel")); // "Ethernet 3" by name
        assert!(is_tunnel_adapter(6, false, "TAP-Windows Adapter V9"));
        assert!(is_tunnel_adapter(6, true, "Some adapter"));
        assert!(is_tunnel_adapter(131, false, "Teredo"));
        assert!(!is_tunnel_adapter(6, false, "Intel(R) Ethernet Connection I219-V"));
        assert!(!is_tunnel_adapter(71, false, "Intel(R) Wi-Fi 6 AX201 160MHz"));
        assert!(is_tunnel_name("feth1234"));
    }

    /// Windows sends from an address only through the adapter that has it,
    /// so dialing from the chosen adapter's address picks that adapter.
    /// (127.0.0.2 is a loopback address Windows has without setup.)
    #[cfg(windows)]
    #[tokio::test]
    async fn dials_from_the_chosen_adapters_address() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let via = lan("test", [127, 0, 0, 2], [255, 0, 0, 0]);
        let accepted = tokio::spawn(async move { listener.accept().await.unwrap().1 });
        let _stream = connect(SocketAddrV4::new(Ipv4Addr::LOCALHOST, port), Some(&via), Duration::from_secs(2))
            .await
            .unwrap();
        assert_eq!(accepted.await.unwrap().ip(), IpAddr::from([127, 0, 0, 2]));
    }

    /// The adapter list has every adapter, not just the tunnels, so a
    /// new one can be told from one it already looked at.
    #[cfg(windows)]
    #[test]
    fn knows_every_adapter() {
        for intf in if_addrs::get_if_addrs().unwrap() {
            if matches!(intf.addr, IfAddr::V4(_)) && !intf.is_loopback() {
                assert!(windows_tunnels::knows(&intf.adapter_name), "{} ({})", intf.name, intf.adapter_name);
            }
        }
    }

    #[tokio::test]
    async fn listens_on_the_given_address_only() {
        let lo = lan("lo", [127, 0, 0, 1], [255, 0, 0, 0]);
        let listener = listen_on(&lo, 0).unwrap();
        assert_eq!(listener.local_addr().unwrap().ip(), IpAddr::from([127, 0, 0, 1]));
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
    fn takes_addresses_from_each_record_in_turn() {
        let wifi = lan("en0", [192, 168, 1, 20], [255, 255, 255, 0]);
        let at = |ip: [u8; 4]| SocketAddrV4::new(ip.into(), 47821);
        // A record full of made-up addresses doesn't crowd out the real one.
        let fake: Vec<_> = (1..=6).map(|i| at([10, 9, 9, i])).collect();
        let real = vec![at([172, 16, 0, 9]), at([192, 168, 1, 30])];
        let plan = dial_plan_records(&[fake.clone(), real.clone()], None, std::slice::from_ref(&wifi), 2, 4);
        let addrs: Vec<_> = plan.iter().map(|(a, _)| *a).collect();
        // The real record's shared-subnet address goes first.
        assert_eq!(addrs, [at([192, 168, 1, 30]), at([10, 9, 9, 1]), at([172, 16, 0, 9]), at([10, 9, 9, 2])]);
        assert_eq!(plan[0].1, Some(wifi.clone()));
        // With a short real record, the made-up one still gets only its share.
        let plan = dial_plan_records(&[fake.clone(), vec![at([172, 16, 0, 9])]], None, &[], 2, 4);
        assert_eq!(plan.len(), 3);
        // Four made-up records that come first don't keep out the one that
        // worked last.
        let fakes: Vec<Vec<_>> = (1..=4).map(|i| vec![at([10, 9, i, 1]), at([10, 9, i, 2])]).collect();
        let mut all = fakes.clone();
        all.push(real.clone());
        let plan = dial_plan_records(&all, Some(at([172, 16, 0, 9])), &[], 2, 4);
        assert_eq!(plan[0].0, at([172, 16, 0, 9]));

        // The address that worked last, and its record, go first.
        let plan = dial_plan_records(&[real.clone(), fake.clone()], Some(at([10, 9, 9, 5])), &[wifi], 2, 4);
        assert_eq!(plan[0].0, at([10, 9, 9, 5]));
        assert_eq!(plan[1].0, at([192, 168, 1, 30]));
        // One record alone gets every turn.
        assert_eq!(dial_plan_records(std::slice::from_ref(&fake), None, &[], 2, 4).len(), 4);
    }

    #[test]
    fn accepts_only_connections_from_the_local_network() {
        let lans = [
            lan("en0", [192, 168, 1, 20], [255, 255, 255, 0]),
            lan("en7", [10, 0, 0, 5], [255, 255, 0, 0]),
        ];
        // A VPN using private addresses, and one using CGNAT (Tailscale).
        let skipped = [lan("utun4", [10, 8, 0, 2], [255, 255, 255, 0]), lan("utun5", [100, 70, 1, 2], [255, 192, 0, 0])];
        let from = |ip: [u8; 4]| IpAddr::from(ip);
        let ok = |local: [u8; 4], remote: [u8; 4]| accepts(from(local), from(remote), &lans, &skipped);
        // Same subnet.
        assert!(ok([192, 168, 1, 20], [192, 168, 1, 30]));
        assert!(ok([10, 0, 0, 5], [10, 0, 3, 4]));
        // Routed in from another private network (another VLAN, say).
        assert!(ok([192, 168, 1, 20], [192, 168, 7, 9]));
        assert!(ok([192, 168, 1, 20], [172, 16, 0, 9]));
        assert!(ok([192, 168, 1, 20], [169, 254, 3, 4]));
        // Not on a LAN address of ours (a tunnel's own address).
        assert!(!ok([10, 8, 0, 2], [10, 8, 0, 1]));
        assert!(!ok([10, 9, 0, 2], [192, 168, 1, 30]));
        // From a tunnel's network, though on the LAN address.
        assert!(!ok([192, 168, 1, 20], [10, 8, 0, 1]));
        // Public, and CGNAT (Tailscale), even without that adapter here.
        assert!(!ok([192, 168, 1, 20], [8, 8, 8, 8]));
        assert!(!ok([192, 168, 1, 20], [100, 70, 3, 4]));
        assert!(!accepts(from([192, 168, 1, 20]), from([100, 64, 0, 1]), &lans, &[]));
        let mapped = |ip: [u8; 4]| IpAddr::from(Ipv4Addr::from(ip).to_ipv6_mapped());
        assert!(accepts(mapped([192, 168, 1, 20]), mapped([192, 168, 1, 30]), &lans, &skipped));
        assert!(!accepts(mapped([192, 168, 1, 20]), mapped([10, 8, 0, 1]), &lans, &skipped));
    }
}
