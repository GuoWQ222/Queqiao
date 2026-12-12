//! Supplementary STUN and per-pair diagnostics on the session's existing sockets.
//! ICE alone verifies and nominates candidate pairs. No packet from a peer can
//! choose a probe server, and discovery never waits on the media thread.

use std::collections::{HashMap, HashSet, VecDeque};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::time::{Duration, Instant};

use queqiao_core::stun::{self, Class, Message, attr, method};
use str0m::{Candidate, CandidateKind};

use crate::{IceServers, interfaces::public_address, turn::transaction};

pub(crate) const CAPABILITY: &str = "a=x-queqiao-direct-trickle:1";
const MAX_NEW: usize = 24;
const MAX_SERVERS: usize = 32;
const BATCH: usize = 4;
const MAX_PAIRS: usize = 128;
const FIRST_CHECK: Duration = Duration::from_millis(500);
const BATCH_INTERVAL: Duration = Duration::from_millis(750);
const REPLY_WINDOW: Duration = Duration::from_secs(2);
const RETRY_AFTER: Duration = Duration::from_millis(2500);

// Rank only configured addresses. Prefer long common prefixes, then
// destinations that have not already been used during gathering.
fn common_prefix(a: Ipv4Addr, b: Ipv4Addr) -> u32 {
    (u32::from(a) ^ u32::from(b)).leading_zeros()
}

fn ranked_servers(servers: &IceServers, peers: &[Ipv4Addr]) -> Vec<SocketAddr> {
    let mut ranked = Vec::new();
    let mut seen = HashSet::new();
    let previous: HashSet<_> = crate::gather::nat_servers(servers)
        .iter()
        .chain(&servers.carrier_stun)
        .map(SocketAddr::ip)
        .collect();
    let peers = &peers[..peers.len().min(16)];
    let configured = servers
        .carrier_stun
        .iter()
        .copied()
        .chain(servers.stun.filter(|addr| {
            !servers
                .turn
                .iter()
                .chain(&servers.backups)
                .any(|r| r.tcp && r.address == *addr)
        }))
        .chain(
            servers
                .turn
                .iter()
                .chain(&servers.backups)
                .filter(|r| !r.tcp)
                .map(|r| r.address),
        )
        .chain(servers.supplementary_stun.iter().copied());
    for server in configured {
        let IpAddr::V4(ip) = server.ip() else {
            continue;
        };
        if server.port() == 0 || !public_address(ip.into()) || !seen.insert(ip) {
            continue;
        }
        let score = peers
            .iter()
            .map(|&peer| common_prefix(ip, peer))
            .max()
            .unwrap_or_default();
        ranked.push((
            (score >= 12, !previous.contains(&server.ip()), score),
            server,
        ));
    }
    ranked.sort_by_key(|v| std::cmp::Reverse(v.0));
    ranked
        .into_iter()
        .take(MAX_SERVERS)
        .map(|(_, s)| s)
        .collect()
}

fn generation(sdp: &str) -> Option<String> {
    let mut lines = sdp.lines().take_while(|l| !l.starts_with("m="));
    if !lines.any(|l| l.trim_end() == CAPABILITY) {
        return None;
    }
    let ufrag = sdp.lines().find_map(|l| l.strip_prefix("a=ice-ufrag:"))?;
    (!ufrag.is_empty() && ufrag.len() <= 256 && !ufrag.contains(char::is_whitespace))
        .then(|| ufrag.to_owned())
}

#[derive(Default)]
pub(crate) struct Direct {
    remote: Option<String>,
    locals: Vec<SocketAddr>,
    peers: Vec<Ipv4Addr>,
    servers: Option<Vec<SocketAddr>>,
    send_errors: u8,
    next: Option<Instant>,
    deferred: VecDeque<Candidate>,
    release: Option<Instant>,
    cursor: usize,
    retry: bool,
    pending: Vec<Probe>,
    answered: HashSet<(SocketAddr, SocketAddr)>,
    published: HashSet<SocketAddr>,
    new_count: usize,
    added: HashSet<SocketAddr>,
    initial: HashSet<SocketAddr>,
    reflected: HashSet<SocketAddr>,
    pairs: HashMap<(SocketAddr, SocketAddr), u8>,
    requests: VecDeque<([u8; 12], SocketAddr, SocketAddr)>,
}

pub(crate) struct Probe {
    pub local: SocketAddr,
    pub server: SocketAddr,
    id: [u8; 12],
    deadline: Instant,
}

