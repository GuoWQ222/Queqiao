//! STUN and TURN (RFC 8489 / 8656), the relay of last resort when two devices cannot reach each other directly: over
//! UDP, and over TCP on the same port (each connection a client of its own, its messages framed as RFC 8656 section
//! 12.5 has it). Relayed addresses are UDP either way.
//!
//! Security rules:
//! - Relaying needs credentials, and only logged-in devices get them (`credentials`, asked for over the
//!   account connection): username "<expiry>:<account>:<device id>:<program>", password HMAC-SHA1 of the
//!   username with a secret made at each start, valid for an hour for new allocations. A logout, a removed
//!   device or a new password revokes the program's credentials (`revoke`): no new allocations with them, and
//!   its allocations end at the next sweep.
//! - Every request after the Allocate must carry MESSAGE-INTEGRITY made with that allocation's key.
//! - Data goes only to peers the client gave permission to, never to loopback, link-local, multicast,
//!   unspecified or reserved addresses (0/8, 192.0.0/24, 198.18/15, 240/4, and the same written as IPv6),
//!   never to this machine's own addresses (on its public address only the relay ports, for relay-to-relay
//!   sessions, each permitted by port: a permission for one relayed address is not one for every allocation),
//!   and to private and shared (100.64/10) addresses only with `--relay-private` (tests and LAN-only servers).
//! - At most 4 allocations per device, a fixed port range, nonces that change every hour.
//! - Over TCP: at most TCP_PER_IP connections from one address and MAX_TCP in all, a connection without an allocation
//!   closes TCP_IDLE after it was made, one whose client does not read within TCP_WRITE_TIMEOUT closes, and a stream
//!   that is not STUN or TURN, or sends a frame over TCP_MAX_FRAME, closes at once. A connection's allocation ends with it. A TCP client and a UDP client never share an
//!   allocation, even from the same address and port number.
//!
//! What one allocation sends to another of this server's relayed addresses goes straight to that allocation's client
//! (`inside`), not out of one relay port and into the other. A relay that prefers TCP (`--prefer-tcp`: its provider
//! sends UDP from it by a slower route, found 2026-12-01) relays only so, between its own allocations: the account
//! server gives both ends of a session that relay, over TCP, so none of its traffic leaves it as UDP.
//!
//! Such a relay gives each TCP client a token (`attr::UP_TOKEN`, 16 random bytes in the Allocate answer, which only
//! that connection sees): a Binding request over UDP carrying it ties the UDP address it came from to the allocation,
//! and ChannelData from that address is then taken as the TCP client's own (one address an allocation, the latest
//! Binding's). Only its provider's UDP from it is slow: UDP to it is as fast as ever, where TCP turns each lost packet
//! into a wait for it (a picture going to Hong Kong: up to 645 ms at 12 Mbit/s, 2026-12-01). What goes to the client,
//! and every request and answer, stays on TCP.
//!
//! STUN Binding requests (what is my public address?) are answered for anyone, as every STUN server does.
//!
//! On a relay server of its own (`queqiao-server relay`) the secret is the key the account server gave that relay, so
//! credentials the account server made for it work there and nowhere else. A server that knows its capacity
//! (`--capacity-mbps`) shares it fairly once nearly all of it is in use: every allocation keeps what it uses up to an
//! equal share, and those that want more share the rest (no limit while there is room; the user, 2026-11-26).

mod directions;
#[cfg(test)]
mod path_tests;

use std::collections::HashMap;
use std::io::ErrorKind;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use queqiao_core::stun::{self, Class, Message, TcpFrames, attr, method};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::sync::mpsc;

use crate::store::hex;

pub const REALM: &str = "queqiao";
/// Relay credentials allow new allocations for this long.
pub const CREDENTIAL_SECONDS: u64 = 3600;
const DEFAULT_LIFETIME: u32 = 600;
const MAX_LIFETIME: u32 = 3600;
const PERMISSION_LIFETIME: Duration = Duration::from_secs(300);
const CHANNEL_LIFETIME: Duration = Duration::from_secs(600);
const PER_DEVICE: usize = 4;
/// Allocations an account may hold at once (its devices together).
const PER_ACCOUNT: usize = 16;
/// Permissions and channels an allocation may hold (a session needs a few).
const MAX_PERMISSIONS: usize = 32;
const MAX_CHANNELS: usize = 32;
/// Bytes an allocation may relay, both ways together: RELAY_RATE a second (100 Mbit/s, well above a session's
/// picture), RELAY_BURST at once; more are dropped.
const RELAY_RATE: f64 = 12.5e6;
const RELAY_BURST: f64 = 4e6;
/// Expired and revoked allocations are removed this often.
const SWEEP: Duration = Duration::from_secs(10);
/// The fair share is worked out this often: above SHARE_FROM of the capacity in use, each allocation's rate is limited
/// to the max-min fair level for SHARE_TO of it; below, the level grows by SHARE_GROW a step until there is no limit.
/// Never below SHARE_FLOOR (1 Mbit/s), so a session always has enough for its control and a small picture.
const SHARE_STEP: Duration = Duration::from_secs(1);
const SHARE_FROM: f64 = 0.92;
const SHARE_TO: f64 = 0.88;
const SHARE_GROW: f64 = 1.05;
const SHARE_FLOOR: f64 = 125e3;
/// TCP connections from one address (a campus or a carrier's NAT puts many people behind one), and in all.
const TCP_PER_IP: usize = 64;
const MAX_TCP: usize = 1024;
/// A TCP connection without an allocation closes this long after it was made (the round-trip checks need seconds),
/// however much it sends.
const TCP_IDLE: Duration = Duration::from_secs(20);
/// The longest frame a client may send over TCP: its datagrams are under 1.6 kB (a picture packet and TURN's header);
/// a longer frame would only make the server hold it.
const TCP_MAX_FRAME: usize = 8192;
/// How often a TCP connection checks that it is still needed (its allocation not swept away).
const TCP_CHECK: Duration = Duration::from_secs(5);
/// A client that has not taken what is sent to it in this long is gone.
const TCP_WRITE_TIMEOUT: Duration = Duration::from_secs(10);
/// Frames waiting for a TCP client; relayed data that does not fit is dropped, as a datagram would be.
const TCP_QUEUE: usize = 256;
/// Relayed data that waited this long for a TCP client is dropped instead of written: a picture that late is of no
/// use, and a queue that only grows keeps every later one late too (a lost datagram is resent or rebuilt).
const TCP_STALE: Duration = Duration::from_millis(250);

pub struct TurnConfig {
    /// UDP address for STUN and TURN (port 3478 by default).
    pub listen: SocketAddr,
    /// The address clients and peers reach this server at; relayed addresses are on it.
    pub public_ip: IpAddr,
    /// Inclusive range of UDP ports for relayed addresses.
    pub relay_ports: (u16, u16),
    pub allow_private: bool,
    pub secret: [u8; 32],
    /// When each device's program had its relay credentials revoked (Unix seconds): those made until then no longer
    /// work. Kept for CREDENTIAL_SECONDS, after which they have expired anyway.
    pub revoked: Mutex<HashMap<(String, String), u64>>,
    /// What this server may send in all, bytes a second (`--capacity-mbps`); 0: unknown, no sharing.
    pub capacity: f64,
    /// Bytes relayed so far (each went out once), and the allocations now: for the load reports.
    pub relayed: AtomicU64,
    pub allocations: AtomicUsize,
    /// Of `relayed`, the bytes one allocation sent to another of this server's (both ends of a session here).
    pub inside: AtomicU64,
    /// Clients are told to come over TCP (`TurnAccess::tcp`), and it relays only between its own allocations
    /// (`--prefer-tcp`).
    pub prefer_tcp: bool,
}

/// A TURN client: where it is, and whether it came over TCP (a connection of its own) or UDP. A TCP and a UDP client
/// from the same address and port number are two clients (the security check of 2026-12-01: one NAT can give both).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Client {
    address: SocketAddr,
    tcp: bool,
}

/// Where a client's messages go: out of the main UDP socket, or into its TCP connection's queue (bounded; relayed
/// data with the time it was queued, answers without).
#[derive(Clone)]
enum Sink {
    Udp(Arc<UdpSocket>),
    Tcp(mpsc::Sender<(Option<Instant>, Vec<u8>)>, Arc<UdpSocket>),
}

impl Sink {
    /// Relayed data for the client at `to`: dropped when its TCP queue is full, as a datagram would be.
    async fn data(&self, to: SocketAddr, frame: Vec<u8>) {
        match self {
            Sink::Udp(socket) => {
                let _ = socket.send_to(&frame, to).await;
            }
            Sink::Tcp(queue, _) => {
                let _ = queue.try_send((Some(Instant::now()), stun::tcp_frame(frame)));
            }
        }
    }
}

/// Relay credentials made with `secret` for a logged-in program ("agent", "viewer") of a device of an account:
/// (username, password, expiry in Unix seconds). The username names all three (signed by the password), for the
/// quotas per device and per account, and for revoking them.
pub fn credentials_with(
    secret: &[u8],
    account: i64,
    device: &str,
    program: &str,
) -> (String, String, u64) {
    let expires = unix_now() + CREDENTIAL_SECONDS;
    let username = format!("{expires}:{account}:{device}:{program}");
    let password = hex(&stun::hmac_sha1(secret, username.as_bytes()));
    (username, password, expires)
}

impl TurnConfig {
    /// A configuration with nothing revoked or relayed yet.
    pub fn new(
        listen: SocketAddr,
        public_ip: IpAddr,
        relay_ports: (u16, u16),
        allow_private: bool,
        secret: [u8; 32],
        capacity: f64,
    ) -> TurnConfig {
        TurnConfig {
            listen,
            public_ip,
            relay_ports,
            allow_private,
            secret,
            revoked: Mutex::new(HashMap::new()),
            capacity,
            relayed: AtomicU64::new(0),
            allocations: AtomicUsize::new(0),
            inside: AtomicU64::new(0),
            prefer_tcp: false,
        }
    }

    /// With clients told to come over TCP, relaying only between its own allocations (`--prefer-tcp`) or not.
    pub fn preferring_tcp(mut self, prefer_tcp: bool) -> TurnConfig {
        self.prefer_tcp = prefer_tcp;
        self
    }

    /// Credentials for this server's own relay (`credentials_with` its secret).
    #[cfg(test)]
    pub fn credentials(&self, account: i64, device: &str, program: &str) -> (String, String, u64) {
        credentials_with(&self.secret, account, device, program)
    }

