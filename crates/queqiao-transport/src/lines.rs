//! Networks with several lines to the internet (the user, 2026-12-04, after a report: a PC's router put each new socket
//! on one of its lines at random, China Unicom, China Mobile or a third, each socket keeping its line and address toward
//! every server; the sessions whose main socket fell on the Mobile line never found a direct path to one viewer, those
//! on Unicom always did within a second). Besides the main socket, a session on such a network opens a few more on the
//! same address (`PROBES`), learns each one's public address from the STUN servers as for an uplink, and keeps one
//! socket for each other line it found (`MAX_LINES` at most): each is offered with its candidates and its NAT, so ICE
//! and punching try every line and the path goes over whichever works.
//!
//! A line is told apart by the /16 of its public address (a carrier's NAT pool spans a few /24s of one /16; another
//! carrier's addresses are elsewhere). Whether a network has several lines is kept per address of this PC: one that
//! showed a single line is not probed again for `SINGLE_FOR`; one that showed several is probed at every gathering.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Sockets opened to find the other lines: with lines taken at random (4, 3 and 1 of 8 sockets in the report), four
/// find a second line almost always.
pub(crate) const PROBES: usize = 4;
/// Other lines kept at most besides the main socket's.
pub(crate) const MAX_LINES: usize = 2;
/// A network that showed one line is probed again after this long.
const SINGLE_FOR: Duration = Duration::from_secs(30 * 60);

/// Per address of this PC: whether its network showed several lines, and when that was learned.
static KNOWN: Mutex<Vec<(Ipv4Addr, bool, Instant)>> = Mutex::new(Vec::new());

/// How many sockets to probe the lines of `local`'s network with (0: it showed one line lately).
pub(crate) fn probes(local: Ipv4Addr) -> usize {
    let Ok(known) = KNOWN.lock() else { return 0 };
    match known.iter().find(|(ip, _, _)| *ip == local) {
        Some((_, false, at)) if at.elapsed() < SINGLE_FOR => 0,
        _ => PROBES,
    }
}

/// What the probes showed for `local`'s network.
pub(crate) fn learned(local: Ipv4Addr, several: bool) {
    if let Ok(mut known) = KNOWN.lock() {
        known.retain(|(ip, _, _)| *ip != local);
        known.push((local, several, Instant::now()));
    }
}

/// The line a public address is on: its /16 (IPv4 only).
pub(crate) fn line(public: SocketAddr) -> Option<[u8; 2]> {
    match public.ip() {
        IpAddr::V4(ip) => {
            let [a, b, _, _] = ip.octets();
            Some([a, b])
        }
        IpAddr::V6(_) => None,
    }
}

/// Of the probes' public addresses (in order, `None` where no server answered), the indexes of those to keep: each on a
/// line not seen yet (the main socket's is `main`), `MAX_LINES` at most.
pub(crate) fn keep(main: SocketAddr, probes: &[Option<SocketAddr>]) -> Vec<usize> {
    let mut seen: Vec<[u8; 2]> = line(main).into_iter().collect();
    let mut kept = Vec::new();
    for (index, public) in probes.iter().enumerate() {
        let Some(line) = public.and_then(line) else {
            continue;
        };
        if kept.len() < MAX_LINES && !seen.contains(&line) {
            seen.push(line);
            kept.push(index);
        }
    }
    kept
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> Option<SocketAddr> {
        Some(text.parse().unwrap())
    }

    #[test]
    fn one_socket_for_each_other_line() {
        let main: SocketAddr = "203.0.113.7:4000".parse().unwrap();
        // The report's pattern: lines at random, several sockets on each.
        let probes = [
            at("203.0.114.9:4001"),
            at("198.51.100.4:4002"),
            None,
            at("198.51.7.4:4003"),
            at("192.0.2.1:4004"),
        ];
        // 203.0.114.9 is the main socket's /16; 198.51.100.4 a second line; 198.51.7.4 the same; 192.0.2.1 a third.
        assert_eq!(keep(main, &probes), vec![1, 4]);
        // One line only: none kept.
        assert_eq!(
            keep(main, &[at("203.0.1.1:1"), at("203.0.2.2:2")]),
            Vec::<usize>::new()
        );
    }

    #[test]
    fn a_network_with_one_line_is_not_probed_again_for_a_while() {
        let local = Ipv4Addr::new(10, 9, 8, 7);
        assert_eq!(probes(local), PROBES);
        learned(local, false);
        assert_eq!(probes(local), 0);
        learned(local, true);
        assert_eq!(probes(local), PROBES);
    }
}