impl Probe {
    pub fn packet(&self) -> Vec<u8> {
        Message::new(Class::Request, method::BINDING, self.id).encode(None, true)
    }
}

impl Direct {
    pub fn new(relay_only: bool, remote_sdp: &str, candidates: &[Candidate], now: Instant) -> Self {
        if relay_only {
            return Self::default();
        }
        let initial: HashSet<_> = ["host", "srflx"]
            .iter()
            .flat_map(|kind| crate::peer::candidates_of(remote_sdp, Some(kind)))
            .collect();
        let mut peers: Vec<_> = initial
            .iter()
            .filter_map(|s| match s.ip() {
                IpAddr::V4(ip) if public_address(ip.into()) => Some(ip),
                _ => None,
            })
            .collect();
        peers.sort_unstable();
        peers.dedup();
        let locals: Vec<_> = candidates
            .iter()
            .filter(|c| {
                c.kind() == CandidateKind::Host
                    && c.addr().is_ipv4()
                    && !c.addr().ip().is_loopback()
                    && !c.addr().ip().is_unspecified()
            })
            .map(Candidate::addr)
            .collect();
        let remote = generation(remote_sdp);
        let next =
            (remote.is_some() && !locals.is_empty() && initial.iter().any(SocketAddr::is_ipv4))
                .then_some(now + FIRST_CHECK);
        Self {
            remote,
            locals,
            initial,
            reflected: crate::peer::candidates_of(remote_sdp, Some("srflx"))
                .into_iter()
                .filter(|a| valid(*a))
                .collect(),
            peers,
            next,
            published: candidates.iter().map(Candidate::addr).collect(),
            ..Self::default()
        }
    }

    // Keep the signed SDP untouched. Feed ICE one address of each direct kind
    // and the relays first on crowded links, then trickle the rest locally.
    // This also works when the peer only understands ordinary SDP.
    pub fn prepare(
        relay_only: bool,
        sdp: &str,
        candidates: &[Candidate],
        now: Instant,
    ) -> (Self, String) {
        let mut state = Self::new(relay_only, sdp, candidates, now);
        if relay_only || state.initial.len() <= 4 || crate::peer::relayed_candidates(sdp).is_empty()
        {
            return (state, sdp.to_owned());
        }
        let mut kinds = HashMap::new();
        let mut delayed = HashSet::new();
        let early = sdp
            .split_inclusive('\n')
            .filter(|line| {
                let Some(raw) = line.trim_end().strip_prefix("a=candidate:") else {
                    return true;
                };
                let Ok(c) = Candidate::from_sdp_string(&format!("candidate:{raw}")) else {
                    return true;
                };
                if c.proto() != str0m::net::Protocol::Udp
                    || !matches!(
                        c.kind(),
                        CandidateKind::Host | CandidateKind::ServerReflexive
                    )
                {
                    return true;
                }
                if *kinds
                    .entry((c.kind(), c.addr().is_ipv6()))
                    .or_insert(c.addr())
                    != c.addr()
                {
                    if delayed.insert(c.addr()) {
                        state.deferred.push_back(c);
                    }
                    return false;
                }
                true
            })
            .collect();
        if !state.deferred.is_empty() {
            state.release = Some(now + Duration::from_millis(1200));
        }
        (state, early)
    }

    pub fn release_one(&mut self, now: Instant) -> Option<Candidate> {
        if self.release? > now {
            return None;
        }
        let c = self.deferred.pop_front()?;
        self.release = (!self.deferred.is_empty()).then_some(now + Duration::from_millis(120));
        Some(c)
    }
    pub fn next(&self) -> Option<Instant> {
        self.next.into_iter().chain(self.release).min()
    }

    pub fn send_failure(&mut self, stage: &str, error: &std::io::Error) -> Option<String> {
        if self.send_errors >= 3 {
            return None;
        }
        self.send_errors += 1;
        Some(format!("direct UDP {stage}: local send failed ({error})"))
    }

    pub fn server_count(&self) -> usize {
        self.servers.as_ref().map_or(0, Vec::len)
    }

