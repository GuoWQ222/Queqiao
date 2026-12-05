//! Port mappings on this network's router (the user asked for them, 2026-12-04). A home router lets in only what answers
//! its own sends, so a direct path needs both sides' punching to meet; a router that opens a port when asked lets the
//! other side's packets in from wherever they come. The session's main socket is then offered at the router's outside
//! address too (a server-reflexive candidate), and an ICE check that arrives there from an address no server saw is
//! answered (a peer-reflexive pair; Windows' firewall lets it in once the person allowed the program, see `firewall`).
//!
//! Asked, for the main IPv4 socket on a private address, in this order: PCP (RFC 6887) and NAT-PMP (RFC 6886), both at
//! the router's address on port 5351 where the route table names the router (Windows, Linux, Android), then UPnP IGD (a
//! search on the network: most home routers). How a network's router answered is kept for the program's life (that none
//! could, for `NONE_FOR`: then found again in the background), found ahead at login (`prepare`), so a session waits only
//! for the mapping itself. Gathering waits for it a moment (`Asking::take`); what came by then is offered.
//!
//! A mapping lasts the socket's life: renewed at half its lease, removed when the session ends or gathers anew (a
//! program that dies leaves it to its lease, an hour; a router that allows only permanent ones keeps it until it
//! restarts: a port that leads nowhere). An outside address that is not public (the router itself behind the carrier's
//! NAT or a second router) is not offered, and the mapping is removed at once.
//!
//! Only replies from the router's own address are read, a device description only from the device that answered the
//! search (a private address, plain HTTP), at most 64 KB, and the mapping names this socket's own port alone.
//!
//! `QUEQIAO_FORCE=portmap:off` asks nothing. iOS asks nothing (an app needs Apple's multicast entitlement to search).

use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket};
use std::sync::Mutex;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

/// The lease asked for, in seconds; renewed at half of what the router grants.
const LEASE: u32 = 3600;
/// PCP's and NAT-PMP's port on the router.
const PCP_PORT: u16 = 5351;
/// How long each try waits for the router's answer (a router answers within a few milliseconds).
const PCP_WAITS: [Duration; 2] = [Duration::from_millis(150), Duration::from_millis(300)];
/// How long a UPnP search waits for answers (devices answer within MX = 1 s, routers at once), and an HTTP exchange.
const SEARCH: Duration = Duration::from_millis(900);
const HTTP_WAIT: Duration = Duration::from_millis(1500);
/// A network where no router answered is asked again after this long.
const NONE_FOR: Duration = Duration::from_secs(300);
/// The most read from a router over HTTP.
const MAX_HTTP: usize = 64 * 1024;
/// Devices that answered a search whose description is read, at most.
const MAX_DEVICES: usize = 3;
/// What a session's gathering waits for at most once it is done otherwise: for a mapping on a router known to answer,
/// and from its start while the router is still being found.
pub(crate) const KNOWN_WAIT: Duration = Duration::from_millis(300);
pub(crate) const FIND_WAIT: Duration = Duration::from_millis(1200);

/// How this network's router takes requests.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Router {
    Pcp(SocketAddrV4),
    NatPmp(SocketAddrV4),
    Upnp(Control),
}

/// A UPnP router's WAN connection service: where its control URL is, and the service's type.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Control {
    address: SocketAddrV4,
    path: String,
    service: String,
}

impl Router {
    fn name(&self) -> String {
        match self {
            Router::Pcp(at) => format!("PCP at {}", at.ip()),
            Router::NatPmp(at) => format!("NAT-PMP at {}", at.ip()),
            Router::Upnp(control) => format!("UPnP at {}", control.address.ip()),
        }
    }
}

/// How a network's router answered (by this PC's address on it), and when; an error: none could map a port, why.
type Known = (Ipv4Addr, Result<Router, String>, Instant);
static KNOWN: Mutex<Vec<Known>> = Mutex::new(Vec::new());
/// The networks whose router is being found now (`prepare`, `refresh`).
static FINDING: Mutex<Vec<Ipv4Addr>> = Mutex::new(Vec::new());

/// What is known of `local`'s network, and whether it is still fresh (a router that answered stays so; none for
/// `NONE_FOR`).
fn known(local: Ipv4Addr) -> Option<(Result<Router, String>, bool)> {
    let known = KNOWN.lock().ok()?;
    known
        .iter()
        .find(|(ip, _, _)| *ip == local)
        .map(|(_, router, at)| (router.clone(), router.is_ok() || at.elapsed() < NONE_FOR))
}

fn remember(local: Ipv4Addr, router: Result<Router, String>) {
    if let Ok(mut known) = KNOWN.lock() {
        known.retain(|(ip, _, _)| *ip != local);
        known.push((local, router, Instant::now()));
    }
}

fn off() -> bool {
    cfg!(target_os = "ios") || queqiao_core::forced("portmap").as_deref() == Some("off")
}

/// An address a home or office router hands out (10/8, 172.16/12, 192.168/16); not the carrier's shared space, a VPN's
/// or a proxy's tunnel (100.64/10, 198.18/15), which have no router of their own to ask.
fn behind_router(ip: Ipv4Addr) -> bool {
    ip.is_private()
}

/// Finds ahead, in the background, how the router of the network `local_ip` is on takes requests, so that a session
/// started later waits only for its mapping (the account connection calls it after each login).
pub fn prepare(local_ip: IpAddr) {
    let IpAddr::V4(local) = local_ip else { return };
    if off() || !behind_router(local) || known(local).is_some_and(|(_, fresh)| fresh) {
        return;
    }
    refresh(local);
}

/// Finds `local`'s router again in the background (once at a time per network).
fn refresh(local: Ipv4Addr) {
    {
        let Ok(mut finding) = FINDING.lock() else {
            return;
        };
        if finding.contains(&local) {
            return;
        }
        finding.push(local);
    }
    let started = std::thread::Builder::new()
        .name("queqiao-portmap".into())
        .spawn(move || {
            let found = find(local, |_| Ok(())).map(|(router, ())| router);
            remember(local, found);
            if let Ok(mut finding) = FINDING.lock() {
                finding.retain(|ip| *ip != local);
            }
        });
    if started.is_err()
        && let Ok(mut finding) = FINDING.lock()
    {
        finding.retain(|ip| *ip != local);
    }
}

/// A port on the router that leads to one of this PC's sockets, kept while this lives.
pub(crate) struct Mapping {
    pub external: SocketAddrV4,
    /// How it was made, for the reports ("UPnP at 192.168.1.1, for 60 min, renewed").
    pub how: String,
    /// Dropped with the mapping: its thread then removes it on the router.
    _keep: Sender<()>,
}

/// A mapping being asked for (`ask`).
pub(crate) struct Asking {
    answer: Receiver<Result<Mapping, String>>,
    /// The router of this network was found before: the mapping takes one exchange with it.
    pub known: bool,
}

