//! This PC's uplinks: the IPv4 addresses of the network cards that are up and have a default gateway (Ethernet,
//! Wi-Fi, a mobile connection). A session of the account's own devices offers a host candidate on each, on a
//! socket bound to that address. Windows sends from a bound socket only out of the card that has the address, so
//! a session can go past a VPN or a proxy's TUN adapter holding the default route (Clash/Mihomo and the like are
//! common): through such a tunnel the answers came back from the proxy's address and nothing matched (found on
//! the test machines 2026-11-21). Tunnels have no gateway of their own and are left out here; the address the
//! server connection uses is offered anyway (it may be one). The account's own devices also get this PC's public
//! IPv6 addresses ([`ipv6_uplinks`]): no NAT there, so two PCs with IPv6 connect directly.
//!
//! Android refuses apps `/proc/net` (Android 10 and later), where these lists come from on Linux: the app names the
//! phone's own networks instead ([`set_networks`]), and a socket on one of their addresses is bound to that network
//! ([`keep_on_network`]). Android sends a socket out of the network it is bound to, past a VPN or a proxy app holding
//! the phone's traffic, when that app lets apps past it; a bound address alone does not (its routes go by app). A
//! tablet on the same Wi-Fi as the PC, its proxy app on, offered only the proxy's tunnel address, and the session
//! went through a relay (a user, 2026-12-04).
//!
//! The iPhone app names its networks too (2026-12-08, the user: "yes, add the mobile data standby on iPhone"): Wi-Fi,
//! a cable and mobile data, so that a session goes on Wi-Fi with mobile data as its standby, as on Android. A socket on
//! one of their addresses is bound to that network's interface ([`keep_on_network`]: `IP_BOUND_IF`), and each one's
//! IPv6 address is the one the system itself sends from there. Before the app has named them, and on macOS, there
//! are no IPv4 uplinks of this program's own (the session goes as the routes say) and the public IPv6 address offered
//! is the one the system sends from ([`ipv6_uplinks`]).

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream};
use std::time::Duration;

// Android's kernel is Linux: the same tables, where an app may read them; Android 10 and later refuse it /proc/net, and
// the app names the phone's networks instead ([`set_networks`]).
#[cfg(any(target_os = "linux", target_os = "android"))]
mod linux;
#[cfg(windows)]
mod win;

#[cfg(target_os = "linux")]
pub use linux::{ipv6_uplinks, uplinks};
#[cfg(windows)]
pub use win::{ipv6_uplinks, uplinks};

/// Android: the networks the app named ([`set_networks`]); the kernel's tables as on Linux before it has (an app that
/// may read them).
#[cfg(target_os = "android")]
pub fn uplinks() -> Vec<Ipv4Addr> {
    match given() {
        Some(networks) => given_v4(&networks),
        None => linux::uplinks(),
    }
}

/// As [`uplinks`]: the named networks' public IPv6 addresses.
#[cfg(target_os = "android")]
pub fn ipv6_uplinks(any: bool) -> Vec<Ipv6Addr> {
    match given() {
        Some(networks) => given_v6(&networks, any),
        None => linux::ipv6_uplinks(any),
    }
}

/// One of this device's own networks as its system lists it (Android, iOS: Wi-Fi, Ethernet, mobile data; never a VPN):
/// `handle` binds a socket to it (Android: `Network.getNetworkHandle`; iOS: the interface's index), `addresses` are
/// its own, the preferred first; `kind`
/// "wifi", "ethernet" or "mobile", and whether it is `metered` (paid by the byte), for the app to say which network a
/// session is on ([`network_of`]).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GivenNetwork {
    pub handle: u64,
    pub addresses: Vec<IpAddr>,
    pub kind: String,
    pub metered: bool,
}

/// The networks the app named last; None: it named none.
static GIVEN: std::sync::Mutex<Option<Vec<GivenNetwork>>> = std::sync::Mutex::new(None);

/// The app's list of this device's own networks, in the order sessions prefer them: from now on they are its uplinks
/// (Android, where an app cannot read the kernel's tables; iOS), and a socket on one of their addresses is bound to
/// that network. Elsewhere the list is kept and not used.
pub fn set_networks(networks: Vec<GivenNetwork>) {
    if let Ok(mut given) = GIVEN.lock() {
        *given = Some(networks);
    }
}

