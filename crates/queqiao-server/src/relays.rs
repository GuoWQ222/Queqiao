//! The relays an account server hands out (the user, 2026-11-26: spread the relayed traffic over the servers): its
//! own TURN part ("main") and the relay servers that joined it (`queqiao-server relay`, with a key from `add-relay`).
//!
//! Automatic assignment combines reachability and probe cost at both endpoints, available capacity,
//! and recent picture and delivery reports for this sender/receiver pair. Both ends get the same
//! startup order. Quality reports affect subsequent assignments, never a running session.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use queqiao_core::account::{NamedRelay, Role, relay_list_order, relay_public_name};
use tokio::sync::mpsc::UnboundedSender;

use crate::link::ToRelay;
use crate::turn::{CREDENTIAL_SECONDS, TurnConfig};

/// The account server's own relay, by name.
pub const MAIN: &str = "main";
/// A relay a device did not measure counts as this far (one it could not reach goes after those it could).
const UNKNOWN_RTT_MS: f64 = 300.0;
/// A relay at full load counts as this much further, from half load on (linearly).
const LOAD_PENALTY_MS: f64 = 100.0;
/// From this share of its capacity a relay is full: handed out only when every relay is.
const FULL: f64 = 0.9;
/// What a session given to a relay is expected to add, until the relay's reports show it.
const RESERVE_MBPS: f64 = 10.0;
const RESERVE_FOR: Duration = Duration::from_secs(20);
/// A relay without a report for this long is not handed out (they report every 2 s).
const STALE: Duration = Duration::from_secs(10);
/// How long the order given to one end of a session is kept for the other end.
const CHOICE_FOR: Duration = Duration::from_secs(60);
/// Relays after the first, as backups.
const BACKUPS: usize = 2;
/// The account server's own relay's load is sampled this often.
const LOCAL_STEP: Duration = Duration::from_secs(2);

/// One relay as the account server knows it.
struct Relay {
    /// host:port (UDP) where clients reach its STUN and TURN; empty until its first report.
    address: String,
    key: [u8; 32],
    capacity_mbps: f64,
    rate_mbps: f64,
    allocations: u32,
    seen: Instant,
    /// Sessions given to it lately (not in its reports yet).
    reserved: Vec<Instant>,
    /// Its link (revocations go there); none for the account server's own relay.
    link: Option<(u64, UnboundedSender<String>)>,
    /// This link supplied a verified, nonce-bound failover term.
    term_witness: bool,
    /// Reached over TCP, and relaying only between its own allocations (`relay --prefer-tcp`): only for sessions
    /// whose two programs both can.
    tcp: bool,
    /// Its machine as it reported it (status.rs; none from relays before 2026-12-07).
    usage: Option<crate::status::Usage>,
    /// When its link began (failover.rs counts it once it has held for SETTLE).
    since: Instant,
}

impl Relay {
    fn load(&self, now: Instant) -> f64 {
        if self.capacity_mbps <= 0.0 {
            return 0.0;
        }
        let reserved = self
            .reserved
            .iter()
            .filter(|at| now.saturating_duration_since(**at) < RESERVE_FOR)
            .count() as f64;
        (self.rate_mbps + reserved * RESERVE_MBPS) / self.capacity_mbps
    }

    fn has_room(&self, load: f64, needed_kbps: u32) -> bool {
        self.capacity_mbps <= 0.0
            || (1.0 - load) * self.capacity_mbps * 1000.0 >= f64::from(needed_kbps)
    }

    fn available(&self, now: Instant) -> bool {
        !self.address.is_empty() && now.saturating_duration_since(self.seen) < STALE
    }
}

/// A relay for a session: where it is and the key its credentials are made with.
pub struct Assigned {
    #[cfg(test)]
    pub name: String,
    /// What the session window shows of it (its name; the account server's own: `serve --relay-name`).
    pub label: String,
    pub address: String,
    pub key: [u8; 32],
    /// Reached over TCP (`TurnAccess::tcp`).
    pub tcp: bool,
}

/// A relay to rank: the two ends' round trips to it summed, and its load (share of its capacity).
#[derive(Clone, Debug)]
pub struct Candidate {
    pub name: String,
    pub rtt_ms: f64,
    pub missing_ends: u8,
    pub impaired: bool,
    pub load: f64,
}

fn score(candidate: &Candidate) -> f64 {
    let over = ((candidate.load - 0.5) * 2.0).clamp(0.0, 1.0);
    candidate.rtt_ms + LOAD_PENALTY_MS * over
}

/// Both ends' round trips to the relay at `address` together. One that an end did not measure counts as UNKNOWN_RTT_MS;
/// but when one end has measured nothing at all yet (it logged in moments ago: its first measurement takes about
/// 0.5 s), the other end's round trip counts twice instead, so that its numbers decide (found 2026-12-01: every relay
/// 300 ms for that end, and the other end's gaps decided). A gap in a list that is otherwise there stays
/// UNKNOWN_RTT_MS: the two ends may be far apart, and an end's distance to a relay says nothing of the other's.
fn pair_rtt(
    mine: &HashMap<String, u32>,
    theirs: Option<&HashMap<String, u32>>,
    address: &str,
) -> f64 {
    let theirs_empty = theirs.is_none_or(HashMap::is_empty);
    let (a, b) = (
        mine.get(address).map(|ms| f64::from(*ms)),
        theirs
            .and_then(|theirs| theirs.get(address))
            .map(|ms| f64::from(*ms)),
    );
    match (a, b) {
        (Some(a), Some(b)) => a + b,
        (Some(a), None) if theirs_empty => 2.0 * a,
        (None, Some(b)) if mine.is_empty() => 2.0 * b,
        (a, b) => a.unwrap_or(UNKNOWN_RTT_MS) + b.unwrap_or(UNKNOWN_RTT_MS),
    }
}

/// The relays in the order to use them: not full before full, then the nearest (load counted in), then by name.
/// Equally good relays: the account server's own first (where every session went before there were others), then by
/// name. `own_last` (`queqiao-server own-relay last`): the account server's own after every other relay with room
/// (the user, 2026-12-07: its bandwidth kept for the accounts and the sessions' signalling as the accounts grow).
pub fn rank(mut candidates: Vec<Candidate>, own_last: bool) -> Vec<String> {
    candidates.sort_by(|a, b| {
        (a.load >= FULL)
            .cmp(&(b.load >= FULL))
            .then((own_last && a.name == MAIN).cmp(&(own_last && b.name == MAIN)))
            .then(a.missing_ends.cmp(&b.missing_ends))
            .then(a.impaired.cmp(&b.impaired))
            .then(score(a).total_cmp(&score(b)))
            .then((a.name != MAIN).cmp(&(b.name != MAIN)))
            .then(a.name.cmp(&b.name))
    });
    candidates.into_iter().map(|c| c.name).collect()
}

/// The order given to a session (its two device ids, in order), and when.
/// A pair's order: the relays' names, when it was made, and whether a viewer's choice put its relay first in it.
type Pair = (String, String); // (video sender, video receiver)
type Choices = HashMap<Pair, (Vec<String>, Instant, bool)>;