impl Asking {
    /// The mapping, or why there is none, if it came by `until`. A mapping that comes later is removed at once.
    pub(crate) fn take(&self, until: Instant) -> Option<Result<Mapping, String>> {
        match self
            .answer
            .recv_timeout(until.saturating_duration_since(Instant::now()))
        {
            Ok(answer) => Some(answer),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => Some(Err("the router was not asked".into())),
        }
    }
}

/// Asks this network's router, in the background, for a port to `local` (the session's socket); none for a socket that
/// is not behind a router, or when port mappings are off. A network where none could lately is not asked (found again
/// in the background once that is `NONE_FOR` old).
pub(crate) fn ask(local: SocketAddrV4) -> Option<Asking> {
    if off() || !behind_router(*local.ip()) {
        return None;
    }
    let (tell, answer) = mpsc::channel();
    let known_router = match known(*local.ip()) {
        Some((Err(why), fresh)) => {
            if !fresh {
                refresh(*local.ip());
            }
            let _ = tell.send(Err(why));
            return Some(Asking {
                answer,
                known: true,
            });
        }
        Some((Ok(router), _)) => Some(router),
        None => None,
    };
    let is_known = known_router.is_some();
    let started = std::thread::Builder::new()
        .name("queqiao-portmap".into())
        .spawn(move || {
            // A mapping that comes too late for the session is dropped here: removed from the router at once.
            let _ = tell.send(map(local, known_router));
        });
    started.ok()?;
    Some(Asking {
        answer,
        known: is_known,
    })
}

/// The mapping for `local`, on the router found before (found anew when that fails: another network with the same
/// address, or the router changed) or found now.
fn map(local: SocketAddrV4, known_router: Option<Router>) -> Result<Mapping, String> {
    let mapped = map_on(local, known_router)?;
    // A router whose outside address is not public (behind the carrier's NAT or another router) opens no way from the
    // internet: its mapping goes back at once (dropped), and the network is not asked again for `NONE_FOR`.
    if !crate::interfaces::public_address((*mapped.external.ip()).into()) {
        let why = format!(
            "the router's outside address {} is not public (behind another NAT)",
            mapped.external.ip()
        );
        remember(*local.ip(), Err(why.clone()));
        return Err(why);
    }
    Ok(mapped)
}

fn map_on(local: SocketAddrV4, known_router: Option<Router>) -> Result<Mapping, String> {
    let mut before = None;
    if let Some(router) = known_router {
        match open(&router, local) {
            Ok(mapping) => return Ok(mapping),
            Err(why) => before = Some(why),
        }
    }
    let found = find(*local.ip(), |router| open(router, local));
    remember(
        *local.ip(),
        found
            .as_ref()
            .map(|(router, _)| router.clone())
            .map_err(Clone::clone),
    );
    found
        .map(|(_, mapping)| mapping)
        .map_err(|why| match before {
            Some(before) => format!("{before}; then {why}"),
            None => why,
        })
}

/// The first way of this network's router that `try_it` succeeds with: PCP, then NAT-PMP (at the router the route
/// table names), then each UPnP gateway that answers the search (running meanwhile); or why none did.
fn find<T>(
    local: Ipv4Addr,
    mut try_it: impl FnMut(&Router) -> Result<T, String>,
) -> Result<(Router, T), String> {
    let (found, devices) = mpsc::channel();
    let _ = std::thread::Builder::new()
        .name("queqiao-portmap-search".into())
        .spawn(move || {
            let _ = found.send(search(local));
        });
    let mut notes = Vec::new();
    let mut attempt = |router: Router, notes: &mut Vec<String>| match try_it(&router) {
        Ok(value) => Some((router, value)),
        Err(why) => {
            notes.push(why);
            None
        }
    };
    let router_address = gateway(local);
    match router_address {
        Some(gateway) => {
            let at = SocketAddrV4::new(gateway, PCP_PORT);
            let mut nat_pmp = true;
            match pcp_announce(local, at) {
                Ok(true) => {
                    if let Some(done) = attempt(Router::Pcp(at), &mut notes) {
                        return Ok(done);
                    }
                }
                Ok(false) => notes.push("PCP: no (NAT-PMP only)".into()),
                Err(why) => {
                    // A router that refused the port (ICMP) speaks neither.
                    nat_pmp = why != REFUSED;
                    notes.push(format!("PCP: {why}"));
                }
            }
            if nat_pmp {
                match nat_pmp_address(local, at) {
                    Ok(_) => {
                        if let Some(done) = attempt(Router::NatPmp(at), &mut notes) {
                            return Ok(done);
                        }
                    }
                    Err(why) => notes.push(format!("NAT-PMP: {why}")),
                }
            }
        }
        None => notes.push("PCP, NAT-PMP: the router's address is not known".into()),
    }
    let mut devices = devices.recv().unwrap_or_default();
    if devices.is_empty() {
        notes.push("UPnP: no gateway answered the search".into());
    }
    // This network's router first, when its address is known; another device that answers is still asked after it
    // (a side router as this PC's gateway, the main router doing the address translation and answering).
    devices.sort_by_key(|(_, from)| router_address != Some(*from));
    for (location, from) in devices.into_iter().take(MAX_DEVICES) {
        match control_of(local, &location, from) {
            Ok(control) => {
                if let Some(done) = attempt(Router::Upnp(control), &mut notes) {
                    return Ok(done);
                }
            }
            Err(why) => notes.push(format!("UPnP gateway at {from}: {why}")),
        }
    }
    Err(format!("none ({})", notes.join("; ")))
}

/// A mapping on `router` for `local`: its own port outside if free, else two others; kept by a thread of its own.
fn open(router: &Router, local: SocketAddrV4) -> Result<Mapping, String> {
    let mut nonce = [0u8; 12];
    let _ = getrandom::fill(&mut nonce);
    let mut tries = vec![local.port()];
    for _ in 0..2 {
        let mut bytes = [0u8; 2];
        let _ = getrandom::fill(&mut bytes);
        tries.push(49152 + u16::from_ne_bytes(bytes) % 16384);
    }
    let mut last = String::new();
    for port in tries {
        match request(router, local, port, LEASE, &nonce) {
            Ok(granted) => {
                let (keep, stop) = mpsc::channel::<()>();
                let how = format!(
                    "{}, {}",
                    router.name(),
                    if granted.lifetime == 0 {
                        "until the session ends".to_string()
                    } else {
                        format!("for {} min, renewed", granted.lifetime / 60)
                    }
                );
                let external = granted.external;
                let kept_router = router.clone();
                let kept = std::thread::Builder::new()
                    .name("queqiao-portmap".into())
                    .spawn(move || hold(kept_router, local, granted, nonce, stop));
                if kept.is_err() {
                    return Err("no thread to keep the mapping".into());
                }
                return Ok(Mapping {
                    external,
                    how,
                    _keep: keep,
                });
            }
            Err(Refusal::Taken(why)) => last = why,
            Err(Refusal::Other(why)) => return Err(format!("{}: {why}", router.name())),
        }
    }
    Err(format!("{}: {last}", router.name()))
}

