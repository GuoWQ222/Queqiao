//! The agent and viewer share recent local measurements so opening a viewer never waits
//! for another round. Only the authenticated server's current list is eligible. Probes
//! run off the account thread, including on a cold login. Early replies can help the
//! first handshake, and later rounds replace a complete snapshot in one go.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{IpAddr, SocketAddr, UdpSocket};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use queqiao_core::account::{ClientMessage, NamedRelay, RelayRtt};
use queqiao_core::relay_monitor::RelayMonitor;
use queqiao_core::stun::{self, Class, Message, TcpFrames, method};
use sha2::{Digest, Sha256};

/// Requests to each relay, this far apart; measured separately on each transport.
const TRIES: u32 = 3;
const SPACING: Duration = Duration::from_millis(150);
/// How long the answers are waited for in all.
const WAIT: Duration = Duration::from_millis(2000);
/// At most this many relays are measured (a server's list is short; a longer one is not followed).
const MAX_RELAYS: usize = 32;

/// Whether this program reaches relays over TCP when the server wants it: yes, but for the test switch tcp:off (a
/// program from before it, for the tests).
pub(crate) fn over_tcp() -> bool {
    queqiao_core::forced("tcp").as_deref() != Some("off")
}

// Windows opens a separate viewer process. Share only probe measurements, never
// credentials, relay choices or load. A network or account server change invalidates it.
const MAX_AGE: Duration = Duration::from_secs(90);

#[derive(Clone)]
struct Cache {
    path: PathBuf,
    network: String,
}

impl Cache {
    fn new(local: IpAddr, server: &str, pin: &str) -> Option<Self> {
        let file = if cfg!(feature = "test-files") {
            "relay_probes_test.json"
        } else {
            "relay_probes.json"
        };
        let network = crate::config::hex(&Sha256::digest(format!(
            "{server} {pin} {local} {}",
            over_tcp()
        )));
        Some(Self {
            path: crate::config::folder().ok()?.join(file),
            network,
        })
    }

    fn read(&self, relays: &[String]) -> Vec<RelayRtt> {
        fn load(cache: &Cache) -> Option<Vec<RelayRtt>> {
            let file = std::fs::File::open(&cache.path).ok()?;
            let meta = file.metadata().ok()?;
            if !meta.is_file()
                || meta.len() > 32768
                || meta.modified().ok()?.elapsed().ok()? >= MAX_AGE
            {
                return None;
            }
            let (network, readings): (String, Vec<RelayRtt>) =
                serde_json::from_reader(std::io::BufReader::new(file)).ok()?;
            (network == cache.network).then_some(readings)
        }
        load(self)
            .unwrap_or_default()
            .into_iter()
            .filter(|r| {
                relays.contains(&r.relay) && r.ms > 0 && r.ms <= 10_000 && r.penalty_ms <= 10_000
            })
            .take(MAX_RELAYS)
            .collect()
    }

    fn save(&self, readings: &[RelayRtt]) {
        let Ok(bytes) = serde_json::to_vec(&(&self.network, readings)) else {
            return;
        };
        let tmp = self
            .path
            .with_extension(format!("{}.tmp", crate::config::random_hex(8)));
        if let Ok(mut file) = std::fs::File::create_new(&tmp) {
            let written = file.write_all(&bytes).is_ok();
            drop(file);
            if !written || std::fs::rename(&tmp, &self.path).is_err() {
                let _ = std::fs::remove_file(&tmp);
            }
        }
    }
}

// Older account servers read only ms. Send one additive cost to both generations,
// keeping unadjusted RTT for the menu and the cache, and avoiding a double penalty.
fn report(mut rtts: Vec<RelayRtt>) -> ClientMessage {
    for r in &mut rtts {
        r.ms = r.ms.saturating_add(std::mem::take(&mut r.penalty_ms));
    }
    ClientMessage::RelayRtts {
        rtts,
        tcp: over_tcp(),
    }
}