const QUALITY_FOR: Duration = Duration::from_secs(20 * 60);

#[derive(Default, Clone, Copy)]
struct Quality {
    healthy: Option<(Instant, u32)>,
    constrained: Option<(Instant, u32)>,
    picture_bad: Option<(Instant, u32)>,
    picture_good: Option<(Instant, u32)>,
}

impl Quality {
    fn fresh(sample: Option<(Instant, u32)>, now: Instant) -> Option<(Instant, u32)> {
        sample.filter(|(at, _)| now.saturating_duration_since(*at) < QUALITY_FOR)
    }

    fn last_demand(&self) -> Option<(Instant, u32)> {
        [
            self.healthy,
            self.constrained,
            self.picture_good,
            self.picture_bad,
        ]
        .into_iter()
        .flatten()
        .max_by_key(|(at, _)| *at)
    }

    fn picture_failing(&self, now: Instant) -> bool {
        self.picture_bad
            .is_some_and(|(at, _)| now.saturating_duration_since(at) < Duration::from_secs(120))
    }

    fn startup_cost(&self, now: Instant) -> f64 {
        let cost = self.penalty(now);
        if cost == 0.0 && Self::fresh(self.picture_good, now).is_some() {
            -12.0
        } else {
            cost
        }
    }

    fn penalty(&self, now: Instant) -> f64 {
        let latest = self
            .constrained
            .into_iter()
            .chain(self.picture_bad)
            .max_by_key(|(at, _)| *at);
        Self::fresh(latest, now).map_or(0.0, |(at, _)| {
            120.0
                * (1.0
                    - now.saturating_duration_since(at).as_secs_f64() / QUALITY_FOR.as_secs_f64())
        })
    }
}

#[derive(Default)]
struct QualityHistory {
    pairs: HashMap<Pair, HashMap<IpAddr, Quality>>,
    last_cleanup: Option<Instant>,
}

impl QualityHistory {
    fn record(
        &mut self,
        pair: Pair,
        ip: IpAddr,
        kbps: u32,
        constrained: bool,
        reporter: Role,
        now: Instant,
    ) {
        if self
            .last_cleanup
            .is_none_or(|last| now - last >= Duration::from_secs(60))
        {
            self.pairs.retain(|_, relays| {
                relays.retain(|_, q| {
                    Quality::fresh(q.healthy, now).is_some()
                        || Quality::fresh(q.constrained, now).is_some()
                        || Quality::fresh(q.picture_bad, now).is_some()
                        || Quality::fresh(q.picture_good, now).is_some()
                });
                !relays.is_empty()
            });
            self.last_cleanup = Some(now);
        }
        if self.pairs.len() >= 8192 && !self.pairs.contains_key(&pair) {
            return;
        }
        let relays = self.pairs.entry(pair).or_default();
        if relays.len() >= 32 && !relays.contains_key(&ip) {
            return;
        }
        let entry = relays.entry(ip).or_default();
        if reporter == Role::Viewer {
            if constrained {
                entry.picture_bad = Some((now, kbps));
                entry.picture_good = None;
            } else {
                entry.picture_good = Some((now, kbps));
                entry.picture_bad = None;
            }
            return;
        }
        if constrained {
            // Keep the demand that failed before the encoder backed off.
            let needed =
                Quality::fresh(entry.constrained, now).map_or(kbps, |(_, old)| old.max(kbps));
            entry.constrained = Some((now, needed));
            entry.healthy = None;
        } else {
            entry.healthy = Some((now, kbps));
            if entry
                .constrained
                .is_some_and(|(_, needed)| kbps >= needed.saturating_mul(9) / 10)
            {
                entry.constrained = None;
            }
        }
    }
}

pub struct Relays {
    quality: Mutex<QualityHistory>,
    local: Option<Arc<TurnConfig>>,
    /// The name the account server's own relay is shown by (`serve --relay-name`; empty: none shown).
    main_label: String,
    relays: Mutex<HashMap<String, Relay>>,
    /// The order given to a session's devices (the pair of device ids, in order), for the other one.
    choices: Mutex<Choices>,
    /// Revocations of the last CREDENTIAL_SECONDS, for relays that join later: (device, program) -> Unix seconds.
    revoked: Mutex<HashMap<(String, String), u64>>,
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

impl Relays {
    /// The account server's own relay (if its TURN part is on), with `capacity_mbps` (0: unknown).
    pub fn new(
        local: Option<Arc<TurnConfig>>,
        capacity_mbps: f64,
        main_label: &str,
    ) -> Arc<Relays> {
        let mut relays = HashMap::new();
        if let Some(config) = &local {
            relays.insert(
                MAIN.to_string(),
                Relay {
                    address: config.address(),
                    key: config.secret,
                    capacity_mbps,
                    rate_mbps: 0.0,
                    allocations: 0,
                    seen: Instant::now(),
                    reserved: Vec::new(),
                    link: None,
                    term_witness: false,
                    tcp: config.prefer_tcp,
                    usage: None,
                    since: Instant::now(),
                },
            );
        }
        Arc::new(Relays {
            local,
            main_label: main_label.to_string(),
            relays: Mutex::new(relays),
            choices: Mutex::new(HashMap::new()),
            quality: Mutex::default(),
            revoked: Mutex::new(HashMap::new()),
        })
    }

    /// Samples the account server's own relay's load every LOCAL_STEP (it has no link to report on).
    pub async fn watch_local(self: Arc<Relays>) {
        let Some(config) = self.local.clone() else {
            return;
        };
        let mut last = (config.relayed.load(Ordering::Relaxed), Instant::now());
        loop {
            tokio::time::sleep(LOCAL_STEP).await;
            let now = (config.relayed.load(Ordering::Relaxed), Instant::now());
            let seconds = now
                .1
                .saturating_duration_since(last.1)
                .as_secs_f64()
                .max(0.001);
            let rate_mbps = now.0.saturating_sub(last.0) as f64 * 8.0 / seconds / 1e6;
            last = now;
            if let Ok(mut relays) = self.relays.lock()
                && let Some(main) = relays.get_mut(MAIN)
            {
                main.rate_mbps = rate_mbps;
                main.allocations = config.allocations.load(Ordering::Relaxed) as u32;
                main.seen = now.1;
            }
        }
    }

    /// The STUN addresses of the relays handed out now (`Welcome`), for the devices to measure.
    pub fn addresses(&self) -> Vec<String> {
        let now = Instant::now();
        let Ok(relays) = self.relays.lock() else {
            return Vec::new();
        };
        let mut addresses: Vec<String> = relays
            .values()
            .filter(|relay| relay.available(now))
            .map(|relay| relay.address.clone())
            .collect();
        addresses.sort();
        addresses.dedup();
        addresses
    }

    fn public_label<'a>(&'a self, name: &'a str) -> &'a str {
        relay_public_name(if name == MAIN { &self.main_label } else { name })
    }