fn given() -> Option<Vec<GivenNetwork>> {
    GIVEN.lock().ok()?.clone()
}

/// The named network that has `ip` (a session's address: [`crate::path_source`]), if any.
pub fn network_of(ip: IpAddr) -> Option<GivenNetwork> {
    given()?
        .into_iter()
        .find(|network| network.addresses.contains(&ip))
}

/// The IPv4 uplinks of `networks`: every usable address once, in their order.
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
fn given_v4(networks: &[GivenNetwork]) -> Vec<Ipv4Addr> {
    let mut found: Vec<Ipv4Addr> = Vec::new();
    for ip in networks.iter().flat_map(|network| &network.addresses) {
        if let IpAddr::V4(ip) = *ip
            && usable(ip)
            && !found.contains(&ip)
        {
            found.push(ip);
        }
    }
    found
}

/// The IPv6 uplinks of `networks`: the first public address of each (the app lists a temporary one first, as Linux
/// picks); `any` (tests): private (fc00::/7) ones too.
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
fn given_v6(networks: &[GivenNetwork], any: bool) -> Vec<Ipv6Addr> {
    choose_v6(networks, any, |_| None)
}

/// As [`given_v6`], each network's address being the one `sends_from` names for its handle when that is one of its
/// own (iOS: the one the system sends from on that interface, a temporary one when there is one), else its first.
#[cfg_attr(
    not(any(target_os = "android", target_os = "ios", test)),
    allow(dead_code)
)]
fn choose_v6(
    networks: &[GivenNetwork],
    any: bool,
    sends_from: impl Fn(u64) -> Option<Ipv6Addr>,
) -> Vec<Ipv6Addr> {
    let wanted = |ip: Ipv6Addr| public_ipv6(ip) || (any && private_ipv6(ip));
    let mut found: Vec<Ipv6Addr> = Vec::new();
    for network in networks {
        let routed = sends_from(network.handle)
            .filter(|ip| wanted(*ip) && network.addresses.contains(&IpAddr::V6(*ip)));
        let first = routed.or_else(|| {
            network.addresses.iter().find_map(|ip| match ip {
                IpAddr::V6(ip) if wanted(*ip) => Some(*ip),
                _ => None,
            })
        });
        if let Some(ip) = first
            && !found.contains(&ip)
        {
            found.push(ip);
        }
    }
    found
}

/// The interface (iOS: the named network's handle is its index) whose network has `ip`, if any.
#[cfg_attr(not(any(target_os = "ios", test)), allow(dead_code))]
fn interface_of(networks: &[GivenNetwork], ip: IpAddr) -> Option<std::num::NonZeroU32> {
    let network = networks
        .iter()
        .find(|network| network.addresses.contains(&ip))?;
    std::num::NonZeroU32::new(u32::try_from(network.handle).ok()?)
}

