//! ICE candidates gathered before the offer or answer: the host
//! address, the public address the STUN/TURN server sees (server-reflexive), and a relayed address on the
//! TURN server. All on the session's one UDP socket, so ICE checks leave from the address the candidates
//! describe. Direct candidates wait at most 1.5 s. Relay-only sessions give each successive
//! node an allocation budget. Additional relay candidates can be signaled during the session.
//!
//! `QUEQIAO_FORCE=network:relay`, or the viewer's "Always through a relay server" (the user, 2026-11-29), offers the
//! relayed address only, so the session must go through TURN.
//!
//! With several relays (the server lists backups), the first is asked; when it refuses, or has not answered after
//! its allocation budget, the next one is asked. UDP and TCP start together on each node. ICE can
//! check both addresses; an outstanding allocation can finish while the session is connecting.
//!
//! What the socket's NAT does (`punch::classify`) comes from the public addresses that up to three servers at different
//! addresses see: the relay asked for an allocation, and a STUN Binding to each of the next relays (`nat_servers`), all
//! sent at once in that order. They wait for each other at most `NAT_GRACE` once the candidates are gathered.
//!
//! Meanwhile the router is asked for a port to the socket (`portmap`: UPnP, NAT-PMP or PCP); one that came in time,
//! at a public address, is offered as a server-reflexive candidate too, and kept as long as the socket is used.
//!
//! A STUN server on one carrier's addresses (`IceServers::carrier_stun`) may see the socket at another public address:
//! a site on several lines whose router picks the line by the destination's carrier (found 2026-12-05: an office on
//! China Telecom and China Mobile, the relays saw only its Telecom address, and a phone on Mobile went through a relay
//! where another product went direct over the Mobile line). Each such address is offered as a server-reflexive
//! candidate of its own. Their requests leave first, before the relay's and the NAT's, so that the order the NAT
//! numbers those in stays as it was. They can reveal a pool, but do not contribute to port step prediction.

