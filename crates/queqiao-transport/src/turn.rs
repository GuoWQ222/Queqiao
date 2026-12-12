//! A TURN client (RFC 8656) for the network thread, sans-IO like str0m: it never touches the socket, it
//! takes the packets that came from the TURN server and the packets str0m wants to send from the relayed
//! address, and produces the datagrams to send to the server (`take_outbox`) and the time it next needs to
//! run (`next_deadline`).
//!
//! It allocates a relayed address (long-term credentials from queqiao-server), binds a channel to each peer
//! the first time something is sent there (which also gives the peer permission to send back), uses Send
//! indications until the channel is bound and ChannelData after, and refreshes the allocation and the
//! channels before they expire.

use std::collections::{HashMap, HashSet};
use std::net::SocketAddr;
use std::time::{Duration, Instant};

use queqiao_core::stun::{self, Class, Message, attr, method};

use crate::turn_tcp::TcpShim;

/// A TURN server and the credentials for it.
#[derive(Clone, Debug)]
pub struct TurnServer {
    pub address: SocketAddr,
    pub username: String,
    pub password: String,
    /// The relay's name from the account server ("shanghai"), for the session window; empty when unknown.
    pub name: String,
    /// Reached over TCP (`TurnAccess::tcp`, [`crate::turn_tcp`]).
    pub tcp: bool,
}

/// The STUN and TURN servers for a session: from queqiao-server, or none for a direct connection.
#[derive(Clone, Debug, Default)]
pub struct IceServers {
    pub stun: Option<SocketAddr>,
    /// The relay to use (the server chose the one nearest to both ends with room to spare).
    pub turn: Option<TurnServer>,
    /// Other relays in order, tried when `turn` does not answer while the candidates are gathered.
    pub backups: Vec<TurnServer>,
    /// Punching as the server set it (punching on, no limit, no reports from a server before it).
    pub punch: queqiao_core::account::PunchSettings,
    /// STUN servers on one carrier's addresses each (`ServerMessage::IceServers::carrier_stun`): each may see this PC
    /// at another public address (its line on that carrier), offered as a candidate of its own.
    pub carrier_stun: Vec<SocketAddr>,
    /// Public UDP relay endpoints already advertised for RTT measurement.
    /// Binding only, after SDP. Never used for gathering or TURN allocations.
    pub supplementary_stun: Vec<SocketAddr>,
}

impl IceServers {
    /// Puts the relay `wanted` first (by its name, or its IP address), the others after it in the server's order: its
    /// name (or address), or None when the session was not given it (the order stays).
    pub fn put_first(&mut self, wanted: &str) -> Option<String> {
        let mut all: Vec<TurnServer> = self.turn.take().into_iter().collect();
        all.append(&mut self.backups);
        let at = all.iter().position(|server| {
            server.name.eq_ignore_ascii_case(wanted) || server.address.ip().to_string() == wanted
        });
        let found = at.map(|at| {
            let server = all.remove(at);
            let shown = if server.name.is_empty() {
                server.address.to_string()
            } else {
                server.name.clone()
            };
            all.insert(0, server);
            shown
        });
        let mut all = all.into_iter();
        self.turn = all.next();
        self.backups = all.collect();
        found
    }
}

/// First retransmission after 250 ms, then doubling, five tries (about 7.75 s in all).
const FIRST_RTO: Duration = Duration::from_millis(250);
const MAX_TRIES: u32 = 5;
/// Permissions last 300 s and channel bindings 600 s on the server: renew both (one ChannelBind) every 240 s.
const CHANNEL_RENEW: Duration = Duration::from_secs(240);
/// The allocation's requested lifetime, and how long before its end it is refreshed.
const LIFETIME_SECONDS: u32 = 600;
const REFRESH_EARLY: Duration = Duration::from_secs(60);
const FIRST_CHANNEL: u16 = 0x4000;
const LAST_CHANNEL: u16 = 0x4FFF;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Request {
    Allocate,
    Refresh,
    Deallocate,
    ChannelBind(SocketAddr),
}