/// Apple: `socket` sends and receives on interface `index` alone (`IP_BOUND_IF` / `IPV6_BOUND_IF`), whatever the
/// routes say (with Wi-Fi up, the default route is Wi-Fi's: a socket on the mobile network's address would otherwise
/// leave by Wi-Fi with an address Wi-Fi does not have).
#[cfg(any(target_os = "ios", target_os = "macos"))]
#[cfg_attr(not(any(target_os = "ios", test)), allow(dead_code))]
fn bind_to_interface(
    socket: &impl std::os::fd::AsFd,
    index: std::num::NonZeroU32,
    ipv6: bool,
) -> std::io::Result<()> {
    use std::os::fd::AsRawFd;
    let (level, name) = if ipv6 {
        (libc::IPPROTO_IPV6, libc::IPV6_BOUND_IF)
    } else {
        (libc::IPPROTO_IP, libc::IP_BOUND_IF)
    };
    let value: libc::c_uint = index.get();
    // SAFETY: a valid descriptor, and a pointer to a value of the length given, read during the call only.
    let done = unsafe {
        libc::setsockopt(
            socket.as_fd().as_raw_fd(),
            level,
            name,
            (&raw const value).cast(),
            std::mem::size_of_val(&value) as libc::socklen_t,
        )
    };
    if done == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

/// Apple: the IPv6 address the system sends from on interface `index` (RFC 6724, as [`system_ipv6_source`]), None
/// without an IPv6 route there or with only a link-local address (a Mac's awdl0). Nothing is sent.
#[cfg(any(target_os = "ios", target_os = "macos"))]
#[cfg_attr(not(any(target_os = "ios", test)), allow(dead_code))]
fn ipv6_source_on(index: std::num::NonZeroU32) -> Option<Ipv6Addr> {
    let socket = std::net::UdpSocket::bind((Ipv6Addr::UNSPECIFIED, 0)).ok()?;
    bind_to_interface(&socket, index, true).ok()?;
    socket
        .connect((Ipv6Addr::new(0x2000, 0, 0, 0, 0, 0, 0, 1), 9))
        .ok()?;
    match socket.local_addr().ok()? {
        SocketAddr::V6(address)
            if !address.ip().is_unspecified() && !address.ip().is_unicast_link_local() =>
        {
            Some(*address.ip())
        }
        _ => None,
    }
}

/// Android: binds `socket` to the named network that has `ip`, so it goes out of that network past a VPN or a proxy
/// app; an error where the VPN does not let apps past it. Nothing to do (Ok) when no named network has `ip`, and on
/// other systems (a socket bound to an address leaves through its card there, see the top of this file).
#[cfg(target_os = "android")]
pub(crate) fn keep_on_network(
    socket: &impl std::os::fd::AsRawFd,
    ip: IpAddr,
) -> std::io::Result<()> {
    // Android's NDK (libandroid, API 23): the network as `Network.getNetworkHandle` gives it; 0 is none.
    #[link(name = "android")]
    unsafe extern "C" {
        fn android_setsocknetwork(network: u64, fd: std::os::raw::c_int) -> std::os::raw::c_int;
    }
    let handle = given().and_then(|networks| {
        networks
            .iter()
            .find(|network| network.addresses.contains(&ip))
            .map(|network| network.handle)
    });
    match handle {
        Some(handle) if handle != 0 => {
            if unsafe { android_setsocknetwork(handle, socket.as_raw_fd()) } == 0 {
                Ok(())
            } else {
                Err(std::io::Error::last_os_error())
            }
        }
        _ => Ok(()),
    }
}

/// iOS: binds `socket` to the interface of the named network that has `ip`, so it goes out of that network whatever
/// the routes say (mobile data while Wi-Fi is up). Nothing to do (Ok) when no named network has `ip`.
#[cfg(target_os = "ios")]
pub(crate) fn keep_on_network(socket: &impl std::os::fd::AsFd, ip: IpAddr) -> std::io::Result<()> {
    match given().and_then(|networks| interface_of(&networks, ip)) {
        Some(index) => bind_to_interface(socket, index, ip.is_ipv6()),
        None => Ok(()),
    }
}

/// Elsewhere: a socket bound to an address leaves through the card that has it.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub(crate) fn keep_on_network<S>(_socket: &S, _ip: IpAddr) -> std::io::Result<()> {
    Ok(())
}

/// Elsewhere (macOS): no IPv4 uplinks of this program's own; the session goes as the routes say.
#[cfg(not(any(windows, target_os = "linux", target_os = "android", target_os = "ios")))]
pub fn uplinks() -> Vec<Ipv4Addr> {
    Vec::new()
}

/// iOS: the networks the app named (Wi-Fi, a cable, mobile data, in that order while Wi-Fi works); before it has,
/// none: the session goes as the routes say.
#[cfg(target_os = "ios")]
pub fn uplinks() -> Vec<Ipv4Addr> {
    given()
        .map(|networks| given_v4(&networks))
        .unwrap_or_default()
}

/// iOS: each named network's public IPv6 address, the one the system sends from there; before the app has named
/// them, the one the system sends from on its default route.
#[cfg(target_os = "ios")]
pub fn ipv6_uplinks(any: bool) -> Vec<Ipv6Addr> {
    match given() {
        Some(networks) => choose_v6(&networks, any, |handle| {
            ipv6_source_on(std::num::NonZeroU32::new(u32::try_from(handle).ok()?)?)
        }),
        None => system_ipv6_source()
            .filter(|ip| public_ipv6(*ip) || (any && private_ipv6(*ip)))
            .into_iter()
            .collect(),
    }
}