use std::collections::VecDeque;
use std::io::ErrorKind;
use std::net::{SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use queqiao_core::stun::{self, Class, Message, attr, method};
use str0m::Candidate;

use crate::portmap::{self, Mapping};
use crate::punch::{self, NatInfo};
use crate::turn::{IceServers, TurnClient, transaction};
use crate::{Error, err};

pub(crate) const GATHER_LIMIT: Duration = Duration::from_millis(1500);
const BINDING_RTO: Duration = Duration::from_millis(250);
/// How long the NAT's other answers may take once the candidates are there (they are sent at the same time).
const NAT_GRACE: Duration = Duration::from_millis(200);
/// Between the NAT's probes (the relay's allocation first): the order they leave in is the order the NAT numbers them.
const PROBE_GAP: Duration = Duration::from_millis(25);

/// The servers a socket asks to learn what its NAT does: the relays and the STUN server, each address once, three at
/// most, in the server's order.
pub(crate) fn nat_servers(servers: &IceServers) -> Vec<SocketAddr> {
    let mut out: Vec<SocketAddr> = Vec::new();
    let addresses = servers
        .turn
        .iter()
        .chain(&servers.backups)
        .map(|server| server.address)
        .chain(servers.stun);
    for address in addresses {
        if out.len() == 3 {
            break;
        }
        if address.is_ipv4() && !out.iter().any(|other| other.ip() == address.ip()) {
            out.push(address);
        }
    }
    out
}
/// Each node has time for the TCP handshake and authenticated Allocate round trips.
const RELAY_FALLBACK: Duration = GATHER_LIMIT;

pub(crate) struct Gathered {
    pub candidates: Vec<Candidate>,
    pub turns: Vec<TurnClient>,
    /// One line per candidate (and per failure), for the programs' reports.
    pub notes: Vec<String>,
    /// What the socket's NAT does (none without an answer, or when only the relay is offered).
    pub nat: Option<NatInfo>,
    /// The port on the router that leads to the socket (removed when this is dropped).
    pub mapping: Option<Mapping>,
}

pub(crate) fn gather(
    socket: &UdpSocket,
    host: SocketAddr,
    servers: &IceServers,
    relay_only: bool,
    map_port: bool,
) -> Result<Gathered, Error> {
    let started = Instant::now();
    let mut deadline = started + GATHER_LIMIT;
    let mut notes = Vec::new();
    let asking = match host {
        SocketAddr::V4(host) if map_port && !relay_only => portmap::ask(host),
        _ => None,
    };
    // The TCP shims (`turn_tcp`) answer this socket at its own address, or the loopback when it is on "any".
    let owner = socket.local_addr()?;
    // The relays in the server's order; each asked when the one before refused or was slow (RELAY_FALLBACK).
    let mut queue: VecDeque<_> = servers.turn.iter().chain(&servers.backups).collect();
    let mut turns: Vec<(TurnClient, Instant)> = Vec::new();
    let mut current_start = 0;
    if let Some(first) = queue.pop_front() {
        turns.extend(
            TurnClient::race(first, owner, started)
                .into_iter()
                .map(|c| (c, started)),
        );
    }
    // A plain STUN binding only without TURN over UDP (an allocation over UDP reports the public address too; one over
    // TCP the TCP connection's).
    let udp_turn = turns.iter().any(|(client, _)| !client.over_tcp());
    let mut binding = match (udp_turn, servers.stun, relay_only) {
        (false, Some(server), false) => Some(Binding::new(server)),
        _ => None,
    };
    // A Binding to each of the other servers for the NAT (not the one already asked above).
    let asked: Vec<SocketAddr> = turns
        .iter()
        .filter(|(client, _)| !client.over_tcp())
        .map(|(client, _)| client.remote)
        .chain(binding.as_ref().map(|binding| binding.server))
        .collect();
    let mut probes: Vec<Binding> = if relay_only || !host.is_ipv4() {
        Vec::new()
    } else {
        nat_servers(servers)
            .into_iter()
            .filter(|server| !asked.iter().any(|other| other.ip() == server.ip()))
            .map(Binding::new)
            .collect()
    };
    // One after the other, PROBE_GAP apart: sent in one burst, a NAT does not always number them in the order sent.
    for (index, probe) in probes.iter_mut().enumerate() {
        probe.next_send = started + PROBE_GAP * (index as u32 + 1);
    }
    // The carrier STUN servers: asked at once, before anything else leaves (see above).
    let mut carriers: Vec<Binding> = if relay_only || !host.is_ipv4() {
        Vec::new()
    } else {
        servers
            .carrier_stun
            .iter()
            .filter(|server| server.is_ipv4())
            .map(|server| Binding::new(*server))
            .collect()
    };
    for carrier in &mut carriers {
        carrier.send_if_due(socket, Instant::now());
    }
    let mut rest_done_at: Option<Instant> = None;
    let mut buffer = vec![0u8; 2048];
    loop {
        let now = Instant::now();
        if !turns.is_empty()
            && turns.iter().all(|(c, _)| c.relayed.is_none())
            && (turns[current_start..]
                .iter()
                .all(|(c, _)| c.failure.is_some())
                || now >= deadline)
            && let Some(next) = queue.pop_front()
        {
            notes.push(format!(
                "no allocation yet on {} over UDP or TCP: trying {}",
                turns[current_start].0.remote, next.address
            ));
            current_start = turns.len();
            turns.extend(
                TurnClient::race(next, owner, now)
                    .into_iter()
                    .map(|c| (c, now)),
            );
            if relay_only {
                deadline = now + RELAY_FALLBACK;
            }
        }
        for (client, _) in &mut turns {
            client.poll(now);
            for datagram in client.take_outbox() {
                let _ = socket.send_to(&datagram, client.server);
            }
        }
        if let Some(binding) = binding.as_mut() {
            binding.send_if_due(socket, now);
        }
        for probe in &mut probes {
            probe.send_if_due(socket, now);
        }
        for carrier in &mut carriers {
            carrier.send_if_due(socket, now);
        }
        let turn_done = turns.iter().any(|(client, _)| client.relayed.is_some())
            || (queue.is_empty() && turns.iter().all(|(client, _)| client.failure.is_some()));
        let binding_done = binding
            .as_ref()
            .is_none_or(|binding| binding.mapped.is_some());
        if turn_done && binding_done && rest_done_at.is_none() {
            rest_done_at = Some(now);
        }
        let probes_done = probes
            .iter()
            .chain(&carriers)
            .all(|probe| probe.mapped.is_some())
            || rest_done_at.is_some_and(|at| now >= at + NAT_GRACE);
        if (turn_done && binding_done && probes_done) || now >= deadline {
            break;
        }
        let next = [
            Some(deadline),
            binding.as_ref().map(|binding| binding.next_send),
            rest_done_at.map(|at| at + NAT_GRACE),
        ]
        .into_iter()
        .chain(turns.iter().map(|(client, _)| client.next_deadline()))
        .chain(
            probes
                .iter()
                .chain(&carriers)
                .filter(|probe| probe.mapped.is_none() && probe.tries < 5)
                .map(|probe| Some(probe.next_send)),
        )
        .flatten()
        .min()
        .unwrap_or(deadline);
        socket.set_read_timeout(Some(
            next.saturating_duration_since(now)
                .max(Duration::from_millis(1)),
        ))?;
        match socket.recv_from(&mut buffer) {
            Ok((length, from)) => {
                let packet = &buffer[..length];
                if let Some(binding) = binding.as_mut()
                    && binding.accept(from, packet)
                {
                    continue;
                }
                if probes
                    .iter_mut()
                    .chain(&mut carriers)
                    .any(|probe| probe.accept(from, packet))
                {
                    continue;
                }
                if let Some((client, _)) =
                    turns.iter_mut().find(|(client, _)| from == client.server)
                {
                    let _ = client.handle(packet, Instant::now());
                }
            }
            Err(error) if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
            // An ICMP "port unreachable" from a server that is not running, or "time exceeded" (crate::icmp_report).
            Err(error) if crate::icmp_report(&error) => {}
            Err(error) => return Err(error.into()),
        }
    }

    // The public addresses seen, in the order the first packet to each server left (the order the NAT gave them out):
    // the relays asked for an allocation when they were asked, the Bindings with their first send.
    let mut seen: Vec<(Instant, usize, SocketAddr)> = turns
        .iter()
        .enumerate()
        .filter_map(|(index, (client, asked))| client.mapped.map(|mapped| (*asked, index, mapped)))
        .collect();
    seen.extend(
        binding
            .iter()
            .chain(&probes)
            .enumerate()
            .filter_map(|(index, binding)| {
                Some((binding.first_sent?, turns.len() + index, binding.mapped?))
            }),
    );
    seen.sort_by_key(|(at, index, _)| (*at, *index));
    let in_order: Vec<SocketAddr> = seen.into_iter().map(|(_, _, mapped)| mapped).collect();
    let nat = if relay_only || !host.is_ipv4() {
        None
    } else {
        classify_with_carriers(host, &in_order, &carriers)
    };
    if let Some(info) = &nat {
        notes.push(format!(
            "NAT of {host}: {} ({} answer{}{})",
            info.nat.describe(),
            in_order.len(),
            if in_order.len() == 1 { "" } else { "s" },
            answers(&in_order)
        ));
    }

    let udp_mapped = turns.iter().find_map(|(client, _)| client.mapped);
    let turns: Vec<_> = turns.into_iter().map(|(client, _)| client).collect();
    let mut candidates = Vec::new();
    if !relay_only {
        candidates.push(Candidate::host(host, "udp").map_err(err)?);
        notes.push(format!("candidate host {host}"));
        let mapped = binding
            .as_ref()
            .and_then(|binding| binding.mapped)
            .or(udp_mapped);
        if let Some(mapped) = mapped
            && offer_observed(&mut candidates, host, mapped)?
        {
            notes.push(format!("candidate server-reflexive {mapped}"));
        }
        if binding
            .as_ref()
            .is_some_and(|binding| binding.mapped.is_none())
        {
            notes.push("no answer from the STUN server".into());
        }
        for carrier in &carriers {
            match carrier.mapped {
                Some(mapped) if offer_observed(&mut candidates, host, mapped)? => {
                    notes.push(format!(
                        "candidate server-reflexive {mapped} (carrier STUN server {})",
                        carrier.server
                    ));
                }
                Some(mapped) => notes.push(format!(
                    "carrier STUN server {}: the same address, {mapped}",
                    carrier.server
                )),
                None => notes.push(format!(
                    "no answer from carrier STUN server {}",
                    carrier.server
                )),
            }
        }
        // A NAT probe to a backup can see an additional mapping on this same
        // socket. Let the peer check that exact endpoint as well.
        for &mapped in &in_order {
            if offer_observed(&mut candidates, host, mapped)? {
                notes.push(format!(
                    "candidate server-reflexive {mapped} (NAT probe from {host})"
                ));
            }
        }
    }
    let mapping = match &asking {
        Some(asking) => {
            // A router found before answers within one exchange; one being found now takes a search.
            let until = if asking.known {
                Instant::now() + portmap::KNOWN_WAIT
            } else {
                (started + portmap::FIND_WAIT).max(Instant::now())
            };
            match asking.take(until) {
                Some(Ok(mapping)) => offer_mapping(mapping, host, &mut candidates, &mut notes)?,
                Some(Err(why)) => {
                    notes.push(format!("no port mapping: {why}"));
                    None
                }
                None => {
                    notes.push(format!(
                        "no port mapping: the router had not answered after {} ms",
                        started.elapsed().as_millis()
                    ));
                    None
                }
            }
        }
        None => None,
    };
    for client in &turns {
        if let Some(relayed) = client.relayed {
            candidates.push(Candidate::relayed(relayed, host, "udp").map_err(err)?);
            notes.push(format!(
                "candidate relayed {relayed} (TURN server {}{})",
                client.remote,
                if client.over_tcp() { " over TCP" } else { "" }
            ));
        }
    }
    if turns.iter().all(|c| c.relayed.is_none()) {
        let reason = turns
            .iter()
            .find_map(|c| c.failure.clone())
            .unwrap_or_else(|| {
                if turns.is_empty() {
                    "the account server gave none".into()
                } else {
                    format!(
                        "no answer from the TURN server at {} in time",
                        turns[0].remote
                    )
                }
            });
        notes.push(format!("no relay: {reason}"));
        if relay_only {
            return Err(Error(format!(
                "{}: only a relay may (always through a relay server, or QUEQIAO_FORCE=network:relay), but {reason}",
                crate::NO_RELAY
            )));
        }
    }
    notes.push(format!("gathered in {} ms", started.elapsed().as_millis()));
    Ok(Gathered {
        candidates,
        turns,
        notes,
        nat,
        mapping,
    })
}

/// Add a verified UDP mapping once for this socket, including distinct ports on the same IP.
fn offer_observed(
    candidates: &mut Vec<Candidate>,
    host: SocketAddr,
    mapped: SocketAddr,
) -> Result<bool, Error> {
    if mapped == host
        || mapped.is_ipv4() != host.is_ipv4()
        || candidates.iter().any(|c| c.addr() == mapped)
    {
        return Ok(false);
    }
    candidates.push(Candidate::server_reflexive(mapped, host, "udp").map_err(err)?);
    Ok(true)
}

/// A port mapping on the router (at a public address, `portmap`), offered there unless another candidate is there
/// already, and kept.
fn offer_mapping(
    mapping: Mapping,
    host: SocketAddr,
    candidates: &mut Vec<Candidate>,
    notes: &mut Vec<String>,
) -> Result<Option<Mapping>, Error> {
    let external = SocketAddr::V4(mapping.external);
    if candidates
        .iter()
        .any(|candidate| candidate.addr() == external)
    {
        notes.push(format!(
            "port mapping {external} ({}): the server-reflexive candidate already",
            mapping.how
        ));
    } else {
        candidates.push(Candidate::server_reflexive(external, host, "udp").map_err(err)?);
        notes.push(format!(
            "candidate port mapping {external} ({})",
            mapping.how
        ));
    }
    Ok(Some(mapping))
}

/// When the extra sockets stop waiting: the gathering limit, brought forward to shortly after the main socket is
/// done (an uplink that cannot reach the STUN server must not hold the session up).
pub(crate) struct ExtraDeadline {
    started: Instant,
    /// Milliseconds after `started`.
    millis: AtomicU64,
}

/// How long the extra sockets may go on once the main socket's gathering is done.
const EXTRA_GRACE: Duration = Duration::from_millis(300);

impl ExtraDeadline {
    pub(crate) fn new(started: Instant) -> ExtraDeadline {
        ExtraDeadline {
            started,
            millis: AtomicU64::new(GATHER_LIMIT.as_millis() as u64),
        }
    }

    pub(crate) fn main_done(&self) {
        let soon = (self.started.elapsed() + EXTRA_GRACE).as_millis() as u64;
        self.millis.fetch_min(soon, Ordering::Relaxed);
    }

    fn at(&self) -> Instant {
        self.started + Duration::from_millis(self.millis.load(Ordering::Relaxed))
    }
}

/// The host candidate of another uplink's socket and the distinct mappings observed there in
/// time (the relay stays on the session's main socket); what its NAT does from all of `stun` (`nat_servers`, asked at
/// once). Runs alongside `gather`.
pub(crate) fn gather_extra(
    socket: &UdpSocket,
    host: SocketAddr,
    stun: &[SocketAddr],
    carriers: &[SocketAddr],
    deadline: &ExtraDeadline,
) -> (Vec<Candidate>, Vec<String>, Option<NatInfo>) {
    let mut candidates = Vec::new();
    let mut notes = Vec::new();
    match Candidate::host(host, "udp") {
        Ok(candidate) => {
            candidates.push(candidate);
            notes.push(format!("candidate host {host}"));
        }
        Err(error) => {
            notes.push(format!("no host candidate on {host}: {error}"));
            return (candidates, notes, None);
        }
    }
    // Keep ordinary NAT samples separate from per-carrier observations.
    // A server on loopback is only reachable from a loopback socket.
    let mut bindings: Vec<Binding> = stun
        .iter()
        .filter(|server| {
            server.ip().is_loopback() == host.ip().is_loopback()
                && server.is_ipv4() == host.is_ipv4()
        })
        .map(|server| Binding::new(*server))
        .collect();
    let ordinary = bindings.len();
    if host.is_ipv4() {
        for &server in carriers {
            if server.is_ipv4()
                && server.ip().is_loopback() == host.ip().is_loopback()
                && !bindings.iter().any(|b| b.server == server)
            {
                bindings.push(Binding::new(server));
            }
        }
    }
    if bindings.is_empty() {
        return (candidates, notes, None);
    }
    let mut first_answer: Option<Instant> = None;
    let mut buffer = vec![0u8; 2048];
    while bindings.iter().any(|binding| binding.mapped.is_none()) {
        let now = Instant::now();
        let until = deadline.at();
        let given_up = bindings.iter().all(|binding| {
            binding.mapped.is_some() || (binding.tries >= 5 && now >= binding.next_send)
        });
        // The first server's answer makes the candidate; the others (for the NAT) get NAT_GRACE more.
        let others_late =
            first_answer.is_some_and(|at| now >= at + NAT_GRACE) && bindings[0].mapped.is_some();
        if now >= until || given_up || others_late {
            break;
        }
        // Keep the normal samples consecutive, as on the primary socket.
        let (regular, carrier) = bindings.split_at_mut(ordinary);
        for binding in carrier.iter_mut().chain(regular) {
            binding.send_if_due(socket, now);
        }
        // Short waits, so a deadline brought forward is seen soon.
        let next = bindings
            .iter()
            .filter(|binding| binding.mapped.is_none())
            .map(|binding| binding.next_send)
            .min()
            .unwrap_or(until);
        let wait = next
            .min(until)
            .saturating_duration_since(now)
            .min(Duration::from_millis(50));
        if socket
            .set_read_timeout(Some(wait.max(Duration::from_millis(1))))
            .is_err()
        {
            break;
        }
        match socket.recv_from(&mut buffer) {
            Ok((length, from)) => {
                for binding in &mut bindings {
                    if binding.accept(from, &buffer[..length]) {
                        first_answer.get_or_insert_with(Instant::now);
                        break;
                    }
                }
            }
            Err(error)
                if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut)
                    || crate::icmp_report(&error) => {}
            // Unreachable from this card (no route to the server there): host candidate only.
            Err(_) => break,
        }
    }
    // In the order the first packet to each server left (all in the first pass, in this order).
    for carrier in &bindings[ordinary..] {
        notes.push(format!(
            "carrier STUN from {host} via {}: {}",
            carrier.server,
            carrier
                .mapped
                .map_or_else(|| "no answer".into(), |m| m.to_string())
        ));
    }
    let in_order: Vec<SocketAddr> = bindings[..ordinary]
        .iter()
        .filter_map(|binding| binding.mapped)
        .collect();
    if bindings.iter().all(|b| b.mapped.is_none()) {
        notes.push(format!("no answer from the STUN servers on {host}"));
    }
    for mapped in bindings.iter().filter_map(|b| b.mapped) {
        match offer_observed(&mut candidates, host, mapped) {
            Ok(true) => notes.push(format!("candidate server-reflexive {mapped} (from {host})")),
            Ok(false) => {}
            Err(why) => notes.push(format!(
                "no server-reflexive candidate for {mapped} on {host}: {why}"
            )),
        }
    }
    let nat = classify_with_carriers(host, &in_order, &bindings[ordinary..]);
    if let Some(info) = &nat {
        notes.push(format!(
            "NAT of {host}: {} ({} answer{}{})",
            info.nat.describe(),
            in_order.len(),
            if in_order.len() == 1 { "" } else { "s" },
            answers(&in_order)
        ));
    }
    (candidates, notes, nat)
}