    /// host:port of the STUN/TURN service for clients.
    pub fn address(&self) -> String {
        SocketAddr::new(self.public_ip, self.listen.port()).to_string()
    }

    /// The relay credentials `programs` ("agent", "viewer") of `device` were given until now stop working, and their
    /// allocations end at the next sweep (the security review of 2026-11-22: a logout, a removed device or a new
    /// password left them working for an hour, and the allocations made with them for as long as they were renewed).
    #[cfg(test)]
    pub fn revoke(&self, device: &str, programs: &[&str]) {
        self.revoke_at(device, programs, unix_now());
    }

    /// As `revoke`, for credentials made until `at` (Unix seconds): the account server's word on a relay server. A
    /// later revocation of the same program stays (an earlier one arriving late changes nothing).
    pub fn revoke_at(&self, device: &str, programs: &[&str], at: u64) {
        let mut revoked = self
            .revoked
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for program in programs {
            let entry = revoked
                .entry((device.to_string(), (*program).to_string()))
                .or_insert(at);
            *entry = (*entry).max(at);
        }
    }

    /// Whether `username`'s credentials were made before their program's were revoked.
    fn is_revoked(&self, username: &str) -> bool {
        let Some(expiry) = username
            .split(':')
            .next()
            .and_then(|expiry| expiry.parse::<u64>().ok())
        else {
            return true;
        };
        let made = expiry.saturating_sub(CREDENTIAL_SECONDS);
        let (_, device) = owner(username);
        let key = (device.to_string(), program(username).to_string());
        self.revoked
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&key)
            .is_some_and(|at| made <= *at)
    }

    fn nonce(&self, hour: u64) -> String {
        hex(&stun::hmac_sha1(
            &self.secret,
            format!("nonce:{hour}").as_bytes(),
        ))[..24]
            .to_string()
    }

    fn nonce_valid(&self, nonce: &[u8]) -> bool {
        let hour = unix_now() / 3600;
        [hour, hour.saturating_sub(1)]
            .iter()
            .any(|&h| self.nonce(h).as_bytes() == nonce)
    }

    fn peer_allowed(&self, peer: SocketAddr) -> bool {
        let ip = peer.ip();
        if ip == self.public_ip {
            return self.relay_port(peer.port());
        }
        !self.prefer_tcp && address_allowed(ip, self.allow_private) && !this_machine(ip)
    }

    fn relay_port(&self, port: u16) -> bool {
        (self.relay_ports.0..=self.relay_ports.1).contains(&port)
    }
}

/// Whether relaying to `ip` may be allowed at all: not loopback, link-local, multicast, unspecified or reserved, and
/// private or shared (100.64/10) only when `allow_private`. IPv4 written as IPv6 (::ffff:a.b.c.d, and NAT64's
/// 64:ff9b::a.b.c.d) is judged as the IPv4 address it reaches (the security review of 2026-11-22: 0/8, 192.0.0/24,
/// 198.18/15, which proxies also use for their made-up addresses, and 240/4 got through).
fn address_allowed(ip: IpAddr, allow_private: bool) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let [a, b, c, _] = v4.octets();
            // 224/4 multicast, 240/4 reserved and the broadcast address: a >= 224.
            let reserved = a == 0
                || a >= 224
                || (a == 192 && b == 0 && c == 0)
                || (a == 198 && (b & 0xFE) == 18);
            if reserved || v4.is_loopback() || v4.is_link_local() {
                return false;
            }
            let shared = a == 100 && (b & 0xC0) == 64;
            !(v4.is_private() || shared) || allow_private
        }
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return address_allowed(IpAddr::V4(v4), allow_private);
            }
            let segments = v6.segments();
            if segments[..6] == [0x64, 0xff9b, 0, 0, 0, 0] {
                let v4 = Ipv4Addr::from((u32::from(segments[6]) << 16) | u32::from(segments[7]));
                return address_allowed(IpAddr::V4(v4), allow_private);
            }
            let first = segments[0];
            if v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || (first & 0xFFC0) == 0xFE80
            {
                return false;
            }
            (first & 0xFE00) != 0xFC00 || allow_private
        }
    }
}

/// Whether `ip` is one of this machine's own addresses (the security review of 2026-11-22: with `--relay-private` its
/// LAN address, and every UDP service on it, could be reached through the relay). A UDP socket "connected" to an
/// address of this machine sends from that very address; nothing is sent.
fn this_machine(ip: IpAddr) -> bool {
    let any: IpAddr = match ip {
        IpAddr::V4(_) => Ipv4Addr::UNSPECIFIED.into(),
        IpAddr::V6(_) => Ipv6Addr::UNSPECIFIED.into(),
    };
    std::net::UdpSocket::bind(SocketAddr::new(any, 0))
        .and_then(|socket| {
            socket.connect(SocketAddr::new(ip, 9))?;
            socket.local_addr()
        })
        .is_ok_and(|local| local.ip() == ip)
}

/// What a permission is for: a peer's IP address (any port, as RFC 8656 has it), but on this server's public address
/// the exact relayed address (the security review of 2026-11-22: every allocation is on that address, so a permission
/// for one let every relay user send to the client).
fn permission(public_ip: IpAddr, peer: SocketAddr) -> SocketAddr {
    if peer.ip() == public_ip {
        peer
    } else {
        SocketAddr::new(peer.ip(), 0)
    }
}

struct Allocation {
    username: String,
    key: [u8; 16],
    relay: Arc<UdpSocket>,
    /// The relayed address's port.
    port: u16,
    /// Where its client's messages go.
    sink: Sink,
    expires: Instant,
    /// By `permission`: an IP address with port 0, or an exact relayed address of this server.
    permissions: HashMap<SocketAddr, Instant>,
    channels: HashMap<u16, (SocketAddr, Instant)>,
    by_peer: HashMap<SocketAddr, u16>,
    allocate_transaction: [u8; 12],
    allocate_response: Vec<u8>,
    task: tokio::task::JoinHandle<()>,
    budget: Budget,
    /// A TCP client's token for sending over UDP (`attr::UP_TOKEN`), and the UDP address it sends from.
    up_token: Option<[u8; 16]>,
    up: Option<SocketAddr>,
    directions: Option<directions::Paths>,
}

/// What an allocation may still relay (the security review of 2026-11-22: there was no limit, so one allocation was
/// an anonymous UDP proxy at any rate), and what it relayed since the fair share was last worked out.
struct Budget {
    bytes: f64,
    /// Tokens for this allocation's share of the node. A same-server hop spends these at its sender.
    share_bytes: f64,
    at: Instant,
    /// Bytes a second it may relay: RELAY_RATE, or its fair share while the server is nearly full.
    rate: f64,
    used: u64,
}

impl Budget {
    fn new(now: Instant) -> Budget {
        Budget {
            bytes: RELAY_BURST,
            share_bytes: RELAY_BURST,
            at: now,
            rate: RELAY_RATE,
            used: 0,
        }
    }

    fn refill(&mut self, now: Instant) {
        let elapsed = now.saturating_duration_since(self.at).as_secs_f64();
        self.bytes = (self.bytes + elapsed * RELAY_RATE).min(RELAY_BURST);
        self.share_bytes = (self.share_bytes + elapsed * self.rate).min(RELAY_BURST);
        self.at = now;
    }

    fn take(&mut self, now: Instant, length: usize) -> bool {
        self.refill(now);
        if self.bytes.min(self.share_bytes) < length as f64 {
            return false;
        }
        self.bytes -= length as f64;
        self.share_bytes -= length as f64;
        true
    }

    /// The sender already spent the node's share. The receiver still has its own hard limit.
    fn take_inside(&mut self, now: Instant, length: usize) -> bool {
        self.refill(now);
        if self.bytes < length as f64 {
            return false;
        }
        self.bytes -= length as f64;
        true
    }
}

/// The max-min fair rate for allocations relaying at `rates` within `capacity`: those under it keep what they use, the
/// rest get it. Infinite when all of them fit.
fn fair_level(rates: &[f64], capacity: f64) -> f64 {
    let mut sorted = rates.to_vec();
    sorted.sort_by(f64::total_cmp);
    let mut left = capacity;
    for (index, rate) in sorted.iter().enumerate() {
        let share = left / (sorted.len() - index) as f64;
        if *rate <= share {
            left -= rate;
        } else {
            return share;
        }
    }
    f64::INFINITY
}

/// The next limit for every allocation after one SHARE_STEP: cut to the fair level when nearly all of `capacity` is in
/// use, otherwise grown back a step towards no limit (infinite). `capacity` 0: never limited.
fn next_level(level: f64, rates: &[f64], capacity: f64) -> f64 {
    if capacity <= 0.0 {
        return f64::INFINITY;
    }
    let total: f64 = rates.iter().sum();
    if total > SHARE_FROM * capacity {
        fair_level(rates, SHARE_TO * capacity).max(SHARE_FLOOR)
    } else if level.is_finite() {
        let grown = level * SHARE_GROW;
        if grown >= RELAY_RATE {
            f64::INFINITY
        } else {
            grown
        }
    } else {
        level
    }
}

/// Works out the fair share every SHARE_STEP and counts the allocations.
fn share(config: &TurnConfig, state: &State, level: &mut f64, elapsed: f64) {
    let Ok(mut table) = state.lock() else {
        return;
    };
    let allocations = &mut table.allocations;
    let rates: Vec<f64> = allocations
        .values()
        .map(|allocation| allocation.budget.used as f64 / elapsed.max(0.001))
        .collect();
    *level = next_level(*level, &rates, config.capacity);
    for allocation in allocations.values_mut() {
        allocation.budget.used = 0;
        allocation.budget.rate = level.min(RELAY_RATE);
    }
    config
        .allocations
        .store(allocations.len(), Ordering::Relaxed);
}

/// The account and the device a relay username was made for ("expiry:account:device:program"; no account in the
/// earlier "expiry:device").
fn owner(username: &str) -> (&str, &str) {
    let mut parts = username.splitn(4, ':');
    let _expiry = parts.next();
    match (parts.next(), parts.next()) {
        (Some(account), Some(device)) => (account, device),
        (Some(device), None) => ("", device),
        _ => ("", ""),
    }
}

/// The program ("agent", "viewer") a relay username was made for.
fn program(username: &str) -> &str {
    username.splitn(4, ':').nth(3).unwrap_or("")
}