/// Renews the mapping at half its lease until `stop` ends (its `Mapping` dropped), then removes it.
fn hold(
    router: Router,
    local: SocketAddrV4,
    mut granted: Granted,
    nonce: [u8; 12],
    stop: Receiver<()>,
) {
    loop {
        let ended = if granted.lifetime == 0 {
            let _ = stop.recv();
            true
        } else {
            let half = Duration::from_secs(u64::from(granted.lifetime / 2).max(30));
            !matches!(stop.recv_timeout(half), Err(RecvTimeoutError::Timeout))
        };
        if ended {
            break;
        }
        if let Ok(renewed) = request(&router, local, granted.external.port(), LEASE, &nonce) {
            granted = renewed;
        }
    }
    remove(&router, local, &granted, &nonce);
}

/// What a router granted: the outside address and port, and the lease (0: until removed).
#[derive(Clone, Debug, PartialEq, Eq)]
struct Granted {
    external: SocketAddrV4,
    lifetime: u32,
}

enum Refusal {
    /// The outside port is someone else's: another one may do.
    Taken(String),
    Other(String),
}

fn request(
    router: &Router,
    local: SocketAddrV4,
    port: u16,
    lifetime: u32,
    nonce: &[u8; 12],
) -> Result<Granted, Refusal> {
    match router {
        Router::Pcp(at) => pcp_map(*local.ip(), *at, local.port(), port, lifetime, nonce),
        Router::NatPmp(at) => nat_pmp_map(*local.ip(), *at, local.port(), port, lifetime),
        Router::Upnp(control) => upnp_map(control, local, port, lifetime),
    }
}

fn remove(router: &Router, local: SocketAddrV4, granted: &Granted, nonce: &[u8; 12]) {
    let _ = match router {
        Router::Pcp(at) => pcp_map(*local.ip(), *at, local.port(), granted.external.port(), 0, nonce).map(|_| ()),
        Router::NatPmp(at) => nat_pmp_map(*local.ip(), *at, local.port(), 0, 0).map(|_| ()),
        Router::Upnp(control) => soap(
            control,
            *local.ip(),
            "DeletePortMapping",
            &format!(
                "<NewRemoteHost></NewRemoteHost><NewExternalPort>{}</NewExternalPort><NewProtocol>UDP</NewProtocol>",
                granted.external.port()
            ),
        )
        .map(|_| ())
        .map_err(Refusal::Other),
    };
}

// --- the router's address ---

/// The router `local`'s traffic to the internet goes through (the route table's next hop).
#[cfg(windows)]
fn gateway(local: Ipv4Addr) -> Option<Ipv4Addr> {
    use windows::Win32::NetworkManagement::IpHelper::{GetBestRoute, MIB_IPFORWARDROW};
    let mut row = MIB_IPFORWARDROW::default();
    // In network order as the API takes them: towards a public address, from `local`.
    let destination = u32::from_ne_bytes([223, 5, 5, 5]);
    let source = u32::from_ne_bytes(local.octets());
    if unsafe { GetBestRoute(destination, Some(source), &mut row) } != 0 {
        return None;
    }
    let hop = Ipv4Addr::from(row.dwForwardNextHop.to_ne_bytes());
    (behind_router(hop) && hop != local).then_some(hop)
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn gateway(local: Ipv4Addr) -> Option<Ipv4Addr> {
    gateway_in_table(&std::fs::read_to_string("/proc/net/route").ok()?, local)
}

#[cfg(not(any(windows, target_os = "linux", target_os = "android")))]
fn gateway(_local: Ipv4Addr) -> Option<Ipv4Addr> {
    None
}

/// From `/proc/net/route`: the gateway of a default route, the one in `local`'s /24 if any (the routes do not say which
/// interface has `local`), else the lowest metric's.
#[cfg_attr(
    not(any(target_os = "linux", target_os = "android", test)),
    allow(dead_code)
)]
fn gateway_in_table(table: &str, local: Ipv4Addr) -> Option<Ipv4Addr> {
    // Iface Destination Gateway Flags RefCnt Use Metric Mask ... (addresses in hex, in the host's byte order).
    let mut routes: Vec<(Ipv4Addr, u32)> = table
        .lines()
        .skip(1)
        .filter_map(|line| {
            let fields: Vec<&str> = line.split_whitespace().collect();
            let destination = u32::from_str_radix(fields.get(1)?, 16).ok()?;
            let gateway = u32::from_str_radix(fields.get(2)?, 16).ok()?;
            let flags = u32::from_str_radix(fields.get(3)?, 16).ok()?;
            let metric: u32 = fields.get(6)?.parse().ok()?;
            // RTF_UP | RTF_GATEWAY
            (destination == 0 && flags & 0x3 == 0x3 && gateway != 0)
                .then(|| (Ipv4Addr::from(gateway.to_le_bytes()), metric))
        })
        .collect();
    routes.sort_by_key(|(_, metric)| *metric);
    let same_net = |hop: &Ipv4Addr| hop.octets()[..3] == local.octets()[..3];
    routes
        .iter()
        .find(|(hop, _)| same_net(hop))
        .or_else(|| routes.first())
        .map(|(hop, _)| *hop)
        .filter(|hop| behind_router(*hop))
}

// --- PCP (RFC 6887) and NAT-PMP (RFC 6886) ---

/// Why an exchange failed when the router refused the port (ICMP "port unreachable"): it speaks neither PCP nor
/// NAT-PMP.
const REFUSED: &str = "the router refused (port 5351 closed)";

/// Sends `request` to `router` and returns its first answer, waiting `PCP_WAITS` (each try sent again). The socket is
/// connected to the router: only its answers are read, and a refusal is seen at once.
fn exchange(local: Ipv4Addr, router: SocketAddrV4, request: &[u8]) -> Result<Vec<u8>, String> {
    let socket = UdpSocket::bind((local, 0)).map_err(|error| error.to_string())?;
    socket.connect(router).map_err(|error| error.to_string())?;
    let mut buffer = [0u8; 1100];
    for wait in PCP_WAITS {
        match socket.send(request) {
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::ConnectionRefused => {
                return Err(REFUSED.into());
            }
            Err(error) => return Err(error.to_string()),
        }
        let _ = socket.set_read_timeout(Some(wait));
        match socket.recv(&mut buffer) {
            Ok(length) => return Ok(buffer[..length].to_vec()),
            // Linux says ConnectionRefused, Windows ConnectionReset.
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::ConnectionRefused | std::io::ErrorKind::ConnectionReset
                ) =>
            {
                return Err(REFUSED.into());
            }
            // Timed out: sent again.
            Err(_) => {}
        }
    }
    Err("no answer".into())
}