struct Pending {
    request: Request,
    bytes: Vec<u8>,
    sent: Instant,
    tries: u32,
}

impl Pending {
    fn due(&self) -> Instant {
        self.sent + FIRST_RTO * 2u32.pow(self.tries - 1)
    }
}

struct Channel {
    number: u16,
    bound: bool,
    renew_at: Instant,
}

/// What a packet from the TURN server was.
pub(crate) enum Incoming {
    /// Data a peer sent to our relayed address.
    Data { peer: SocketAddr, payload: Vec<u8> },
    /// A response or anything else, handled here.
    Handled,
}

pub(crate) struct TurnClient {
    /// Where its datagrams go and come from: the relay, or the shim to it over TCP.
    pub server: SocketAddr,
    /// The relay's own address (for the notes).
    pub remote: SocketAddr,
    /// The connection to the relay, when over TCP.
    shim: Option<TcpShim>,
    pub same_node_only: bool,
    /// The relay's name (TurnServer::name).
    pub name: String,
    username: String,
    password: String,
    realm: String,
    nonce: Vec<u8>,
    key: Option<[u8; 16]>,
    /// Our address on the TURN server, once allocated.
    pub relayed: Option<SocketAddr>,
    /// Our public address as the TURN server saw it.
    pub mapped: Option<SocketAddr>,
    /// Why the relay does not work, if it does not.
    pub failure: Option<String>,
    refresh_at: Option<Instant>,
    pending: HashMap<[u8; 12], Pending>,
    channels: HashMap<SocketAddr, Channel>,
    peers: HashMap<u16, SocketAddr>,
    next_channel: u16,
    outbox: Vec<Vec<u8>>,
    /// What happened that a report should show (channels bound, errors, first data per peer).
    notes: Vec<String>,
    heard_from: Vec<SocketAddr>,
    /// Peers the server refused to relay to (403): never asked for again, nothing sent there.
    refused: HashSet<SocketAddr>,
    /// Over TCP: whether the notes last said the data goes to the relay over UDP (TcpShim::sending_udp).
    sending_udp: bool,
    receiving_udp: bool,
    tcp_paths: (
        queqiao_core::relay_path::TcpPath,
        queqiao_core::relay_path::TcpPath,
    ),
}

impl TurnClient {
    /// A client that starts by asking for an allocation (the first datagram is in the outbox).
    pub fn new(server: &TurnServer, now: Instant) -> TurnClient {
        let mut client = TurnClient {
            server: server.address,
            remote: server.address,
            shim: None,
            same_node_only: server.tcp,
            name: server.name.clone(),
            username: server.username.clone(),
            password: server.password.clone(),
            realm: String::new(),
            nonce: Vec::new(),
            key: None,
            relayed: None,
            mapped: None,
            failure: None,
            refresh_at: None,
            pending: HashMap::new(),
            channels: HashMap::new(),
            peers: HashMap::new(),
            next_channel: FIRST_CHANNEL,
            outbox: Vec::new(),
            notes: Vec::new(),
            heard_from: Vec::new(),
            refused: HashSet::new(),
            sending_udp: false,
            receiving_udp: false,
            tcp_paths: Default::default(),
        };
        client.request(Request::Allocate, now);
        client
    }

    /// Start both transports on the same node. The ordering is the node's legacy preference
    /// until the allocations negotiate their capabilities.
    pub fn race(server: &TurnServer, owner: SocketAddr, now: Instant) -> Vec<TurnClient> {
        let mut udp = Self::new(server, now);
        if queqiao_core::forced("tcp").as_deref() == Some("off") {
            return vec![udp];
        }
        let shim = match TcpShim::start(server.address, owner) {
            Ok(shim) => shim,
            Err(error) => {
                udp.notes.push(format!(
                    "TURN over TCP to {}: {error}; over UDP",
                    server.address
                ));
                return vec![udp];
            }
        };
        let mut tcp = Self::new(server, now);
        tcp.server = shim.local;
        tcp.shim = Some(shim);
        if server.tcp {
            vec![tcp, udp]
        } else {
            vec![udp, tcp]
        }
    }