/// iOS and macOS (2026-12-07): the public IPv6 address the system itself sends from, on the network its IPv6 default
/// route takes: the address it picks for a global destination (RFC 6724: a preferred one, not tentative or
/// deprecated; its temporary one when there is one). A phone on Wi-Fi offers its Wi-Fi's address, not its mobile
/// data's, as its IPv4 does. Before, these offered none: an iPhone and a PC that both had public IPv6, their IPv4
/// behind NATs, went through a relay while another program met directly over IPv6 (a user's report). `any` (tests):
/// a private (fc00::/7) one too. (iOS: below, from the networks the app names.)
#[cfg(not(any(windows, target_os = "linux", target_os = "android", target_os = "ios")))]
pub fn ipv6_uplinks(any: bool) -> Vec<Ipv6Addr> {
    system_ipv6_source()
        .filter(|ip| public_ipv6(*ip) || (any && private_ipv6(*ip)))
        .into_iter()
        .collect()
}

/// The source address the system picks for IPv6 to the internet, None without an IPv6 route. A UDP socket's connect
/// sends nothing: it only looks up the route and the address it would leave from. Any global destination does
/// (2000::/3 goes by the default route); this one is the start of the global unicast block, nobody's server.
#[cfg_attr(
    any(windows, target_os = "linux", target_os = "android"),
    allow(dead_code)
)]
fn system_ipv6_source() -> Option<Ipv6Addr> {
    let socket = std::net::UdpSocket::bind((Ipv6Addr::UNSPECIFIED, 0)).ok()?;
    socket
        .connect((Ipv6Addr::new(0x2000, 0, 0, 0, 0, 0, 0, 1), 9))
        .ok()?;
    match socket.local_addr().ok()? {
        SocketAddr::V6(address) if !address.ip().is_unspecified() => Some(*address.ip()),
        _ => None,
    }
}

/// Whether `address` (the server connection's) is a tunnel: not one of this PC's `uplinks` (a VPN, Tailscale or a
/// proxy's TUN adapter such as Clash's Mihomo has no gateway of its own), while there are uplinks (`others` of them
/// besides it) for the session to go on instead.
pub fn is_tunnel(address: Ipv4Addr, uplinks: &[Ipv4Addr], others: usize) -> bool {
    // The loopback is no tunnel: a server on this PC (M4 took its sessions through Wi-Fi to itself, 2026-11-23).
    others > 0 && !address.is_unspecified() && !address.is_loopback() && !uplinks.contains(&address)
}

/// The uplinks a session offers besides the server connection's `address`: all of them for the account's own devices
/// (`all`); for someone of another account none, so that they do not learn this PC's other networks, unless
/// `address` is a tunnel: then the uplink this PC itself would use (the first: `uplinks` are in route order), with
/// the tunnel after it. Through the tunnel alone a help session went where the proxy sends it: Clash Verge carried
/// the test laptop's UDP to the PC in 318 ms, Wi-Fi in 3-4 ms (2026-11-23). The other account sees what it would see
/// without the tunnel.
pub fn offered(address: Ipv4Addr, uplinks: &[Ipv4Addr], all: bool) -> Vec<Ipv4Addr> {
    let others: Vec<Ipv4Addr> = uplinks
        .iter()
        .copied()
        .filter(|ip| *ip != address)
        .collect();
    if all {
        return others;
    }
    if is_tunnel(address, uplinks, others.len()) {
        others.into_iter().take(1).collect()
    } else {
        Vec::new()
    }
}

/// A global unicast IPv6 address another network can reach: 2000::/3, not Teredo (2001::/32) or 6to4 (2002::/16).
fn public_ipv6(ip: Ipv6Addr) -> bool {
    let s = ip.segments();
    (s[0] & 0xe000) == 0x2000 && !(s[0] == 0x2001 && s[1] == 0) && s[0] != 0x2002
}