// Only the authenticated account's current relay list can supply additional
// Binding destinations. No RTT cache entries, peer addresses or TURN credentials.
fn stun_targets<'a>(
    targets: impl Iterator<Item = (&'a str, SocketAddr)>,
    names: &[NamedRelay],
) -> Vec<SocketAddr> {
    let mut addresses = Vec::new();
    for (name, addr) in targets.take(MAX_RELAYS) {
        if addr.is_ipv4()
            && addr.port() != 0
            && queqiao_transport::public_address(addr.ip())
            && !names.iter().any(|r| r.address == name && r.tcp)
            && !addresses.contains(&addr)
        {
            addresses.push(addr);
        }
    }
    addresses
}

#[derive(Default)]
struct Discovery {
    literal: Vec<SocketAddr>,
    resolved: Arc<OnceLock<Vec<SocketAddr>>>,
}

impl Discovery {
    fn new(relays: &[String], names: &[NamedRelay]) -> Self {
        let literal = relays
            .iter()
            .take(MAX_RELAYS)
            .filter_map(|r| Some((r.as_str(), r.parse::<SocketAddr>().ok()?)));
        Self {
            literal: stun_targets(literal, names),
            ..Self::default()
        }
    }

    fn snapshot(&self) -> Vec<SocketAddr> {
        self.resolved.get().unwrap_or(&self.literal).clone()
    }
}

enum Update {
    Sample(RelayRtt),
    Complete(Vec<RelayRtt>),
}

/// One worker per account, independent of the command channel and its lifetime.
/// Only a cold first round streams partial results, always on the account thread.
pub(crate) struct Probes {
    pub monitor: RelayMonitor,
    pub periodic: bool,
    discovery: Discovery,
    local: IpAddr,
    cache: Option<Cache>,
    initial: Option<ClientMessage>,
    pending: Option<Receiver<Update>>,
    early: HashMap<String, RelayRtt>,
}

impl Probes {
    pub fn new(
        local: IpAddr,
        server: &str,
        pin: &str,
        monitor: RelayMonitor,
        relays: Vec<String>,
        names: Vec<NamedRelay>,
        periodic: bool,
    ) -> Self {
        let cache = Cache::new(local, server, pin);
        let cached = cache.as_ref().map_or_else(Vec::new, |c| c.read(&relays));
        let cold = cached.is_empty();
        if !cold {
            monitor.publish(&names, &cached, &[]);
        }
        let mut probes = Self {
            monitor,
            periodic,
            discovery: Discovery::new(&relays, &names),
            local,
            cache,
            initial: (!cold || over_tcp()).then(|| report(cached)),
            pending: None,
            early: HashMap::new(),
        };
        if !relays.is_empty() {
            probes.start(relays, names, Vec::new(), cold);
        }
        probes
    }

    pub fn supplementary_stun(&self) -> Vec<SocketAddr> {
        self.discovery.snapshot()
    }

    pub fn initial_report(&mut self) -> Option<ClientMessage> {
        self.initial.take()
    }

    pub fn running(&self) -> bool {
        self.pending.is_some()
    }

    pub fn refresh(
        &mut self,
        relays: Vec<String>,
        names: Vec<NamedRelay>,
        usage: Vec<(String, u16)>,
    ) {
        // Give each list a new slot. A late DNS result from an older worker
        // cannot put a withdrawn node back into the current list.
        self.discovery = Discovery::new(&relays, &names);
        if relays.is_empty() {
            self.monitor.publish(&[], &[], &[]);
        } else if !self.running() {
            self.start(relays, names, usage, false);
        }
    }