/// Whether another allocation for `username` would pass PER_DEVICE of its device or PER_ACCOUNT of its account (the
/// security review of 2026-11-22: new device ids got around the quota per device, and filled the relay's ports).
fn quota_reached<'a>(taken: impl Iterator<Item = &'a str>, username: &str) -> bool {
    let (account, device) = owner(username);
    let (mut by_device, mut by_account) = (0, 0);
    for other in taken {
        let (other_account, other_device) = owner(other);
        by_device += usize::from(other_device == device);
        by_account += usize::from(!account.is_empty() && other_account == account);
    }
    by_device >= PER_DEVICE || by_account >= PER_ACCOUNT
}

/// Permissions for `peers` until `until`, unless the allocation would then hold more than MAX_PERMISSIONS: all or
/// none (the security review of 2026-11-22: one CreatePermission could add thousands, until memory ran out).
fn permit(
    permissions: &mut HashMap<SocketAddr, Instant>,
    peers: Vec<SocketAddr>,
    until: Instant,
) -> bool {
    let mut new: Vec<SocketAddr> = peers
        .iter()
        .copied()
        .filter(|ip| !permissions.contains_key(ip))
        .collect();
    new.sort();
    new.dedup();
    if permissions.len() + new.len() > MAX_PERMISSIONS {
        return false;
    }
    for ip in peers {
        permissions.insert(ip, until);
    }
    true
}

impl Allocation {
    fn permitted(&self, public_ip: IpAddr, peer: SocketAddr, now: Instant) -> bool {
        self.permissions
            .get(&permission(public_ip, peer))
            .is_some_and(|until| *until > now)
    }
}

/// The allocations by client, which client holds each relayed port (for what one allocation sends to another), and
/// TCP clients' tokens and the UDP addresses they send from (`attr::UP_TOKEN`).
#[derive(Default)]
struct Table {
    allocations: HashMap<Client, Allocation>,
    ports: HashMap<u16, Client>,
    up_tokens: HashMap<[u8; 16], Client>,
    ups: HashMap<SocketAddr, Client>,
}

impl Table {
    fn insert(&mut self, client: Client, allocation: Allocation) {
        self.ports.insert(allocation.port, client);
        if let Some(token) = allocation.up_token {
            self.up_tokens.insert(token, client);
        }
        self.allocations.insert(client, allocation);
    }

    fn remove(&mut self, client: &Client) {
        if let Some(gone) = self.allocations.remove(client) {
            gone.task.abort();
            if self.ports.get(&gone.port) == Some(client) {
                self.ports.remove(&gone.port);
            }
            if let Some(token) = gone.up_token {
                self.up_tokens.remove(&token);
            }
            if let Some(up) = gone.up
                && self.ups.get(&up) == Some(client)
            {
                self.ups.remove(&up);
            }
        }
    }

    /// A Binding over UDP from `from` with `token`: when it is an allocation's, that allocation's client sends from
    /// `from` now (its earlier address no longer counts). Whether it was one.
    fn bind_up(&mut self, token: &[u8], from: SocketAddr) -> bool {
        let Ok(token) = <[u8; 16]>::try_from(token) else {
            return false;
        };
        let Some(client) = self.up_tokens.get(&token).copied() else {
            return false;
        };
        let Some(allocation) = self.allocations.get_mut(&client) else {
            return false;
        };
        let earlier = allocation.up.replace(from);
        if earlier.is_some_and(|address| address != from)
            && let Some(paths) = &mut allocation.directions
        {
            paths.forget_address();
        }
        if let Some(earlier) = earlier
            && earlier != from
            && self.ups.get(&earlier) == Some(&client)
        {
            self.ups.remove(&earlier);
        }
        // An address another allocation sent from (a NAT gave it again): this one's now.
        if let Some(other) = self.ups.insert(from, client)
            && other != client
            && let Some(other) = self.allocations.get_mut(&other)
            && other.up == Some(from)
        {
            other.up = None;
            if let Some(paths) = &mut other.directions {
                paths.forget_address();
            }
        }
        if !UP_SEEN.swap(true, Ordering::Relaxed) {
            println!("TURN: a TCP client sends over UDP (its token taken)");
        }
        true
    }

    /// Who sent `packet` from `client`: a UDP address a TCP client sends from is that client.
    fn sender(&self, client: Client) -> Client {
        if client.tcp || self.allocations.contains_key(&client) {
            return client;
        }
        self.ups.get(&client.address).copied().unwrap_or(client)
    }

    /// Keeps the allocations `keep` says to (the others end).
    fn retain(&mut self, mut keep: impl FnMut(&Allocation) -> bool) {
        let gone: Vec<Client> = self
            .allocations
            .iter()
            .filter(|(_, allocation)| !keep(allocation))
            .map(|(client, _)| *client)
            .collect();
        for client in gone {
            self.remove(&client);
        }
    }
}

type State = Arc<Mutex<Table>>;

/// Whether a TCP client has sent over UDP since the server started (said once in its log).
static UP_SEEN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// What the main loop does after handling a packet (the state lock is not held across sends).
enum Action {
    Reply(Vec<u8>),
    Relay(Arc<UdpSocket>, SocketAddr, Vec<u8>),
    /// Relayed data for a client of this server (from one of its allocations to another): its sink, its address.
    Deliver(Sink, SocketAddr, Vec<u8>),
    Allocate {
        username: String,
        key: [u8; 16],
        request: Message,
        lifetime: u32,
    },
}

/// A UDP socket on `port`: on the public address itself when it is this machine's (and the listen address is
/// "any"). A socket on "any" sends each answer out of whichever interface the route picks; on a PC whose default
/// route is a VPN or a proxy's TUN adapter (Clash/Mihomo and the like) that is the tunnel, so answers left from
/// the tunnel's address and never matched what the client had asked (found 2026-11-21). Bound to the address,
/// Windows sends only out of the interface that has it.
async fn bind_udp(config: &TurnConfig, port: u16) -> std::io::Result<UdpSocket> {
    if config.listen.ip().is_unspecified()
        && !config.public_ip.is_unspecified()
        && let Ok(socket) = UdpSocket::bind(SocketAddr::new(config.public_ip, port)).await
    {
        return Ok(socket);
    }
    UdpSocket::bind(SocketAddr::new(config.listen.ip(), port)).await
}

pub async fn serve(config: Arc<TurnConfig>) -> std::io::Result<()> {
    let socket = bind_udp(&config, config.listen.port()).await?;
    serve_on_udp(config, socket).await
}

async fn serve_on_udp(config: Arc<TurnConfig>, socket: UdpSocket) -> std::io::Result<()> {
    let socket = Arc::new(socket);
    let port = socket.local_addr()?.port();
    let state: State = Arc::new(Mutex::new(Table::default()));
    let next_port = Arc::new(AtomicU32::new(0));
    let sweeper = state.clone();
    let sweep_config = config.clone();
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(SWEEP).await;
            sweep(&sweep_config, &sweeper);
        }
    });
    let sharer = state.clone();
    let share_config = config.clone();
    tokio::spawn(async move {
        let mut level = f64::INFINITY;
        let mut last = Instant::now();
        loop {
            tokio::time::sleep(SHARE_STEP).await;
            let now = Instant::now();
            share(
                &share_config,
                &sharer,
                &mut level,
                (now - last).as_secs_f64(),
            );
            last = now;
        }
    });
    // TURN over TCP on the same port; without it (the port taken) the server goes on over UDP.
    match bind_tcp(&config, port).await {
        Ok(listener) => {
            tokio::spawn(serve_tcp(
                config.clone(),
                state.clone(),
                listener,
                socket.clone(),
                next_port.clone(),
            ));
        }
        Err(error) => eprintln!("TURN over TCP on port {port}: {error}; UDP only"),
    }
    let sink = Sink::Udp(socket.clone());
    let mut buffer = vec![0u8; 65536];
    loop {
        // An error from one datagram (a reset, an ICMP message) is not the end of the relay, nor of the server.
        let (length, from) = match socket.recv_from(&mut buffer).await {
            Ok(received) => received,
            Err(error) if error.kind() == ErrorKind::ConnectionReset => continue,
            Err(error) => {
                eprintln!("TURN: {error}");
                tokio::time::sleep(Duration::from_millis(50)).await;
                continue;
            }
        };
        let client = Client {
            address: from,
            tcp: false,
        };
        let action = {
            let mut table = state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            handle(&config, &mut table, client, &buffer[..length])
        };
        if let Some(reply) = act(&config, &state, &next_port, &sink, client, action).await {
            let _ = socket.send_to(&reply, from).await;
        }
    }
}

/// Does what handling a message said to; the reply to send its client, if any.
async fn act(
    config: &Arc<TurnConfig>,
    state: &State,
    next_port: &AtomicU32,
    sink: &Sink,
    client: Client,
    action: Option<Action>,
) -> Option<Vec<u8>> {
    match action? {
        Action::Reply(bytes) => Some(bytes),
        Action::Relay(relay, peer, bytes) => {
            let _ = relay.send_to(&bytes, peer).await;
            None
        }
        Action::Deliver(to, address, frame) => {
            to.data(address, frame).await;
            None
        }
        Action::Allocate {
            username,
            key,
            request,
            lifetime,
        } => Some(
            allocate(
                config, state, next_port, sink, client, username, key, &request, lifetime,
            )
            .await,
        ),
    }
}

/// A TCP listener on `port`, on the public address itself when it is this machine's (as `bind_udp`).
async fn bind_tcp(config: &TurnConfig, port: u16) -> std::io::Result<TcpListener> {
    if config.listen.ip().is_unspecified()
        && !config.public_ip.is_unspecified()
        && let Ok(listener) = TcpListener::bind(SocketAddr::new(config.public_ip, port)).await
    {
        return Ok(listener);
    }
    TcpListener::bind(SocketAddr::new(config.listen.ip(), port)).await
}

/// TCP connections now, in all and by address.
#[derive(Default)]
struct TcpCount {
    all: usize,
    by_ip: HashMap<IpAddr, usize>,
}

/// One TCP connection's place in `TcpCount`, given back when it ends.
struct TcpSlot {
    count: Arc<Mutex<TcpCount>>,
    ip: IpAddr,
}

impl TcpSlot {
    fn take(count: &Arc<Mutex<TcpCount>>, ip: IpAddr) -> Option<TcpSlot> {
        let mut taken = count
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let from_ip = taken.by_ip.get(&ip).copied().unwrap_or(0);
        if taken.all >= MAX_TCP || from_ip >= TCP_PER_IP {
            return None;
        }
        taken.all += 1;
        taken.by_ip.insert(ip, from_ip + 1);
        Some(TcpSlot {
            count: count.clone(),
            ip,
        })
    }
}