    /// The relays handed out now that have a name, by name (`Welcome`): the viewer offers them as its choice of relay
    /// server (the user, 2026-11-29). The account server's own goes by its `--relay-name`, and not without one.
    pub fn named(&self) -> Vec<NamedRelay> {
        let now = Instant::now();
        let Ok(relays) = self.relays.lock() else {
            return Vec::new();
        };
        let mut named: Vec<NamedRelay> = relays
            .iter()
            .filter(|(_, relay)| relay.available(now))
            .map(|(name, relay)| NamedRelay {
                name: self.public_label(name).to_owned(),
                address: relay.address.clone(),
                tcp: relay.tcp,
            })
            .filter(|relay| !relay.name.is_empty())
            .collect();
        NamedRelay::sort_for_display(&mut named);
        named
    }

    /// Report only measured traffic. Admission reservations are for ranking, not usage.
    pub fn bandwidth_pct(&self) -> Vec<(String, u16)> {
        let now = Instant::now();
        let Ok(relays) = self.relays.lock() else {
            return vec![];
        };
        relays
            .values()
            .filter(|r| {
                r.available(now)
                    && now.saturating_duration_since(r.seen) < Duration::from_secs(10)
                    && r.capacity_mbps.is_finite()
                    && r.capacity_mbps > 0.0
                    && r.rate_mbps.is_finite()
                    && r.rate_mbps >= 0.0
            })
            .map(|r| {
                (
                    r.address.clone(),
                    (100.0 * r.rate_mbps / r.capacity_mbps).round().min(100.0) as u16,
                )
            })
            .collect()
    }

    /// Whether `address` is a relay's (what a device may report a round trip for).
    pub fn is_relay(&self, address: &str) -> bool {
        self.relays
            .lock()
            .is_ok_and(|relays| relays.values().any(|relay| relay.address == address))
    }

    pub fn record_quality(
        &self,
        agent: &str,
        viewer: &str,
        ip: IpAddr,
        kbps: u32,
        constrained: bool,
        reporter: Role,
    ) {
        if let Ok(mut history) = self.quality.lock() {
            history.record(
                (agent.into(), viewer.into()),
                ip,
                kbps,
                constrained,
                reporter,
                Instant::now(),
            );
        }
    }

    /// The relays for a session of `me` with `peer` (device ids), best first: `mine` and `theirs` are the round trips
    /// the two measured (by relay address). The other end of the same session, asking within CHOICE_FOR, gets the
    /// same order. `prefer` (tests: an IP address) puts the relay there first. `tcp`: both programs reach relays over
    /// TCP (`RelayRtts::tcp`); without it the relays that want TCP are left out.
    ///
    /// The other end, asking within CHOICE_FOR, gets the relay `prefer` put first, first too (2026-12-01: a person chose
    /// the Hong Kong relay for a PC in Hong Kong, and the PC kept its relay in Beijing, through which the path stayed).
    /// A relay that wants TCP relays only between its own allocations, so both ends must be on it anyway.
    /// `own_last`: the account server's own relay after the others with room (`rank`).
    pub fn assign(
        &self,
        pair: Option<(&str, &str)>,
        mine: &HashMap<String, u32>,
        theirs: Option<&HashMap<String, u32>>,
        prefer: Option<&str>,
        tcp: bool,
        own_last: bool,
    ) -> Vec<Assigned> {
        // Back to the automatic choice (the viewer's, or its agent following it): the relay chosen before for the pair
        // is forgotten, and the relays ranked again; the other end, asking within CHOICE_FOR, gets that order.
        let pair = pair.map(|(agent, viewer)| (agent.to_owned(), viewer.to_owned()));
        if prefer == Some(queqiao_core::account::AUTOMATIC_RELAY)
            && let Some(pair) = pair.as_ref()
        {
            self.forget_choice(pair);
        }
        let mut assigned = self.ranked(pair.as_ref(), mine, theirs, tcp, own_last);
        if let Some(wanted) = prefer.filter(|name| !name.is_empty())
            && let Some(at) = assigned.iter().position(|relay| {
                // Previously saved choices may use the enrollment name from an older server.
                relay.label == relay_public_name(wanted)
                    || relay
                        .address
                        .parse::<std::net::SocketAddr>()
                        .is_ok_and(|address| address.ip().to_string() == wanted)
            })
        {
            let wanted = assigned.remove(at);
            if let Some(pair) = pair.as_ref() {
                self.put_first_for_both(pair, &wanted.address);
            }
            assigned.insert(0, wanted);
        }
        assigned.truncate(1 + BACKUPS);
        assigned
    }

    /// The pair's order dropped when a viewer's choice made it (a relay put first): the next request ranks again.
    fn forget_choice(&self, pair: &Pair) {
        if let Ok(mut choices) = self.choices.lock()
            && choices.get(pair).is_some_and(|(_, _, chosen)| *chosen)
        {
            choices.remove(pair);
        }
    }

    /// The pair's order (as the other end gets it within CHOICE_FOR) with the relay at `address` first.
    fn put_first_for_both(&self, pair: &Pair, address: &str) {
        let name = self.relays.lock().ok().and_then(|relays| {
            relays
                .iter()
                .find(|(_, relay)| relay.address == address)
                .map(|(name, _)| name.clone())
        });
        if let (Some(name), Ok(mut choices)) = (name, self.choices.lock())
            && let Some((order, _, chosen)) = choices.get_mut(pair)
        {
            order.retain(|other| *other != name);
            order.insert(0, name);
            *chosen = true;
        }
    }