/// A PCP request's common header (version 2, `opcode`, the lifetime, this PC's address as ::ffff:a.b.c.d).
fn pcp_header(opcode: u8, lifetime: u32, local: Ipv4Addr) -> Vec<u8> {
    let mut header = vec![2, opcode, 0, 0];
    header.extend_from_slice(&lifetime.to_be_bytes());
    header.extend_from_slice(&[0; 10]);
    header.extend_from_slice(&[0xFF, 0xFF]);
    header.extend_from_slice(&local.octets());
    header
}

/// Whether the router speaks PCP: true when it answers an ANNOUNCE as PCP, false when it answers as NAT-PMP only.
fn pcp_announce(local: Ipv4Addr, router: SocketAddrV4) -> Result<bool, String> {
    let answer = exchange(local, router, &pcp_header(0, 0, local))?;
    match answer.as_slice() {
        [2, opcode, ..] if opcode & 0x80 != 0 => Ok(true),
        [0, ..] => Ok(false),
        _ => Err("not a PCP answer".into()),
    }
}

/// A PCP MAP request for UDP: `internal` port of `local`, `external` port asked for, `lifetime` (0 removes it).
fn pcp_map_request(
    local: Ipv4Addr,
    internal: u16,
    external: u16,
    lifetime: u32,
    nonce: &[u8; 12],
) -> Vec<u8> {
    let mut request = pcp_header(1, lifetime, local);
    request.extend_from_slice(nonce);
    request.extend_from_slice(&[17, 0, 0, 0]);
    request.extend_from_slice(&internal.to_be_bytes());
    request.extend_from_slice(&external.to_be_bytes());
    // The outside address asked for: any IPv4 one (::ffff:0.0.0.0).
    request.extend_from_slice(&[0; 10]);
    request.extend_from_slice(&[0xFF, 0xFF, 0, 0, 0, 0]);
    request
}

/// The router's answer to a MAP request with `nonce`: what it granted, or why not.
fn pcp_map_answer(answer: &[u8], nonce: &[u8; 12]) -> Result<Granted, Refusal> {
    if answer.len() < 60 || answer[0] != 2 || answer[1] != 0x81 || answer[24..36] != nonce[..] {
        return Err(Refusal::Other("not an answer to this request".into()));
    }
    match answer[3] {
        0 => {}
        // CANNOT_PROVIDE_EXTERNAL (with a port asked for): another port may do.
        11 => return Err(Refusal::Taken("PCP: that port is taken".into())),
        code => return Err(Refusal::Other(format!("PCP result code {code}"))),
    }
    let lifetime = u32::from_be_bytes([answer[4], answer[5], answer[6], answer[7]]);
    let port = u16::from_be_bytes([answer[42], answer[43]]);
    let ip = Ipv4Addr::new(answer[56], answer[57], answer[58], answer[59]);
    Ok(Granted {
        external: SocketAddrV4::new(ip, port),
        lifetime,
    })
}

fn pcp_map(
    local: Ipv4Addr,
    router: SocketAddrV4,
    internal: u16,
    external: u16,
    lifetime: u32,
    nonce: &[u8; 12],
) -> Result<Granted, Refusal> {
    let answer = exchange(
        local,
        router,
        &pcp_map_request(local, internal, external, lifetime, nonce),
    )
    .map_err(Refusal::Other)?;
    pcp_map_answer(&answer, nonce)
}

/// The router's outside address by NAT-PMP.
fn nat_pmp_address(local: Ipv4Addr, router: SocketAddrV4) -> Result<Ipv4Addr, String> {
    let answer = exchange(local, router, &[0, 0])?;
    match answer.as_slice() {
        [0, 128, 0, 0, _, _, _, _, a, b, c, d, ..] => Ok(Ipv4Addr::new(*a, *b, *c, *d)),
        [0, 128, high, low, ..] => {
            Err(format!("result code {}", u16::from_be_bytes([*high, *low])))
        }
        _ => Err("not a NAT-PMP answer".into()),
    }
}

/// A NAT-PMP mapping for UDP (lifetime 0 removes it); the outside address asked for separately.
fn nat_pmp_map(
    local: Ipv4Addr,
    router: SocketAddrV4,
    internal: u16,
    external: u16,
    lifetime: u32,
) -> Result<Granted, Refusal> {
    let mut request = vec![0, 1, 0, 0];
    request.extend_from_slice(&internal.to_be_bytes());
    request.extend_from_slice(&external.to_be_bytes());
    request.extend_from_slice(&lifetime.to_be_bytes());
    let answer = exchange(local, router, &request).map_err(Refusal::Other)?;
    let (port, granted) = nat_pmp_map_answer(&answer, internal)?;
    if lifetime == 0 {
        return Ok(Granted {
            external: SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, port),
            lifetime: 0,
        });
    }
    let ip = nat_pmp_address(local, router).map_err(Refusal::Other)?;
    Ok(Granted {
        external: SocketAddrV4::new(ip, port),
        lifetime: granted,
    })
}

/// A NAT-PMP UDP mapping answer for `internal`: the outside port and the lease granted.
fn nat_pmp_map_answer(answer: &[u8], internal: u16) -> Result<(u16, u32), Refusal> {
    if answer.len() < 16 || answer[0] != 0 || answer[1] != 129 {
        return Err(Refusal::Other("not a NAT-PMP answer".into()));
    }
    match u16::from_be_bytes([answer[2], answer[3]]) {
        0 => {}
        // Out of resources (no ports left).
        4 => return Err(Refusal::Taken("NAT-PMP: no port left".into())),
        code => return Err(Refusal::Other(format!("NAT-PMP result code {code}"))),
    }
    if u16::from_be_bytes([answer[8], answer[9]]) != internal {
        return Err(Refusal::Other("an answer for another port".into()));
    }
    Ok((
        u16::from_be_bytes([answer[10], answer[11]]),
        u32::from_be_bytes([answer[12], answer[13], answer[14], answer[15]]),
    ))
}

// --- UPnP IGD ---

/// The UPnP gateways on `local`'s network: each device's description URL and its address (the one it answered from).
fn search(local: Ipv4Addr) -> Vec<(String, Ipv4Addr)> {
    use socket2::{Domain, Protocol, Socket, Type};
    let mut found: Vec<(String, Ipv4Addr)> = Vec::new();
    let Ok(socket) = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP)) else {
        return found;
    };
    let _ = crate::interfaces::keep_on_network(&socket, local.into());
    let _ = socket.set_multicast_if_v4(&local);
    let _ = socket.set_multicast_ttl_v4(2);
    if socket.bind(&SocketAddr::from((local, 0)).into()).is_err() {
        return found;
    }
    let socket: UdpSocket = socket.into();
    let targets = [
        "urn:schemas-upnp-org:device:InternetGatewayDevice:1",
        "urn:schemas-upnp-org:device:InternetGatewayDevice:2",
        "urn:schemas-upnp-org:service:WANIPConnection:1",
        "urn:schemas-upnp-org:service:WANPPPConnection:1",
    ];
    let started = Instant::now();
    let mut sent = 0u32;
    let mut buffer = [0u8; 2048];
    while started.elapsed() < SEARCH {
        // Twice, 300 ms apart: a multicast datagram may be lost on Wi-Fi.
        if sent < 2 && started.elapsed() >= Duration::from_millis(300) * sent {
            for target in targets {
                let message = format!(
                    "M-SEARCH * HTTP/1.1\r\nHOST: 239.255.255.250:1900\r\nMAN: \"ssdp:discover\"\r\nMX: 1\r\nST: {target}\r\n\r\n"
                );
                let _ = socket.send_to(
                    message.as_bytes(),
                    (Ipv4Addr::new(239, 255, 255, 250), 1900),
                );
            }
            sent += 1;
        }
        let _ = socket.set_read_timeout(Some(Duration::from_millis(50)));
        if let Ok((length, SocketAddr::V4(from))) = socket.recv_from(&mut buffer)
            && let Some(location) = header(&String::from_utf8_lossy(&buffer[..length]), "location")
            && !found.iter().any(|(known, _)| *known == location)
        {
            found.push((location, *from.ip()));
        }
    }
    found
}