impl Drop for TcpSlot {
    fn drop(&mut self) {
        let mut taken = self
            .count
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        taken.all = taken.all.saturating_sub(1);
        if let Some(from_ip) = taken.by_ip.get_mut(&self.ip) {
            *from_ip -= 1;
            if *from_ip == 0 {
                taken.by_ip.remove(&self.ip);
            }
        }
    }
}

async fn serve_tcp(
    config: Arc<TurnConfig>,
    state: State,
    listener: TcpListener,
    udp: Arc<UdpSocket>,
    next_port: Arc<AtomicU32>,
) {
    let count = Arc::new(Mutex::new(TcpCount::default()));
    loop {
        let (stream, from) = match listener.accept().await {
            Ok(accepted) => accepted,
            Err(error) => {
                // Out of file descriptors and the like: not the end of the server.
                eprintln!("TURN over TCP: {error}");
                tokio::time::sleep(Duration::from_millis(50)).await;
                continue;
            }
        };
        let Some(slot) = TcpSlot::take(&count, from.ip()) else {
            continue;
        };
        tokio::spawn(tcp_client(
            config.clone(),
            state.clone(),
            stream,
            from,
            udp.clone(),
            next_port.clone(),
            slot,
        ));
    }
}

/// One client over TCP: its frames handled as datagrams would be, its replies and relayed data written in order. The
/// connection ends when the client closes it, sends something that is not STUN or TURN (or too long), stops reading,
/// has no allocation TCP_IDLE after it was made, or its allocation ends; and its allocation ends with it.
async fn tcp_client(
    config: Arc<TurnConfig>,
    state: State,
    stream: TcpStream,
    from: SocketAddr,
    udp: Arc<UdpSocket>,
    next_port: Arc<AtomicU32>,
    _slot: TcpSlot,
) {
    let _ = stream.set_nodelay(true);
    let client = Client {
        address: from,
        tcp: true,
    };
    let (mut reader, mut writer) = stream.into_split();
    let (queue, mut queued) = mpsc::channel::<(Option<Instant>, Vec<u8>)>(TCP_QUEUE);
    let writing = tokio::spawn(async move {
        while let Some((queued_at, frame)) = queued.recv().await {
            if queued_at.is_some_and(|at| at.elapsed() > TCP_STALE) {
                continue;
            }
            match tokio::time::timeout(TCP_WRITE_TIMEOUT, writer.write_all(&frame)).await {
                Ok(Ok(())) => {}
                _ => break,
            }
        }
    });
    let sink = Sink::Tcp(queue.clone(), udp);
    let mut frames = TcpFrames::limited(TCP_MAX_FRAME);
    let mut buffer = vec![0u8; 16384];
    let made = Instant::now();
    let mut allocated = false;
    let mut secondary_owner = None;
    let mut stream_challenge = None;
    'connection: loop {
        let length = match tokio::time::timeout(TCP_CHECK, reader.read(&mut buffer)).await {
            Ok(Ok(0) | Err(_)) => break,
            Ok(Ok(length)) => length,
            Err(_) => {
                let has = state.lock().is_ok_and(|table| {
                    table.allocations.contains_key(&client)
                        || secondary_owner
                            .is_some_and(|owner| directions::owns_secondary(&table, owner, &sink))
                });
                let unneeded = !has && (allocated || made.elapsed() >= TCP_IDLE);
                if unneeded || queue.is_closed() {
                    break;
                }
                continue;
            }
        };
        frames.push(&buffer[..length]);
        // Without an allocation it may not stay by sending a little now and then.
        if !allocated && made.elapsed() >= TCP_IDLE {
            break;
        }
        loop {
            let frame = match frames.next_frame() {
                Ok(Some(frame)) => frame,
                Ok(None) => break,
                Err(stun::NotTurn) => break 'connection,
            };
            let action = {
                let mut table = state
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if let Some(owner) = secondary_owner {
                    if !directions::owns_secondary(&table, owner, &sink)
                        || stun::parse_channel_data(&frame).is_none()
                    {
                        break 'connection;
                    }
                    handle(&config, &mut table, owner.0, &frame)
                } else if !allocated
                    && stun::is_stun(&frame)
                    && let Some(request) = Message::decode(&frame)
                    && request.method == method::BINDING
                    && request.get(attr::PATH_STREAM).is_some()
                {
                    if request.class == Class::Request
                        && request.get(attr::PATH_STREAM) == Some(&[])
                        && stream_challenge.is_none()
                    {
                        let mut nonce = [0u8; 16];
                        if getrandom::fill(&mut nonce).is_err() {
                            break 'connection;
                        }
                        stream_challenge = Some(nonce);
                        Some(Action::Reply(
                            request
                                .reply(Class::Success)
                                .with(attr::PATH_CHALLENGE, nonce)
                                .encode(None, true),
                        ))
                    } else {
                        let Some(nonce) = stream_challenge.take() else {
                            break 'connection;
                        };
                        if request.get(attr::PATH_CHALLENGE) != Some(&nonce) {
                            break 'connection;
                        }
                        let Some((owner, reply)) =
                            directions::attach(&mut table, client, &sink, &request, &frame)
                        else {
                            break 'connection;
                        };
                        #[cfg(target_os = "linux")]
                        queqiao_core::relay_path::try_bbr(reader.as_ref());
                        secondary_owner = Some(owner);
                        allocated = true;
                        Some(Action::Reply(reply))
                    }
                } else {
                    handle(&config, &mut table, client, &frame)
                }
            };
            allocated |= matches!(action, Some(Action::Allocate { .. }));
            if let Some(reply) = act(&config, &state, &next_port, &sink, client, action).await
                && queue.send((None, stun::tcp_frame(reply))).await.is_err()
            {
                break 'connection;
            }
        }
    }
    if let Ok(mut table) = state.lock() {
        if let Some(owner) = secondary_owner {
            directions::detach(&mut table, owner, &sink);
        } else {
            table.remove(&client);
        }
    }
    writing.abort();
}

fn handle(config: &TurnConfig, table: &mut Table, client: Client, packet: &[u8]) -> Option<Action> {
    let now = Instant::now();
    if let Some((number, payload)) = stun::parse_channel_data(packet) {
        let client = table.sender(client);
        let allocation = table.allocations.get_mut(&client)?;
        let (peer, until) = *allocation.channels.get(&number)?;
        if queqiao_core::relay_path::bulk(payload)
            && let Some(paths) = &mut allocation.directions
        {
            paths.received(payload.len());
        }
        let allowed = until > now
            && allocation.permitted(config.public_ip, peer, now)
            && allocation.budget.take(now, payload.len());
        if !allowed {
            return None;
        }
        return relay(config, table, client, peer, payload, now);
    }
    let message = Message::decode(packet)?;
    if message.method == method::BINDING && message.get(attr::PATH_PROBE).is_some() {
        return directions::probe(table, client, &message, now);
    }
    match (message.class, message.method) {
        (Class::Request, method::BINDING) => {
            let mut reply = message
                .reply(Class::Success)
                .with_address(attr::XOR_MAPPED_ADDRESS, client.address);
            if !client.tcp
                && let Some(token) = message.get(attr::UP_TOKEN)
                && table.bind_up(token, client.address)
            {
                reply = reply.with(attr::UP_TOKEN, Vec::new());
            }
            Some(Action::Reply(reply.encode(None, true)))
        }
        (Class::Indication, method::SEND) => {
            let allocation = table.allocations.get_mut(&client)?;
            let peer = message.address(attr::XOR_PEER_ADDRESS)?;
            let data = message.get(attr::DATA)?;
            let allowed = allocation.permitted(config.public_ip, peer, now)
                && allocation.budget.take(now, data.len());
            if !allowed {
                return None;
            }
            relay(config, table, client, peer, data, now)
        }
        (Class::Request, method::ALLOCATE) => Some(check_allocate(
            config,
            &table.allocations,
            client,
            &message,
            packet,
        )),
        (Class::Request, method::REFRESH | method::CREATE_PERMISSION | method::CHANNEL_BIND) => {
            Some(Action::Reply(authenticated(
                config, table, client, &message, packet, now,
            )))
        }
        (Class::Request, _) => Some(Action::Reply(
            message
                .reply(Class::Error)
                .with_error(400, "Bad Request")
                .encode(None, true),
        )),
        _ => None,
    }
}

/// `payload` from `client`'s allocation (allowed to go, its budget taken) to `peer`: straight to the client of the
/// allocation `peer` is, when it is one of this server's relayed addresses and that client gave permission; else out
/// of the relay port.
fn relay(
    config: &TurnConfig,
    table: &mut Table,
    client: Client,
    peer: SocketAddr,
    payload: &[u8],
    now: Instant,
) -> Option<Action> {
    let sender = table.allocations.get(&client)?;
    let (socket, from) = (
        sender.relay.clone(),
        SocketAddr::new(config.public_ip, sender.port),
    );
    let target = (peer.ip() == config.public_ip && config.relay_port(peer.port()))
        .then(|| table.ports.get(&peer.port()).copied())
        .flatten()
        .filter(|target| *target != client);
    if let Some(target) = target
        && let Some(receiver) = table.allocations.get_mut(&target)
        && receiver.port == peer.port()
    {
        // Inside this server: what its relay port would have taken in, without the trip out and back.
        if !receiver.permitted(config.public_ip, from, now)
            || !receiver.budget.take_inside(now, payload.len())
        {
            return None;
        }
        config
            .relayed
            .fetch_add(payload.len() as u64, Ordering::Relaxed);
        // Once in the log, that an operator sees sessions use it so (a relay that prefers TCP: all of them).
        if config
            .inside
            .fetch_add(payload.len() as u64, Ordering::Relaxed)
            == 0
        {
            println!(
                "TURN: relaying between two allocations of this server (both ends of a session here)"
            );
        }
        let (sink, address) = receiver.delivery(
            target.address,
            now,
            (receiver.by_peer.contains_key(&from) && queqiao_core::relay_path::bulk(payload))
                .then_some(payload.len()),
        );
        let action = Action::Deliver(sink, address, to_client(receiver, from, payload));
        table.allocations.get_mut(&client)?.budget.used += payload.len() as u64;
        return Some(action);
    }
    table.allocations.get_mut(&client)?.budget.used += payload.len() as u64;
    config
        .relayed
        .fetch_add(payload.len() as u64, Ordering::Relaxed);
    Some(Action::Relay(socket, peer, payload.to_vec()))
}

