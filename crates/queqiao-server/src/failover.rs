//! Automatic failover (the user, 2026-12-07, as the accounts grow: the account server must not be one machine whose
//! loss stops every login). When the account server is gone, a standby takes its place by itself, and never while
//! the account server still serves.
//!
//! The relay servers are the witnesses. Each links to one account server at a time: the first of its `--central`
//! list that takes it (the account server, then the standbys, in the same order on every relay); a standby takes
//! relays too, and while linked to a later one a relay tries the earlier ones again every PROBE_EVERY (link.rs). A
//! server counts the voters linked to it (`queqiao-server failover --voters`, every relay by default), and:
//! - the account server serves while it had a majority of them within LEASE. Without one for longer it is fenced:
//!   it closes the programs' connections and fails their TLS handshakes (so the programs try the standbys they were
//!   told of), until it has held a majority again for UNFENCE_HOLD. At start it serves at once if it had a majority
//!   within LEASE before (a restart), else after UNFENCE_HOLD.
//! - a standby with a full copy that has held a majority for PROMOTE_HOLD asks those relays to promise it the next
//!   term. With a majority of promises it takes over: it keeps the term, tells its relays (from then on they link to
//!   no server of a lower term), and starts as the account server on its copy (`relay --standby` runs `serve`).
//!
//! Why never two at once: a relay is linked to one server at a time, and a server counts it only once its link has
//! held for SETTLE, longer than the STALE for which the server it left may still count it (relays.rs): so no relay
//! counts at two servers at once. A standby's majority for PROMOTE_HOLD then means the account server had none all
//! that time, so it was fenced LEASE after that began, long before. A relay promises a term to one standby, so two
//! standbys never both get a majority of promises. An authenticated voter reporting a later term cannot link here.
//! Only a majority of configured witnesses can confirm that another server took over and supersede this one.
//!
//! Relays reach the servers with their own TLS server name (RELAY_SNI): a server that does not serve accepts only it,
//! so programs fail at once and move on, while relays still link (`Gate`).
//!
//! Off (`queqiao-server failover off`, the default) the account server serves always and a standby never takes over
//! by itself, as before.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use rustls::server::{ClientHello, ResolvesServerCert};
use rustls::sign::CertifiedKey;
use serde::{Deserialize, Serialize};

/// The account server keeps serving this long after it last had a majority of the voters.
pub const LEASE_S: u64 = 60;
/// Fenced (or started long after it last had one), it serves again after holding a majority this long: longer than
/// LEASE and a relay's STALE together, so a standby that took over meanwhile and lost its majority is fenced first.
pub const UNFENCE_HOLD_S: u64 = 90;
/// A standby takes over after holding a majority this long (well past LEASE and STALE: the account server is fenced
/// by then).
pub const PROMOTE_HOLD_S: u64 = 150;
/// A relay's promise of a term to a standby holds this long, unless that standby took over with it.
pub const PROMISE_S: u64 = 60;
/// How long a standby waits for the promises.
pub const PROMISES_WAIT_S: u64 = 10;
/// The state is written again at most this often when only `last_majority` moved.
const SAVE_EVERY_S: u64 = 10;
/// The TLS server name relays use: the only one a server that does not serve accepts.
pub const RELAY_SNI: &str = "queqiao-relay";
/// A relay counts as linked to a server once its link has held this long: longer than relays.rs's STALE, for which
/// the server it came from may still count it.
pub const SETTLE: std::time::Duration = std::time::Duration::from_secs(15);

/// What a server keeps in `failover.json` in its data folder.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct State {
    /// The term it serves in (an account server), or that of the account server its copy came from (a standby).
    #[serde(default)]
    pub term: i64,
    /// A standby that took over: from then on it starts as the account server.
    #[serde(default)]
    pub promoted: bool,
    /// Unix seconds: when it last had a majority of the voters (with failover off: when it last served).
    #[serde(default)]
    pub last_majority: u64,
    /// A term served after its own, as a relay knew it: it serves no more (0: none).
    #[serde(default)]
    pub superseded: i64,
}

/// What a tick changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tick {
    Same,
    /// The account server serves again (or for the first time since it started).
    Serving,
    /// It stopped: its programs are to be closed.
    Fenced,
    /// A standby is to ask its relays to promise it `term`.
    Ask {
        term: i64,
    },
}

