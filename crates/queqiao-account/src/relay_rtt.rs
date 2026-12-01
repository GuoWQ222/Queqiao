//! How far each relay is from this device: a few STUN Binding requests to every relay the server listed in its
//! welcome (the user, 2026-11-26: the relayed traffic spread over the servers, each session on the relay nearest to
//! both of its ends). They leave from the address the account connection uses (the network card, past a proxy's TUN
//! adapter, which would add its own detour), in the background once after each login, and the server is told the
//! shortest round trip to each relay. A relay that does not answer is left out of the report.
//!
//! A relay the server wants reached over TCP (`NamedRelay::tcp`) is measured over TCP, as its sessions will go: a
//! connection, then the Binding requests one after the other on it. The report says this program can reach relays so
//! (`RelayRtts::tcp`).
//!
//! Measured again 30 s after the login and every 10 minutes, with the server's current list (`GetRelays`, on a server
//! with `features::RELAY_LIST`; tls.rs asks): found 2026-12-01, a program that logged in while relays were rejoining
//! (the account server had just started) measured only the account server's own, and its gaps counted as far away in
//! every ranking for hours. The first session after a login waits for the first measurement (`First`, at most
//! FIRST_WAIT), so that the server ranks with this end's numbers.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{IpAddr, SocketAddr, UdpSocket};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use queqiao_core::account::{ClientMessage, NamedRelay, RelayRtt};
use queqiao_core::stun::{self, Class, Message, TcpFrames, method};

/// Requests to each relay, this far apart; the shortest round trip counts (one late answer does not).
const TRIES: u32 = 3;
const SPACING: Duration = Duration::from_millis(150);
/// How long the answers are waited for in all.
const WAIT: Duration = Duration::from_millis(2000);
/// At most this many relays are measured (a server's list is short; a longer one is not followed).
const MAX_RELAYS: usize = 16;

/// Whether this program reaches relays over TCP when the server wants it: yes, but for the test switch tcp:off (a
/// program from before it, for the tests).
pub(crate) fn over_tcp() -> bool {
    queqiao_core::forced("tcp").as_deref() != Some("off")
}

/// How long the first session after a login waits for the first measurement (it takes about 0.5 s; WAIT at most).
pub(crate) const FIRST_WAIT: std::time::Duration = std::time::Duration::from_millis(2500);

/// A measurement under way: done once its round trips went to the server (or it found none).
#[derive(Clone, Default)]
pub(crate) struct First(Arc<(Mutex<bool>, Condvar)>);

impl First {
    fn done(&self) {
        let (done, signal) = &*self.0;
        if let Ok(mut done) = done.lock() {
            *done = true;
        }
        signal.notify_all();
    }

    /// Waits until it is done, at most `limit`.
    pub(crate) fn wait(&self, limit: std::time::Duration) {
        let (done, signal) = &*self.0;
        if let Ok(done) = done.lock() {
            let _ = signal.wait_timeout_while(done, limit, |done| !*done);
        }
    }
}

/// The addresses of `named` the server wants reached over TCP.
pub(crate) fn tcp_addresses(named: &[NamedRelay]) -> Vec<String> {
    named
        .iter()
        .filter(|relay| relay.tcp)
        .map(|relay| relay.address.clone())
        .collect()
}

/// Measures `relays` (those of `tcp` over TCP) from `local_ip` on a thread of its own and sends the result through
/// `commands`; the handle says when that is done.
pub(crate) fn spawn(
    local_ip: IpAddr,
    relays: Vec<String>,
    tcp: Vec<String>,
    commands: Sender<ClientMessage>,
) -> First {
    // That it reaches relays over TCP at once, before the round trips (about 2 s): a session asked for meanwhile by the
    // other end is given the relays that want TCP too (found 2026-12-01: an agent that had just logged in was taken
    // for one that cannot, and its session went past such a relay). The list comes with the round trips.
    if over_tcp() {
        let _ = commands.send(ClientMessage::RelayRtts {
            rtts: Vec::new(),
            tcp: true,
        });
    }
    let first = First::default();
    let finished = first.clone();
    let started = std::thread::Builder::new()
        .name("queqiao-relay-rtt".into())
        .spawn(move || {
            let tcp = if over_tcp() { tcp } else { Vec::new() };
            let rtts = measure(local_ip, &relays, &tcp);
            if !rtts.is_empty() {
                let _ = commands.send(ClientMessage::RelayRtts {
                    rtts,
                    tcp: over_tcp(),
                });
            }
            finished.done();
        });
    if started.is_err() {
        first.done();
    }
    first
}