/// What a peer at `peer` sent to `allocation`'s relayed address, framed for its client: ChannelData on the channel
/// bound to that peer, else a Data indication.
fn to_client(allocation: &Allocation, peer: SocketAddr, payload: &[u8]) -> Vec<u8> {
    match allocation.by_peer.get(&peer) {
        Some(&number) => stun::channel_data(number, payload),
        None => Message::new(
            Class::Indication,
            method::DATA,
            crate::store::random_bytes(12)
                .ok()
                .and_then(|b| b.try_into().ok())
                .unwrap_or([0; 12]),
        )
        .with_address(attr::XOR_PEER_ADDRESS, peer)
        .with(attr::DATA, payload)
        .encode(None, false),
    }
}

fn challenge(config: &TurnConfig, message: &Message, code: u16, reason: &str) -> Vec<u8> {
    message
        .reply(Class::Error)
        .with_error(code, reason)
        .with(attr::REALM, REALM)
        .with(attr::NONCE, config.nonce(unix_now() / 3600))
        .encode(None, true)
}

fn error(message: &Message, code: u16, reason: &str) -> Vec<u8> {
    message
        .reply(Class::Error)
        .with_error(code, reason)
        .encode(None, true)
}

/// Checks an Allocate's credentials; the allocation itself is made by `allocate` (it binds a socket).
fn check_allocate(
    config: &TurnConfig,
    allocations: &HashMap<Client, Allocation>,
    client: Client,
    message: &Message,
    packet: &[u8],
) -> Action {
    if let Some(existing) = allocations.get(&client) {
        // A retransmitted Allocate gets the same answer; any other one is a mismatch.
        return Action::Reply(if existing.allocate_transaction == message.transaction {
            existing.allocate_response.clone()
        } else {
            error(message, 437, "Allocation Mismatch")
        });
    }
    if !message.has_integrity {
        return Action::Reply(challenge(config, message, 401, "Unauthorized"));
    }
    let (Some(username), Some(nonce)) = (message.text(attr::USERNAME), message.get(attr::NONCE))
    else {
        return Action::Reply(error(message, 400, "Bad Request"));
    };
    if !config.nonce_valid(nonce) {
        return Action::Reply(challenge(config, message, 438, "Stale Nonce"));
    }
    let expiry = username
        .split_once(':')
        .and_then(|(expiry, _)| expiry.parse::<u64>().ok());
    if expiry.is_none_or(|expiry| expiry < unix_now()) {
        return Action::Reply(challenge(config, message, 401, "Unauthorized"));
    }
    let password = hex(&stun::hmac_sha1(&config.secret, username.as_bytes()));
    let key = stun::long_term_key(&username, REALM, &password);
    if !stun::check_integrity(packet, &key) || config.is_revoked(&username) {
        return Action::Reply(challenge(config, message, 401, "Unauthorized"));
    }
    if message.get(attr::REQUESTED_TRANSPORT) != Some(&stun::TRANSPORT_UDP[..]) {
        return Action::Reply(error(message, 442, "Unsupported Transport Protocol"));
    }
    if quota_reached(
        allocations
            .values()
            .map(|allocation| allocation.username.as_str()),
        &username,
    ) {
        return Action::Reply(error(message, 486, "Allocation Quota Reached"));
    }
    Action::Allocate {
        username,
        key,
        request: message.clone(),
        lifetime: lifetime(message),
    }
}

#[allow(clippy::too_many_arguments)]
async fn allocate(
    config: &Arc<TurnConfig>,
    state: &State,
    next_port: &AtomicU32,
    sink: &Sink,
    client: Client,
    username: String,
    key: [u8; 16],
    request: &Message,
    lifetime: u32,
) -> Vec<u8> {
    let (first, last) = config.relay_ports;
    let count = u32::from(last - first) + 1;
    let mut relay = None;
    for _ in 0..count {
        // The ports in turn (shared by the UDP loop and the TCP connections).
        let port = first + (next_port.fetch_add(1, Ordering::Relaxed) % count) as u16;
        if let Ok(socket) = bind_udp(config, port).await {
            relay = Some((Arc::new(socket), port));
            break;
        }
    }
    let Some((relay, port)) = relay else {
        return error(request, 508, "Insufficient Capacity");
    };
    let relayed = SocketAddr::new(config.public_ip, port);
    // A TCP client of a relay that wants TCP may send over UDP (attr::UP_TOKEN); without random bytes, it does not.
    let adaptive = client.tcp && request.get(attr::PATH_PROBE) == Some(&[][..]);
    let up_token = (client.tcp && (config.prefer_tcp || adaptive))
        .then(|| {
            let mut token = [0u8; 16];
            getrandom::fill(&mut token).ok().map(|()| token)
        })
        .flatten();
    let mut response = request
        .reply(Class::Success)
        .with_address(attr::XOR_RELAYED_ADDRESS, relayed)
        .with_address(attr::XOR_MAPPED_ADDRESS, client.address)
        .with(attr::LIFETIME, lifetime.to_be_bytes());
    if let Some(token) = up_token {
        response = response.with(attr::UP_TOKEN, token.to_vec());
        if adaptive {
            response = response.with(attr::PATH_PROBE, []);
        }
    }
    let streams = adaptive && up_token.is_some() && request.get(attr::PATH_STREAM) == Some(&[][..]);
    if streams {
        response = response.with(attr::PATH_STREAM, []);
    }
    let response = response.encode(Some(&key), true);
    // Binding a relay port awaited IO after the preliminary quota check. A concurrent UDP
    // or TCP Allocate may have consumed the last slot. Commit under the table lock.
    let mut table = state
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if quota_reached(
        table.allocations.values().map(|a| a.username.as_str()),
        &username,
    ) {
        return error(request, 486, "Allocation Quota Reached");
    }
    let task = tokio::spawn(relay_to_client(
        relay.clone(),
        state.clone(),
        client,
        config.clone(),
    ));
    table.insert(
        client,
        Allocation {
            username,
            key,
            relay,
            port,
            sink: sink.clone(),
            expires: Instant::now() + Duration::from_secs(u64::from(lifetime)),
            permissions: HashMap::new(),
            channels: HashMap::new(),
            budget: Budget::new(Instant::now()),
            by_peer: HashMap::new(),
            allocate_transaction: request.transaction,
            allocate_response: response.clone(),
            task,
            up_token,
            up: None,
            directions: (adaptive && up_token.is_some()).then(|| directions::Paths::new(streams)),
        },
    );
    response
}

/// Refresh, CreatePermission and ChannelBind: only for the allocation's owner, with its key.
fn authenticated(
    config: &TurnConfig,
    table: &mut Table,
    client: Client,
    message: &Message,
    packet: &[u8],
    now: Instant,
) -> Vec<u8> {
    // Made with revoked credentials: gone (the sweep would end it in a few seconds anyway).
    if table
        .allocations
        .get(&client)
        .is_some_and(|allocation| config.is_revoked(&allocation.username))
    {
        table.remove(&client);
        return error(message, 437, "Allocation Mismatch");
    }
    let Some(allocation) = table.allocations.get_mut(&client) else {
        return error(message, 437, "Allocation Mismatch");
    };
    if !message.has_integrity {
        return challenge(config, message, 401, "Unauthorized");
    }
    if message.text(attr::USERNAME).as_deref() != Some(allocation.username.as_str())
        || !stun::check_integrity(packet, &allocation.key)
    {
        return challenge(config, message, 401, "Unauthorized");
    }
    if !message
        .get(attr::NONCE)
        .is_some_and(|nonce| config.nonce_valid(nonce))
    {
        return challenge(config, message, 438, "Stale Nonce");
    }
    let key = allocation.key;
    let success = |reply: Message| reply.encode(Some(&key), true);
    match message.method {
        method::REFRESH => {
            let requested = message.u32(attr::LIFETIME).unwrap_or(DEFAULT_LIFETIME);
            if requested == 0 {
                table.remove(&client);
                return success(
                    message
                        .reply(Class::Success)
                        .with(attr::LIFETIME, 0u32.to_be_bytes()),
                );
            }
            let lifetime = requested.min(MAX_LIFETIME);
            allocation.expires = now + Duration::from_secs(u64::from(lifetime));
            success(
                message
                    .reply(Class::Success)
                    .with(attr::LIFETIME, lifetime.to_be_bytes()),
            )
        }
        method::CREATE_PERMISSION => {
            let all = peer_addresses(message);
            if all.is_empty() {
                return error(message, 400, "Bad Request");
            }
            if all.iter().any(|peer| !config.peer_allowed(*peer)) {
                return error(message, 403, "Forbidden");
            }
            let peers = all
                .iter()
                .map(|peer| permission(config.public_ip, *peer))
                .collect();
            if !permit(
                &mut allocation.permissions,
                peers,
                now + PERMISSION_LIFETIME,
            ) {
                return error(message, 508, "Insufficient Capacity");
            }
            success(message.reply(Class::Success))
        }
        method::CHANNEL_BIND => {
            let number = message
                .get(attr::CHANNEL_NUMBER)
                .and_then(|v| Some(u16::from_be_bytes([*v.first()?, *v.get(1)?])));
            let (Some(number), Some(peer)) = (number, message.address(attr::XOR_PEER_ADDRESS))
            else {
                return error(message, 400, "Bad Request");
            };
            if !(0x4000..=0x7FFE).contains(&number) {
                return error(message, 400, "Bad Request");
            }
            if !config.peer_allowed(peer) {
                return error(message, 403, "Forbidden");
            }
            let taken_by_other = allocation
                .channels
                .get(&number)
                .is_some_and(|(bound, _)| *bound != peer)
                || allocation
                    .by_peer
                    .get(&peer)
                    .is_some_and(|bound| *bound != number);
            if taken_by_other {
                return error(message, 400, "Bad Request");
            }
            let room = allocation.channels.contains_key(&number)
                || allocation.channels.len() < MAX_CHANNELS;
            if !room
                || !permit(
                    &mut allocation.permissions,
                    vec![permission(config.public_ip, peer)],
                    now + PERMISSION_LIFETIME,
                )
            {
                return error(message, 508, "Insufficient Capacity");
            }
            allocation
                .channels
                .insert(number, (peer, now + CHANNEL_LIFETIME));
            allocation.by_peer.insert(peer, number);
            success(message.reply(Class::Success))
        }
        _ => error(message, 400, "Bad Request"),
    }
}