    fn ranked(
        &self,
        pair: Option<&Pair>,
        mine: &HashMap<String, u32>,
        theirs: Option<&HashMap<String, u32>>,
        tcp: bool,
        own_last: bool,
    ) -> Vec<Assigned> {
        let now = Instant::now();
        let history = pair
            .and_then(|pair| self.quality.lock().ok()?.pairs.get(pair).cloned())
            .unwrap_or_default();
        let Ok(mut relays) = self.relays.lock() else {
            return Vec::new();
        };
        let kept = pair.and_then(|pair| {
            let mut choices = self.choices.lock().ok()?;
            choices.retain(|_, (_, at, _)| now.saturating_duration_since(*at) < CHOICE_FOR);
            choices.get(pair).map(|(order, _, _)| order.clone())
        });
        let order = match kept {
            Some(order) => order,
            None => {
                let recent_demand = history
                    .values()
                    .filter_map(Quality::last_demand)
                    .filter(|(at, _)| now.saturating_duration_since(*at) < Duration::from_secs(120))
                    .max_by_key(|(at, _)| *at)
                    .map(|(_, kbps)| kbps);
                let candidates = relays
                    .iter()
                    .filter(|(_, relay)| relay.available(now) && (tcp || !relay.tcp))
                    .map(|(name, relay)| {
                        let quality = relay
                            .address
                            .parse::<SocketAddr>()
                            .ok()
                            .and_then(|addr| history.get(&addr.ip()))
                            .copied()
                            .unwrap_or_default();
                        let load = relay.load(now);
                        Candidate {
                            name: name.clone(),
                            missing_ends: u8::from(
                                !mine.is_empty() && !mine.contains_key(&relay.address),
                            ) + u8::from(theirs.is_some_and(|rtts| {
                                !rtts.is_empty() && !rtts.contains_key(&relay.address)
                            })),
                            impaired: quality.picture_failing(now)
                                || recent_demand.is_some_and(|kbps| !relay.has_room(load, kbps)),
                            rtt_ms: pair_rtt(mine, theirs, &relay.address)
                                + quality.startup_cost(now),
                            load,
                        }
                    })
                    .collect();
                let mut order = rank(candidates, own_last);
                // Neither end measured any relay (programs from before several relays: they also use only the first
                // relay given, never a backup): the account server's own, as before, whatever its load. A relay
                // they cannot reach would end their relayed sessions.
                let measured = !mine.is_empty() || theirs.is_some_and(|theirs| !theirs.is_empty());
                if !measured && let Some(at) = order.iter().position(|name| name == MAIN) {
                    let main = order.remove(at);
                    order.insert(0, main);
                }
                // The session is expected on the first, until its reports show it.
                if let Some(first) = order.first().and_then(|name| relays.get_mut(name)) {
                    first
                        .reserved
                        .retain(|at| now.saturating_duration_since(*at) < RESERVE_FOR);
                    first.reserved.push(now);
                }
                if let (Some(pair), Ok(mut choices)) = (pair, self.choices.lock()) {
                    choices.insert(pair.clone(), (order.clone(), now, false));
                }
                order
            }
        };
        order
            .iter()
            .filter_map(|name| {
                let relay = relays
                    .get(name)
                    .filter(|relay| relay.available(now) && (tcp || !relay.tcp))?;
                Some(Assigned {
                    #[cfg(test)]
                    name: name.clone(),
                    label: self.public_label(name).to_owned(),
                    address: relay.address.clone(),
                    key: relay.key,
                    tcp: relay.tcp,
                })
            })
            .collect()
    }

    /// A relay server proved it has `name`'s key: its link (`id`, revocations go to `sender`) replaces any earlier one.
    /// It is handed out once it reports where it is.
    pub fn joined(
        &self,
        name: &str,
        key: [u8; 32],
        id: u64,
        sender: UnboundedSender<String>,
        term_witness: bool,
    ) {
        // What was revoked lately goes to it first.
        let now = unix_now();
        // Keep this lock until the new sender is installed, so a concurrent revocation
        // either goes in the replay or reaches the installed sender.
        let Ok(mut revoked) = self.revoked.lock() else {
            return;
        };
        revoked.retain(|_, at| at.saturating_add(CREDENTIAL_SECONDS) >= now);
        for ((device, program), at) in revoked.iter() {
            let message = ToRelay::Revoke {
                device: device.clone(),
                programs: vec![program.clone()],
                at: *at,
            };
            if let Ok(text) = serde_json::to_string(&message) {
                let _ = sender.send(text);
            }
        }
        if let Ok(mut relays) = self.relays.lock() {
            relays.insert(
                name.to_string(),
                Relay {
                    address: String::new(),
                    key,
                    capacity_mbps: 0.0,
                    rate_mbps: 0.0,
                    allocations: 0,
                    seen: Instant::now(),
                    reserved: Vec::new(),
                    link: Some((id, sender)),
                    term_witness,
                    tcp: false,
                    usage: None,
                    since: Instant::now(),
                },
            );
        }
    }

    /// A relay's report on link `id` (one replaced by a newer link is ignored).
    #[allow(clippy::too_many_arguments)]
    pub fn report(
        &self,
        name: &str,
        id: u64,
        address: String,
        capacity_mbps: f64,
        rate_mbps: f64,
        allocations: u32,
        tcp: bool,
        usage: Option<crate::status::Usage>,
    ) {
        if let Ok(mut relays) = self.relays.lock()
            && let Some(relay) = relays.get_mut(name)
            && relay.link.as_ref().is_some_and(|(link, _)| *link == id)
        {
            relay.address = address;
            relay.capacity_mbps = capacity_mbps;
            relay.rate_mbps = rate_mbps;
            relay.allocations = allocations;
            relay.tcp = tcp;
            relay.usage = usage;
            relay.seen = Instant::now();
        }
    }

    /// Link `id` of relay `name` ended: it is no longer handed out (unless a newer link took its place).
    pub fn left(&self, name: &str, id: u64) {
        if let Ok(mut relays) = self.relays.lock()
            && relays
                .get(name)
                .is_some_and(|relay| relay.link.as_ref().is_some_and(|(link, _)| *link == id))
        {
            relays.remove(name);
        }
    }

    /// The relay credentials `programs` of `device` were given until now stop working on every relay.
    pub fn revoke(&self, device: &str, programs: &[&str]) {
        self.revoke_at(device, programs, unix_now());
    }

    pub fn revoke_at(&self, device: &str, programs: &[&str], at: u64) {
        if let Some(local) = &self.local {
            local.revoke_at(device, programs, at);
        }
        if let Ok(mut revoked) = self.revoked.lock() {
            for program in programs {
                let cutoff = revoked
                    .entry((device.to_string(), (*program).to_string()))
                    .or_insert(at);
                *cutoff = (*cutoff).max(at);
            }
        }
        let message = ToRelay::Revoke {
            device: device.to_string(),
            programs: programs.iter().map(|p| (*p).to_string()).collect(),
            at,
        };
        let Ok(text) = serde_json::to_string(&message) else {
            return;
        };
        if let Ok(relays) = self.relays.lock() {
            for relay in relays.values() {
                if let Some((_, sender)) = &relay.link {
                    let _ = sender.send(text.clone());
                }
            }
        }
    }

    /// Every relay as it stands now, for the account server's status (status.rs): its own under its `--relay-name`
    /// (or "main"), with `own_usage`, the account server's own figures.
    pub fn statuses(
        &self,
        own_usage: Option<crate::status::Usage>,
    ) -> Vec<crate::status::RelayStatus> {
        let now = Instant::now();
        let Ok(relays) = self.relays.lock() else {
            return Vec::new();
        };
        let mut statuses: Vec<crate::status::RelayStatus> = relays
            .iter()
            .map(|(name, relay)| crate::status::RelayStatus {
                name: if name == MAIN && !self.main_label.is_empty() {
                    self.main_label.clone()
                } else {
                    name.clone()
                },
                address: relay.address.clone(),
                rate_mbps: (relay.rate_mbps * 10.0).round() / 10.0,
                capacity_mbps: relay.capacity_mbps,
                allocations: relay.allocations,
                seen_s: now
                    .saturating_duration_since(relay.seen)
                    .as_secs_f64()
                    .round(),
                available: relay.available(now),
                term_witness: relay.term_witness,
                usage: if name == MAIN { own_usage } else { relay.usage },
            })
            .collect();
        statuses.sort_by_cached_key(|relay| relay_list_order(&relay.name));
        statuses
    }