    /// Whether it reaches the relay over TCP.
    pub fn over_tcp(&self) -> bool {
        self.shim.is_some()
    }

    pub fn media_trouble(&self, upload: bool) {
        if let Some(shim) = &self.shim {
            shim.media_trouble(upload);
        }
    }

    pub fn adaptive(&self) -> bool {
        self.shim.as_ref().is_some_and(TcpShim::adaptive)
    }

    pub fn media_transport(&self) -> &'static str {
        if !self.over_tcp() {
            return "UDP";
        }
        match (self.sending_udp, self.receiving_udp) {
            (true, true) => "UDP",
            (true, false) => "↑UDP ↓TCP",
            (false, true) => "↑TCP ↓UDP",
            (false, false) => "TCP",
        }
    }

    pub fn take_outbox(&mut self) -> Vec<Vec<u8>> {
        std::mem::take(&mut self.outbox)
    }

    pub fn take_notes(&mut self) -> Vec<String> {
        std::mem::take(&mut self.notes)
    }

    fn heard(&mut self, peer: SocketAddr) {
        if !self.heard_from.contains(&peer) {
            self.heard_from.push(peer);
            self.notes.push(format!("TURN: first data from {peer}"));
        }
    }

    /// Sends `payload` to `peer` through the relay.
    pub fn send(&mut self, peer: SocketAddr, payload: &[u8], now: Instant) {
        // ICE also tries pairs the server will not relay (for example to the other side's host address on
        // a private network): after the first refusal they are dropped here.
        if self.relayed.is_none() || self.refused.contains(&peer) {
            return;
        }
        if !self.channels.contains_key(&peer) && self.next_channel <= LAST_CHANNEL {
            let number = self.next_channel;
            self.next_channel += 1;
            self.channels.insert(
                peer,
                Channel {
                    number,
                    bound: false,
                    renew_at: now + CHANNEL_RENEW,
                },
            );
            self.peers.insert(number, peer);
            self.request(Request::ChannelBind(peer), now);
        }
        match self.channels.get(&peer) {
            Some(channel) if channel.bound => self
                .outbox
                .push(stun::channel_data(channel.number, payload)),
            _ => {
                let send = Message::new(Class::Indication, method::SEND, transaction())
                    .with_address(attr::XOR_PEER_ADDRESS, peer)
                    .with(attr::DATA, payload);
                self.outbox.push(send.encode(None, false));
            }
        }
    }

    /// A datagram that came from the TURN server.
    pub fn handle(&mut self, packet: &[u8], now: Instant) -> Incoming {
        if let Some((number, payload)) = stun::parse_channel_data(packet) {
            return match self.peers.get(&number).copied() {
                Some(peer) => {
                    self.heard(peer);
                    Incoming::Data {
                        peer,
                        payload: payload.to_vec(),
                    }
                }
                None => Incoming::Handled,
            };
        }
        let Some(message) = Message::decode(packet) else {
            return Incoming::Handled;
        };
        if message.class == Class::Indication && message.method == method::DATA {
            return match (
                message.address(attr::XOR_PEER_ADDRESS),
                message.get(attr::DATA),
            ) {
                (Some(peer), Some(data)) => {
                    self.heard(peer);
                    Incoming::Data {
                        peer,
                        payload: data.to_vec(),
                    }
                }
                _ => Incoming::Handled,
            };
        }
        let Some(pending) = self.pending.remove(&message.transaction) else {
            return Incoming::Handled;
        };
        // Once we have a key, a success must prove it knows it (anyone could send a forged one).
        if message.class == Class::Success
            && let Some(key) = self.key
            && !stun::check_integrity(packet, &key)
        {
            self.pending.insert(message.transaction, pending);
            return Incoming::Handled;
        }
        match (pending.request, message.class) {
            (request, Class::Error) => self.on_error(request, &message, now),
            (Request::Allocate, Class::Success) => {
                self.relayed = message.address(attr::XOR_RELAYED_ADDRESS);
                if let Some(shim) = &self.shim
                    && self.relayed.is_some()
                    && self.key.is_some()
                    && message.get(attr::PATH_PROBE) == Some(&[][..])
                    && let Some(token) = message.get(attr::UP_TOKEN).and_then(|v| v.try_into().ok())
                {
                    if message.get(attr::PATH_STREAM) == Some(&[][..])
                        && let Some(key) = self.key
                    {
                        shim.enable_streams(key);
                    }
                    shim.enable_directions(token);
                }
                // Over TCP the relay saw the TCP connection's address, no use for UDP.
                if self.shim.is_none() {
                    self.mapped = message.address(attr::XOR_MAPPED_ADDRESS);
                }
                if self.relayed.is_none() {
                    self.failure = Some("the TURN server gave no relayed address".into());
                }
                self.refresh_at = Some(now + refresh_after(message.u32(attr::LIFETIME)));
            }
            (Request::Refresh, Class::Success) => {
                self.refresh_at = Some(now + refresh_after(message.u32(attr::LIFETIME)));
            }
            (Request::ChannelBind(peer), Class::Success) => {
                if let Some(channel) = self.channels.get_mut(&peer) {
                    if !channel.bound {
                        self.notes.push(format!(
                            "TURN: channel 0x{:04X} to {peer} bound",
                            channel.number
                        ));
                    }
                    channel.bound = true;
                    channel.renew_at = now + CHANNEL_RENEW;
                }
            }
            _ => {}
        }
        Incoming::Handled
    }

    /// Retransmissions, the allocation refresh and channel renewals that are due.
    pub fn poll(&mut self, now: Instant) {
        if let Some(paths) = self.shim.as_ref().map(TcpShim::tcp_paths)
            && self.tcp_paths != paths
        {
            self.tcp_paths = paths;
            self.notes.push(format!(
                "TURN: TCP stream selection: upload {:?}, download {:?}",
                paths.0, paths.1
            ));
        }
        if let Some(sending_udp) = self.shim.as_ref().map(TcpShim::sending_udp)
            && sending_udp != self.sending_udp
        {
            self.sending_udp = sending_udp;
            self.notes.push(
                if sending_udp {
                    "TURN: data to the relay goes over UDP now"
                } else {
                    "TURN: data to the relay goes over TCP again"
                }
                .into(),
            );
        }
        if let Some(down) = self.shim.as_ref().map(TcpShim::receiving_udp)
            && self.receiving_udp != down
        {
            self.receiving_udp = down;
            self.notes.push(format!(
                "TURN: data from the relay goes over {} now",
                if down { "UDP" } else { "TCP" }
            ));
        }
        if self.failure.is_none()
            && let Some(why) = self.shim.as_ref().and_then(TcpShim::failure)
        {
            self.failure = Some(why);
        }
        if self.failure.is_some() {
            return;
        }
        let due: Vec<[u8; 12]> = self
            .pending
            .iter()
            .filter(|(_, pending)| now >= pending.due())
            .map(|(transaction, _)| *transaction)
            .collect();
        for transaction in due {
            let Some(pending) = self.pending.get_mut(&transaction) else {
                continue;
            };
            if pending.tries < MAX_TRIES {
                pending.tries += 1;
                pending.sent = now;
                self.outbox.push(pending.bytes.clone());
                continue;
            }
            let request = pending.request;
            self.pending.remove(&transaction);
            match request {
                Request::Allocate | Request::Refresh => {
                    self.failure =
                        Some(format!("the TURN server at {} did not answer", self.remote));
                }
                Request::ChannelBind(peer) => {
                    self.notes
                        .push(format!("TURN: no answer to the channel bind for {peer}"));
                    self.forget_channel(peer);
                }
                Request::Deallocate => {}
            }
        }
        if self.refresh_at.is_some_and(|at| now >= at) {
            self.refresh_at = None;
            self.request(Request::Refresh, now);
        }
        let renew: Vec<SocketAddr> = self
            .channels
            .iter()
            .filter(|(_, channel)| now >= channel.renew_at)
            .map(|(peer, _)| *peer)
            .collect();
        for peer in renew {
            if let Some(channel) = self.channels.get_mut(&peer) {
                channel.renew_at = now + CHANNEL_RENEW;
            }
            self.request(Request::ChannelBind(peer), now);
        }
    }

    pub fn next_deadline(&self) -> Option<Instant> {
        if self.failure.is_some() {
            return None;
        }
        let pending = self.pending.values().map(Pending::due);
        let channels = self.channels.values().map(|channel| channel.renew_at);
        pending.chain(channels).chain(self.refresh_at).min()
    }

    /// Gives the allocation back (best effort: one datagram, no retries).
    pub fn close(&mut self, now: Instant) {
        if self.relayed.take().is_some() {
            self.request(Request::Deallocate, now);
        }
    }

    fn request(&mut self, request: Request, now: Instant) {
        let id = transaction();
        let message = match request {
            Request::Allocate => Message::new(Class::Request, method::ALLOCATE, id)
                .with(attr::REQUESTED_TRANSPORT, stun::TRANSPORT_UDP)
                .with(attr::LIFETIME, LIFETIME_SECONDS.to_be_bytes()),
            Request::Refresh => Message::new(Class::Request, method::REFRESH, id)
                .with(attr::LIFETIME, LIFETIME_SECONDS.to_be_bytes()),
            Request::Deallocate => Message::new(Class::Request, method::REFRESH, id)
                .with(attr::LIFETIME, 0u32.to_be_bytes()),
            Request::ChannelBind(peer) => {
                let Some(number) = self.channels.get(&peer).map(|channel| channel.number) else {
                    return;
                };
                let [high, low] = number.to_be_bytes();
                Message::new(Class::Request, method::CHANNEL_BIND, id)
                    .with(attr::CHANNEL_NUMBER, [high, low, 0, 0])
                    .with_address(attr::XOR_PEER_ADDRESS, peer)
            }
        };
        let message = if request == Request::Allocate && self.over_tcp() {
            message
                .with(attr::PATH_PROBE, [])
                .with(attr::PATH_STREAM, [])
        } else {
            message
        };
        let bytes = match self.key {
            Some(key) => message
                .with(attr::USERNAME, self.username.as_bytes())
                .with(attr::REALM, self.realm.as_bytes())
                .with(attr::NONCE, self.nonce.clone())
                .encode(Some(&key), true),
            None => message.encode(None, true),
        };
        self.outbox.push(bytes.clone());
        if request != Request::Deallocate {
            self.pending.insert(
                id,
                Pending {
                    request,
                    bytes,
                    sent: now,
                    tries: 1,
                },
            );
        }
    }

    fn on_error(&mut self, request: Request, message: &Message, now: Instant) {
        let code = message.error_code().unwrap_or(0);
        // 401 the first time (credentials needed) or 438 at any time (a new nonce): take the server's realm
        // and nonce and send the request again.
        if (code == 401 && self.key.is_none()) || code == 438 {
            if let Some(realm) = message.text(attr::REALM) {
                self.realm = realm;
            }
            if let Some(nonce) = message.get(attr::NONCE) {
                self.nonce = nonce.to_vec();
            }
            self.key = Some(stun::long_term_key(
                &self.username,
                &self.realm,
                &self.password,
            ));
            self.request(request, now);
            return;
        }
        if let (Request::ChannelBind(peer), 403) = (request, code) {
            self.notes.push(format!(
                "TURN: the server does not relay to {peer} (403); that pair is left to direct ICE"
            ));
            self.refused.insert(peer);
            self.forget_channel(peer);
            return;
        }
        self.notes
            .push(format!("TURN: {request:?} answered with error {code}"));
        let reason = match code {
            401 => "the relay credentials were refused".to_string(),
            403 => "the TURN server does not relay to that address".to_string(),
            486 => "too many relay allocations for this device".to_string(),
            508 => "the TURN server has no relay ports left".to_string(),
            _ => format!("TURN error {code}"),
        };
        match request {
            Request::Allocate | Request::Refresh => self.failure = Some(reason),
            Request::ChannelBind(peer) => self.forget_channel(peer),
            Request::Deallocate => {}
        }
    }

    fn forget_channel(&mut self, peer: SocketAddr) {
        if let Some(channel) = self.channels.remove(&peer) {
            self.peers.remove(&channel.number);
        }
    }
}