/// Every XOR-PEER-ADDRESS of a message (CreatePermission may carry several).
fn peer_addresses(message: &Message) -> Vec<SocketAddr> {
    message
        .attributes
        .iter()
        .filter(|(kind, _)| *kind == attr::XOR_PEER_ADDRESS)
        .filter_map(|(_, value)| {
            let single = Message::new(message.class, message.method, message.transaction)
                .with(attr::XOR_PEER_ADDRESS, value.clone());
            single.address(attr::XOR_PEER_ADDRESS)
        })
        .collect()
}

/// What peers send to a relayed address goes to its client, if the client gave them permission.
async fn relay_to_client(
    relay: Arc<UdpSocket>,
    state: State,
    client: Client,
    config: Arc<TurnConfig>,
) {
    let public_ip = config.public_ip;
    let mut buffer = vec![0u8; 65536];
    loop {
        let (length, peer) = match relay.recv_from(&mut buffer).await {
            Ok(received) => received,
            Err(error) if error.kind() == ErrorKind::ConnectionReset => continue,
            Err(_) => return,
        };
        let (sink, to, framed) = {
            let Ok(mut table) = state.lock() else {
                return;
            };
            let Some(allocation) = table.allocations.get_mut(&client) else {
                return;
            };
            let now = Instant::now();
            if !allocation.permitted(public_ip, peer, now) || !allocation.budget.take(now, length) {
                continue;
            }
            allocation.budget.used += length as u64;
            config.relayed.fetch_add(length as u64, Ordering::Relaxed);
            let (sink, to) = allocation.delivery(
                client.address,
                now,
                (allocation.by_peer.contains_key(&peer)
                    && queqiao_core::relay_path::bulk(&buffer[..length]))
                .then_some(length),
            );
            (sink, to, to_client(allocation, peer, &buffer[..length]))
        };
        sink.data(to, framed).await;
    }
}

fn sweep(config: &TurnConfig, state: &State) {
    let now = Instant::now();
    // Revocations older than any credentials they could still stop.
    let oldest = unix_now().saturating_sub(CREDENTIAL_SECONDS);
    config
        .revoked
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .retain(|_, at| *at >= oldest);
    let Ok(mut table) = state.lock() else {
        return;
    };
    table.retain(|allocation| allocation.expires > now && !config.is_revoked(&allocation.username));
    for allocation in table.allocations.values_mut() {
        allocation.permissions.retain(|_, until| *until > now);
        allocation.channels.retain(|_, (_, until)| *until > now);
        let channels = &allocation.channels;
        allocation
            .by_peer
            .retain(|_, number| channels.contains_key(number));
    }
}

fn lifetime(message: &Message) -> u32 {
    match message.u32(attr::LIFETIME) {
        Some(0) | None => DEFAULT_LIFETIME,
        Some(requested) => requested.min(MAX_LIFETIME),
    }
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(allow_private: bool) -> TurnConfig {
        TurnConfig::new(
            "0.0.0.0:3478".parse().unwrap(),
            "198.51.100.1".parse().unwrap(),
            (47200, 47399),
            allow_private,
            [9; 32],
            0.0,
        )
    }

    #[test]
    fn inside_delivery_spends_only_the_receivers_hard_limit() {
        let now = Instant::now();
        let mut destination = Budget::new(now);
        destination.rate = SHARE_FLOOR;
        assert!(destination.take_inside(now, RELAY_BURST as usize));
        assert!(!destination.take(now, 1));
        let later = now + Duration::from_millis(100);
        assert!(destination.take_inside(later, 1_200_000));
        assert!(destination.take(later, 50_000));
        assert!(!destination.take_inside(later, 1));
        assert_eq!(destination.used, 0);
    }

    #[test]
    fn a_full_relay_is_shared_fairly_and_an_empty_one_not_at_all() {
        let mbit = 125e3;
        // Room to spare (40 of 100 Mbit/s): no limit, and none comes.
        let capacity = 100.0 * mbit;
        assert!(next_level(f64::INFINITY, &[20.0 * mbit, 20.0 * mbit], capacity).is_infinite());
        // Full (one wants 90, two 10): the small ones keep theirs, the big one gets the rest of 88 %.
        let level = next_level(
            f64::INFINITY,
            &[90.0 * mbit, 10.0 * mbit, 10.0 * mbit],
            capacity,
        );
        assert!((level - 68.0 * mbit).abs() < 1.0, "{}", level / mbit);
        // Two that both want everything: half of 88 % each.
        let even = fair_level(&[80.0 * mbit, 80.0 * mbit], 88.0 * mbit);
        assert!((even - 44.0 * mbit).abs() < 1.0);
        // Once there is room again the limit grows back, a step at a time, until it is gone.
        let mut level = 44.0 * mbit;
        for _ in 0..200 {
            level = next_level(level, &[10.0 * mbit], capacity);
        }
        assert!(level.is_infinite());
        // Never under the floor, however many share; no capacity given: never limited.
        let crowd = vec![10.0 * mbit; 1000];
        assert_eq!(next_level(f64::INFINITY, &crowd, capacity), SHARE_FLOOR);
        assert!(next_level(44.0 * mbit, &crowd, 0.0).is_infinite());
    }

    #[test]
    fn a_relay_server_takes_the_credentials_made_with_its_own_key_only() {
        let relay = config(false);
        let (username, password, _) = credentials_with(&[9; 32], 7, "dev1", "agent");
        assert_eq!(
            hex(&stun::hmac_sha1(&relay.secret, username.as_bytes())),
            password
        );
        let (other_name, other_password, _) = credentials_with(&[8; 32], 7, "dev1", "agent");
        assert_ne!(
            hex(&stun::hmac_sha1(&relay.secret, other_name.as_bytes())),
            other_password
        );
        // A revocation from the account server stops what was made until then; an older one arriving late does not
        // undo a newer one.
        relay.revoke_at("dev1", &["agent"], unix_now() + CREDENTIAL_SECONDS);
        assert!(relay.is_revoked(&username));
        relay.revoke_at("dev1", &["agent"], 1);
        assert!(relay.is_revoked(&username));
    }

    #[test]
    fn relays_only_where_it_may() {
        let strict = config(false);
        for (peer, allowed) in [
            ("203.0.113.9:5000", true),
            ("198.51.100.1:47210", true),
            ("198.51.100.1:47100", false),
            ("198.51.100.1:3478", false),
            ("127.0.0.1:5000", false),
            ("169.254.1.1:5000", false),
            ("224.0.0.1:5000", false),
            ("0.0.0.0:5000", false),
            ("192.168.1.5:5000", false),
            ("10.0.0.5:5000", false),
            ("100.64.0.10:5000", false),
            ("[::1]:5000", false),
            ("[fe80::1]:5000", false),
            ("[fd00::1]:5000", false),
            ("[2001:db8::1]:5000", true),
            // Reserved ranges, and IPv4 written as IPv6.
            ("0.1.2.3:5000", false),
            ("192.0.0.8:5000", false),
            ("198.18.0.1:5000", false),
            ("198.19.255.1:5000", false),
            ("198.20.0.1:5000", true),
            ("240.0.0.1:5000", false),
            ("255.255.255.255:5000", false),
            ("[::ffff:127.0.0.1]:5000", false),
            ("[::ffff:10.0.0.5]:5000", false),
            ("[64:ff9b::a00:5]:5000", false),
            ("[::ffff:203.0.113.9]:5000", true),
        ] {
            assert_eq!(
                strict.peer_allowed(peer.parse().unwrap()),
                allowed,
                "{peer}"
            );
        }
        let lan = config(true);
        // Private addresses that are not this machine's own, which is refused (below): a fixed one can be. The test
        // failed on the test laptop on 2026-11-23, whose Tailscale address was the one written here.
        let not_own = |candidates: [&str; 3]| -> SocketAddr {
            candidates
                .iter()
                .map(|candidate| candidate.parse::<SocketAddr>().unwrap())
                .find(|candidate| !this_machine(candidate.ip()))
                .expect("one of three is not this machine's")
        };
        assert!(lan.peer_allowed(not_own([
            "192.168.1.5:5000",
            "192.168.77.13:5000",
            "10.31.7.9:5000"
        ])));
        assert!(lan.peer_allowed(not_own([
            "100.64.0.10:5000",
            "100.64.0.11:5000",
            "100.64.0.12:5000"
        ])));
        assert!(!lan.peer_allowed("127.0.0.1:5000".parse().unwrap()));
        // This machine's own address (the one its default route leaves from), even where private ones may go.
        let own = std::net::UdpSocket::bind("0.0.0.0:0")
            .and_then(|socket| {
                socket.connect("203.0.113.9:9")?;
                socket.local_addr()
            })
            .map(|local| local.ip());
        if let Ok(own) = own
            && !own.is_unspecified()
        {
            assert!(!lan.peer_allowed(SocketAddr::new(own, 5000)), "{own}");
            assert!(!strict.peer_allowed(SocketAddr::new(own, 5000)), "{own}");
        }
    }

    #[test]
    fn credentials_and_nonces() {
        let config = config(false);
        let (username, password, expires) = config.credentials(7, "device1", "agent");
        assert!(username.ends_with(":7:device1:agent") && expires > unix_now());
        assert_eq!(owner(&username), ("7", "device1"));
        assert_eq!(program(&username), "agent");
        assert_eq!(
            password,
            hex(&stun::hmac_sha1(&config.secret, username.as_bytes()))
        );
        let nonce = config.nonce(unix_now() / 3600);
        assert!(config.nonce_valid(nonce.as_bytes()));
        assert!(!config.nonce_valid(b"made up"));
    }

    #[test]
    fn quotas_permissions_and_rate_are_bounded() {
        // Per device, and per account however many device ids.
        let same: Vec<String> = (0..PER_DEVICE).map(|_| "1:7:dev".to_string()).collect();
        assert!(quota_reached(same.iter().map(String::as_str), "1:7:dev"));
        assert!(!quota_reached(same.iter().map(String::as_str), "1:7:other"));
        let many: Vec<String> = (0..PER_ACCOUNT).map(|i| format!("1:7:dev{i}")).collect();
        assert!(quota_reached(many.iter().map(String::as_str), "1:7:new"));
        assert!(!quota_reached(many.iter().map(String::as_str), "1:8:new"));
        assert_eq!(owner("1:dev"), ("", "dev"));
        // Permissions: all or none, MAX_PERMISSIONS at most; a known one is renewed.
        let now = Instant::now();
        let mut permissions = HashMap::new();
        let peers: Vec<SocketAddr> = (0..MAX_PERMISSIONS as u32 + 1)
            .map(|i| SocketAddr::new(IpAddr::from(i.to_be_bytes()), 0))
            .collect();
        assert!(!permit(&mut permissions, peers.clone(), now));
        assert!(permissions.is_empty());
        assert!(permit(
            &mut permissions,
            peers[..MAX_PERMISSIONS].to_vec(),
            now
        ));
        assert!(permit(&mut permissions, vec![peers[0]], now));
        assert!(!permit(&mut permissions, vec![peers[MAX_PERMISSIONS]], now));
        // On the server's public address a permission is for one relayed address, elsewhere for the whole IP.
        let public: IpAddr = "198.51.100.1".parse().unwrap();
        let mut permissions = HashMap::new();
        let relayed: SocketAddr = "198.51.100.1:47210".parse().unwrap();
        let peer: SocketAddr = "203.0.113.9:5000".parse().unwrap();
        assert!(permit(
            &mut permissions,
            vec![permission(public, relayed), permission(public, peer)],
            now
        ));
        let allows = |to: &str| permissions.contains_key(&permission(public, to.parse().unwrap()));
        assert!(allows("198.51.100.1:47210") && !allows("198.51.100.1:47211"));
        assert!(allows("203.0.113.9:6000"));
        // Relayed bytes: RELAY_BURST at once, then RELAY_RATE a second.
        let mut budget = Budget::new(now);
        assert!(budget.take(now, RELAY_BURST as usize));
        assert!(!budget.take(now, 1));
        assert!(budget.take(
            now + Duration::from_millis(100),
            (RELAY_RATE / 10.0) as usize - 1
        ));
        assert!(!budget.take(now + Duration::from_millis(100), 2));
    }

    #[test]
    fn revoked_credentials_stop_working() {
        let config = config(false);
        let (agent, _, _) = config.credentials(7, "dev1", "agent");
        let (viewer, _, _) = config.credentials(7, "dev1", "viewer");
        assert!(!config.is_revoked(&viewer));
        config.revoke("dev1", &["viewer"]);
        assert!(config.is_revoked(&viewer), "made before the logout");
        assert!(
            !config.is_revoked(&agent),
            "the device's other program keeps its own"
        );
        // Credentials made after the revocation work.
        let later = format!("{}:7:dev1:viewer", unix_now() + 1 + CREDENTIAL_SECONDS);
        assert!(!config.is_revoked(&later));
        assert!(config.is_revoked("not a username"));
    }
}