    /// The relay servers linked for failover's count (failover.rs): their link has held for SETTLE and they reported
    /// within STALE. The account server's own is left out.
    pub fn linked(&self) -> Vec<String> {
        let now = Instant::now();
        let Ok(relays) = self.relays.lock() else {
            return Vec::new();
        };
        relays
            .iter()
            .filter(|(name, relay)| {
                *name != MAIN
                    && relay.link.is_some()
                    && now.saturating_duration_since(relay.since) >= crate::failover::SETTLE
                    && now.saturating_duration_since(relay.seen) < STALE
            })
            .map(|(name, _)| name.clone())
            .collect()
    }

    /// `message` to every relay server linked now.
    pub fn broadcast(&self, message: &ToRelay) {
        let Ok(text) = serde_json::to_string(message) else {
            return;
        };
        if let Ok(relays) = self.relays.lock() {
            for relay in relays.values() {
                if let Some((_, sender)) = &relay.link {
                    let _ = sender.send(text.clone());
                }
            }
        }
    }

    /// One line per relay, for the server's log.
    pub fn summary(&self) -> String {
        let now = Instant::now();
        let Ok(relays) = self.relays.lock() else {
            return String::new();
        };
        let mut lines: Vec<String> = relays
            .iter()
            .map(|(name, relay)| {
                format!(
                    "{name} {}{} {:.1}/{:.0} Mbit/s, {} allocations{}",
                    relay.address,
                    if relay.tcp { " (TCP)" } else { "" },
                    relay.rate_mbps,
                    relay.capacity_mbps,
                    relay.allocations,
                    if relay.available(now) {
                        ""
                    } else {
                        " (not handed out)"
                    }
                )
            })
            .collect();
        lines.sort();
        lines.join("; ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Mainland China's servers first (in the README's order, then other cities), then Hong Kong, then overseas by
    /// name; a place's numbered servers together and in order.
    #[test]
    fn an_end_that_measured_nothing_yet_lets_the_other_ends_numbers_decide() {
        let rtts = |pairs: &[(&str, u32)]| -> HashMap<String, u32> {
            pairs
                .iter()
                .map(|(a, ms)| ((*a).to_string(), *ms))
                .collect()
        };
        let (beijing, hong_kong) = ("198.51.100.1:3478", "198.51.100.2:3478");
        // The viewer logged in moments ago; the agent near Hong Kong measured both.
        let none = HashMap::new();
        let agent = rtts(&[(beijing, 85), (hong_kong, 3)]);
        assert_eq!(pair_rtt(&none, Some(&agent), hong_kong), 6.0);
        assert_eq!(pair_rtt(&none, Some(&agent), beijing), 170.0);
        assert_eq!(pair_rtt(&agent, Some(&none), hong_kong), 6.0);
        // Both measured: the sum. A gap in a list that is there: as far away.
        let viewer = rtts(&[(beijing, 25)]);
        assert_eq!(pair_rtt(&viewer, Some(&agent), beijing), 110.0);
        assert_eq!(
            pair_rtt(&viewer, Some(&agent), hong_kong),
            UNKNOWN_RTT_MS + 3.0
        );
        // Neither measured anything (programs from before): every relay alike.
        assert_eq!(pair_rtt(&none, Some(&none), beijing), 2.0 * UNKNOWN_RTT_MS);
        assert_eq!(pair_rtt(&none, None, beijing), 2.0 * UNKNOWN_RTT_MS);
    }

    #[test]
    fn a_relay_that_wants_tcp_goes_only_to_pairs_that_can_and_to_both_ends() {
        let relays = Relays::new(None, 0.0, "");
        for (index, (name, tcp)) in [("guangzhou", false), ("hong-kong-2", true)]
            .iter()
            .enumerate()
        {
            let (sender, _) = tokio::sync::mpsc::unbounded_channel();
            relays.joined(name, [index as u8; 32], index as u64, sender, true);
            relays.report(
                name,
                index as u64,
                format!("198.51.100.{}:3478", index + 1),
                100.0,
                0.0,
                0,
                *tcp,
                None,
            );
        }
        let named: Vec<(String, bool)> = relays
            .named()
            .into_iter()
            .map(|relay| (relay.name, relay.tcp))
            .collect();
        assert_eq!(
            named,
            [
                ("guangzhou".to_string(), false),
                ("hong-kong-2".to_string(), true)
            ]
        );
        let names = |assigned: &[Assigned]| {
            assigned
                .iter()
                .map(|a| (a.name.clone(), a.tcp))
                .collect::<Vec<_>>()
        };
        // Hong Kong nearer to both.
        let rtts: HashMap<String, u32> = [
            ("198.51.100.1:3478".into(), 40),
            ("198.51.100.2:3478".into(), 20),
        ]
        .into();
        // A pair of which one cannot: never Hong Kong, however near.
        let old = relays.assign(
            Some(("a1", "v1")),
            &rtts,
            Some(&rtts),
            None,
            false,
            false,
        );
        assert_eq!(names(&old), [("guangzhou".to_string(), false)]);
        let chosen = relays.assign(
            Some(("a1b", "v1b")),
            &rtts,
            Some(&rtts),
            Some("198.51.100.2"),
            false,
            false,
        );
        assert_eq!(names(&chosen), [("guangzhou".to_string(), false)]);
        // Both can: Hong Kong first for both, over TCP.
        let first = relays.assign(
            Some(("a2", "v2")),
            &rtts,
            Some(&rtts),
            None,
            true,
            false,
        );
        let second = relays.assign(Some(("a2", "v2")), &rtts, None, None, true, false);
        assert_eq!(names(&first)[0], ("hong-kong-2".to_string(), true));
        assert_eq!(names(&first), names(&second));
        // Guangzhou nearer, but the viewer chose Hong Kong: the agent, asking after it, gets Hong Kong first too (it
        // relays only between its own allocations).
        let near: HashMap<String, u32> = [
            ("198.51.100.1:3478".into(), 10),
            ("198.51.100.2:3478".into(), 40),
        ]
        .into();
        let viewer = relays.assign(
            Some(("a3", "v3")),
            &near,
            Some(&near),
            Some("198.51.100.2"),
            true,
            false,
        );
        let agent = relays.assign(Some(("a3", "v3")), &near, None, None, true, false);
        assert_eq!(names(&viewer)[0].0, "hong-kong-2");
        assert_eq!(names(&agent)[0].0, "hong-kong-2");
        // A relay that does not want TCP, chosen: first for the other end too (it follows the choice).
        let viewer = relays.assign(
            Some(("a4", "v4")),
            &rtts,
            Some(&rtts),
            Some("198.51.100.1"),
            true,
            false,
        );
        let agent = relays.assign(Some(("a4", "v4")), &rtts, None, None, true, false);
        assert_eq!(names(&viewer)[0].0, "guangzhou");
        assert_eq!(names(&agent)[0].0, "guangzhou");
        assert!(
            relays
                .summary()
                .contains("hong-kong-2 198.51.100.2:3478 (TCP)")
        );
    }

    #[test]
    fn relay_servers_are_listed_china_then_hong_kong_then_overseas() {
        let mut names = vec![
            "los-angeles-2",
            "shanghai",
            "tokyo",
            "hong-kong",
            "chengdu",
            "los-angeles-1",
            "Beijing",
            "guangzhou",
            "wuhan",
            "hong_kong-2",
        ];
        names.sort_by_cached_key(|name| relay_list_order(name));
        assert_eq!(
            names,
            [
                "Beijing",
                "shanghai",
                "guangzhou",
                "chengdu",
                "wuhan",
                "hong-kong",
                "hong_kong-2",
                "los-angeles-1",
                "los-angeles-2",
                "tokyo",
            ]
        );
    }

    fn candidate(name: &str, rtt_ms: f64, load: f64) -> Candidate {
        Candidate {
            name: name.into(),
            rtt_ms,
            missing_ends: 0,
            impaired: false,
            load,
        }
    }

    #[test]
    fn the_own_relay_last_goes_after_every_other_with_room() {
        let candidates = || {
            vec![
                candidate(MAIN, 10.0, 0.0),
                candidate("shanghai", 40.0, 0.2),
                candidate("la1", 300.0, 0.0),
                candidate("guangzhou", 30.0, 0.95),
            ]
        };
        assert_eq!(
            rank(candidates(), false),
            [MAIN, "shanghai", "la1", "guangzhou"]
        );
        // Last among those with room; a full one still after it.
        assert_eq!(
            rank(candidates(), true),
            ["shanghai", "la1", MAIN, "guangzhou"]
        );
    }

    #[test]
    fn the_nearest_relay_with_room_comes_first() {
        // Nearest first while there is room.
        let order = rank(
            vec![
                candidate("beijing", 80.0, 0.1),
                candidate("shanghai", 40.0, 0.2),
                candidate("guangzhou", 60.0, 0.0),
            ],
            false,
        );
        assert_eq!(order, ["shanghai", "guangzhou", "beijing"]);
        // Shanghai at 80 % counts 60 ms further: Guangzhou (20 ms further) goes first.
        let order = rank(
            vec![
                candidate("shanghai", 40.0, 0.8),
                candidate("guangzhou", 60.0, 0.0),
            ],
            false,
        );
        assert_eq!(order, ["guangzhou", "shanghai"]);
        // A full relay comes after every other, however near.
        let order = rank(
            vec![
                candidate("shanghai", 10.0, 0.95),
                candidate("chengdu", 290.0, 0.1),
            ],
            false,
        );
        assert_eq!(order, ["chengdu", "shanghai"]);
        // All full: still the nearest first; equal ones by name.
        let order = rank(
            vec![
                candidate("b", 50.0, 0.95),
                candidate("a", 50.0, 0.95),
                candidate("c", 20.0, 0.99),
            ],
            false,
        );
        assert_eq!(order, ["c", "a", "b"]);
    }

    fn relays_with(names: &[(&str, &str)]) -> Arc<Relays> {
        let relays = Relays::new(None, 0.0, "");
        for (index, (name, address)) in names.iter().enumerate() {
            let (sender, _) = tokio::sync::mpsc::unbounded_channel();
            relays.joined(name, [index as u8; 32], index as u64, sender, true);
            relays.report(
                name,
                index as u64,
                (*address).to_string(),
                100.0,
                0.0,
                0,
                false,
                None,
            );
        }
        relays
    }

    #[test]
    fn quality_is_directional_and_only_affects_new_assignments() {
        let relays = relays_with(&[("near", "192.0.2.1:3478"), ("other", "192.0.2.2:3478")]);
        let rtts = HashMap::from([("192.0.2.1:3478".into(), 10), ("192.0.2.2:3478".into(), 30)]);
        let near = "192.0.2.1".parse().unwrap();
        let pick = |agent, viewer, prefer| {
            relays.assign(
                Some((agent, viewer)),
                &rtts,
                Some(&rtts),
                prefer,
                false,
                false,
            )[0]
            .name
            .clone()
        };
        assert_eq!(pick("a", "v", None), "near");
        relays.record_quality("a", "v", near, 12_000, true, Role::Agent);
        assert_eq!(pick("a", "v", None), "near"); // same session, other endpoint
        relays.choices.lock().unwrap().clear();
        assert_eq!(pick("v", "a", None), "near");
        assert_eq!(pick("a", "other-viewer", None), "near");
        assert_eq!(pick("a", "v", None), "other");
        assert_eq!(pick("a", "v", Some("192.0.2.1")), "near");
        relays.record_quality("a", "v", near, 12_000, false, Role::Agent);
        assert_eq!(
            pick("a", "v", Some(queqiao_core::account::AUTOMATIC_RELAY)),
            "near"
        );
    }

    #[test]
    fn a_relay_measured_at_both_ends_beats_an_unanswered_shortcut() {
        let relays = relays_with(&[("known", "192.0.2.1:3478"), ("partial", "192.0.2.2:3478")]);
        let a = HashMap::from([("192.0.2.1:3478".into(), 250), ("192.0.2.2:3478".into(), 1)]);
        let b = HashMap::from([("192.0.2.1:3478".into(), 180)]);
        assert_eq!(
            relays.assign(None, &a, Some(&b), None, false, false)[0].name,
            "known"
        );
    }

    #[test]
    fn repeated_picture_damage_outweighs_a_large_latency_advantage_at_startup() {
        let relays = relays_with(&[("fast", "192.0.2.1:3478"), ("stable", "192.0.2.2:3478")]);
        let rtts = HashMap::from([("192.0.2.1:3478".into(), 5), ("192.0.2.2:3478".into(), 120)]);
        let ip = "192.0.2.1".parse().unwrap();
        relays.record_quality("a", "v", ip, 8000, true, Role::Viewer);
        assert_eq!(
            relays.assign(
                Some(("a", "v")),
                &rtts,
                Some(&rtts),
                None,
                true,
                false
            )[0]
            .name,
            "stable"
        );
        assert_eq!(
            relays.assign(
                Some(("v", "a")),
                &rtts,
                Some(&rtts),
                None,
                true,
                false
            )[0]
            .name,
            "fast"
        );
    }

    #[test]
    fn expired_quality_stops_affecting_new_sessions() {
        let now = Instant::now();
        let ip = "192.0.2.3".parse().unwrap();
        let pair = ("a".into(), "v".into());
        let mut history = QualityHistory::default();
        history.record(pair.clone(), ip, 20_000, true, Role::Agent, now);
        let reading = history.pairs[&pair][&ip];
        assert!(reading.penalty(now) > reading.penalty(now + QUALITY_FOR / 2));
        assert_eq!(reading.penalty(now + QUALITY_FOR), 0.0);
        history.record(
            ("b".into(), "v".into()),
            ip,
            10_000,
            false,
            Role::Agent,
            now + QUALITY_FOR,
        );
        assert!(!history.pairs.contains_key(&pair));
    }

    #[test]
    fn public_name_matches_the_menu_and_turn_and_preserves_a_saved_choice() {
        let relays = relays_with(&[
            ("beijing", "192.0.2.1:3478"),
            ("heyuan", "192.0.2.2:3478"),
            ("wulanchabu", "192.0.2.3:3478"),
            ("beijing-4", "192.0.2.4:3478"),
            ("guangzhou-2", "192.0.2.5:3478"),
            ("wuhan-2", "192.0.2.6:3478"),
            ("guangzhou-3", "192.0.2.7:3478"),
            ("wuhan", "192.0.2.8:3478"),
        ]);
        let named = relays.named();
        assert_eq!(
            named.iter().map(|r| r.name.as_str()).collect::<Vec<_>>(),
            [
                "beijing",
                "北京4",
                "广州2",
                "广州3",
                "wuhan",
                "武汉2",
                "河源",
                "乌兰察布"
            ]
        );
        let none = HashMap::new();
        for (id, label) in [
            ("beijing-4", "北京4"),
            ("guangzhou-2", "广州2"),
            ("guangzhou-3", "广州3"),
            ("wuhan-2", "武汉2"),
        ] {
            for saved in [id, label] {
                let assigned = relays.assign(None, &none, None, Some(saved), false, false);
                assert_eq!(assigned[0].name, id);
                assert_eq!(assigned[0].label, label);
            }
        }
        for saved in ["heyuan", "河源", "192.0.2.2"] {
            let assigned = relays.assign(
                Some(("a", "v")),
                &none,
                None,
                Some(saved),
                false,
                false,
            );
            assert_eq!(assigned[0].name, "heyuan");
            assert_eq!(assigned[0].label, "河源");
            assert_eq!(assigned[0].address, "192.0.2.2:3478");
        }
        for saved in ["Wulanchabu", "乌兰察布", "192.0.2.3"] {
            let assigned = relays.assign(None, &none, None, Some(saved), false, false);
            assert_eq!(assigned[0].name, "wulanchabu");
            assert_eq!(assigned[0].label, "乌兰察布");
            assert_eq!(assigned[0].address, "192.0.2.3:3478");
        }
    }

    #[test]
    fn both_ends_of_a_session_get_the_same_relays_nearest_to_both() {
        let relays = relays_with(&[
            ("north", "198.51.100.1:3478"),
            ("south", "198.51.100.2:3478"),
        ]);
        let viewer: HashMap<String, u32> = [
            ("198.51.100.1:3478".into(), 10),
            ("198.51.100.2:3478".into(), 50),
        ]
        .into();
        let agent: HashMap<String, u32> = [
            ("198.51.100.1:3478".into(), 90),
            ("198.51.100.2:3478".into(), 20),
        ]
        .into();
        // North: 10 + 90; south: 50 + 20 - south for both.
        let first = relays.assign(
            Some(("agent-pc", "viewer-pc")),
            &viewer,
            Some(&agent),
            None,
            false,
            false,
        );
        let names: Vec<&str> = first.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, ["south", "north"]);
        assert_eq!(first[0].key, [1; 32]);
        // The agent asks with only its own measurements (the viewer's are not given): the same order all the same.
        let second = relays.assign(
            Some(("agent-pc", "viewer-pc")),
            &agent,
            None,
            None,
            false,
            false,
        );
        let names: Vec<&str> = second.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, ["south", "north"]);
        // A relay whose link ended is not handed out; nor one that has not said where it is.
        relays.left("south", 1);
        let (sender, _) = tokio::sync::mpsc::unbounded_channel();
        relays.joined("east", [7; 32], 9, sender, true);
        let third = relays.assign(
            Some(("agent-pc", "viewer-pc")),
            &viewer,
            Some(&agent),
            None,
            false,
            false,
        );
        let names: Vec<&str> = third.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, ["north"]);
        assert_eq!(relays.addresses(), ["198.51.100.1:3478"]);
        // A report on an old link changes nothing.
        relays.report(
            "east",
            8,
            "198.51.100.3:3478".into(),
            100.0,
            0.0,
            0,
            false,
            None,
        );
        assert_eq!(relays.addresses(), ["198.51.100.1:3478"]);
    }