// Carrier probes do not form part of an allocator's sequential samples. They
// can, however, reveal additional public IPs, with or without a stable port.
fn classify_with_carriers(
    host: SocketAddr,
    regular: &[SocketAddr],
    carriers: &[Binding],
) -> Option<NatInfo> {
    let all: Vec<_> = carriers
        .iter()
        .filter_map(|b| b.mapped)
        .chain(regular.iter().copied())
        .collect();
    let combined = punch::classify(host, &all);
    if regular.is_empty() || combined.as_ref().is_some_and(|n| !n.others.is_empty()) {
        combined
    } else {
        punch::classify(host, regular)
    }
}

/// What the STUN servers saw, for the NAT's note: the ports, or the whole addresses where they differ (a NAT with a
/// pool of public addresses); nothing for one answer.
fn answers(in_order: &[SocketAddr]) -> String {
    let one_address = in_order.windows(2).all(|pair| pair[0].ip() == pair[1].ip());
    match in_order {
        [] | [_] => String::new(),
        _ if one_address => format!(
            ": ports {}",
            in_order
                .iter()
                .map(|address| address.port().to_string())
                .collect::<Vec<_>>()
                .join(", ")
        ),
        _ => format!(
            ": {}",
            in_order
                .iter()
                .map(SocketAddr::to_string)
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

/// One STUN Binding request, retransmitted until answered.
struct Binding {
    server: SocketAddr,
    transaction: [u8; 12],
    next_send: Instant,
    tries: u32,
    mapped: Option<SocketAddr>,
    /// When the first request left (the NAT made the mapping then).
    first_sent: Option<Instant>,
}

impl Binding {
    fn new(server: SocketAddr) -> Binding {
        Binding {
            server,
            transaction: transaction(),
            next_send: Instant::now(),
            tries: 0,
            mapped: None,
            first_sent: None,
        }
    }

    fn send_if_due(&mut self, socket: &UdpSocket, now: Instant) {
        if self.mapped.is_some() || now < self.next_send || self.tries >= 5 {
            return;
        }
        let request =
            Message::new(Class::Request, method::BINDING, self.transaction).encode(None, true);
        let _ = socket.send_to(&request, self.server);
        self.first_sent.get_or_insert(now);
        self.tries += 1;
        self.next_send = now + BINDING_RTO * 2u32.pow(self.tries - 1);
    }

    /// True if `packet` was the answer to this request.
    fn accept(&mut self, from: SocketAddr, packet: &[u8]) -> bool {
        if from != self.server || !stun::is_stun(packet) {
            return false;
        }
        match Message::decode(packet) {
            Some(message) if message.transaction == self.transaction => {
                if message.class == Class::Success {
                    self.mapped = message.address(attr::XOR_MAPPED_ADDRESS);
                }
                true
            }
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::turn::TurnServer;

    #[test]
    fn extra_socket_preserves_all_carrier_samples_even_in_the_same_prefix() {
        let sock = UdpSocket::bind("127.0.0.1:0").unwrap();
        let local = sock.local_addr().unwrap();
        let mut servers = vec![];
        let mut workers = vec![];
        for last in 1..=3 {
            let server = UdpSocket::bind("127.0.0.1:0").unwrap();
            server
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            servers.push(server.local_addr().unwrap());
            workers.push(std::thread::spawn(move || {
                let mut buf = [0; 1500];
                let (n, from) = server.recv_from(&mut buf).unwrap();
                assert_eq!(from, local);
                let addr = SocketAddr::from(([198, 51, 100, last], from.port()));
                let msg = Message::decode(&buf[..n])
                    .unwrap()
                    .reply(Class::Success)
                    .with_address(attr::XOR_MAPPED_ADDRESS, addr);
                server.send_to(&msg.encode(None, true), from).unwrap();
                addr
            }));
        }
        let (cs, notes, nat) = gather_extra(
            &sock,
            local,
            &servers[..1],
            &servers[1..],
            &ExtraDeadline::new(Instant::now()),
        );
        assert_eq!(nat.unwrap().nat, punch::Nat::Pool);
        assert_eq!(cs.len(), 4, "{notes:?}");
        for worker in workers {
            let addr = worker.join().unwrap();
            assert!(cs.iter().any(|c| c.addr() == addr && c.local() == local));
        }
    }

    #[test]
    fn gather_offers_the_extra_mapping_seen_by_a_nat_probe() {
        // A single UDP socket is seen on different public IPs at the same port.
        // The next relay's STUN answer used to appear only in the NAT description.
        let respond = |ip: &str, mapped: SocketAddr| {
            let server = UdpSocket::bind((ip, 0)).unwrap();
            let address = server.local_addr().unwrap();
            server
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let worker = std::thread::spawn(move || {
                let mut packet = [0; 1500];
                let (n, client) = server.recv_from(&mut packet).unwrap();
                let req = Message::decode(&packet[..n]).unwrap();
                let mut reply = req
                    .reply(Class::Success)
                    .with_address(attr::XOR_MAPPED_ADDRESS, mapped);
                if req.method == method::ALLOCATE {
                    reply = reply.with_address(
                        attr::XOR_RELAYED_ADDRESS,
                        "192.0.2.99:47000".parse().unwrap(),
                    );
                }
                server.send_to(&reply.encode(None, true), client).unwrap();
            });
            (address, worker)
        };
        let first = "198.51.100.1:5000".parse().unwrap();
        let second = "198.51.100.2:5000".parse().unwrap();
        let (primary, a) = respond("127.0.0.1", first);
        let (backup, b) = respond("127.0.0.2", second);
        let (carrier, c) = respond("127.0.0.1", first);
        let turn = |address| TurnServer {
            address,
            name: String::new(),
            username: String::new(),
            password: String::new(),
            tcp: false,
        };
        let servers = IceServers {
            turn: Some(turn(primary)),
            backups: vec![turn(backup)],
            carrier_stun: vec![carrier],
            ..Default::default()
        };
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        let result = gather(
            &socket,
            socket.local_addr().unwrap(),
            &servers,
            false,
            false,
        )
        .unwrap();
        for handle in [a, b, c] {
            handle.join().unwrap();
        }
        for mapped in [first, second] {
            assert_eq!(
                result
                    .candidates
                    .iter()
                    .filter(|c| c.addr() == mapped)
                    .count(),
                1,
                "{:?}",
                result.notes
            );
        }
    }
}