/// What a tick goes by.
#[derive(Clone, Copy, Debug, Default)]
pub struct Inputs {
    /// Unix seconds.
    pub now: u64,
    /// `queqiao-server failover on`.
    pub enabled: bool,
    pub voters: usize,
    /// The voters linked to this server now (the account server's own relay counted when it is a voter).
    pub linked: usize,
    /// A standby has a full copy of the accounts.
    pub has_copy: bool,
}

pub fn majority(voters: usize) -> usize {
    voters / 2 + 1
}

struct Inner {
    state: State,
    /// As last written.
    saved: State,
    /// Since when (Unix seconds) it holds a majority without serving (the account server) or as a standby.
    hold_since: Option<u64>,
    /// A standby: the highest term a relay knew was served (above its own: its copy is from an old account server).
    newest: i64,
    /// Recent authenticated reports, one per voter. A rotated or removed key invalidates its report.
    witnesses: HashMap<String, ([u8; 32], i64, Instant)>,
    /// Each promise is bound to the key authenticated on its relay connection.
    promises: (i64, HashMap<String, [u8; 32]>),
}

/// A server's side of failover: the account server's (`serve`) or a standby's.
pub struct Failover {
    path: PathBuf,
    standby: bool,
    serving: AtomicBool,
    inner: Mutex<Inner>,
}