    #[test]
    fn programs_that_measure_nothing_stay_on_the_account_servers_relay() {
        let local = Arc::new(TurnConfig::new(
            "0.0.0.0:3478".parse().unwrap(),
            "198.51.100.9".parse().unwrap(),
            (47200, 47399),
            false,
            [9; 32],
            0.0,
        ));
        let relays = Relays::new(Some(local), 100.0, "beijing");
        for (index, name) in ["chengdu", "guangzhou"].iter().enumerate() {
            let (sender, _) = tokio::sync::mpsc::unbounded_channel();
            relays.joined(name, [index as u8; 32], index as u64, sender, true);
            relays.report(
                name,
                index as u64,
                format!("198.51.100.{}:3478", index + 1),
                100.0,
                0.0,
                0,
                false,
                None,
            );
        }
        let names =
            |assigned: Vec<Assigned>| assigned.into_iter().map(|a| a.name).collect::<Vec<_>>();
        // The viewer's choice of relay server: each by name, the account server's own by its --relay-name; mainland
        // China's first, in the README's order.
        let named: Vec<(String, String)> = relays
            .named()
            .into_iter()
            .map(|relay| (relay.name, relay.address))
            .collect();
        assert_eq!(
            named,
            [
                ("beijing".to_string(), "198.51.100.9:3478".to_string()),
                ("guangzhou".to_string(), "198.51.100.2:3478".to_string()),
                ("chengdu".to_string(), "198.51.100.1:3478".to_string()),
            ]
        );
        let none = HashMap::new();
        // Nothing measured (programs from before): the account server's own first ("chengdu" sorts before "main").
        let first = relays.assign(
            Some(("old-a0", "old-v0")),
            &none,
            None,
            None,
            false,
            false,
        );
        assert_eq!(
            (first[0].label.as_str(), first[1].label.as_str()),
            ("beijing", "chengdu")
        );
        assert_eq!(
            names(relays.assign(
                Some(("old-a", "old-v")),
                &none,
                None,
                None,
                false,
                false
            ))[0],
            MAIN
        );
        // Even when it is busy: they use only the first relay given, and may not reach the others.
        relays
            .relays
            .lock()
            .unwrap()
            .get_mut(MAIN)
            .unwrap()
            .rate_mbps = 80.0;
        assert_eq!(
            names(relays.assign(
                Some(("old-a2", "old-v2")),
                &none,
                None,
                None,
                false,
                false
            ))[0],
            MAIN
        );
        relays
            .relays
            .lock()
            .unwrap()
            .get_mut(MAIN)
            .unwrap()
            .rate_mbps = 0.0;
        // Measured: the nearest, here Chengdu.
        let near: HashMap<String, u32> = [
            ("198.51.100.9:3478".to_string(), 60),
            ("198.51.100.1:3478".to_string(), 20),
            ("198.51.100.2:3478".to_string(), 40),
        ]
        .into();
        assert_eq!(
            names(relays.assign(
                Some(("new-a", "new-v")),
                &near,
                Some(&near),
                None,
                false,
                false
            ))[0],
            "chengdu"
        );
        // Equally near: the account server's own wins the tie.
        let even: HashMap<String, u32> = [
            ("198.51.100.9:3478".to_string(), 30),
            ("198.51.100.1:3478".to_string(), 30),
            ("198.51.100.2:3478".to_string(), 30),
        ]
        .into();
        assert_eq!(
            names(relays.assign(
                Some(("even-a", "even-v")),
                &even,
                Some(&even),
                None,
                false,
                false
            ))[0],
            MAIN
        );
    }