    fn start(
        &mut self,
        relays: Vec<String>,
        names: Vec<NamedRelay>,
        usage: Vec<(String, u16)>,
        cold: bool,
    ) {
        let local = self.local;
        let monitor = self.monitor.clone();
        let cache = self.cache.clone();
        let (tx, rx) = mpsc::channel();
        let resolved = self.discovery.resolved.clone();
        let started = std::thread::Builder::new()
            .name("queqiao-relay-rtt".into())
            .spawn(move || {
                let rtts = measure(local, &relays, over_tcp(), cold.then_some(&tx), |targets| {
                    // Reuse the background lookup. Starting a session never waits for DNS.
                    let mapped = targets.iter().map(|(name, addr)| (name.as_str(), *addr));
                    let _ = resolved.set(stun_targets(mapped, &names));
                });
                monitor.publish(&names, &rtts, &usage);
                if tx.send(Update::Complete(rtts.clone())).is_ok()
                    && let Some(cache) = cache
                {
                    cache.save(&rtts);
                }
            });
        self.pending = started.ok().map(|_| rx);
    }

    pub fn poll(&mut self) -> Option<ClientMessage> {
        let rx = self.pending.as_ref()?;
        loop {
            match rx.try_recv() {
                Ok(Update::Sample(r)) => {
                    self.early
                        .entry(r.relay.clone())
                        .and_modify(|best| {
                            if cost(&r) < cost(best) {
                                *best = r.clone();
                            }
                        })
                        .or_insert(r);
                }
                Ok(Update::Complete(rtts)) => {
                    self.early.clear();
                    self.pending = None;
                    return Some(report(rtts));
                }
                Err(mpsc::TryRecvError::Empty) => return None,
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.early.clear();
                    self.pending = None;
                    return None;
                }
            }
        }
    }

    pub fn early_report(&mut self) -> Option<ClientMessage> {
        self.poll().or_else(|| {
            (!self.early.is_empty()).then(|| report(self.early.values().cloned().collect()))
        })
    }
}

fn cost(rtt: &RelayRtt) -> u32 {
    rtt.ms.saturating_add(rtt.penalty_ms)
}

fn partial(tx: Option<&Sender<Update>>, relay: &str, samples: &[u32]) {
    if let Some(tx) = tx
        && let Some(r) = reading(relay.to_owned(), samples.to_vec())
    {
        let _ = tx.send(Update::Sample(r));
    }
}

/// The typical RTT and instability cost for each relay that answered over an available transport.
fn measure(
    local_ip: IpAddr,
    relays: &[String],
    tcp: bool,
    early: Option<&Sender<Update>>,
    resolved: impl FnOnce(&[(String, SocketAddr)]),
) -> Vec<RelayRtt> {
    let targets: Vec<(String, SocketAddr)> = relays
        .iter()
        .take(MAX_RELAYS)
        .filter_map(|relay| {
            let address = relay.parse::<SocketAddr>().ok().or_else(|| {
                queqiao_transport::resolve_server(relay)
                    .ok()?
                    .into_iter()
                    .find(|address| address.is_ipv4() == local_ip.is_ipv4())
            })?;
            (address.is_ipv4() == local_ip.is_ipv4()).then(|| (relay.clone(), address))
        })
        .collect();
    resolved(&targets);
    std::thread::scope(|scope| {
        let jobs: Vec<_> = targets
            .iter()
            .filter(|_| tcp)
            .cloned()
            .map(|(relay, address)| {
                scope.spawn(move || {
                    let samples =
                        measure_tcp(local_ip, address, |samples| partial(early, &relay, samples));
                    reading(relay, samples)
                })
            })
            .collect();
        let mut results = measure_udp(local_ip, targets, early);
        for sample in jobs.into_iter().filter_map(|job| job.join().ok().flatten()) {
            if let Some(udp) = results.iter_mut().find(|rtt| rtt.relay == sample.relay) {
                if cost(&sample) < cost(udp) {
                    *udp = sample;
                }
            } else {
                results.push(sample);
            }
        }
        results
    })
}

fn millis(rtt: Duration) -> u32 {
    u32::try_from(rtt.as_millis()).unwrap_or(u32::MAX).max(1)
}