impl Failover {
    /// Reads `failover.json` (none: a server that never had one). The account server serves from the start with
    /// failover off, or when it had a majority within LEASE.
    pub fn open(
        folder: &Path,
        standby: bool,
        enabled: bool,
        now: u64,
    ) -> Result<Arc<Failover>, String> {
        let path = folder.join("failover.json");
        let state: State = match std::fs::read_to_string(&path) {
            Ok(text) => {
                serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => State::default(),
            Err(error) => return Err(format!("{}: {error}", path.display())),
        };
        let serving = !standby
            && state.superseded <= state.term
            && (!enabled || now.saturating_sub(state.last_majority) < LEASE_S);
        Ok(Arc::new(Failover {
            path,
            standby,
            serving: AtomicBool::new(serving),
            inner: Mutex::new(Inner {
                saved: state.clone(),
                state,
                hold_since: None,
                newest: 0,
                witnesses: HashMap::new(),
                promises: (0, HashMap::new()),
            }),
        }))
    }

    pub fn serving(&self) -> bool {
        self.serving.load(Ordering::SeqCst)
    }

    pub fn standby(&self) -> bool {
        self.standby
    }

    pub fn state(&self) -> State {
        self.inner
            .lock()
            .map(|inner| inner.state.clone())
            .unwrap_or_default()
    }

    pub fn term(&self) -> i64 {
        self.state().term
    }

    /// How it stands, for the status and the log.
    pub fn describe(&self, now: u64) -> String {
        let Ok(inner) = self.inner.lock() else {
            return String::new();
        };
        let held = inner
            .hold_since
            .map(|since| format!(", holding a majority for {} s", now.saturating_sub(since)))
            .unwrap_or_default();
        if self.standby {
            let behind = if inner.newest > inner.state.term {
                format!(", its copy is from before term {}", inner.newest)
            } else {
                String::new()
            };
            format!("standby{behind}{held}")
        } else if inner.state.superseded > inner.state.term {
            format!(
                "superseded (term {} was served since)",
                inner.state.superseded
            )
        } else if self.serving() {
            "serving".into()
        } else {
            format!("fenced{held}")
        }
    }

    /// Count a term attested in an authenticated handshake against the current voting membership.
    /// `None` keys are configured but unavailable voters: they still count toward the quorum size.
    pub fn witnessed(
        &self,
        name: &str,
        key: [u8; 32],
        term: i64,
        voters: &HashMap<String, Option<[u8; 32]>>,
    ) {
        let Ok(mut inner) = self.inner.lock() else {
            return;
        };
        if term <= inner.state.term || voters.get(name) != Some(&Some(key)) {
            return;
        }
        inner.witnesses.retain(|voter, (previous_key, _, seen)| {
            voters.get(voter) == Some(&Some(*previous_key))
                && seen.elapsed().as_secs() <= PROMOTE_HOLD_S
        });
        inner
            .witnesses
            .insert(name.to_owned(), (key, term, Instant::now()));
        let needed = majority(voters.len());
        if inner.witnesses.len() < needed {
            return;
        }
        // A witness for term N also confirms that a server in a term below N is out of date.
        let mut terms: Vec<_> = inner.witnesses.values().map(|(_, term, _)| *term).collect();
        terms.sort_unstable_by(|a, b| b.cmp(a));
        let confirmed = terms[needed - 1];
        if self.standby {
            inner.newest = inner.newest.max(confirmed);
        } else if confirmed > inner.state.superseded {
            inner.state.superseded = confirmed;
            self.serving.store(false, Ordering::SeqCst);
            let _ = self.save(&mut inner);
        }
    }

    /// Whether this server no longer serves for good (another took over since).
    pub fn superseded(&self) -> bool {
        self.inner
            .lock()
            .is_ok_and(|inner| inner.state.superseded > inner.state.term)
    }

    /// One step, every second or so.
    pub fn tick(&self, inputs: Inputs) -> Tick {
        let Ok(mut inner) = self.inner.lock() else {
            return Tick::Same;
        };
        let now = inputs.now;
        let on = inputs.enabled && inputs.voters > 0;
        if !on {
            inner.witnesses.clear();
        }
        let majority = on && inputs.linked >= majority(inputs.voters);
        if self.standby {
            if inner.state.promoted
                || !on
                || !inputs.has_copy
                || inner.newest > inner.state.term
                || !majority
            {
                inner.hold_since = None;
                return Tick::Same;
            }
            let since = *inner.hold_since.get_or_insert(now);
            if now.saturating_sub(since) < PROMOTE_HOLD_S {
                return Tick::Same;
            }
            // Another try only after holding again.
            inner.hold_since = None;
            let Some(term) = inner.state.term.max(inner.newest).checked_add(1) else {
                return Tick::Same;
            };
            inner.promises = (term, HashMap::new());
            return Tick::Ask { term };
        }
        let was = self.serving();
        let superseded = inner.state.superseded > inner.state.term;
        if !on {
            inner.state.last_majority = now;
            inner.hold_since = None;
        } else if majority {
            if was {
                inner.state.last_majority = now;
            } else {
                let since = *inner.hold_since.get_or_insert(now);
                if now.saturating_sub(since) >= UNFENCE_HOLD_S {
                    inner.state.last_majority = now;
                }
            }
        } else {
            inner.hold_since = None;
        }
        let serving = !superseded && now.saturating_sub(inner.state.last_majority) < LEASE_S;
        if serving {
            inner.hold_since = None;
        }
        self.serving.store(serving, Ordering::SeqCst);
        let other_change = State {
            last_majority: inner.saved.last_majority,
            ..inner.state.clone()
        } != inner.saved;
        if other_change || inner.state.last_majority >= inner.saved.last_majority + SAVE_EVERY_S {
            let _ = self.save(&mut inner);
        }
        match (was, serving) {
            (false, true) => Tick::Serving,
            (true, false) => Tick::Fenced,
            _ => Tick::Same,
        }
    }

    /// Relay `name` promised `term`.
    pub fn promised(&self, name: &str, key: [u8; 32], term: i64) {
        if let Ok(mut inner) = self.inner.lock()
            && term > 0
            && inner.promises.0 == term
        {
            inner.promises.1.insert(name.to_string(), key);
        }
    }

    /// A changed or disabled electorate needs a new election after the hold period.
    pub fn cancel_election(&self) {
        if let Ok(mut inner) = self.inner.lock() {
            inner.promises = (0, HashMap::new());
        }
    }

    /// Check the current keys and term while committing promotion. The caller holds the database settings stable.
    pub fn take_over(
        &self,
        term: i64,
        now: u64,
        voters: &HashMap<String, Option<[u8; 32]>>,
    ) -> Result<Option<usize>, String> {
        let mut inner = self.inner.lock().map_err(|e| e.to_string())?;
        if !self.standby
            || inner.state.promoted
            || inner.promises.0 != term
            || inner.state.term.checked_add(1) != Some(term)
            || inner.newest >= term
        {
            return Ok(None);
        }
        let count = inner
            .promises
            .1
            .iter()
            .filter(|(name, key)| voters.get(name.as_str()) == Some(&Some(**key)))
            .count();
        if count < majority(voters.len()) {
            return Ok(None);
        }
        let state = State {
            term,
            promoted: true,
            last_majority: now,
            superseded: 0,
        };
        write_json(&self.path, &state)?;
        inner.saved = state.clone();
        inner.state = state;
        Ok(Some(count))
    }

    /// A standby's full copy from an account server in `term` is in.
    pub fn copied(&self, term: i64) {
        if let Ok(mut inner) = self.inner.lock()
            && inner.state.term != term
        {
            inner.state.term = term;
            let _ = self.save(&mut inner);
        }
    }

    fn save(&self, inner: &mut Inner) -> Result<(), String> {
        write_json(&self.path, &inner.state)?;
        inner.saved = inner.state.clone();
        Ok(())
    }
}

/// Writes `value` whole, then renames it into place.
pub fn write_json<T: Serialize>(path: &Path, value: &T) -> Result<(), String> {
    let text = serde_json::to_string_pretty(value).map_err(|e| e.to_string())?;
    let partial = path.with_extension("json.new");
    std::fs::write(&partial, text).map_err(|e| format!("{}: {e}", partial.display()))?;
    std::fs::rename(&partial, path).map_err(|e| format!("{}: {e}", path.display()))
}

/// A relay's terms (`relay_term.json` in its folder): the highest it saw served, and the one it promised.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RelayTerms {
    #[serde(default)]
    pub known: i64,
    #[serde(default)]
    pub promised: i64,
    /// The account server address it promised to.
    #[serde(default)]
    pub promised_to: String,
    /// Unix seconds.
    #[serde(default)]
    pub promised_until: u64,
}