    /// A relay chosen, then the automatic choice again within CHOICE_FOR: the relays ranked again for both ends
    /// (2026-12-02: the session stayed on the relay chosen, Hong Kong 2, Beijing being nearer).
    #[test]
    fn back_to_the_automatic_choice_ranks_again_for_both_ends() {
        let relays = relays_with(&[("near", "198.51.100.1:3478"), ("far", "198.51.100.2:3478")]);
        let rtts: HashMap<String, u32> = [
            ("198.51.100.1:3478".to_string(), 10),
            ("198.51.100.2:3478".to_string(), 90),
        ]
        .into();
        let names =
            |assigned: Vec<Assigned>| assigned.into_iter().map(|a| a.name).collect::<Vec<_>>();
        let auto = Some(queqiao_core::account::AUTOMATIC_RELAY);
        // Automatic: the nearest first, for both ends.
        assert_eq!(
            names(relays.assign(
                Some(("a", "v")),
                &rtts,
                Some(&rtts),
                auto,
                false,
                false
            ))[0],
            "near"
        );
        assert_eq!(
            names(relays.assign(
                Some(("a", "v")),
                &rtts,
                Some(&rtts),
                None,
                false,
                false
            ))[0],
            "near"
        );
        // The far one chosen: first for both ends.
        let far = Some("198.51.100.2");
        assert_eq!(
            names(relays.assign(
                Some(("a", "v")),
                &rtts,
                Some(&rtts),
                far,
                false,
                false
            ))[0],
            "far"
        );
        assert_eq!(
            names(relays.assign(
                Some(("a", "v")),
                &rtts,
                Some(&rtts),
                None,
                false,
                false
            ))[0],
            "far"
        );
        // Back to automatic: the nearest again, for the viewer and the agent following it, either asking first.
        assert_eq!(
            names(relays.assign(
                Some(("a", "v")),
                &rtts,
                Some(&rtts),
                auto,
                false,
                false
            ))[0],
            "near"
        );
        assert_eq!(
            names(relays.assign(
                Some(("a", "v")),
                &rtts,
                Some(&rtts),
                auto,
                false,
                false
            ))[0],
            "near"
        );
        assert_eq!(
            names(relays.assign(
                Some(("a", "v")),
                &rtts,
                Some(&rtts),
                None,
                false,
                false
            ))[0],
            "near"
        );
    }