fn refresh_after(lifetime: Option<u32>) -> Duration {
    let lifetime = Duration::from_secs(u64::from(lifetime.unwrap_or(LIFETIME_SECONDS)));
    lifetime
        .saturating_sub(REFRESH_EARLY)
        .max(Duration::from_secs(30))
}

/// A random STUN transaction id.
pub(crate) fn transaction() -> [u8; 12] {
    let mut id = [0u8; 12];
    getrandom::fill(&mut id).expect("the system random number generator");
    id
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The relay chosen (the viewer's choice of relay server, by name; the test switch, by name or address) comes
    /// first, the others after it in the server's order; one the session was not given changes nothing.
    #[test]
    fn the_chosen_relay_comes_first() {
        let relay = |last: u8, name: &str| TurnServer {
            address: format!("198.51.100.{last}:3478").parse().unwrap(),
            username: String::new(),
            password: String::new(),
            name: name.into(),
            tcp: false,
        };
        let mut servers = IceServers {
            turn: Some(relay(1, "beijing")),
            backups: vec![relay(2, "shanghai"), relay(3, "los-angeles-1")],
            ..IceServers::default()
        };
        let order = |servers: &IceServers| -> Vec<String> {
            servers
                .turn
                .iter()
                .chain(&servers.backups)
                .map(|server| server.name.clone())
                .collect()
        };
        assert_eq!(
            servers.put_first("los-angeles-1").as_deref(),
            Some("los-angeles-1")
        );
        assert_eq!(order(&servers), ["los-angeles-1", "beijing", "shanghai"]);
        assert_eq!(
            servers.put_first("198.51.100.2").as_deref(),
            Some("shanghai")
        );
        assert_eq!(order(&servers), ["shanghai", "los-angeles-1", "beijing"]);
        assert_eq!(servers.put_first("chengdu"), None);
        assert_eq!(order(&servers), ["shanghai", "los-angeles-1", "beijing"]);
        let mut none = IceServers::default();
        assert_eq!(none.put_first("beijing"), None);
        assert!(none.turn.is_none() && none.backups.is_empty());
    }

    /// Plays the TURN server's part for one allocation and one channel.
    #[test]
    fn allocates_with_credentials_binds_a_channel_and_relays() {
        let server = TurnServer {
            address: "198.51.100.1:3478".parse().unwrap(),
            username: "1999999999:device".into(),
            password: "secret".into(),
            name: String::new(),
            tcp: false,
        };
        let now = Instant::now();
        let mut client = TurnClient::new(&server, now);
        // 1. The first Allocate has no credentials; the server answers 401 with realm and nonce.
        let first = Message::decode(&client.take_outbox()[0]).unwrap();
        assert_eq!(
            (first.method, first.has_integrity),
            (method::ALLOCATE, false)
        );
        let challenge = first
            .reply(Class::Error)
            .with_error(401, "Unauthorized")
            .with(attr::REALM, "queqiao")
            .with(attr::NONCE, "n1");
        client.handle(&challenge.encode(None, true), now);
        // 2. The second carries them; the server checks and allocates.
        let second_bytes = client.take_outbox().remove(0);
        let second = Message::decode(&second_bytes).unwrap();
        let key = stun::long_term_key("1999999999:device", "queqiao", "secret");
        assert!(stun::check_integrity(&second_bytes, &key));
        assert_eq!(
            second.text(attr::USERNAME).as_deref(),
            Some("1999999999:device")
        );
        let relayed: SocketAddr = "198.51.100.1:47200".parse().unwrap();
        let mapped: SocketAddr = "203.0.113.5:61000".parse().unwrap();
        let success = second
            .reply(Class::Success)
            .with_address(attr::XOR_RELAYED_ADDRESS, relayed)
            .with_address(attr::XOR_MAPPED_ADDRESS, mapped)
            .with(attr::LIFETIME, 600u32.to_be_bytes());
        // A success without the key is ignored; with it, the allocation is ours.
        client.handle(&success.encode(None, true), now);
        assert_eq!(client.relayed, None);
        client.handle(&success.encode(Some(&key), true), now);
        assert_eq!(
            (client.relayed, client.mapped),
            (Some(relayed), Some(mapped))
        );
        // 3. Sending to a peer: ChannelBind plus a Send indication; ChannelData once bound.
        let peer: SocketAddr = "192.0.2.7:5000".parse().unwrap();
        client.send(peer, b"hello", now);
        let out = client.take_outbox();
        let bind = Message::decode(&out[0]).unwrap();
        assert_eq!(bind.method, method::CHANNEL_BIND);
        assert_eq!(bind.address(attr::XOR_PEER_ADDRESS), Some(peer));
        assert_eq!(
            Message::decode(&out[1]).unwrap().get(attr::DATA),
            Some(&b"hello"[..])
        );
        client.handle(&bind.reply(Class::Success).encode(Some(&key), true), now);
        client.send(peer, b"again", now);
        assert_eq!(
            stun::parse_channel_data(&client.take_outbox()[0]),
            Some((FIRST_CHANNEL, &b"again"[..]))
        );
        // 4. What the peer sends comes back on the channel.
        match client.handle(&stun::channel_data(FIRST_CHANNEL, b"reply"), now) {
            Incoming::Data {
                peer: from,
                payload,
            } => assert_eq!((from, payload.as_slice()), (peer, &b"reply"[..])),
            Incoming::Handled => panic!("channel data not delivered"),
        }
        // 5. A peer the server refuses (403) is not asked for again, and nothing is sent to it.
        let private: SocketAddr = "10.1.2.3:6000".parse().unwrap();
        client.send(private, b"check", now);
        let out = client.take_outbox();
        let refused_bind = Message::decode(&out[0]).unwrap();
        assert_eq!(refused_bind.method, method::CHANNEL_BIND);
        client.handle(
            &refused_bind
                .reply(Class::Error)
                .with_error(403, "Forbidden")
                .encode(None, true),
            now,
        );
        client.send(private, b"check again", now);
        assert!(
            client.take_outbox().is_empty(),
            "nothing more for a refused peer"
        );
        // 6. Timers: the channel renewal comes first (240 s), then the allocation refresh (540 s).
        assert_eq!(client.next_deadline(), Some(now + CHANNEL_RENEW));
        client.poll(now + Duration::from_secs(541));
        let renewals: Vec<u16> = client
            .take_outbox()
            .iter()
            .map(|d| Message::decode(d).unwrap().method)
            .collect();
        assert!(renewals.contains(&method::REFRESH) && renewals.contains(&method::CHANNEL_BIND));
    }
}