impl RelayTerms {
    pub fn load(folder: &Path) -> RelayTerms {
        std::fs::read_to_string(folder.join("relay_term.json"))
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, folder: &Path) -> Result<(), String> {
        write_json(&folder.join("relay_term.json"), self)
    }

    /// The term it promised to another server than `to`, while that holds (0: none): no server of a lower term
    /// takes it meanwhile.
    pub fn promised_elsewhere(&self, to: &str, now: u64) -> i64 {
        if now < self.promised_until && self.promised_to != to {
            self.promised
        } else {
            0
        }
    }

    /// A server it is linked to serves in `term`: whether that is news.
    pub fn served(&mut self, term: i64) -> bool {
        if term > self.known {
            self.known = term;
            true
        } else {
            false
        }
    }

    /// The standby at `to` asks for `term`: promised (true) unless a later term was served, or it promised as much
    /// to another meanwhile.
    pub fn promise(&mut self, term: i64, to: &str, now: u64) -> bool {
        if term <= self.known {
            return false;
        }
        let holding = now < self.promised_until;
        if holding && (term < self.promised || (term == self.promised && self.promised_to != to)) {
            return false;
        }
        self.promised = term;
        self.promised_to = to.to_string();
        self.promised_until = now + PROMISE_S;
        true
    }
}

/// The certificate only for relays while the server does not serve (programs' handshakes then fail at once).
pub struct Gate {
    pub key: Arc<CertifiedKey>,
    pub failover: Arc<Failover>,
}

impl std::fmt::Debug for Gate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Gate(serving: {})", self.failover.serving())
    }
}

impl ResolvesServerCert for Gate {
    fn resolve(&self, hello: ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
        if hello.server_name() == Some(RELAY_SNI) || self.failover.serving() {
            Some(self.key.clone())
        } else {
            None
        }
    }
}