    #[test]
    fn a_test_may_ask_for_one_relay_first() {
        let relays = relays_with(&[
            ("north", "198.51.100.1:3478"),
            ("south", "198.51.100.2:3478"),
        ]);
        let none = HashMap::new();
        let names =
            |assigned: Vec<Assigned>| assigned.into_iter().map(|a| a.name).collect::<Vec<_>>();
        assert_eq!(
            names(relays.assign(Some(("a", "v")), &none, None, None, false, false)),
            ["north", "south"]
        );
        assert_eq!(
            names(relays.assign(
                Some(("a", "v")),
                &none,
                None,
                Some("198.51.100.2"),
                false,
                false
            )),
            ["south", "north"]
        );
        // The other end of that pair, within CHOICE_FOR: the chosen relay first too.
        assert_eq!(
            names(relays.assign(Some(("a", "v")), &none, None, None, false, false)),
            ["south", "north"]
        );
        // An address no relay has changes nothing.
        assert_eq!(
            names(relays.assign(
                Some(("a3", "v3")),
                &none,
                None,
                Some("203.0.113.1"),
                false,
                false
            )),
            ["north", "south"]
        );
        // One past the backups is asked for: it comes first all the same (it was cut off before, 2026-11-26).
        let four = relays_with(&[
            ("a", "198.51.100.1:3478"),
            ("b", "198.51.100.2:3478"),
            ("c", "198.51.100.3:3478"),
            ("d", "198.51.100.4:3478"),
        ]);
        assert_eq!(
            names(four.assign(Some(("a", "v")), &none, None, None, false, false)),
            ["a", "b", "c"]
        );
        assert_eq!(
            names(four.assign(
                Some(("a", "v")),
                &none,
                None,
                Some("198.51.100.4"),
                false,
                false
            )),
            ["d", "a", "b"]
        );
    }

    #[test]
    fn sessions_given_to_a_relay_count_until_it_reports_them() {
        let relays = relays_with(&[("a", "198.51.100.1:3478"), ("b", "198.51.100.2:3478")]);
        let none = HashMap::new();
        // Equal distance: the sessions go to "a" until its expected load (10 Mbit/s each of 100) passes half, then to
        // "b" until its does.
        let mut firsts = Vec::new();
        for session in 0..10 {
            let assigned = relays.assign(
                Some((&format!("a{session}"), &format!("v{session}"))),
                &none,
                None,
                None,
                false,
                false,
            );
            firsts.push(assigned[0].name.clone());
        }
        assert_eq!(firsts[..6], ["a"; 6]);
        assert_eq!(firsts[6..], ["b"; 4]);
    }

    #[test]
    fn revocations_reach_relays_that_join_later() {
        let relays = Relays::new(None, 0.0, "");
        relays.revoke("dev1", &["agent", "viewer"]);
        let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel();
        relays.joined("late", [3; 32], 1, sender, true);
        let mut got = Vec::new();
        while let Ok(text) = receiver.try_recv() {
            got.push(text);
        }
        assert_eq!(got.len(), 2, "{got:?}");
        assert!(got.iter().all(|text| text.contains("\"device\":\"dev1\"")));
    }
}

#[cfg(test)]
mod bandwidth_tests {
    use super::*;
    #[test]
    fn percent_uses_measured_rate_only_and_expires() {
        let relays = Relays::new(None, 0., "");
        let (tx, _) = tokio::sync::mpsc::unbounded_channel();
        relays.joined("test", [0; 32], 1, tx, false);
        for (cap, rate, want) in [
            (100., 24.1, Some(24)),
            (100., 0., Some(0)),
            (100., 132., Some(100)),
            (0., 4., None),
        ] {
            relays.report(
                "test",
                1,
                "127.0.0.1:3478".into(),
                cap,
                rate,
                5,
                false,
                None,
            );
            assert_eq!(relays.bandwidth_pct().first().map(|r| r.1), want);
        }
        relays.report(
            "test",
            1,
            "127.0.0.1:3478".into(),
            100.,
            35.,
            5,
            false,
            None,
        );
        relays.relays.lock().unwrap().get_mut("test").unwrap().seen -= Duration::from_secs(11);
        assert!(relays.bandwidth_pct().is_empty());
    }
}