/// TURN over TCP against the running server: two clients over TCP, each with an allocation, relaying to each other
/// inside the server, as a relay that prefers TCP serves a session.
#[cfg(test)]
mod tcp_tests {
    use super::*;

    const WAIT: Duration = Duration::from_secs(5);

    struct TestClient {
        stream: TcpStream,
        frames: TcpFrames,
        username: String,
        key: [u8; 16],
        nonce: Vec<u8>,
        /// The token for sending over UDP its Allocate answer had, if any.
        up_token: Option<Vec<u8>>,
    }

    fn id() -> [u8; 12] {
        crate::store::random_bytes(12).unwrap().try_into().unwrap()
    }

    impl TestClient {
        async fn connect(server: SocketAddr, config: &TurnConfig, device: &str) -> TestClient {
            let (username, password, _) = config.credentials(7, device, "agent");
            let key = stun::long_term_key(&username, REALM, &password);
            TestClient {
                stream: TcpStream::connect(server).await.unwrap(),
                frames: TcpFrames::default(),
                username,
                key,
                nonce: Vec::new(),
                up_token: None,
            }
        }

        async fn send(&mut self, frame: Vec<u8>) {
            self.stream
                .write_all(&stun::tcp_frame(frame))
                .await
                .unwrap();
        }

        /// The next frame, or None when nothing comes within `wait`.
        async fn next(&mut self, wait: Duration) -> Option<Vec<u8>> {
            let mut buffer = [0u8; 4096];
            loop {
                if let Some(frame) = self.frames.next_frame().unwrap() {
                    return Some(frame);
                }
                let length = tokio::time::timeout(wait, self.stream.read(&mut buffer))
                    .await
                    .ok()?
                    .ok()?;
                if length == 0 {
                    return None;
                }
                self.frames.push(&buffer[..length]);
            }
        }

        async fn answer(&mut self) -> Message {
            Message::decode(&self.next(WAIT).await.expect("an answer")).expect("STUN")
        }

        /// A request with the long-term credentials.
        async fn request(&mut self, message: Message) -> Message {
            let message = message
                .with(attr::USERNAME, self.username.as_bytes())
                .with(attr::REALM, REALM.as_bytes())
                .with(attr::NONCE, self.nonce.clone());
            self.send(message.encode(Some(&self.key), true)).await;
            self.answer().await
        }

        async fn stream_challenge(&mut self) -> Vec<u8> {
            self.send(
                Message::new(Class::Request, method::BINDING, id())
                    .with(attr::PATH_STREAM, [])
                    .encode(None, true),
            )
            .await;
            self.answer()
                .await
                .get(attr::PATH_CHALLENGE)
                .unwrap()
                .to_vec()
        }

        async fn allocate(&mut self) -> SocketAddr {
            self.allocate_mode(false).await
        }

        async fn allocate_mode(&mut self, streams: bool) -> SocketAddr {
            let first = Message::new(Class::Request, method::ALLOCATE, id())
                .with(attr::REQUESTED_TRANSPORT, stun::TRANSPORT_UDP);
            self.send(first.encode(None, true)).await;
            let challenge = self.answer().await;
            assert_eq!(challenge.error_code(), Some(401));
            self.nonce = challenge.get(attr::NONCE).unwrap().to_vec();
            let mut request = Message::new(Class::Request, method::ALLOCATE, id())
                .with(attr::REQUESTED_TRANSPORT, stun::TRANSPORT_UDP);
            if streams {
                request = request
                    .with(attr::PATH_PROBE, [])
                    .with(attr::PATH_STREAM, []);
            }
            let answer = self.request(request).await;
            assert_eq!(answer.get(attr::PATH_STREAM).is_some(), streams);
            assert_eq!(answer.class, Class::Success, "{answer:?}");
            self.up_token = answer.get(attr::UP_TOKEN).map(<[u8]>::to_vec);
            answer.address(attr::XOR_RELAYED_ADDRESS).unwrap()
        }