/// The shortest round trip to each relay that answered, in the server's words for it; those of `tcp` over TCP.
pub(crate) fn measure(local_ip: IpAddr, relays: &[String], tcp: &[String]) -> Vec<RelayRtt> {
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
    let (over_tcp, targets): (Vec<_>, Vec<_>) = targets
        .into_iter()
        .partition(|(relay, _)| tcp.contains(relay));
    // Over TCP each on a thread of its own, while those over UDP are measured here.
    std::thread::scope(|scope| {
        let jobs: Vec<_> = over_tcp
            .iter()
            .map(|(relay, address)| {
                scope.spawn(move || {
                    measure_tcp(local_ip, *address).map(|rtt| RelayRtt {
                        relay: relay.clone(),
                        ms: millis(rtt),
                    })
                })
            })
            .collect();
        let udp = measure_udp(local_ip, targets);
        jobs.into_iter()
            .filter_map(|job| job.join().ok().flatten())
            .chain(udp)
            .collect()
    })
}

fn millis(rtt: Duration) -> u32 {
    u32::try_from(rtt.as_millis()).unwrap_or(u32::MAX).max(1)
}

/// The shortest of TRIES Binding round trips over one TCP connection to `address`, within WAIT.
fn measure_tcp(local_ip: IpAddr, address: SocketAddr) -> Option<Duration> {
    let start = Instant::now();
    let mut stream = queqiao_transport::connect_tcp_from(local_ip, address, WAIT).ok()?;
    let _ = stream.set_nodelay(true);
    let mut frames = TcpFrames::default();
    let mut buffer = [0u8; 1500];
    let mut best: Option<Duration> = None;
    for _ in 0..TRIES {
        let mut id = [0u8; 12];
        getrandom::fill(&mut id).ok()?;
        let sent = Instant::now();
        stream
            .write_all(&Message::new(Class::Request, method::BINDING, id).encode(None, true))
            .ok()?;
        loop {
            let Some(left) = (start + WAIT).checked_duration_since(Instant::now()) else {
                return best;
            };
            if stream
                .set_read_timeout(Some(left.max(Duration::from_millis(1))))
                .is_err()
            {
                return best;
            }
            match frames.next_frame() {
                Ok(Some(frame)) => {
                    if Message::decode(&frame).is_some_and(|message| {
                        message.class == Class::Success && message.transaction == id
                    }) {
                        let rtt = sent.elapsed();
                        best = Some(best.map_or(rtt, |old| old.min(rtt)));
                        break;
                    }
                    continue;
                }
                Ok(None) => {}
                Err(_) => return best,
            }
            match stream.read(&mut buffer) {
                Ok(0) | Err(_) => return best,
                Ok(length) => frames.push(&buffer[..length]),
            }
        }
    }
    best
}

/// The shortest round trip to each of `targets` that answered over UDP.
fn measure_udp(local_ip: IpAddr, targets: Vec<(String, SocketAddr)>) -> Vec<RelayRtt> {
    if targets.is_empty() {
        return Vec::new();
    }
    let Ok(socket) = UdpSocket::bind(SocketAddr::new(local_ip, 0)) else {
        return Vec::new();
    };
    let start = Instant::now();
    let mut sent: HashMap<[u8; 12], (usize, Instant)> = HashMap::new();
    let mut best: Vec<Option<Duration>> = vec![None; targets.len()];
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
            next_send = now + SPACING;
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
            let rtt = at.elapsed();
            let slot = &mut best[index];
            if slot.is_none_or(|old| rtt < old) {
                *slot = Some(rtt);
            }
        }
    }
    targets
        .into_iter()
        .zip(best)
        .filter_map(|((relay, _), rtt)| {
            Some(RelayRtt {
                relay,
                ms: millis(rtt?),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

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
            &[],
        );
        assert_eq!(rtts.len(), 1, "{rtts:?}");
        assert_eq!(rtts[0].relay, address.to_string());
        assert!(rtts[0].ms >= 1 && rtts[0].ms < 1000, "{rtts:?}");
    }

    #[test]
    fn a_relay_that_wants_tcp_is_measured_over_tcp() {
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
            std::slice::from_ref(&relay),
        );
        assert_eq!(rtts.len(), 1, "{rtts:?}");
        assert_eq!(rtts[0].relay, relay);
        // Over UDP it would not have answered at all.
        assert!(
            measure(
                "127.0.0.1".parse().unwrap(),
                std::slice::from_ref(&relay),
                &[]
            )
            .is_empty()
        );
    }
}