fn reading(relay: String, mut samples: Vec<u32>) -> Option<RelayRtt> {
    samples.sort_unstable();
    let tail = *samples.last()?;
    let jitter = tail - samples[0];
    let ms = samples[samples.len() / 2];
    let missing = TRIES.saturating_sub(samples.len() as u32);
    Some(RelayRtt {
        relay,
        ms,
        // Three probes per transport. Each unanswered probe costs 75 ms.
        // Half the observed range also catches [5, 80, 80], where tail - median is zero.
        penalty_ms: jitter / 2 + 75 * missing,
    })
}

/// Binding exchanges on one TCP connection. Keep earlier samples after a timeout.
fn measure_tcp(local_ip: IpAddr, address: SocketAddr, sample: impl Fn(&[u32])) -> Vec<u32> {
    let start = Instant::now();
    let mut samples = Vec::new();
    let Ok(mut stream) = queqiao_transport::connect_tcp_from(local_ip, address, WAIT) else {
        return samples;
    };
    let _ = stream.set_nodelay(true);
    let _ = stream.set_write_timeout(Some(WAIT));
    let mut frames = TcpFrames::default();
    let mut buffer = [0u8; 1500];
    for _ in 0..TRIES {
        let mut id = [0u8; 12];
        if getrandom::fill(&mut id).is_err() {
            break;
        }
        let sent = Instant::now();
        if stream
            .write_all(&Message::new(Class::Request, method::BINDING, id).encode(None, true))
            .is_err()
        {
            break;
        }
        loop {
            let Some(left) = (start + WAIT).checked_duration_since(Instant::now()) else {
                return samples;
            };
            if stream
                .set_read_timeout(Some(left.max(Duration::from_millis(1))))
                .is_err()
            {
                return samples;
            }
            match frames.next_frame() {
                Ok(Some(frame)) => {
                    if Message::decode(&frame).is_some_and(|message| {
                        message.class == Class::Success && message.transaction == id
                    }) {
                        samples.push(millis(sent.elapsed()));
                        sample(&samples);
                        break;
                    }
                    continue;
                }
                Ok(None) => {}
                Err(_) => return samples,
            }
            match stream.read(&mut buffer) {
                Ok(0) | Err(_) => return samples,
                Ok(length) => frames.push(&buffer[..length]),
            }
        }
    }
    samples
}