/// A header's value in an HTTP-like message (the name in any case).
fn header(message: &str, name: &str) -> Option<String> {
    message.lines().skip(1).find_map(|line| {
        let (key, value) = line.split_once(':')?;
        key.trim()
            .eq_ignore_ascii_case(name)
            .then(|| value.trim().to_string())
    })
}

/// The WAN connection service of the device at `location` (which must be on the device that answered, `from`).
fn control_of(local: Ipv4Addr, location: &str, from: Ipv4Addr) -> Result<Control, String> {
    let (address, path) =
        parse_url(location).ok_or("its description is not at a plain http:// address")?;
    if *address.ip() != from {
        return Err("its description is on another address".into());
    }
    // A device on this network (the loopback only for the tests' stand-in routers).
    if !(behind_router(from) || (cfg!(test) && from.is_loopback())) {
        return Err("not a device on this network".into());
    }
    if path.chars().any(char::is_control) {
        return Err("its description URL has control characters".into());
    }
    let (code, body) = http(local, address, "GET", &path, &[], "")?;
    if code != 200 {
        return Err(format!("its description: HTTP {code}"));
    }
    let (service, control) = wan_service(&body).ok_or("no WAN connection service")?;
    let base = tag(&body, "URLBase")
        .filter(|base| !base.is_empty())
        .unwrap_or_else(|| location.to_string());
    let (address, path) =
        parse_url(&join_url(&base, &control)).ok_or("its control URL is not plain http://")?;
    if *address.ip() != from {
        return Err("its control URL is on another address".into());
    }
    // Both go into the request's first line and a header.
    if path.chars().any(char::is_control) || service.chars().any(char::is_control) {
        return Err("its control URL or service type has control characters".into());
    }
    Ok(Control {
        address,
        path,
        service,
    })
}

/// The WAN connection service in a device description: its type and control URL (WANIPConnection before
/// WANPPPConnection: a PPP one is often listed but not connected).
fn wan_service(description: &str) -> Option<(String, String)> {
    let mut best: Option<(String, String)> = None;
    for block in description.split("<service>").skip(1) {
        let block = block.split("</service>").next().unwrap_or_default();
        let (Some(service), Some(control)) = (tag(block, "serviceType"), tag(block, "controlURL"))
        else {
            continue;
        };
        let ip = service.contains(":WANIPConnection:");
        if !(ip || service.contains(":WANPPPConnection:")) {
            continue;
        }
        if best
            .as_ref()
            .is_none_or(|(known, _)| !known.contains(":WANIPConnection:") && ip)
        {
            best = Some((service, control));
        }
    }
    best
}

fn soap(
    control: &Control,
    local: Ipv4Addr,
    action: &str,
    arguments: &str,
) -> Result<String, String> {
    let body = format!(
        "<?xml version=\"1.0\"?>\r\n<s:Envelope xmlns:s=\"http://schemas.xmlsoap.org/soap/envelope/\" s:encodingStyle=\"http://schemas.xmlsoap.org/soap/encoding/\"><s:Body><u:{action} xmlns:u=\"{}\">{arguments}</u:{action}></s:Body></s:Envelope>",
        control.service
    );
    let soap_action = format!("\"{}#{action}\"", control.service);
    let (code, answer) = http(
        local,
        control.address,
        "POST",
        &control.path,
        &[
            ("SOAPAction", &soap_action),
            ("Content-Type", "text/xml; charset=\"utf-8\""),
        ],
        &body,
    )?;
    if code == 200 {
        return Ok(answer);
    }
    match tag(&answer, "errorCode") {
        Some(error) => Err(format!(
            "UPnP error {error} ({})",
            tag(&answer, "errorDescription").unwrap_or_default()
        )),
        None => Err(format!("HTTP {code}")),
    }
}

fn upnp_map(
    control: &Control,
    local: SocketAddrV4,
    port: u16,
    lifetime: u32,
) -> Result<Granted, Refusal> {
    let external = soap(control, *local.ip(), "GetExternalIPAddress", "")
        .ok()
        .and_then(|answer| tag(&answer, "NewExternalIPAddress"))
        .and_then(|ip| ip.parse::<Ipv4Addr>().ok())
        .ok_or_else(|| Refusal::Other("no outside address".into()))?;
    let mut lease = lifetime;
    loop {
        let arguments = format!(
            "<NewRemoteHost></NewRemoteHost><NewExternalPort>{port}</NewExternalPort><NewProtocol>UDP</NewProtocol><NewInternalPort>{}</NewInternalPort><NewInternalClient>{}</NewInternalClient><NewEnabled>1</NewEnabled><NewPortMappingDescription>Queqiao</NewPortMappingDescription><NewLeaseDuration>{lease}</NewLeaseDuration>",
            local.port(),
            local.ip()
        );
        match soap(control, *local.ip(), "AddPortMapping", &arguments) {
            Ok(_) => {
                return Ok(Granted {
                    external: SocketAddrV4::new(external, port),
                    lifetime: lease,
                });
            }
            // 725 OnlyPermanentLeasesSupported: one that lasts until removed.
            Err(why) if why.starts_with("UPnP error 725") && lease != 0 => lease = 0,
            // 718 ConflictInMappingEntry: the port is another's.
            Err(why) if why.starts_with("UPnP error 718") => return Err(Refusal::Taken(why)),
            Err(why) => return Err(Refusal::Other(why)),
        }
    }
}