    /// Summarize the best configured match without disclosing either address.
    pub fn coverage(&self) -> String {
        let best = self
            .servers
            .iter()
            .flatten()
            .filter_map(|s| match s.ip() {
                IpAddr::V4(ip) => Some(ip),
                _ => None,
            })
            .flat_map(|ip| self.peers.iter().map(move |&peer| common_prefix(ip, peer)))
            .max();
        match best {
            Some(n) => format!("best common IPv4 prefix /{n}"),
            None => "no comparable IPv4 addresses".to_owned(),
        }
    }

    pub fn due(&mut self, now: Instant, config: &IceServers) -> &[Probe] {
        if self.next.is_none_or(|at| now < at) {
            return &[];
        }
        let servers = self
            .servers
            .get_or_insert_with(|| ranked_servers(config, &self.peers));
        // Batches overlap in time. Accept late replies from earlier batches,
        // but return only this batch to the sender.
        self.pending.retain(|p| p.deadline >= now);
        let first = self.pending.len();
        let mut count = 0;
        while self.cursor < servers.len() && count < BATCH {
            let server = servers[self.cursor];
            self.cursor += 1;
            let before = self.pending.len();
            for &local in &self.locals {
                if self.retry && self.answered.contains(&(local, server)) {
                    continue;
                }
                self.pending.push(Probe {
                    local,
                    server,
                    id: transaction(),
                    deadline: now + REPLY_WINDOW,
                });
            }
            count += usize::from(self.pending.len() > before);
        }
        self.next = if self.cursor < servers.len() {
            Some(now + BATCH_INTERVAL)
        } else if self.retry || servers.is_empty() {
            None
        } else {
            // Give even the last batch its full reply window before retrying
            // missing socket/server pairs once. Responsive pairs are done.
            self.retry = true;
            self.cursor = 0;
            Some(now + RETRY_AFTER)
        };
        &self.pending[first..]
    }

    // Bind a reply to the exact transaction, socket, configured destination
    // and generation. Never promote the source of an arbitrary UDP datagram.
    pub fn mapped(
        &mut self,
        local: SocketAddr,
        from: SocketAddr,
        bytes: &[u8],
        now: Instant,
    ) -> Option<SocketAddr> {
        if self.pending.is_empty() || !stun::is_stun(bytes) {
            return None;
        }
        let i = self.pending.iter().position(|p| {
            p.local == local
                && p.server == from
                && p.deadline >= now
                && bytes.get(8..20) == Some(p.id.as_slice())
        })?;
        let reply = Message::decode(bytes)?;
        if reply.method != method::BINDING || reply.class != Class::Success {
            return None;
        }
        let addr = reply.address(attr::XOR_MAPPED_ADDRESS)?;
        self.pending.swap_remove(i);
        if valid(addr) {
            self.answered.insert((local, from));
            if self.answered.len() == self.server_count() * self.locals.len() {
                self.next = None;
            }
        }
        Some(addr)
    }

    pub fn publish(&mut self, addr: SocketAddr) -> bool {
        if self.remote.is_some()
            && self.new_count < MAX_NEW
            && valid(addr)
            && self.published.insert(addr)
        {
            self.new_count += 1;
            if self.new_count == MAX_NEW {
                self.next = None;
            }
            return true;
        }
        false
    }

    // A compact endpoint instead of arbitrary SDP: the peer cannot supply a
    // protocol, candidate priority, related address or another candidate type.
    pub fn remote_candidate(&mut self, body: &str, known: &[SocketAddr]) -> Option<Candidate> {
        if body.len() > 320 || self.added.len() >= MAX_NEW {
            return None;
        }
        let (ufrag, text) = body.split_once('\n')?;
        if Some(ufrag) != self.remote.as_deref() {
            return None;
        }
        let addr: SocketAddr = text.parse().ok()?;
        if !valid(addr) || known.contains(&addr) || !self.added.insert(addr) {
            return None;
        }
        Candidate::server_reflexive(addr, addr, "udp").ok()
    }

    /// Only reuse an outgoing ICE check on a retained local socket and an exact
    /// public mapping from this generation. A host, relay or learned source alone
    /// never creates an additional retry destination.
    pub fn checked_mapping(&self, local: SocketAddr, remote: SocketAddr) -> bool {
        self.locals.contains(&local)
            && (self.reflected.contains(&remote) || self.added.contains(&remote))
            && self
                .pairs
                .get(&(local, remote))
                .is_some_and(|flags| flags & 1 != 0)
    }