/// The Binding round trips to each of `targets` that answered over UDP.
fn measure_udp(
    local_ip: IpAddr,
    targets: Vec<(String, SocketAddr)>,
    early: Option<&Sender<Update>>,
) -> Vec<RelayRtt> {
    if targets.is_empty() {
        return Vec::new();
    }
    let Ok(socket) = UdpSocket::bind(SocketAddr::new(local_ip, 0)) else {
        return Vec::new();
    };
    let start = Instant::now();
    let mut sent: HashMap<[u8; 12], (usize, Instant)> = HashMap::new();
    let mut samples = vec![Vec::new(); targets.len()];
    let mut tries = 0;
    let mut next_send = start;
    let mut buffer = [0u8; 1500];
    loop {
        let now = Instant::now();
        if tries < TRIES && now >= next_send {
            for (index, (_, address)) in targets.iter().enumerate() {
                let mut id = [0u8; 12];
                if getrandom::fill(&mut id).is_err() {
                    return Vec::new();
                }
                let request = Message::new(Class::Request, method::BINDING, id).encode(None, true);
                if socket.send_to(&request, address).is_ok() {
                    sent.insert(id, (index, Instant::now()));
                }
            }
            tries += 1;
            next_send = now
                + if early.is_some() {
                    Duration::from_millis(40)
                } else {
                    SPACING
                };
        }
        let end = start + WAIT;
        if now >= end || (tries == TRIES && sent.is_empty()) {
            break;
        }
        let until = if tries < TRIES {
            next_send.min(end)
        } else {
            end
        };
        let wait = until
            .saturating_duration_since(now)
            .max(Duration::from_millis(1));
        if socket.set_read_timeout(Some(wait)).is_err() {
            break;
        }
        let Ok((length, from)) = socket.recv_from(&mut buffer) else {
            continue;
        };
        let packet = &buffer[..length];
        if !stun::is_stun(packet) {
            continue;
        }
        let Some(message) = Message::decode(packet) else {
            continue;
        };
        if message.class != Class::Success {
            continue;
        }
        // Only the answer to a request of ours, from where it went.
        if let Some((index, at)) = sent.get(&message.transaction).copied()
            && targets[index].1 == from
        {
            sent.remove(&message.transaction);
            samples[index].push(millis(at.elapsed()));
            partial(early, &targets[index].0, &samples[index]);
        }
    }
    targets
        .into_iter()
        .zip(samples)
        .filter_map(|((relay, _), samples)| reading(relay, samples))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reported(msg: ClientMessage) -> Vec<RelayRtt> {
        let ClientMessage::RelayRtts { rtts, .. } = msg else {
            panic!("expected relay report")
        };
        rtts
    }

    #[test]
    fn cache_is_recent_network_specific_and_intersected_with_the_current_list() {
        let path =
            std::env::temp_dir().join(format!("qq-rtt-{}.json", crate::config::random_hex(8)));
        let cache = Cache {
            path: path.clone(),
            network: "lan".into(),
        };
        let list = vec!["a".to_string(), "b".to_string()];
        let raw = reading("a".into(), vec![12, 14, 72]).unwrap();
        cache.save(&[raw.clone(), reading("removed".into(), vec![1]).unwrap()]);
        let cached = cache.read(&list);
        assert_eq!(cached, vec![raw]);
        let monitor = RelayMonitor::default();
        monitor.publish(
            &[NamedRelay {
                name: "A".into(),
                address: "a".into(),
                tcp: true,
            }],
            &cached,
            &[],
        );
        let wire = reported(report(cached));
        assert_eq!(monitor.cached().1[0].ms, Some(14));
        assert_eq!((wire[0].ms, wire[0].penalty_ms), (44, 0));
        assert!(
            Cache {
                path: path.clone(),
                network: "other".into()
            }
            .read(&list)
            .is_empty()
        );
        std::fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(std::time::SystemTime::now() - MAX_AGE - Duration::from_secs(1))
            .unwrap();
        assert!(cache.read(&list).is_empty());
        std::fs::write(&path, b"truncated").unwrap();
        assert!(cache.read(&list).is_empty());
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn session_requests_do_not_wait_for_cold_probes_or_reuse_partial_results_after_completion() {
        let (tx, rx) = mpsc::channel();
        let mut p = Probes {
            discovery: Discovery::default(),
            monitor: RelayMonitor::default(),
            periodic: true,
            local: "127.0.0.1".parse().unwrap(),
            cache: None,
            initial: None,
            pending: Some(rx),
            early: HashMap::new(),
        };
        // A round that cannot finish until this same thread sends Complete.
        assert!(p.early_report().is_none());
        partial(Some(&tx), "a", &[20]);
        assert_eq!(reported(p.early_report().unwrap())[0].ms, 170);
        partial(Some(&tx), "a", &[20, 20, 20]);
        partial(Some(&tx), "a", &[30]);
        assert_eq!(reported(p.early_report().unwrap())[0].ms, 20);
        assert!(p.running());
        tx.send(Update::Complete(vec![
            reading("b".into(), vec![7, 7, 7]).unwrap(),
        ]))
        .unwrap();
        assert_eq!(reported(p.early_report().unwrap())[0].relay, "b");
        assert!(!p.running());
        assert!(p.early_report().is_none());
    }

    #[test]
    fn one_fast_reply_cannot_hide_a_slow_tail_or_two_timeouts() {
        let cost = |v| {
            let r = reading(String::new(), v).unwrap();
            r.ms + r.penalty_ms
        };
        assert!(cost(vec![40, 42, 41]) < cost(vec![10, 12, 200]));
        assert!(cost(vec![40, 42, 41]) < cost(vec![5]));
        assert!(reading(String::new(), vec![]).is_none());
    }

    #[test]
    fn supplementary_destinations_are_current_public_udp_relays_not_cache_entries() {
        let relays = [
            "8.8.0.1:3478",
            "8.8.0.1:3478",
            "relay.invalid:3478",
            "8.8.0.2:3478",
            "10.0.0.1:3478",
            "127.0.0.1:3478",
            "8.8.0.3:0",
            "[2001:db8::1]:3478",
            "100.64.0.1:3478",
            "198.18.0.1:3478",
        ]
        .map(String::from);
        let names = [NamedRelay {
            name: "tcp".into(),
            address: relays[3].clone(),
            tcp: true,
        }];
        let old = Discovery::new(&relays, &names);
        let literal = relays[0].parse::<SocketAddr>().unwrap();
        assert_eq!(old.snapshot(), [literal]);
        let current = Discovery::new(&[], &[]);
        let resolved: SocketAddr = "1.1.0.1:3478".parse().unwrap();
        let result = stun_targets(
            [
                (relays[0].as_str(), literal),
                (relays[2].as_str(), resolved),
                (relays[3].as_str(), relays[3].parse().unwrap()),
            ]
            .into_iter(),
            &names,
        );
        old.resolved.set(result).unwrap();
        assert_eq!(old.snapshot(), [literal, resolved]);
        assert!(current.snapshot().is_empty());
    }

    #[test]
    fn a_relay_that_answers_is_measured_and_one_that_does_not_is_left_out() {
        // A STUN server on this machine's loopback that answers every Binding request.
        let server = UdpSocket::bind("127.0.0.1:0").unwrap();
        let address = server.local_addr().unwrap();
        std::thread::spawn(move || {
            let mut buffer = [0u8; 1500];
            while let Ok((length, from)) = server.recv_from(&mut buffer) {
                if let Some(request) = Message::decode(&buffer[..length]) {
                    let reply = request.reply(Class::Success).encode(None, true);
                    let _ = server.send_to(&reply, from);
                }
            }
        });
        // A port nobody listens on.
        let silent = UdpSocket::bind("127.0.0.1:0").unwrap();
        let silent_address = silent.local_addr().unwrap();
        let rtts = measure(
            "127.0.0.1".parse().unwrap(),
            &[address.to_string(), silent_address.to_string()],
            true,
            None,
            |_| {},
        );
        assert_eq!(rtts.len(), 1, "{rtts:?}");
        assert_eq!(rtts[0].relay, address.to_string());
        assert!(rtts[0].ms >= 1 && rtts[0].ms < 1000, "{rtts:?}");
    }

    #[test]
    fn a_relay_reachable_only_over_tcp_is_ranked() {
        // A STUN server over TCP only, answering each Binding request on its connection.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut frames = TcpFrames::default();
            let mut buffer = [0u8; 1500];
            while let Ok(length) = stream.read(&mut buffer) {
                if length == 0 {
                    return;
                }
                frames.push(&buffer[..length]);
                while let Ok(Some(frame)) = frames.next_frame() {
                    let request = Message::decode(&frame).unwrap();
                    let reply = request.reply(Class::Success).encode(None, true);
                    stream.write_all(&reply).unwrap();
                }
            }
        });
        let relay = address.to_string();
        let rtts = measure(
            "127.0.0.1".parse().unwrap(),
            std::slice::from_ref(&relay),
            true,
            None,
            |_| {},
        );
        assert_eq!(rtts.len(), 1, "{rtts:?}");
        assert_eq!(rtts[0].relay, relay);
        // Over UDP it would not have answered at all.
        assert!(
            measure(
                "127.0.0.1".parse().unwrap(),
                std::slice::from_ref(&relay),
                false,
                None,
                |_| {},
            )
            .is_empty()
        );
    }
}