/// One plain HTTP/1.1 exchange with a device on this network (from `local`, past any proxy), its answer cut at
/// `MAX_HTTP`.
fn http(
    local: Ipv4Addr,
    address: SocketAddrV4,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: &str,
) -> Result<(u16, String), String> {
    let mut stream = crate::interfaces::connect_from(local.into(), address.into(), HTTP_WAIT)
        .map_err(|error| error.to_string())?;
    let _ = stream.set_read_timeout(Some(HTTP_WAIT));
    let _ = stream.set_write_timeout(Some(HTTP_WAIT));
    let mut request = format!(
        "{method} {path} HTTP/1.1\r\nHost: {address}\r\nUser-Agent: Queqiao\r\nConnection: close\r\nContent-Length: {}\r\n",
        body.len()
    );
    for (name, value) in headers {
        request.push_str(&format!("{name}: {value}\r\n"));
    }
    request.push_str("\r\n");
    request.push_str(body);
    stream
        .write_all(request.as_bytes())
        .map_err(|error| error.to_string())?;
    let mut raw = Vec::new();
    let mut chunk = [0u8; 4096];
    let until = Instant::now() + HTTP_WAIT;
    while raw.len() < MAX_HTTP && Instant::now() < until {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(length) => raw.extend_from_slice(&chunk[..length]),
            Err(_) if !raw.is_empty() => break,
            Err(error) => return Err(error.to_string()),
        }
    }
    parse_response(&raw).ok_or_else(|| "no HTTP answer".into())
}

/// An HTTP response's status and body (chunked bodies joined).
fn parse_response(raw: &[u8]) -> Option<(u16, String)> {
    let split = raw.windows(4).position(|window| window == b"\r\n\r\n")?;
    let head = String::from_utf8_lossy(&raw[..split]);
    let code: u16 = head.split_whitespace().nth(1)?.parse().ok()?;
    let mut body = raw[split + 4..].to_vec();
    if header(&head, "transfer-encoding").is_some_and(|value| value.eq_ignore_ascii_case("chunked"))
    {
        body = dechunk(&body);
    }
    Some((code, String::from_utf8_lossy(&body).into_owned()))
}

fn dechunk(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut at = 0;
    while at < data.len() {
        let Some(end) = data[at..].windows(2).position(|window| window == b"\r\n") else {
            break;
        };
        let line = String::from_utf8_lossy(&data[at..at + end]);
        let Ok(size) = usize::from_str_radix(line.split(';').next().unwrap_or("").trim(), 16)
        else {
            break;
        };
        at += end + 2;
        if size == 0 {
            break;
        }
        // A size past the end (or past usize: a device's answer is not trusted) takes what is there.
        let stop = at.saturating_add(size).min(data.len());
        out.extend_from_slice(&data[at..stop]);
        at = stop + 2;
    }
    out
}

/// `http://a.b.c.d[:port]/path` as its address and path (a device on this network is named by its address).
fn parse_url(url: &str) -> Option<(SocketAddrV4, String)> {
    let rest = url.trim();
    let rest = rest
        .get(..7)
        .filter(|scheme| scheme.eq_ignore_ascii_case("http://"))
        .map(|_| &rest[7..])?;
    let (authority, path) = match rest.find('/') {
        Some(at) => (&rest[..at], rest[at..].to_string()),
        None => (rest, "/".to_string()),
    };
    let (host, port) = match authority.rsplit_once(':') {
        Some((host, port)) => (host, port.parse().ok()?),
        None => (authority, 80),
    };
    Some((SocketAddrV4::new(host.parse().ok()?, port), path))
}

/// `relative` against `base` (an absolute http:// URL).
fn join_url(base: &str, relative: &str) -> String {
    let relative = relative.trim();
    if relative
        .get(..7)
        .is_some_and(|scheme| scheme.eq_ignore_ascii_case("http://"))
    {
        return relative.to_string();
    }
    let Some((address, path)) = parse_url(base) else {
        return relative.to_string();
    };
    let path = if relative.starts_with('/') {
        relative.to_string()
    } else {
        let folder = &path[..path.rfind('/').map_or(0, |at| at + 1)];
        format!("{}{relative}", if folder.is_empty() { "/" } else { folder })
    };
    format!("http://{address}{path}")
}