/// A unique local address (fc00::/7): reachable within one site or VPN only, taken by the uplink lists for tests.
fn private_ipv6(ip: Ipv6Addr) -> bool {
    (ip.segments()[0] & 0xfe00) == 0xfc00
}

/// An address on the internet: not private, loopback, link-local, shared (100.64/10: carrier NAT and Tailscale),
/// benchmarking (198.18/15: the fake addresses of Clash/Mihomo's DNS) or otherwise reserved.
pub fn public_address(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            let [a, b, ..] = ip.octets();
            usable(ip)
                && !ip.is_private()
                && !ip.is_broadcast()
                && !ip.is_documentation()
                && a != 0
                && a < 224
                && !(a == 100 && (64..128).contains(&b))
                && !(a == 198 && (18..20).contains(&b))
        }
        IpAddr::V6(ip) => public_ipv6(ip),
    }
}

/// A TCP connection to the account server at `address` that goes straight out of a network card of this PC, past
/// a VPN or a proxy's TUN adapter holding the default route (the user, 2026-11-25: "each computer connects to the
/// server directly, not via a proxy"). For a public address each uplink is tried in route order (a socket bound to
/// its address leaves through that card, see the top of this file), `timeout` each; for any other address (a LAN,
/// Tailscale, this PC), and when no uplink connects, the connection goes as the routing table says.
pub fn connect_direct(address: SocketAddr, timeout: Duration) -> std::io::Result<TcpStream> {
    connect_direct_noted(address, timeout).0
}

/// As [`connect_direct`], with what was tried, for the programs' reports ("from 183.172.248.204: connected").
pub fn connect_direct_noted(
    address: SocketAddr,
    timeout: Duration,
) -> (std::io::Result<TcpStream>, Vec<String>) {
    let mut notes = Vec::new();
    if public_address(address.ip()) {
        let sources: Vec<IpAddr> = match address {
            SocketAddr::V4(_) => uplinks().into_iter().map(IpAddr::V4).collect(),
            SocketAddr::V6(_) => ipv6_uplinks(false).into_iter().map(IpAddr::V6).collect(),
        };
        if sources.is_empty() {
            notes.push("no network card with a gateway".to_string());
        }
        for source in sources {
            match connect_from(source, address, timeout) {
                Ok(stream) => {
                    notes.push(format!("from {source}: connected"));
                    return (Ok(stream), notes);
                }
                Err(error) => notes.push(format!("from {source}: {error}")),
            }
        }
    } else {
        notes.push("not a public address: as the routes say".to_string());
    }
    let stream = TcpStream::connect_timeout(&address, timeout);
    match &stream {
        Ok(stream) => notes.push(format!(
            "as the routes say: from {}",
            stream
                .local_addr()
                .map_or_else(|_| "?".to_string(), |a| a.ip().to_string())
        )),
        Err(error) => notes.push(format!("as the routes say: {error}")),
    }
    (stream, notes)
}

pub(crate) fn connect_from(
    source: IpAddr,
    address: SocketAddr,
    timeout: Duration,
) -> std::io::Result<TcpStream> {
    connect_stream(source, address, timeout, false)
}

pub(crate) fn connect_stream(
    source: IpAddr,
    address: SocketAddr,
    timeout: Duration,
    tune: bool,
) -> std::io::Result<TcpStream> {
    let socket = socket2::Socket::new(
        socket2::Domain::for_address(address),
        socket2::Type::STREAM,
        Some(socket2::Protocol::TCP),
    )?;
    if tune {
        #[cfg(windows)]
        {
            use std::os::windows::io::AsRawSocket;
            use windows::Win32::Networking::WinSock::{IPPROTO_TCP, SOCKET, setsockopt};
            // Windows selects BBR2 before connect; an unsupported option leaves the default.
            unsafe {
                let _ = setsockopt(
                    SOCKET(socket.as_raw_socket() as usize),
                    IPPROTO_TCP.0,
                    12,
                    Some(&6u32.to_ne_bytes()),
                );
            }
        }
        #[cfg(any(target_os = "linux", target_os = "android"))]
        queqiao_core::relay_path::try_bbr(&socket);
    }
    keep_on_network(&socket, source)?;
    socket.bind(&SocketAddr::new(source, 0).into())?;
    socket.connect_timeout(&address.into(), timeout)?;
    Ok(socket.into())
}