        async fn bind(&mut self, number: u16, peer: SocketAddr) -> Message {
            self.request(
                Message::new(Class::Request, method::CHANNEL_BIND, id())
                    .with(
                        attr::CHANNEL_NUMBER,
                        [(number >> 8) as u8, number as u8, 0, 0],
                    )
                    .with_address(attr::XOR_PEER_ADDRESS, peer),
            )
            .await
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn additional_streams_share_the_allocation_and_can_disappear_independently() {
        let (config, server) = start(false, (47920, 47939)).await;
        let mut owner = TestClient::connect(server, &config, "streams").await;
        let mut peer = TestClient::connect(server, &config, "legacy").await;
        let a = owner.allocate_mode(true).await;
        let b = peer.allocate().await;
        assert_eq!(owner.bind(0x4001, b).await.class, Class::Success);
        assert_eq!(peer.bind(0x4002, a).await.class, Class::Success);
        let token = owner.up_token.clone().unwrap();
        let binding = |i: u8| {
            let mut attr = token.clone();
            attr.push(i);
            Message::new(Class::Request, method::BINDING, id()).with(attr::PATH_STREAM, attr)
        };
        let mut unauthorized = TestClient::connect(server, &config, "another").await;
        let bad = binding(0).with(attr::PATH_CHALLENGE, unauthorized.stream_challenge().await);
        unauthorized
            .send(bad.encode(Some(&unauthorized.key), true))
            .await;
        assert!(unauthorized.next(WAIT).await.is_none());

        let mut extras = Vec::new();
        for i in 0..3 {
            let mut extra = TestClient::connect(server, &config, "streams").await;
            let attach = binding(i).with(attr::PATH_CHALLENGE, extra.stream_challenge().await);
            extra.send(attach.encode(Some(&owner.key), true)).await;
            let reply = extra.next(WAIT).await.unwrap();
            assert!(stun::check_integrity(&reply, &owner.key));
            assert_eq!(
                Message::decode(&reply).unwrap().transaction,
                attach.transaction
            );
            // Only the original allocation owns this channel and permission.
            let packet = [0xfc, i, 1];
            extra.send(stun::channel_data(0x4001, &packet)).await;
            assert_eq!(
                peer.next(WAIT).await.unwrap(),
                stun::channel_data(0x4002, &packet)
            );
            extras.push(extra);
        }
        let mut duplicate = TestClient::connect(server, &config, "streams").await;
        let again = binding(0).with(attr::PATH_CHALLENGE, duplicate.stream_challenge().await);
        duplicate.send(again.encode(Some(&owner.key), true)).await;
        assert!(duplicate.next(WAIT).await.is_none());

        let probe = Message::new(Class::Request, method::BINDING, id())
            .with(attr::PATH_PROBE, [])
            .with(attr::PATH_STREAM, [3]);
        owner.send(probe.encode(None, true)).await;
        let report = owner.answer().await;
        let counts =
            queqiao_core::relay_path::Traffic::decode(report.get(attr::PATH_TRAFFIC).unwrap())
                .unwrap();
        assert_eq!(counts.upload, 9);
        for i in 0..4 {
            peer.send(stun::channel_data(0x4002, &[0xfc, i])).await;
        }
        for (i, extra) in extras.iter_mut().enumerate() {
            assert_eq!(
                extra.next(WAIT).await.unwrap(),
                stun::channel_data(0x4001, &[0xfc, i as u8])
            );
        }
        assert_eq!(
            owner.next(WAIT).await.unwrap(),
            stun::channel_data(0x4001, &[0xfc, 3])
        );
        // ICE/control stays ordered on the primary, even with striping enabled.
        peer.send(stun::channel_data(0x4002, &[23, 0])).await;
        assert_eq!(
            owner.next(WAIT).await.unwrap(),
            stun::channel_data(0x4001, &[23, 0])
        );
        // Closing auxiliaries keeps the owner's binding alive.
        drop(extras);
        owner.send(stun::channel_data(0x4001, b"still open")).await;
        assert_eq!(
            peer.next(WAIT).await.unwrap(),
            stun::channel_data(0x4002, b"still open")
        );
    }

    /// A server on a port free for UDP and TCP (tried until one is), started.
    pub(super) async fn start(
        prefer_tcp: bool,
        relay_ports: (u16, u16),
    ) -> (Arc<TurnConfig>, SocketAddr) {
        let (config, server) = loop {
            let port = std::net::UdpSocket::bind("127.0.0.1:0")
                .unwrap()
                .local_addr()
                .unwrap()
                .port();
            if std::net::TcpListener::bind(("127.0.0.1", port)).is_ok() {
                let config = TurnConfig::new(
                    SocketAddr::new(Ipv4Addr::LOCALHOST.into(), port),
                    Ipv4Addr::LOCALHOST.into(),
                    relay_ports,
                    false,
                    [5; 32],
                    0.0,
                )
                .preferring_tcp(prefer_tcp);
                break (
                    Arc::new(config),
                    SocketAddr::new(Ipv4Addr::LOCALHOST.into(), port),
                );
            }
        };
        tokio::spawn(serve(config.clone()));
        let start = Instant::now();
        while TcpStream::connect(server).await.is_err() {
            assert!(start.elapsed() < WAIT, "the server did not start");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        (config, server)
    }

    /// A Binding over UDP from `socket`, with `token` when given: the answer.
    async fn udp_binding(socket: &UdpSocket, server: SocketAddr, token: Option<&[u8]>) -> Message {
        let mut binding = Message::new(Class::Request, method::BINDING, id());
        if let Some(token) = token {
            binding = binding.with(attr::UP_TOKEN, token.to_vec());
        }
        socket
            .send_to(&binding.encode(None, true), server)
            .await
            .unwrap();
        let mut buffer = [0u8; 1500];
        let (length, _) = tokio::time::timeout(WAIT, socket.recv_from(&mut buffer))
            .await
            .expect("an answer over UDP")
            .unwrap();
        Message::decode(&buffer[..length]).unwrap()
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_tcp_client_sends_over_udp_with_its_token() {
        let (config, server) = start(true, (47680, 47699)).await;
        let mut viewer = TestClient::connect(server, &config, "viewer-pc").await;
        let mut agent = TestClient::connect(server, &config, "agent-pc").await;
        let viewer_relayed = viewer.allocate().await;
        let agent_relayed = agent.allocate().await;
        assert_eq!(
            viewer.bind(0x4001, agent_relayed).await.class,
            Class::Success
        );
        assert_eq!(
            agent.bind(0x4002, viewer_relayed).await.class,
            Class::Success
        );
        let token = viewer.up_token.clone().expect("a token for a TCP client");
        assert_eq!(token.len(), 16);
        assert_ne!(Some(&token), agent.up_token.as_ref());

        // Before its Binding, ChannelData over UDP from anywhere is nobody's.
        let up = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        up.send_to(&stun::channel_data(0x4001, b"early"), server)
            .await
            .unwrap();
        assert!(agent.next(Duration::from_millis(300)).await.is_none());
        // A wrong token: an ordinary Binding answer, and still nobody's.
        let wrong = udp_binding(&up, server, Some(&[9u8; 16])).await;
        assert_eq!(wrong.class, Class::Success);
        assert!(wrong.get(attr::UP_TOKEN).is_none());
        assert_eq!(
            wrong.address(attr::XOR_MAPPED_ADDRESS),
            Some(up.local_addr().unwrap())
        );
        up.send_to(&stun::channel_data(0x4001, b"still early"), server)
            .await
            .unwrap();
        assert!(agent.next(Duration::from_millis(300)).await.is_none());

        // Its token: taken, and its ChannelData over UDP goes as over its TCP connection.
        let taken = udp_binding(&up, server, Some(&token)).await;
        assert_eq!(taken.get(attr::UP_TOKEN), Some(&[][..]));
        up.send_to(&stun::channel_data(0x4001, b"picture"), server)
            .await
            .unwrap();
        let got = agent.next(WAIT).await.unwrap();
        assert_eq!(
            stun::parse_channel_data(&got),
            Some((0x4002, &b"picture"[..]))
        );
        // What comes back stays on TCP.
        agent.send(stun::channel_data(0x4002, b"input")).await;
        let got = viewer.next(WAIT).await.unwrap();
        assert_eq!(
            stun::parse_channel_data(&got),
            Some((0x4001, &b"input"[..]))
        );
        let mut buffer = [0u8; 64];
        assert!(
            tokio::time::timeout(Duration::from_millis(300), up.recv_from(&mut buffer))
                .await
                .is_err()
        );

        // Another address with the token (a NAT gave a new one): that one counts, the earlier no longer.
        let moved = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        assert!(
            udp_binding(&moved, server, Some(&token))
                .await
                .get(attr::UP_TOKEN)
                .is_some()
        );
        up.send_to(&stun::channel_data(0x4001, b"old address"), server)
            .await
            .unwrap();
        assert!(agent.next(Duration::from_millis(300)).await.is_none());
        moved
            .send_to(&stun::channel_data(0x4001, b"new address"), server)
            .await
            .unwrap();
        let got = agent.next(WAIT).await.unwrap();
        assert_eq!(
            stun::parse_channel_data(&got),
            Some((0x4002, &b"new address"[..]))
        );

        // The viewer's connection ends: its token and address with it.
        drop(viewer);
        let start = Instant::now();
        while config.allocations.load(Ordering::Relaxed) != 1 {
            assert!(start.elapsed() < WAIT, "the allocation stayed");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let gone = udp_binding(&moved, server, Some(&token)).await;
        assert!(gone.get(attr::UP_TOKEN).is_none());
        moved
            .send_to(&stun::channel_data(0x4001, b"after"), server)
            .await
            .unwrap();
        assert!(agent.next(Duration::from_millis(300)).await.is_none());
    }

    /// A relay that does not want TCP gives no token (its TCP clients have no reason to send over UDP).
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn no_token_from_a_relay_that_does_not_want_tcp() {
        let (config, server) = start(false, (47700, 47709)).await;
        let mut viewer = TestClient::connect(server, &config, "viewer-pc").await;
        viewer.allocate().await;
        assert!(viewer.up_token.is_none());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn two_clients_over_tcp_relay_to_each_other_inside_the_server() {
        // A UDP port that is free, for both protocols (tried until one is).
        let (config, server) = loop {
            let port = std::net::UdpSocket::bind("127.0.0.1:0")
                .unwrap()
                .local_addr()
                .unwrap()
                .port();
            if std::net::TcpListener::bind(("127.0.0.1", port)).is_ok() {
                let config = TurnConfig::new(
                    SocketAddr::new(Ipv4Addr::LOCALHOST.into(), port),
                    Ipv4Addr::LOCALHOST.into(),
                    (47640, 47679),
                    false,
                    [5; 32],
                    0.0,
                )
                .preferring_tcp(true);
                break (
                    Arc::new(config),
                    SocketAddr::new(Ipv4Addr::LOCALHOST.into(), port),
                );
            }
        };
        tokio::spawn(serve(config.clone()));
        let start = Instant::now();
        while TcpStream::connect(server).await.is_err() {
            assert!(start.elapsed() < WAIT, "the server did not start");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }

        // Over TCP a Binding tells the TCP connection's address.
        let mut viewer = TestClient::connect(server, &config, "viewer-pc").await;
        let binding = Message::new(Class::Request, method::BINDING, id());
        viewer.send(binding.encode(None, true)).await;
        let mapped = viewer.answer().await.address(attr::XOR_MAPPED_ADDRESS);
        assert_eq!(mapped, Some(viewer.stream.local_addr().unwrap()));

        let mut agent = TestClient::connect(server, &config, "agent-pc").await;
        let viewer_relayed = viewer.allocate().await;
        let agent_relayed = agent.allocate().await;
        assert_ne!(viewer_relayed, agent_relayed);
        assert_eq!(
            viewer.bind(0x4001, agent_relayed).await.class,
            Class::Success
        );
        assert_eq!(
            agent.bind(0x4002, viewer_relayed).await.class,
            Class::Success
        );

        // A relay that prefers TCP relays only between its own allocations.
        let outside: SocketAddr = "203.0.113.9:5000".parse().unwrap();
        assert_eq!(agent.bind(0x4003, outside).await.error_code(), Some(403));
        let permission = agent
            .request(
                Message::new(Class::Request, method::CREATE_PERMISSION, id())
                    .with_address(attr::XOR_PEER_ADDRESS, outside),
            )
            .await;
        assert_eq!(permission.error_code(), Some(403));

        // ChannelData one way, a Send indication the other: each arrives on the receiver's own channel, inside.
        viewer.send(stun::channel_data(0x4001, b"picture")).await;
        let got = agent.next(WAIT).await.unwrap();
        assert_eq!(
            stun::parse_channel_data(&got),
            Some((0x4002, &b"picture"[..]))
        );
        let send = Message::new(Class::Indication, method::SEND, id())
            .with_address(attr::XOR_PEER_ADDRESS, viewer_relayed)
            .with(attr::DATA, b"input".to_vec());
        agent.send(send.encode(None, false)).await;
        let got = viewer.next(WAIT).await.unwrap();
        assert_eq!(
            stun::parse_channel_data(&got),
            Some((0x4001, &b"input"[..]))
        );
        assert_eq!(config.inside.load(Ordering::Relaxed), 12);
        assert_eq!(config.relayed.load(Ordering::Relaxed), 12);

        // Something that is not TURN: the connection is closed.
        let mut stranger = TcpStream::connect(server).await.unwrap();
        stranger.write_all(&[0x16, 3, 1, 2, 0, 1]).await.unwrap();
        let mut buffer = [0u8; 16];
        let closed = tokio::time::timeout(WAIT, stranger.read(&mut buffer)).await;
        assert!(matches!(closed, Ok(Ok(0) | Err(_))), "{closed:?}");

        // The viewer's connection ends: its allocation with it, and what the agent sends there goes nowhere.
        drop(viewer);
        let start = Instant::now();
        while config.allocations.load(Ordering::Relaxed) != 1 {
            assert!(start.elapsed() < WAIT, "the allocation stayed");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        agent.send(stun::channel_data(0x4002, b"late")).await;
        assert!(agent.next(Duration::from_millis(300)).await.is_none());
        assert_eq!(config.inside.load(Ordering::Relaxed), 12);
    }
}