pub fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!("qq_failover_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    fn inputs(now: u64, linked: usize) -> Inputs {
        Inputs {
            now,
            enabled: true,
            voters: 7,
            linked,
            has_copy: true,
        }
    }

    #[test]
    fn off_the_account_server_always_serves_and_a_standby_never_asks() {
        let dir = folder("off");
        let primary = Failover::open(&dir, false, false, 1000).unwrap();
        assert!(primary.serving());
        let off = Inputs {
            enabled: false,
            ..inputs(1000, 0)
        };
        for now in 1000..1400 {
            assert_eq!(primary.tick(Inputs { now, ..off }), Tick::Same);
        }
        assert!(primary.serving());
        let standby = Failover::open(&folder("off_standby"), true, false, 1000).unwrap();
        for now in 1000..1400 {
            assert_eq!(standby.tick(Inputs { now, ..off }), Tick::Same);
        }
        assert!(!standby.serving());
    }

    #[test]
    fn the_account_server_fences_after_its_lease_and_serves_again_after_holding() {
        let dir = folder("lease");
        let primary = Failover::open(&dir, false, true, 1000).unwrap();
        // Never had a majority: it starts fenced and serves after UNFENCE_HOLD with one.
        assert!(!primary.serving());
        for now in 1000..1000 + UNFENCE_HOLD_S {
            assert_eq!(primary.tick(inputs(now, 4)), Tick::Same, "{now}");
        }
        assert_eq!(
            primary.tick(inputs(1000 + UNFENCE_HOLD_S, 4)),
            Tick::Serving
        );
        // Below a majority: serving for LEASE, then fenced.
        let lost = 1000 + UNFENCE_HOLD_S + 1;
        for now in lost..lost + LEASE_S - 1 {
            assert_eq!(primary.tick(inputs(now, 3)), Tick::Same, "{now}");
        }
        assert_eq!(primary.tick(inputs(lost + LEASE_S - 1, 3)), Tick::Fenced);
        // A majority again: UNFENCE_HOLD before it serves; a gap starts the hold over.
        let back = lost + LEASE_S + 5;
        assert_eq!(primary.tick(inputs(back, 4)), Tick::Same);
        assert_eq!(primary.tick(inputs(back + 50, 2)), Tick::Same);
        for now in back + 51..back + 51 + UNFENCE_HOLD_S {
            assert_eq!(primary.tick(inputs(now, 5)), Tick::Same);
        }
        assert_eq!(
            primary.tick(inputs(back + 51 + UNFENCE_HOLD_S, 5)),
            Tick::Serving
        );
    }

    #[test]
    fn a_restart_within_the_lease_serves_at_once() {
        let dir = folder("restart");
        let primary = Failover::open(&dir, false, false, 1000).unwrap();
        primary.tick(Inputs {
            enabled: false,
            ..inputs(1000, 0)
        });
        // Written: it started (with failover off) at 1000.
        assert!(
            Failover::open(&dir, false, true, 1000 + LEASE_S - 1)
                .unwrap()
                .serving()
        );
        assert!(
            !Failover::open(&dir, false, true, 1000 + LEASE_S)
                .unwrap()
                .serving()
        );
    }

    #[test]
    fn a_standby_asks_after_holding_and_only_with_a_current_copy() {
        let standby = Failover::open(&folder("ask"), true, true, 1000).unwrap();
        for now in 1000..1000 + PROMOTE_HOLD_S {
            assert_eq!(standby.tick(inputs(now, 4)), Tick::Same);
        }
        assert_eq!(
            standby.tick(inputs(1000 + PROMOTE_HOLD_S, 4)),
            Tick::Ask { term: 1 }
        );
        let voters = HashMap::from([("witness".to_owned(), Some([1; 32]))]);
        standby.witnessed("witness", [1; 32], 3, &voters);
        for now in 2000..2000 + 2 * PROMOTE_HOLD_S {
            assert_eq!(standby.tick(inputs(now, 7)), Tick::Same);
        }
        standby.copied(3);
        assert_eq!(standby.term(), 3);
        for now in 3000..3000 + PROMOTE_HOLD_S {
            assert_eq!(standby.tick(inputs(now, 7)), Tick::Same);
        }
        assert_eq!(
            standby.tick(inputs(3000 + PROMOTE_HOLD_S, 7)),
            Tick::Ask { term: 4 }
        );
        // No copy yet: no asking.
        let empty = Failover::open(&folder("ask_empty"), true, true, 1000).unwrap();
        for now in 1000..1000 + 2 * PROMOTE_HOLD_S {
            let no_copy = Inputs {
                has_copy: false,
                ..inputs(now, 7)
            };
            assert_eq!(empty.tick(no_copy), Tick::Same);
        }
    }

    #[test]
    fn promises_count_for_their_term_only_and_a_take_over_is_kept() {
        let dir = folder("promises");
        let standby = Failover::open(&dir, true, true, 1000).unwrap();
        for now in 1000..=1000 + PROMOTE_HOLD_S {
            standby.tick(inputs(now, 4));
        }
        let voters: HashMap<_, _> = ["a", "b", "c", "d", "e"]
            .map(|n| (n.to_string(), Some([1; 32])))
            .into();
        standby.promised("a", [1; 32], 1);
        standby.promised("b", [1; 32], 1);
        standby.promised("b", [1; 32], 1);
        standby.promised("c", [1; 32], 2);
        standby.promised("not-a-voter", [1; 32], 1);
        assert_eq!(standby.take_over(1, 1200, &voters).unwrap(), None);
        standby.promised("c", [1; 32], 1);
        assert_eq!(standby.take_over(1, 1200, &voters).unwrap(), Some(3));
        let again = Failover::open(&dir, false, true, 1210).unwrap();
        assert!(again.serving());
        assert_eq!(
            again.state(),
            State {
                term: 1,
                promoted: true,
                last_majority: 1200,
                superseded: 0
            }
        );
    }

    #[test]
    fn distinct_current_witnesses_confirm_a_later_term_across_restart() {
        let dir = folder("superseded");
        let primary = Failover::open(&dir, false, false, 1000).unwrap();
        let mut voters = HashMap::from([
            ("east".to_owned(), Some([1; 32])),
            ("west".to_owned(), Some([2; 32])),
            ("south".to_owned(), None),
        ]);
        primary.witnessed("east", [1; 32], 7, &voters);
        primary.witnessed("east", [1; 32], 7, &voters);
        primary.witnessed("other", [3; 32], 7, &voters);
        assert!(primary.serving() && !primary.superseded());
        voters.insert("east".to_owned(), Some([4; 32]));
        primary.witnessed("west", [2; 32], 2, &voters);
        assert!(primary.serving() && !primary.superseded());
        primary.witnessed("east", [4; 32], 7, &voters);
        assert!(!primary.serving() && primary.superseded());
        assert_eq!(primary.state().superseded, 2);
        let off = Inputs {
            enabled: false,
            ..inputs(1001, 7)
        };
        primary.tick(off);
        assert!(!primary.serving());
        assert!(!Failover::open(&dir, false, false, 1002).unwrap().serving());
    }

    #[test]
    fn a_relay_promises_one_standby_a_term() {
        let mut terms = RelayTerms::default();
        assert!(terms.promise(1, "shanghai", 100));
        assert!(
            terms.promise(1, "shanghai", 101),
            "asked again by the same one"
        );
        assert!(!terms.promise(1, "guangzhou", 102));
        assert_eq!(terms.promised_elsewhere("beijing", 103), 1);
        assert_eq!(terms.promised_elsewhere("shanghai", 103), 0);
        // The promise lapses.
        assert_eq!(terms.promised_elsewhere("beijing", 101 + PROMISE_S), 0);
        assert!(terms.promise(1, "guangzhou", 101 + PROMISE_S));
        // A served term above it: nothing at or below it is promised again.
        assert!(terms.served(2) && !terms.served(2));
        assert!(!terms.promise(2, "chengdu", 500));
        assert!(terms.promise(3, "chengdu", 500));
    }

    #[test]
    fn a_standby_and_the_account_server_never_serve_at_once() {
        // Seven voters move between the account server (A) and a standby (S) at random. A server counts a voter once
        // it has been linked there for SETTLE; the one it left may still count it for STALE. Whatever the moves, the
        // standby asks only when A has been fenced for PROMOTE_HOLD - LEASE at least.
        let start = 100_000u64;
        let (settle, stale) = (SETTLE.as_secs(), 10u64);
        for run in 0..20u64 {
            let a = Failover::open(&folder(&format!("never_a{run}")), false, true, start).unwrap();
            let s = Failover::open(&folder(&format!("never_s{run}")), true, true, start).unwrap();
            let mut seed = 12345 + run;
            let mut at_a = [true; 7];
            let mut moved = [0u64; 7];
            let mut fenced_since: Option<u64> = None;
            let mut asked = 0;
            for now in start..start + 20_000 {
                seed = seed
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                // Some runs move often, some rarely.
                if (seed >> 33) % (5 + 20 * (run % 4)) == 0 {
                    let voter = ((seed >> 40) % 7) as usize;
                    at_a[voter] = !at_a[voter];
                    moved[voter] = now;
                }
                let counts = |on_a: bool| {
                    (0..7)
                        .filter(|&v| {
                            let since = now.saturating_sub(moved[v]);
                            if at_a[v] == on_a {
                                moved[v] == 0 || since >= settle
                            } else {
                                moved[v] > 0 && since < stale
                            }
                        })
                        .count()
                };
                let (on_a, on_s) = (counts(true), counts(false));
                assert!(on_a + on_s <= 7, "a voter counted twice");
                a.tick(inputs(now, on_a));
                if a.serving() {
                    fenced_since = None;
                } else {
                    fenced_since.get_or_insert(now);
                }
                if let Tick::Ask { .. } = s.tick(inputs(now, on_s)) {
                    asked += 1;
                    let fenced_for = fenced_since.map_or(0, |since| now - since);
                    assert!(
                        !a.serving() && fenced_for >= PROMOTE_HOLD_S - LEASE_S,
                        "run {run} at {now}: {fenced_for}"
                    );
                }
            }
            // The moves gave the standby its chance in some runs at least.
            if run % 4 == 3 {
                assert!(asked > 0, "run {run}");
            }
        }
    }
}