fn usable(ip: Ipv4Addr) -> bool {
    !ip.is_loopback() && !ip.is_link_local() && !ip.is_unspecified() && !ip.is_multicast()
}

#[cfg(test)]
mod tests {
    #[test]
    fn uplinks_are_real_addresses() {
        // Whatever this PC has: no loopback, link-local or repeated address.
        let found = super::uplinks();
        for (index, ip) in found.iter().enumerate() {
            assert!(super::usable(*ip), "{ip}");
            assert!(!found[..index].contains(ip), "{ip} twice");
        }
    }

    #[test]
    fn ipv6_uplinks_are_public_or_asked_for() {
        use std::net::Ipv6Addr;
        let public = |text: &str| super::public_ipv6(text.parse::<Ipv6Addr>().unwrap());
        // The PC's campus address, a mobile network's, a home broadband's.
        assert!(public("2402:f000:4:1008:809:fffc:8a2f:5778"));
        assert!(public("2409:8a00::1"));
        assert!(public("240e:3b0::1"));
        // Link-local, unique local (Tailscale's), loopback, Teredo and 6to4 (tunnels), multicast.
        for text in [
            "fe80::1",
            "fd7a:115c:a1e0::1",
            "::1",
            "2001:0:4136::1",
            "2002:c000:204::1",
            "ff02::1",
        ] {
            assert!(!public(text), "{text}");
        }
        assert!(super::private_ipv6("fd7a:115c:a1e0::1".parse().unwrap()));
        // Whatever this PC has: public ones only, each once.
        let found = super::ipv6_uplinks(false);
        for (index, ip) in found.iter().enumerate() {
            assert!(super::public_ipv6(*ip), "{ip}");
            assert!(!found[..index].contains(ip), "{ip} twice");
        }
    }

    /// The address the system sends IPv6 from (what iOS and macOS offer) is one of this machine's own: a socket binds
    /// to it. None where there is no IPv6 route.
    #[test]
    fn the_system_ipv6_source_is_an_address_of_this_machine() {
        if let Some(ip) = super::system_ipv6_source() {
            assert!(!ip.is_loopback() && !ip.is_unspecified(), "{ip}");
            std::net::UdpSocket::bind((ip, 0)).unwrap_or_else(|error| panic!("{ip}: {error}"));
            println!("the system sends IPv6 from {ip}");
        }
    }

    #[test]
    fn the_server_goes_direct_only_at_a_public_address() {
        let public = |text: &str| super::public_address(text.parse().unwrap());
        // The Aliyun server, a public address, a public IPv6 address.
        assert!(public("101.201.221.56"));
        assert!(public("1.2.3.4"));
        assert!(public("2402:f000:4:1008:809:fffc:8a2f:5778"));
        // A LAN, Tailscale, Mihomo's tunnel and fake DNS addresses, this PC, nothing, multicast, IPv6 ULA.
        for text in [
            "192.168.1.10",
            "10.0.2.2",
            "172.24.43.86",
            "100.64.0.13",
            "198.19.0.1",
            "198.18.0.5",
            "127.0.0.1",
            "0.0.0.0",
            "224.0.0.1",
            "255.255.255.255",
            "fd7a:115c:a1e0::1",
            "::1",
        ] {
            assert!(!public(text), "{text}");
        }
    }

    #[test]
    fn a_direct_connection_to_this_pc_still_connects() {
        // Not public: as the routing table says (a listener on the loopback answers).
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let stream = super::connect_direct(address, std::time::Duration::from_secs(2)).unwrap();
        assert_eq!(stream.peer_addr().unwrap(), address);
    }