/// The text of the first `<name>` or `<prefix:name>` element.
fn tag(text: &str, name: &str) -> Option<String> {
    let close = format!("{name}>");
    let mut from = 0;
    while let Some(found) = text[from..].find(&close) {
        let at = from + found;
        let open = text[..at].rfind('<')?;
        let between = &text[open + 1..at];
        // `<name>` or `<x:name>`; not a closing tag or another element's text.
        if !between.starts_with('/')
            && (between.is_empty() || (between.ends_with(':') && !between.contains([' ', '>'])))
        {
            let start = at + close.len();
            let end = text[start..]
                .find('<')
                .map_or(text.len(), |end| start + end);
            return Some(text[start..end].trim().to_string());
        }
        from = at + close.len();
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    const DESCRIPTION: &str = r#"<?xml version="1.0"?>
<root xmlns="urn:schemas-upnp-org:device-1-0"><device><deviceType>urn:schemas-upnp-org:device:InternetGatewayDevice:1</deviceType>
<deviceList><device><deviceType>urn:schemas-upnp-org:device:WANDevice:1</deviceType><deviceList><device>
<serviceList>
<service><serviceType>urn:schemas-upnp-org:service:WANPPPConnection:1</serviceType><serviceId>urn:upnp-org:serviceId:WANPPPConn1</serviceId><controlURL>/ppp</controlURL></service>
<service><serviceType>urn:schemas-upnp-org:service:WANIPConnection:1</serviceType><serviceId>urn:upnp-org:serviceId:WANIPConn1</serviceId><controlURL>ctl/IPConn</controlURL></service>
</serviceList></device></deviceList></device></deviceList></device></root>"#;

    #[test]
    fn chunked_answers_are_joined_and_a_huge_chunk_size_takes_what_is_there() {
        assert_eq!(
            dechunk(b"4\r\nWiki\r\n5;x=1\r\npedia\r\n0\r\n\r\n"),
            b"Wikipedia"
        );
        // A device's answer naming more than it sends, up to usize's limit: no overflow, the rest is taken.
        assert_eq!(
            dechunk(format!("{:x}\r\nabc", usize::MAX).as_bytes()),
            b"abc"
        );
        assert_eq!(dechunk(b"10\r\nabc"), b"abc");
        assert!(dechunk(b"zz\r\nabc").is_empty());
    }

    #[test]
    fn urls_and_tags() {
        assert_eq!(
            parse_url("http://192.168.1.1:5000/rootDesc.xml"),
            Some(("192.168.1.1:5000".parse().unwrap(), "/rootDesc.xml".into()))
        );
        assert_eq!(
            parse_url("HTTP://10.0.0.1"),
            Some(("10.0.0.1:80".parse().unwrap(), "/".into()))
        );
        // Devices on this network are named by their address.
        assert_eq!(parse_url("http://router.lan/x"), None);
        assert_eq!(parse_url("https://10.0.0.1/x"), None);
        assert_eq!(
            join_url("http://10.0.0.1:1900/igd/desc.xml", "ctl/ip"),
            "http://10.0.0.1:1900/igd/ctl/ip"
        );
        assert_eq!(
            join_url("http://10.0.0.1:1900/igd/desc.xml", "/ctl"),
            "http://10.0.0.1:1900/ctl"
        );
        assert_eq!(
            join_url("http://10.0.0.1:1900/x", "http://10.0.0.2/y"),
            "http://10.0.0.2/y"
        );
        let soap = "<s:Body><u:R><NewExternalIPAddress>1.2.3.4</NewExternalIPAddress></u:R><x:errorCode> 725 </x:errorCode>";
        assert_eq!(
            tag(soap, "NewExternalIPAddress").as_deref(),
            Some("1.2.3.4")
        );
        assert_eq!(tag(soap, "errorCode").as_deref(), Some("725"));
        assert_eq!(tag(soap, "missing"), None);
        assert_eq!(tag("<a/><b>x</b>", "b").as_deref(), Some("x"));
        // `<xerrorCode>` is another element.
        assert_eq!(tag("<xerrorCode>1</xerrorCode>", "errorCode"), None);
    }

    #[test]
    fn descriptions_and_answers() {
        assert_eq!(
            wan_service(DESCRIPTION),
            Some((
                "urn:schemas-upnp-org:service:WANIPConnection:1".into(),
                "ctl/IPConn".into()
            ))
        );
        assert_eq!(
            wan_service(
                "<service><serviceType>urn:x:service:Layer3Forwarding:1</serviceType></service>"
            ),
            None
        );
        let search = "HTTP/1.1 200 OK\r\nCACHE-CONTROL: max-age=120\r\nLocation: http://192.168.1.1:1900/igd.xml\r\nST: x\r\n\r\n";
        assert_eq!(
            header(search, "location").as_deref(),
            Some("http://192.168.1.1:1900/igd.xml")
        );
        assert_eq!(
            parse_response(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n4\r\nWiki\r\n5;x\r\npedia\r\n0\r\n\r\n"),
            Some((200, "Wikipedia".into()))
        );
        assert_eq!(
            parse_response(b"HTTP/1.1 500 Internal\r\n\r\n<e/>"),
            Some((500, "<e/>".into()))
        );
    }

    #[test]
    fn route_table() {
        let table = "Iface\tDestination\tGateway \tFlags\tRefCnt\tUse\tMetric\tMask\t\tMTU\tWindow\tIRTT\n\
                     eth0\t00000000\t0101A8C0\t0003\t0\t0\t100\t00000000\t0\t0\t0\n\
                     wlan0\t00000000\t01000A0A\t0003\t0\t0\t600\t00000000\t0\t0\t0\n\
                     eth0\t0001A8C0\t00000000\t0001\t0\t0\t100\t00FFFFFF\t0\t0\t0\n";
        assert_eq!(
            gateway_in_table(table, Ipv4Addr::new(10, 10, 0, 7)),
            Some(Ipv4Addr::new(10, 10, 0, 1))
        );
        assert_eq!(
            gateway_in_table(table, Ipv4Addr::new(172, 16, 0, 2)),
            Some(Ipv4Addr::new(192, 168, 1, 1))
        );
    }

    #[test]
    fn pcp_and_nat_pmp_messages() {
        let nonce = [7u8; 12];
        let local = Ipv4Addr::new(192, 168, 1, 20);
        let request = pcp_map_request(local, 50000, 50000, 3600, &nonce);
        assert_eq!(request.len(), 60);
        assert_eq!(&request[..8], &[2, 1, 0, 0, 0, 0, 0x0E, 0x10]);
        assert_eq!(&request[20..24], &local.octets());
        assert_eq!(&request[24..36], &nonce);
        assert_eq!(request[36], 17);
        assert_eq!(&request[40..44], &[0xC3, 0x50, 0xC3, 0x50]);
        // The router's answer: version 2, MAP answered, success, 7200 s, the nonce, port 40000 at 203.0.113.9.
        let mut answer = request.clone();
        answer[1] = 0x81;
        answer[3] = 0;
        answer[4..8].copy_from_slice(&7200u32.to_be_bytes());
        answer[42..44].copy_from_slice(&40000u16.to_be_bytes());
        answer[56..60].copy_from_slice(&[203, 0, 113, 9]);
        let granted = pcp_map_answer(&answer, &nonce).ok().unwrap();
        assert_eq!(granted.external, "203.0.113.9:40000".parse().unwrap());
        assert_eq!(granted.lifetime, 7200);
        assert!(matches!(
            pcp_map_answer(&answer, &[8; 12]),
            Err(Refusal::Other(_))
        ));
        answer[3] = 11;
        assert!(matches!(
            pcp_map_answer(&answer, &nonce),
            Err(Refusal::Taken(_))
        ));
        let nat_pmp = [
            0, 129, 0, 0, 0, 0, 0, 9, 0xC3, 0x50, 0x9C, 0x40, 0, 0, 0x0E, 0x10,
        ];
        assert!(matches!(
            nat_pmp_map_answer(&nat_pmp, 50000),
            Ok((40000, 3600))
        ));
        assert!(matches!(
            nat_pmp_map_answer(&nat_pmp, 50001),
            Err(Refusal::Other(_))
        ));
    }

    /// A stand-in router on 127.0.0.1 for PCP: answers MAP requests, granting the port asked for at 203.0.113.9 (or
    /// refusing `taken`), and tells what it got.
    fn pcp_router(taken: u16) -> (SocketAddrV4, Receiver<Vec<u8>>) {
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        let SocketAddr::V4(at) = socket.local_addr().unwrap() else {
            unreachable!()
        };
        let (tell, got) = mpsc::channel();
        std::thread::spawn(move || {
            let mut buffer = [0u8; 1100];
            while let Ok((length, from)) = socket.recv_from(&mut buffer) {
                let mut answer = buffer[..length].to_vec();
                if tell.send(answer.clone()).is_err() {
                    break;
                }
                answer[1] |= 0x80;
                if answer.len() >= 60 && u16::from_be_bytes([answer[42], answer[43]]) == taken {
                    answer[3] = 11;
                } else if answer.len() >= 60 {
                    answer[56..60].copy_from_slice(&[203, 0, 113, 9]);
                }
                let _ = socket.send_to(&answer, from);
            }
        });
        (at, got)
    }

    #[test]
    fn pcp_mapping_lives_with_its_holder() {
        let local = SocketAddrV4::new(Ipv4Addr::LOCALHOST, 50000);
        let (router, got) = pcp_router(50000);
        assert_eq!(pcp_announce(*local.ip(), router).ok(), Some(true));
        let _ = got.recv_timeout(Duration::from_secs(2));
        let mapping = open(&Router::Pcp(router), local).ok().unwrap();
        // Its own port was taken: another port, at the router's outside address.
        assert_eq!(*mapping.external.ip(), Ipv4Addr::new(203, 0, 113, 9));
        assert_ne!(mapping.external.port(), 50000);
        assert!(mapping.how.starts_with("PCP at 127.0.0.1, for 60 min"));
        let first = got.recv_timeout(Duration::from_secs(2)).unwrap();
        let second = got.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(u16::from_be_bytes([first[42], first[43]]), 50000);
        assert_eq!(&second[42..44], &mapping.external.port().to_be_bytes());
        drop(mapping);
        // Removed: the same request with lifetime 0.
        let removal = got.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(&removal[4..8], &[0, 0, 0, 0]);
        assert_eq!(&removal[24..36], &second[24..36]);
    }

    /// A stand-in UPnP router on 127.0.0.1: its description, and SOAP answers (a lease other than 0 refused with 725,
    /// as some routers do); tells each action it got.
    fn upnp_router() -> (SocketAddrV4, Receiver<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let SocketAddr::V4(at) = listener.local_addr().unwrap() else {
            unreachable!()
        };
        let (tell, got) = mpsc::channel();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { break };
                let mut raw = Vec::new();
                let mut chunk = [0u8; 4096];
                let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                // The whole request: its head, then Content-Length bytes.
                while let Ok(length) = stream.read(&mut chunk) {
                    if length == 0 {
                        break;
                    }
                    raw.extend_from_slice(&chunk[..length]);
                    let text = String::from_utf8_lossy(&raw).to_string();
                    if let Some(split) = text.find("\r\n\r\n") {
                        let length: usize = header(&text[..split], "content-length")
                            .and_then(|value| value.parse().ok())
                            .unwrap_or(0);
                        if raw.len() >= split + 4 + length {
                            break;
                        }
                    }
                }
                let text = String::from_utf8_lossy(&raw).to_string();
                let action = header(&text, "soapaction").unwrap_or_else(|| "GET".into());
                let _ = tell.send(format!(
                    "{action} {}",
                    tag(&text, "NewLeaseDuration").unwrap_or_default()
                ));
                let (status, body) = if action == "GET" {
                    ("200 OK", DESCRIPTION.to_string())
                } else if action.contains("GetExternalIPAddress") {
                    ("200 OK", "<s:Envelope><s:Body><u:R><NewExternalIPAddress>203.0.113.7</NewExternalIPAddress></u:R></s:Body></s:Envelope>".into())
                } else if action.contains("AddPortMapping")
                    && tag(&text, "NewLeaseDuration").as_deref() != Some("0")
                {
                    ("500 Internal Server Error", "<s:Envelope><s:Body><s:Fault><detail><UPnPError><errorCode>725</errorCode><errorDescription>OnlyPermanentLeasesSupported</errorDescription></UPnPError></detail></s:Fault></s:Body></s:Envelope>".into())
                } else {
                    ("200 OK", "<s:Envelope><s:Body/></s:Envelope>".into())
                };
                let _ = write!(
                    stream,
                    "HTTP/1.1 {status}\r\nContent-Type: text/xml\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        (at, got)
    }

    #[test]
    fn upnp_mapping_lives_with_its_holder() {
        let (router, got) = upnp_router();
        let control = control_of(
            Ipv4Addr::LOCALHOST,
            &format!("http://{router}/igd/desc.xml"),
            Ipv4Addr::LOCALHOST,
        )
        .unwrap();
        assert_eq!(control.path, "/igd/ctl/IPConn");
        assert_eq!(
            control.service,
            "urn:schemas-upnp-org:service:WANIPConnection:1"
        );
        // A description that names another device's address is not followed.
        assert!(
            control_of(
                Ipv4Addr::LOCALHOST,
                &format!("http://{router}/igd/desc.xml"),
                Ipv4Addr::new(127, 0, 0, 2)
            )
            .is_err()
        );
        let local = SocketAddrV4::new(Ipv4Addr::LOCALHOST, 50001);
        let mapping = open(&Router::Upnp(control), local).ok().unwrap();
        assert_eq!(mapping.external, "203.0.113.7:50001".parse().unwrap());
        assert!(mapping.how.ends_with("until the session ends"));
        drop(mapping);
        let mut actions = Vec::new();
        while let Ok(action) = got.recv_timeout(Duration::from_secs(2)) {
            let done = action.contains("DeletePortMapping");
            actions.push(action);
            if done {
                break;
            }
        }
        let names: Vec<&str> = actions
            .iter()
            .map(|action| {
                action
                    .split('#')
                    .nth(1)
                    .map_or("GET", |rest| rest.split('"').next().unwrap_or(""))
            })
            .collect();
        assert_eq!(
            names,
            [
                "GET",
                "GetExternalIPAddress",
                "AddPortMapping",
                "AddPortMapping",
                "DeletePortMapping"
            ]
        );
        // The first asked for an hour, the second (after 725) for as long as it lasts.
        assert!(actions[2].ends_with(" 3600") && actions[3].ends_with(" 0"));
    }

    #[test]
    fn a_router_behind_another_nat_is_not_asked_again() {
        // A stand-in PCP router that grants 192.168.0.11 (private) as the outside address.
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        let SocketAddr::V4(at) = socket.local_addr().unwrap() else {
            unreachable!()
        };
        std::thread::spawn(move || {
            let mut buffer = [0u8; 1100];
            while let Ok((length, from)) = socket.recv_from(&mut buffer) {
                let mut answer = buffer[..length].to_vec();
                answer[1] |= 0x80;
                if answer.len() >= 60 {
                    answer[56..60].copy_from_slice(&[192, 168, 0, 11]);
                }
                let _ = socket.send_to(&answer, from);
            }
        });
        // 127.0.0.1: macOS's loopback has no other address (Linux and Windows answer the whole 127/8). No other test
        // leaves anything known of it (`ask` turns a loopback socket away first).
        let local = SocketAddrV4::new(Ipv4Addr::LOCALHOST, 50002);
        let why = map(local, Some(Router::Pcp(at))).err().unwrap();
        assert!(why.contains("not public"), "{why}");
        assert!(matches!(known(*local.ip()), Some((Err(_), true))));
    }

    /// This PC's real router, found (nothing mapped): `cargo test -p queqiao-transport --lib live_router -- --ignored
    /// --nocapture`.
    #[test]
    #[ignore]
    fn live_router() {
        let probe = UdpSocket::bind("0.0.0.0:0").unwrap();
        probe.connect("223.5.5.5:53").unwrap();
        let SocketAddr::V4(local) = probe.local_addr().unwrap() else {
            return;
        };
        println!("gateway: {:?}", gateway(*local.ip()));
        let started = Instant::now();
        let found = find(*local.ip(), |_| Ok(())).map(|(router, ())| router.name());
        println!("found in {} ms: {found:?}", started.elapsed().as_millis());
    }

    #[test]
    fn nothing_for_a_public_or_loopback_socket() {
        assert!(ask("203.0.113.5:4000".parse().unwrap()).is_none());
        assert!(ask("127.0.0.1:4000".parse().unwrap()).is_none());
        assert!(ask("100.64.0.9:4000".parse().unwrap()).is_none());
        assert!(
            behind_router(Ipv4Addr::new(192, 168, 1, 9))
                && behind_router(Ipv4Addr::new(10, 1, 2, 3))
        );
    }
}
