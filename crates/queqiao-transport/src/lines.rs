//! Extra sockets for networks with several public mappings. Select using every
//! address observed on each socket. Two exits can be in the same /16, and the
//! last STUN response need not represent the route to the peer.

use std::collections::HashSet;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Sockets opened to find the other lines: with lines taken at random (4, 3 and 1 of 8 sockets in the report), four
/// find a second line almost always.
pub(crate) const PROBES: usize = 4;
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

/// Prefer sockets contributing the most unseen IPs. On a multi-exit NAT keep
/// alternate port mappings too, even if the same addresses appeared before.
/// Do not multiply candidate pairs for ordinary single-address home NATs.
pub(crate) fn keep(main: &[SocketAddr], probes: &[Vec<SocketAddr>]) -> Vec<usize> {
    let mut endpoints: HashSet<_> = main.iter().copied().collect();
    let mut seen: HashSet<IpAddr> = main.iter().map(SocketAddr::ip).collect();
    let mut kept = Vec::new();
    loop {
        let best = probes
            .iter()
            .enumerate()
            .filter_map(|(i, group)| {
                let new: HashSet<_> = group
                    .iter()
                    .filter(|a| !seen.contains(&a.ip()))
                    .map(SocketAddr::ip)
                    .collect();
                let adds_port = group.iter().any(|a| !endpoints.contains(a));
                (adds_port && (!new.is_empty() || seen.len() > 1))
                    .then_some((new.len(), std::cmp::Reverse(i)))
            })
            .max();
        let Some((_, std::cmp::Reverse(i))) = best else {
            break;
        };
        seen.extend(probes[i].iter().map(SocketAddr::ip));
        endpoints.extend(probes[i].iter().copied());
        kept.push(i);
    }
    kept
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn complete_sets_not_last_prefix() {
        let at = |text: &str| text.parse::<SocketAddr>().unwrap();
        let main = [at("203.0.113.7:4000")];
        let probes = [
            vec![at("203.0.113.7:4001")],
            vec![at("203.0.113.9:4002"), at("203.0.113.7:4002")],
            vec![],
            vec![at("192.0.2.1:4003"), at("198.51.100.1:4003")],
        ];
        assert_eq!(keep(&main, &probes), vec![3, 1, 0]);
        assert!(keep(&main, &probes[..1]).is_empty());
        assert_eq!(keep(&[], &probes[..1]), vec![0]);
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