    #[test]
    fn named_networks_give_the_uplinks() {
        use super::GivenNetwork;
        use std::net::Ipv4Addr;
        let ip = |text: &str| text.parse::<std::net::IpAddr>().unwrap();
        // A tablet's Wi-Fi (two IPv6 addresses: the temporary one listed first) and mobile data, as the app names them.
        let wifi = GivenNetwork {
            handle: 432_902_426_637,
            addresses: vec![
                ip("fe80::a8bb:ccff:fedd:eeff"),
                ip("2408:8207:2430:1a20:91d4:2c1e:6f0a:3b11"),
                ip("2408:8207:2430:1a20:a8bb:ccff:fedd:eeff"),
                ip("192.168.1.7"),
            ],
            kind: "wifi".into(),
            metered: false,
        };
        let mobile = GivenNetwork {
            handle: 437_197_393_933,
            addresses: vec![ip("10.141.20.9"), ip("2409:8900::17"), ip("192.168.1.7")],
            kind: "mobile".into(),
            metered: true,
        };
        let networks = [wifi, mobile];
        assert_eq!(
            super::given_v4(&networks),
            [
                "192.168.1.7".parse::<Ipv4Addr>().unwrap(),
                "10.141.20.9".parse().unwrap()
            ]
        );
        let v6 = super::given_v6(&networks, false);
        assert_eq!(
            v6,
            [
                "2408:8207:2430:1a20:91d4:2c1e:6f0a:3b11"
                    .parse::<std::net::Ipv6Addr>()
                    .unwrap(),
                "2409:8900::17".parse().unwrap()
            ]
        );
        assert!(super::given_v4(&[]).is_empty() && super::given_v6(&[], true).is_empty());
        // The proxy app's tunnel (Clash Meta for Android's 172.19.0.1) holds the server connection: Wi-Fi comes first.
        let tunnel = Ipv4Addr::new(172, 19, 0, 1);
        let uplinks = super::given_v4(&networks);
        assert!(super::is_tunnel(tunnel, &uplinks, uplinks.len()));
        assert_eq!(
            super::offered(tunnel, &uplinks, false),
            [Ipv4Addr::new(192, 168, 1, 7)]
        );
    }

    #[test]
    fn an_iphone_s_networks_give_their_interfaces_and_sending_addresses() {
        use super::GivenNetwork;
        use std::net::{IpAddr, Ipv6Addr};
        let ip = |text: &str| text.parse::<IpAddr>().unwrap();
        let v6 = |text: &str| text.parse::<Ipv6Addr>().unwrap();
        // As the iPhone app names them (PhoneNetworks.swift): the handle is the interface's index (en0 Wi-Fi 14,
        // pdp_ip0 mobile data 2); getifaddrs lists the stable IPv6 address before the temporary one.
        let wifi = GivenNetwork {
            handle: 14,
            addresses: vec![
                ip("192.168.1.7"),
                ip("2408:8207:2430:1a20:a8bb:ccff:fedd:eeff"),
                ip("2408:8207:2430:1a20:91d4:2c1e:6f0a:3b11"),
            ],
            kind: "wifi".into(),
            metered: false,
        };
        let mobile = GivenNetwork {
            handle: 2,
            addresses: vec![ip("10.141.20.9"), ip("2409:8900::17")],
            kind: "mobile".into(),
            metered: true,
        };
        let networks = [wifi, mobile];
        assert_eq!(
            super::interface_of(&networks, ip("10.141.20.9")).map(|index| index.get()),
            Some(2)
        );
        assert_eq!(
            super::interface_of(&networks, ip("2408:8207:2430:1a20:91d4:2c1e:6f0a:3b11"))
                .map(|index| index.get()),
            Some(14)
        );
        // Not one of theirs (a VPN's), or a handle that is no index: not bound.
        assert_eq!(super::interface_of(&networks, ip("172.19.0.1")), None);
        let odd = GivenNetwork {
            handle: 0,
            addresses: vec![ip("192.168.9.9")],
            ..Default::default()
        };
        assert_eq!(super::interface_of(&[odd], ip("192.168.9.9")), None);
        // The address the system sends from on each one (the temporary one on Wi-Fi), when it is one of its own.
        let sends_from = |handle: u64| match handle {
            14 => Some(v6("2408:8207:2430:1a20:91d4:2c1e:6f0a:3b11")),
            2 => Some(v6("2001:db8::1")),
            _ => None,
        };
        assert_eq!(
            super::choose_v6(&networks, false, sends_from),
            [
                v6("2408:8207:2430:1a20:91d4:2c1e:6f0a:3b11"),
                v6("2409:8900::17")
            ]
        );
        // Without it: each one's first public address.
        assert_eq!(
            super::choose_v6(&networks, false, |_| None),
            [
                v6("2408:8207:2430:1a20:a8bb:ccff:fedd:eeff"),
                v6("2409:8900::17")
            ]
        );
    }