    // Only count requests emitted by ICE, replies it generated and responses
    // correlated to an outstanding check. Selection is reported separately.
    pub fn observe(
        &mut self,
        outbound: bool,
        local: SocketAddr,
        remote: SocketAddr,
        data: &[u8],
    ) -> Option<String> {
        if !stun::is_stun(data) {
            return None;
        }
        let msg = Message::decode(data)?;
        if msg.method != method::BINDING || !msg.has_integrity {
            return None;
        }
        let pair = (local, remote);
        let bit = match (outbound, msg.class) {
            (true, Class::Request) => {
                if self.requests.len() >= MAX_PAIRS * 2 {
                    self.requests.pop_front();
                }
                self.requests.push_back((msg.transaction, local, remote));
                1
            }
            (true, Class::Success) => 2,
            (false, Class::Success) => {
                let i = self
                    .requests
                    .iter()
                    .position(|r| *r == (msg.transaction, local, remote))?;
                self.requests.remove(i);
                4
            }
            _ => return None,
        };
        if self.pairs.len() >= MAX_PAIRS && !self.pairs.contains_key(&pair) {
            return None;
        }
        let flags = self.pairs.entry(pair).or_default();
        if *flags & bit != 0 {
            return None;
        }
        *flags |= bit;
        let origin = if self.initial.contains(&remote) {
            "initial"
        } else if self.added.contains(&remote) {
            "trickle"
        } else {
            "learned"
        };
        Some(format!(
            "ICE {} {local} <-> {remote} ({origin}): sent={} answered_peer={} reply_seen={}",
            if local.is_ipv6() { "IPv6" } else { "IPv4" },
            *flags & 1 != 0,
            *flags & 2 != 0,
            *flags & 4 != 0
        ))
    }
}