    /// Apple: a socket bound to an interface (IP_BOUND_IF, the iPhone's mobile data standby) sends there: on the
    /// loopback, to a loopback address. The system's IPv6 source on each interface is an address of this machine, and
    /// the one it sends from on its default route is among them.
    #[cfg(any(target_os = "ios", target_os = "macos"))]
    #[test]
    fn a_socket_bound_to_an_interface_sends_there() {
        use std::num::NonZeroU32;
        use std::time::Duration;
        // SAFETY: a NUL-terminated name.
        let lo0 = NonZeroU32::new(unsafe { libc::if_nametoindex(c"lo0".as_ptr()) }).unwrap();
        let receiver = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        receiver
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let sender = std::net::UdpSocket::bind("0.0.0.0:0").unwrap();
        super::bind_to_interface(&sender, lo0, false).unwrap();
        sender
            .send_to(b"q", receiver.local_addr().unwrap())
            .unwrap();
        let mut buffer = [0; 4];
        assert_eq!(receiver.recv(&mut buffer).unwrap(), 1);
        let ipv6 = std::net::UdpSocket::bind("[::]:0").unwrap();
        super::bind_to_interface(&ipv6, lo0, true).unwrap();
        let mut sources = Vec::new();
        for index in (1..64).filter_map(NonZeroU32::new) {
            if let Some(ip) = super::ipv6_source_on(index) {
                std::net::UdpSocket::bind((ip, 0)).unwrap_or_else(|error| panic!("{ip}: {error}"));
                println!("interface {index} sends IPv6 from {ip}");
                sources.push(ip);
            }
        }
        if let Some(ip) = super::system_ipv6_source() {
            assert!(sources.contains(&ip), "{ip} not in {sources:?}");
        }
    }

    #[test]
    fn a_tunnel_is_an_address_that_is_no_uplink() {
        use std::net::Ipv4Addr;
        let wifi = Ipv4Addr::new(183, 172, 254, 58);
        let mihomo = Ipv4Addr::new(198, 19, 0, 1);
        // The proxy's tunnel holds the route to the server and Wi-Fi is there: the tunnel goes last.
        assert!(super::is_tunnel(mihomo, &[wifi], 1));
        // The server connection leaves through Wi-Fi itself: as before.
        assert!(!super::is_tunnel(wifi, &[wifi], 0));
        // Only the tunnel: it stays first (nothing else to go by).
        assert!(!super::is_tunnel(mihomo, &[], 0));
        assert!(!super::is_tunnel(Ipv4Addr::UNSPECIFIED, &[wifi], 1));
        // A server on this PC: the loopback is no tunnel.
        assert!(!super::is_tunnel(Ipv4Addr::LOCALHOST, &[wifi], 1));
    }

    #[test]
    fn someone_of_another_account_is_offered_one_uplink_only_past_a_tunnel() {
        use std::net::Ipv4Addr;
        let wifi = Ipv4Addr::new(183, 172, 254, 58);
        let mobile = Ipv4Addr::new(10, 64, 1, 2);
        let mihomo = Ipv4Addr::new(198, 19, 0, 1);
        // The account's own devices: every other uplink.
        assert_eq!(super::offered(wifi, &[wifi, mobile], true), vec![mobile]);
        assert_eq!(
            super::offered(mihomo, &[wifi, mobile], true),
            vec![wifi, mobile]
        );
        // Another account: nothing besides the route's address when that is an uplink...
        assert!(super::offered(wifi, &[wifi, mobile], false).is_empty());
        // ...and the first uplink (route order) when the route goes through a tunnel.
        assert_eq!(super::offered(mihomo, &[wifi, mobile], false), vec![wifi]);
        assert!(super::offered(mihomo, &[], false).is_empty());
        assert!(super::offered(Ipv4Addr::LOCALHOST, &[wifi], false).is_empty());
    }
}