fn valid(addr: SocketAddr) -> bool {
    addr.port() != 0 && addr.is_ipv4() && public_address(addr.ip())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn a(addr: &str) -> SocketAddr {
        addr.parse().unwrap()
    }
    // Synthetic addresses for in-memory checks. Documentation networks are filtered.
    fn sdp() -> String {
        format!(
            "v=0\r\nt=0 0\r\n{CAPABILITY}\r\nm=application 9 UDP/DTLS/SCTP webrtc-datachannel\r\na=ice-ufrag:test\r\na=candidate:1 1 udp 100 9.9.0.1 4433 typ srflx\r\n"
        )
    }
    fn locals() -> Vec<Candidate> {
        vec![
            Candidate::host(a("10.1.2.3:40123"), "udp").unwrap(),
            Candidate::host(a("10.1.2.3:40124"), "udp").unwrap(),
        ]
    }
    fn config() -> IceServers {
        IceServers {
            carrier_stun: [
                "4.4.0.1:3478",
                "5.5.0.1:3478",
                "9.33.0.1:3478",
                "9.9.0.2:3478",
                "127.0.0.1:3478",
            ]
            .map(a)
            .to_vec(),
            ..Default::default()
        }
    }
    #[test]
    fn peer_network_prioritises_configured_servers_without_creating_destinations() {
        let cfg = config();
        let ranked = ranked_servers(&cfg, &[Ipv4Addr::new(9, 9, 3, 4)]);
        assert_eq!(ranked[0], cfg.carrier_stun[3]);
        assert_eq!(ranked[1], cfg.carrier_stun[2]);
        assert_eq!(ranked.len(), 4);
        assert_eq!(
            ranked_servers(&cfg, &[Ipv4Addr::new(5, 5, 1, 2)])[0],
            cfg.carrier_stun[1]
        );
        assert_eq!(
            ranked_servers(&cfg, &[Ipv4Addr::new(4, 4, 1, 2)])[0],
            cfg.carrier_stun[0]
        );
    }
    #[test]
    fn close_prefix_match_survives_the_cap_and_precedes_generic_nodes() {
        let mut cfg = IceServers::default();
        cfg.supplementary_stun = (1..=36)
            .map(|i| SocketAddr::from(([8, 8, i, 1], 3478)))
            .collect();
        let nearby = a("9.9.11.4:3478");
        let peers = [Ipv4Addr::new(9, 9, 3, 4)];
        assert!(!ranked_servers(&cfg, &peers).contains(&nearby));
        cfg.supplementary_stun.push(nearby);
        let selected = ranked_servers(&cfg, &peers);
        assert_eq!(selected.len(), MAX_SERVERS);
        assert_eq!(selected[0], nearby);
        cfg.carrier_stun.push(nearby);
        assert_eq!(ranked_servers(&cfg, &peers)[0], nearby);
        let start = Instant::now();
        let mut d = Direct::new(false, &sdp(), &locals(), start);
        d.due(start + FIRST_CHECK, &cfg);
        assert!(d.coverage().contains("prefix /20"));
    }

    #[test]
    fn only_ice_checked_public_mappings_can_enter_the_pool_rotation() {
        let start = Instant::now();
        let sdp = format!("{}a=candidate:2 1 udp 100 9.9.0.2 4444 typ host\r\n", sdp());
        let mut d = Direct::new(false, &sdp, &locals(), start);
        let local = locals()[1].addr();
        let request =
            Message::new(Class::Request, method::BINDING, [1; 12]).encode(Some(b"test"), true);
        let new = d
            .remote_candidate("test\n7.7.1.1:50001", &[])
            .unwrap()
            .addr();
        for (target, ok) in [
            (a("9.9.0.1:4433"), true),
            (new, true),
            (a("9.9.0.2:4444"), false),
            (a("10.1.1.1:50001"), false),
            (a("7.7.1.2:50001"), false),
        ] {
            assert!(!d.checked_mapping(local, target));
            assert!(d.observe(true, local, target, &request).is_some());
            assert_eq!(d.checked_mapping(local, target), ok);
            assert!(!d.checked_mapping(a("10.1.2.3:40200"), target));
        }
        let reset = Direct::new(false, &sdp, &locals(), start);
        assert!(!reset.checked_mapping(local, new));
        let forced = Direct::new(true, &sdp, &locals(), start);
        assert!(!forced.checked_mapping(local, new));
    }

    #[test]
    fn relay_only_legacy_and_wrong_generations_cannot_add_direct_routes() {
        let old = sdp().replace(CAPABILITY, "");
        for (force, desc) in [(true, sdp()), (false, old)] {
            let mut d = Direct::new(force, &desc, &locals(), Instant::now());
            assert!(d.next().is_none());
            assert!(d.remote_candidate("test\n7.7.1.1:50123", &[]).is_none());
            assert!(!d.publish(a("7.7.1.1:50123")));
        }
        let mut d = Direct::new(false, &sdp(), &locals(), Instant::now());
        for input in [
            "previous\n7.7.1.1:50123",
            "test\n10.0.0.3:4000",
            "test\n127.0.0.1:1000",
            "test\n1.1.1.1:0",
            "test\n1.1.1.1:1\n1.1.1.1:2",
            "test\n[::1]:99",
        ] {
            assert!(d.remote_candidate(input, &[]).is_none());
        }
        let valid = "test\n7.7.1.1:50123";
        assert!(d.remote_candidate(valid, &[a("7.7.1.1:50123")]).is_none());
        assert_eq!(
            d.remote_candidate(valid, &[]).unwrap().kind(),
            CandidateKind::ServerReflexive
        );
        assert!(d.remote_candidate(valid, &[]).is_none());
    }

    #[test]
    fn account_list_extends_three_allocations_without_delaying_gather_or_repeating_answers() {
        // No server shares a /12 with the peer. Exercise three configured
        // servers, three assigned nodes and five local sockets.
        let nodes: Vec<SocketAddr> = (1..=21)
            .map(|i| SocketAddr::from(([8, 8, i, 1], 3478)))
            .collect();
        let relay = |address| crate::TurnServer {
            address,
            name: String::new(),
            username: String::new(),
            password: String::new(),
            tcp: false,
        };
        let mut cfg = IceServers {
            stun: Some(nodes[0]),
            turn: Some(relay(nodes[0])),
            backups: nodes[1..3].iter().copied().map(relay).collect(),
            carrier_stun: config().carrier_stun[..3].to_vec(),
            ..Default::default()
        };
        assert_eq!(ranked_servers(&cfg, &[]).len(), 6);
        let original = crate::gather::nat_servers(&cfg);
        cfg.supplementary_stun = nodes.clone();
        // Same IP with another port, private and fake-IP destinations are ineligible.
        cfg.supplementary_stun.extend([
            a("8.8.1.1:9000"),
            a("10.1.1.1:3478"),
            a("198.18.0.1:3478"),
            a("[2001:db8::1]:3478"),
            a("127.0.0.1:3478"),
            a("8.8.222.1:0"),
        ]);
        assert_eq!(crate::gather::nat_servers(&cfg), original);
        assert_eq!(cfg.backups.len(), 2);
        let hosts: Vec<_> = (40123..40128)
            .map(|p| Candidate::host(SocketAddr::from(([10, 1, 2, 3], p)), "udp").unwrap())
            .collect();
        let start = Instant::now();
        let mut direct = Direct::new(false, &sdp(), &hosts, start);
        let mut pairs = HashSet::new();
        let mut replies = Vec::new();
        let mut batch = 0;
        while let Some(now) = direct.next() {
            batch += 1;
            assert!(batch <= 6, "responsive pairs must not be repeated");
            let probes = direct.due(now, &cfg);
            assert_eq!(probes.len(), 20);
            for probe in probes {
                if pairs.len() < 18 * 5 {
                    assert!(nodes[3..].contains(&probe.server));
                }
                assert!(pairs.insert((probe.local, probe.server)));
                let mapped = SocketAddr::from(([6, 6, 0, 1], probe.local.port()));
                let reply = Message::decode(&probe.packet())
                    .unwrap()
                    .reply(Class::Success)
                    .with_address(attr::XOR_MAPPED_ADDRESS, mapped)
                    .encode(None, true);
                replies.push((probe.local, probe.server, mapped, reply));
            }
            // Hold the first batch across the next send. Both sets of
            // transactions must remain valid, and neither should be re-sent.
            if batch != 1 {
                for (local, server, mapped, reply) in replies.drain(..) {
                    assert_eq!(direct.mapped(local, server, &reply, now), Some(mapped));
                }
            }
        }
        assert_eq!(batch, 6);
        assert_eq!(direct.server_count(), 24);
        assert_eq!(pairs.len(), 120);
        assert_eq!(direct.answered.len(), pairs.len());
    }

    #[test]
    fn missing_replies_are_retried_once_with_fresh_transactions_and_a_finite_budget() {
        let mut cfg = IceServers::default();
        cfg.supplementary_stun = (1..=64)
            .map(|i| SocketAddr::from(([8, 8, i, 1], 3478)))
            .collect();
        let start = Instant::now();
        let mut d = Direct::new(false, &sdp(), &locals(), start);
        let mut seen = HashMap::<_, Vec<_>>::new();
        let mut rounds = 0;
        while let Some(now) = d.next() {
            rounds += 1;
            assert!(rounds <= 16);
            for p in d.due(now, &cfg) {
                seen.entry((p.local, p.server)).or_default().push(p.id);
            }
        }
        assert_eq!(seen.len(), MAX_SERVERS * 2);
        assert!(seen.values().all(|ids| ids.len() == 2 && ids[0] != ids[1]));
        assert_eq!(d.server_count(), MAX_SERVERS);
        let mut empty = Direct::new(false, &sdp(), &locals(), start);
        assert!(
            empty
                .due(start + FIRST_CHECK, &IceServers::default())
                .is_empty()
        );
        assert!(empty.next().is_none());
    }

    #[test]
    fn supplementary_replies_are_bound_to_each_media_socket_and_expire() {
        let now = Instant::now();
        let mut d = Direct::new(false, &sdp(), &locals(), now);
        assert!(d.due(now, &config()).is_empty());
        let probes = d.due(now + FIRST_CHECK, &config());
        assert_eq!(probes.len(), 8);
        let p = &probes[0];
        let (local, server) = (p.local, p.server);
        let addr = a("7.7.0.1:40123");
        let response = Message::decode(&p.packet())
            .unwrap()
            .reply(Class::Success)
            .with_address(attr::XOR_MAPPED_ADDRESS, addr)
            .encode(None, true);
        let later = now + Duration::from_secs(1);
        assert!(
            d.mapped(a("10.1.2.3:40124"), server, &response, later)
                .is_none()
        );
        assert!(
            d.mapped(local, a("5.5.0.1:3478"), &response, later)
                .is_none()
        );
        assert!(
            d.mapped(local, server, &response, now + Duration::from_secs(10))
                .is_none()
        );
        assert_eq!(d.mapped(local, server, &response, later), Some(addr));
        assert!(d.mapped(local, server, &response, later).is_none());
        assert!(d.publish(addr));
        assert!(!d.publish(addr));
        let retry = d.due(now + FIRST_CHECK + RETRY_AFTER, &config());
        assert_eq!(retry.len(), 7);
        assert!(!retry.iter().any(|p| p.local == local && p.server == server));
        assert!(d.next().is_none());
    }
}
