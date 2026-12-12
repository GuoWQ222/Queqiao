//! Connections: TLS, then a WebSocket, then a login or resume within 15 s. Each connected program (agent
//! or viewer of a device) gets a channel; the hub forwards signals between the programs of one account only
//! and pushes the account's device list whenever a program connects or leaves. A device has one agent connection;
//! each viewer running on it has its own (its instance), and a session's signals go back to the viewer that started it.

use std::collections::{HashMap, VecDeque};
use std::net::{IpAddr, Ipv6Addr, SocketAddr};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use queqiao_core::account::{ClientMessage, Device, Role, ServerMessage, Standby, TurnAccess};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Notify;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::time::timeout;
use tokio_rustls::TlsAcceptor;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;

use sha2::{Digest, Sha256};

use crate::link::{FromRelay, ToRelay, nonce_valid, proof_valid, term_statement, verify_tag};
use crate::relays::Relays;
use crate::replica::{BATCH, Batch, Change};
use crate::store::{Store, StoredDevice, random_hex, valid_relay_name};

type Sink = futures_util::stream::SplitSink<
    tokio_tungstenite::WebSocketStream<tokio_rustls::server::TlsStream<TcpStream>>,
    Message,
>;
type Stream = futures_util::stream::SplitStream<
    tokio_tungstenite::WebSocketStream<tokio_rustls::server::TlsStream<TcpStream>>,
>;

/// Messages are small (an SDP is a few kB): anything over 256 kB is refused.
const MAX_MESSAGE: usize = 256 * 1024;
/// A connection that sends nothing for this long is dropped (clients ping every 20 s).
const IDLE: Duration = Duration::from_secs(60);
/// Failed logins (wrong password, or a saved login that is not valid) allowed per address in a window, and
/// wrong passwords per account name from one address and from all together (counted the same way for names that
/// do not exist, so a refusal says nothing about whether an account exists). A valid saved login is never held up:
/// not by its address's lockout, nor by its account's.
const ADDRESS_FAILURES: u32 = 20;
const ADDRESS_WINDOW: Duration = Duration::from_secs(600);
const ACCOUNT_FAILURES: u32 = 5;
const ACCOUNT_TOTAL_FAILURES: u32 = 50;
const ACCOUNT_WINDOW: Duration = Duration::from_secs(900);
/// Wrong help codes for one device before its help requests close (the person opens them again for a new code).
const HELP_FAILURES: u32 = 5;

/// A viewer's ask to help without a code, waiting for the person at the agent's PC.
struct PendingAsk {
    request: u64,
    viewer_device: String,
    viewer_name: String,
    viewer_user: String,
    viewer_sender: Outbox,
}

/// An agent's open help requests: the code's SHA-256 and the wrong tries so far.
struct HelpOffer {
    code_hash: [u8; 32],
    wrong: u32,
}

/// Failures counted since `since`.
struct Window {
    count: u32,
    since: Instant,
}

#[derive(Default)]
struct Failures {
    by_address: HashMap<IpAddr, Window>,
    /// Per account and address (ACCOUNT_FAILURES): one address cannot shut an account's password logins for everyone
    /// else (the security review of 2026-11-22: 5 tries anywhere did).
    by_account: HashMap<(String, Option<IpAddr>), Window>,
    /// Per account from all addresses together (ACCOUNT_TOTAL_FAILURES): guessing from many.
    by_account_total: HashMap<String, Window>,
}

impl Failures {
    /// Counts a try for `address` and `account` before it is checked: Err(minutes until either may try again) when
    /// one of them has none left (ADDRESS_FAILURES in ADDRESS_WINDOW, ACCOUNT_FAILURES in ACCOUNT_WINDOW).
    fn begin(
        &mut self,
        now: Instant,
        address: Option<IpAddr>,
        account: Option<&str>,
    ) -> Result<(), u64> {
        if let Some(minutes) = self.wait(now, address, account) {
            return Err(minutes);
        }
        self.count(now, address, account);
        Ok(())
    }

    /// Minutes until `address` or `account` may try again, when either has no tries left. Never panics (a panic
    /// with the lock held would poison it, and every limit would be gone).
    fn wait(
        &mut self,
        now: Instant,
        address: Option<IpAddr>,
        account: Option<&str>,
    ) -> Option<u64> {
        self.by_address
            .retain(|_, w| now.saturating_duration_since(w.since) < ADDRESS_WINDOW);
        self.by_account
            .retain(|_, w| now.saturating_duration_since(w.since) < ACCOUNT_WINDOW);
        self.by_account_total
            .retain(|_, w| now.saturating_duration_since(w.since) < ACCOUNT_WINDOW);
        let wait = |window: Option<&Window>, limit: u32, length: Duration| {
            let window = window.filter(|w| w.count >= limit)?;
            let left = length.saturating_sub(now.saturating_duration_since(window.since));
            Some(left.as_secs().div_ceil(60).max(1))
        };
        let by_address =
            address.and_then(|a| wait(self.by_address.get(&a), ADDRESS_FAILURES, ADDRESS_WINDOW));
        let by_account = account.and_then(|a| {
            wait(
                self.by_account.get(&(a.to_string(), address)),
                ACCOUNT_FAILURES,
                ACCOUNT_WINDOW,
            )
        });
        let by_total = account.and_then(|a| {
            wait(
                self.by_account_total.get(a),
                ACCOUNT_TOTAL_FAILURES,
                ACCOUNT_WINDOW,
            )
        });
        by_address.max(by_account).max(by_total)
    }

    /// One more try for `address` and `account`.
    fn count(&mut self, now: Instant, address: Option<IpAddr>, account: Option<&str>) {
        let fresh = || Window {
            count: 0,
            since: now,
        };
        if let Some(address) = address {
            self.by_address.entry(address).or_insert_with(fresh).count += 1;
        }
        if let Some(account) = account {
            self.by_account
                .entry((account.to_string(), address))
                .or_insert_with(fresh)
                .count += 1;
            self.by_account_total
                .entry(account.to_string())
                .or_insert_with(fresh)
                .count += 1;
        }
    }

    /// Takes back a try begin counted: it was `right` (the account starts again), or no guess at all.
    fn forgive(&mut self, address: Option<IpAddr>, account: Option<&str>, right: bool) {
        if let Some(window) = address.and_then(|a| self.by_address.get_mut(&a)) {
            window.count = window.count.saturating_sub(1);
        }
        if let Some(account) = account {
            let key = (account.to_string(), address);
            if right {
                self.by_account.remove(&key);
            } else if let Some(window) = self.by_account.get_mut(&key) {
                window.count = window.count.saturating_sub(1);
            }
            // The total does not start again with a right one: tries from elsewhere still count.
            if let Some(window) = self.by_account_total.get_mut(account) {
                window.count = window.count.saturating_sub(1);
            }
        }
    }
}

/// What a login tells the account's other devices.
enum DeviceNews {
    Known,
    New,
    KeyChanged,
}

/// Why a login was refused, and whether it counts as a guess.
struct Refusal {
    message: String,
    guess: bool,
}

impl From<String> for Refusal {
    fn from(message: String) -> Refusal {
        Refusal {
            message,
            guess: false,
        }
    }
}

impl From<&str> for Refusal {
    fn from(message: &str) -> Refusal {
        Refusal::from(message.to_string())
    }
}

/// New accounts from one address in an hour, at most.
const SIGNUPS_PER_HOUR: usize = 3;

/// A new account's name: 3 to 32 letters, digits, dot, dash or underscore, starting with a letter or digit; its
/// password: 8 to 128 characters, not the name.
fn check_new_account(user: &str, password: &str) -> Result<(), String> {
    let name_ok = (3..=32).contains(&user.len())
        && user
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphanumeric())
        && user
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'));
    if !name_ok {
        return Err("a user name has 3 to 32 letters, digits, dots, dashes or underscores, and starts with a letter or digit".into());
    }
    let length = password.chars().count();
    if !(8..=128).contains(&length) || password.eq_ignore_ascii_case(user) {
        return Err("a password has 8 to 128 characters and is not the user name".into());
    }
    Ok(())
}

fn guess(message: &str) -> Refusal {
    Refusal {
        message: message.to_string(),
        guess: true,
    }
}

/// The address the limits count by (failures, new accounts, connections waiting, help asks), also kept for
/// Wake-on-LAN: an IPv6 address by its /64, since one network hands out endless addresses of it (the security review
/// of 2026-11-22), and IPv4 written as IPv6 as IPv4.
fn network_of(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => IpAddr::V4(v4),
            None => {
                let [a, b, c, d, ..] = v6.segments();
                IpAddr::V6(Ipv6Addr::new(a, b, c, d, 0, 0, 0, 0))
            }
        },
        v4 => v4,
    }
}

/// To a connection's task: a message for its client, or the order to close (a newer connection of the
/// same device and program took its place: the same instance's, or the viewers' cap was reached).
enum Outgoing {
    Message(ServerMessage),
    Kick,
}

/// How long a help grant lets the helper start a session (the security review of 2026-11-22: grants stayed).
const GRANT_LIFETIME: Duration = Duration::from_secs(300);
/// After a no, the same viewer may ask that PC again only after this.
const ASK_AFTER_NO: Duration = Duration::from_secs(30);
/// Requests without a code: at most ASKS_PER_WINDOW to one PC in ASK_WINDOW.
const ASKS_PER_WINDOW: usize = 6;
const ASK_WINDOW: Duration = Duration::from_secs(600);

/// Most bytes waiting to go out to one connection: one that does not read them is closed, not given more memory (the
/// security review of 2026-11-22: everything sent to a device that had stopped reading was kept, without limit).
const MAX_QUEUED: usize = 4 << 20;
/// How long one message may take to go out before the connection is given up (a stalled reader held it forever).
const SEND_TIMEOUT: Duration = Duration::from_secs(10);

/// What waits to go out to one connection: already as text, its bytes counted.
enum Queued {
    Text(String),
    Kick,
}

/// The way to one connection: messages queue as text, MAX_QUEUED bytes at most; past that the connection is closed
/// (`overflow`, which needs no room in the queue).
#[derive(Clone)]
struct Outbox {
    sender: UnboundedSender<Queued>,
    queued: Arc<AtomicUsize>,
    overflow: Arc<Notify>,
}

impl Outbox {
    fn new() -> (Outbox, UnboundedReceiver<Queued>) {
        let (sender, receiver) = unbounded_channel();
        let outbox = Outbox {
            sender,
            queued: Arc::new(AtomicUsize::new(0)),
            overflow: Arc::new(Notify::new()),
        };
        (outbox, receiver)
    }

    /// Queues `item`; with MAX_QUEUED bytes waiting already, the connection is closed instead.
    fn send(&self, item: Outgoing) -> Result<(), ()> {
        match item {
            Outgoing::Kick => self.sender.send(Queued::Kick).map_err(|_| ()),
            Outgoing::Message(message) => {
                let text = serde_json::to_string(&message).map_err(|_| ())?;
                let size = text.len();
                if self.queued.fetch_add(size, Ordering::Relaxed) + size > MAX_QUEUED {
                    self.queued.fetch_sub(size, Ordering::Relaxed);
                    self.overflow.notify_one();
                    return Err(());
                }
                self.sender.send(Queued::Text(text)).map_err(|_| ())
            }
        }
    }

    /// `size` bytes went out (or were dropped with the connection).
    fn sent(&self, size: usize) {
        self.queued.fetch_sub(size, Ordering::Relaxed);
    }
}

/// Connections not logged in yet: at most MAX_WAITING, and MAX_WAITING_PER_ADDRESS from one address (each may take
/// 35 s before it logs in: without a limit, idle connections used up the server's sockets).
const MAX_WAITING: usize = 2048;
const MAX_WAITING_PER_ADDRESS: u32 = 32;

#[derive(Default)]
struct Waiting {
    total: usize,
    by_address: HashMap<IpAddr, u32>,
}

impl Waiting {
    /// Whether a connection from `address` may wait to log in (counted if so).
    fn enter(&mut self, address: IpAddr) -> bool {
        let from_there = self.by_address.entry(address).or_default();
        if self.total >= MAX_WAITING || *from_there >= MAX_WAITING_PER_ADDRESS {
            return false;
        }
        *from_there += 1;
        self.total += 1;
        true
    }

    fn leave(&mut self, address: IpAddr) {
        if let Some(from_there) = self.by_address.get_mut(&address) {
            *from_there = from_there.saturating_sub(1);
            if *from_there == 0 {
                self.by_address.remove(&address);
            }
        }
        self.total = self.total.saturating_sub(1);
    }
}

/// One connection counted in Waiting until it logs in or ends.
struct WaitingTurn {
    hub: Arc<Hub>,
    address: IpAddr,
}

impl Drop for WaitingTurn {
    fn drop(&mut self) {
        self.hub
            .waiting
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .leave(self.address);
    }
}

struct Connection {
    id: u64,
    user_id: i64,
    device_name: String,
    sender: Outbox,
    /// A viewer's instance (`ClientMessage::Login`'s `instance`): one connection each. Empty for an agent, and for a
    /// viewer from before instances (one such connection per device, as before).
    instance: String,
    /// A viewer's: the sessions it signalled, the latest last (MAX_SESSIONS at most): their signals come back to it.
    sessions: VecDeque<String>,
    /// An agent's: the device controlling it now, as it reported (`ClientMessage::ControlState`); gone with the
    /// connection.
    controlled_by: String,
    /// Per-relay probe cost including typical RTT and client-reported instability.
    rtts: HashMap<String, u32>,
    /// It reaches relays over TCP (`RelayRtts::tcp`).
    tcp: bool,
    /// Path reports it may still send: one per `IceServers` that asked for them, at most 4 (a connection cannot fill
    /// the statistics by itself).
    report_credits: u32,
    // Concrete TURN addresses issued for each authorized peer of this connection.
    quality_routes: HashMap<String, (Instant, Vec<IpAddr>)>,
    quality_at: Option<Instant>,
    /// When it last asked for an update manifest (`GetUpdate`: one a minute).
    update_asked: Option<Instant>,
}

/// Viewer connections of one device at once, at most (each viewer running on the PC has its own): past them, the oldest
/// is closed. A closed viewer logs in again by itself, closing the next oldest: enough for every window a person keeps
/// open (one per remote device) and the device list, so that never goes round.
const MAX_VIEWERS: usize = 16;
/// Sessions remembered per viewer connection, the ones it signalled last (a viewer runs a few at once).
const MAX_SESSIONS: usize = 64;
/// The longest session id remembered (the programs' are 16 hex digits): a signal with a longer one still goes, but
/// what comes back for it goes as for a session not known.
const MAX_SESSION_ID: usize = 64;

/// The programs online, by device and program: an agent's one connection, a viewer's one per instance (each viewer
/// running on the PC), the oldest first.
#[derive(Default)]
struct Online(HashMap<(String, Role), Vec<Connection>>);

impl Online {
    /// Puts `connection` online as `key`: it takes the place of the same instance's connection (logged in again: its
    /// sessions stay the instance's), and past MAX_VIEWERS of the oldest one. Those are returned, to be closed.
    fn insert(&mut self, key: (String, Role), mut connection: Connection) -> Vec<Connection> {
        let connections = self.0.entry(key).or_default();
        let mut replaced = Vec::new();
        if let Some(at) = connections
            .iter()
            .position(|c| c.instance == connection.instance)
        {
            let mut earlier = connections.remove(at);
            connection.sessions = std::mem::take(&mut earlier.sessions);
            replaced.push(earlier);
        }
        connections.push(connection);
        while connections.len() > MAX_VIEWERS {
            replaced.push(connections.remove(0));
        }
        replaced
    }

    /// Takes connection `id` of `key` offline, if it still is (not replaced): whether it was. Its sessions go with it.
    fn remove(&mut self, key: &(String, Role), id: u64) -> bool {
        let Some(connections) = self.0.get_mut(key) else {
            return false;
        };
        let Some(at) = connections.iter().position(|c| c.id == id) else {
            return false;
        };
        connections.remove(at);
        if connections.is_empty() {
            self.0.remove(key);
        }
        true
    }

    /// The connections of `device`'s program `role`, the oldest first (none: offline).
    fn connections(&self, device: &str, role: Role) -> &[Connection] {
        self.0
            .get(&(device.to_string(), role))
            .map_or(&[], Vec::as_slice)
    }

    /// `device`'s program `role`, as one connection: the agent's, or the viewer logged in last (any of them speaks for
    /// the device).
    fn newest(&self, device: &str, role: Role) -> Option<&Connection> {
        self.connections(device, role).last()
    }

    /// Connection `id` of `device`'s program `role`.
    fn get_mut(&mut self, device: &str, role: Role, id: u64) -> Option<&mut Connection> {
        self.0
            .get_mut(&(device.to_string(), role))?
            .iter_mut()
            .find(|c| c.id == id)
    }

    /// Every connection, with its device and program.
    fn iter(&self) -> impl Iterator<Item = (&(String, Role), &Connection)> {
        self.0
            .iter()
            .flat_map(|(key, connections)| connections.iter().map(move |c| (key, c)))
    }

    /// Where a signal for `session` to `device`'s program `role` goes: the viewer connection that signalled that
    /// session; for a session none did (or whose viewer left), the only one, or the one logged in last. An agent's one.
    fn signal_target(&self, device: &str, role: Role, session: &str) -> Option<&Connection> {
        let connections = self.connections(device, role);
        connections
            .iter()
            .find(|c| c.sessions.iter().any(|known| known == session))
            .or(connections.last())
    }

    /// Viewer connection `id` of `device` signalled `session`: what comes for that session goes back to it (and no
    /// longer to another viewer of the device that signalled it before).
    fn remember_session(&mut self, device: &str, id: u64, session: &str) {
        if session.is_empty() || session.len() > MAX_SESSION_ID {
            return;
        }
        let Some(connections) = self.0.get_mut(&(device.to_string(), Role::Viewer)) else {
            return;
        };
        for connection in connections.iter_mut() {
            if connection.id == id {
                if connection
                    .sessions
                    .back()
                    .is_some_and(|last| last == session)
                {
                    continue;
                }
                connection.sessions.retain(|known| known != session);
                connection.sessions.push_back(session.to_string());
                if connection.sessions.len() > MAX_SESSIONS {
                    connection.sessions.pop_front();
                }
            } else {
                connection.sessions.retain(|known| known != session);
            }
        }
    }
}

/// A viewer's instance as its login names it, from the client: kept when it is one (1 to MAX_INSTANCE letters, digits
/// or dashes), otherwise none (one viewer connection per device, as from programs before instances). An agent has
/// none: one per device.
fn checked_instance(role: Role, instance: String) -> String {
    let fits = instance.len() <= queqiao_core::account::MAX_INSTANCE
        && instance
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-');
    if role == Role::Viewer && fits {
        instance
    } else {
        String::new()
    }
}

/// How often a connection may ask for an update manifest.
const UPDATE_GAP: std::time::Duration = std::time::Duration::from_secs(60);
/// The most an update manifest or its signature may be (as queqiao-update reads them).
const UPDATE_FILE_MAX: u64 = 64 * 1024;

/// The update manifest `name` and its signature as this server keeps them in `folder` (`<data>/update`, put there by
/// its operator from the release's signed files): both empty when it keeps none, `name` is not a manifest's, or a file
/// is too large or not text. The programs check the signature themselves (the user, 2026-11-29: the feed out of the
/// release, this server as the fallback).
fn update_copy(folder: &std::path::Path, name: &str) -> (String, String) {
    if !queqiao_core::account::UPDATE_MANIFESTS.contains(&name) {
        return (String::new(), String::new());
    }
    let read = |file: &str| -> Option<String> {
        let path = folder.join(file);
        let size = std::fs::metadata(&path).ok()?.len();
        (size <= UPDATE_FILE_MAX).then(|| std::fs::read_to_string(&path).ok())?
    };
    match (read(name), read(&format!("{name}.sig"))) {
        (Some(manifest), Some(signature)) => (manifest, signature.trim().to_string()),
        _ => (String::new(), String::new()),
    }
}

/// What this server can do beyond the first protocol (`ServerMessage::Welcome`'s `features`).
fn features(signup: bool) -> Vec<String> {
    let mut features = vec![
        queqiao_core::account::features::CONTROL_STATE.to_string(),
        queqiao_core::account::features::RELAYS.to_string(),
        queqiao_core::account::features::RELAY_QUALITY.to_string(),
        queqiao_core::account::features::PUNCH.to_string(),
        queqiao_core::account::features::UPDATES.to_string(),
        queqiao_core::account::features::RELAY_LIST.to_string(),
        queqiao_core::account::features::VIEWER_INSTANCES.to_string(),
    ];
    if signup {
        features.push(queqiao_core::account::features::LOGIN_OR_CREATE.to_string());
    }
    features
}

/// A controller's name as the device list shows it: one line, at most 80 characters, no control or bidi
/// characters (an agent reports it; the account's other devices draw it).
fn clean_controller(name: &str) -> String {
    name.chars()
        .filter(|c| {
            !c.is_control()
                && !matches!(*c, '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
        })
        .take(80)
        .collect::<String>()
        .trim()
        .to_string()
}

/// A device's platform as a login names it (`ClientMessage::Login`'s `platform`), from the client: kept only when it
/// is one of the known words ([`queqiao_core::account::PLATFORMS`], exactly), otherwise as none (empty: listed as a
/// PC), which changes nothing stored.
fn checked_platform(platform: &str) -> &str {
    if queqiao_core::account::PLATFORMS.contains(&platform) {
        platform
    } else {
        ""
    }
}

pub struct Election {
    term: i64,
    after: i64,
}

pub struct Hub {
    /// New accounts may be made from the programs' login forms (`serve --allow-signup`).
    signup: bool,
    /// When each address last made accounts (the last hour's).
    signups: Mutex<HashMap<IpAddr, Vec<Instant>>>,
    store: Mutex<Store>,
    membership_lock: std::path::PathBuf,
    removal_cursor: Mutex<i64>,
    failures: Mutex<Failures>,
    waiting: Mutex<Waiting>,
    /// The relays handed out: this server's own TURN part and the relay servers that joined it.
    relays: Arc<Relays>,
    online: Mutex<Online>,
    next_id: AtomicU64,
    /// Agents taking help requests, by device id.
    help: Mutex<HashMap<String, HelpOffer>>,
    /// (viewer device, agent device) of different accounts that may signal each other: the viewer gave the
    /// agent's help code. Ends when the agent closes help or leaves.
    /// (viewer, agent) pairs a help code or an allowed ask let in, with when: for GRANT_LIFETIME.
    grants: Mutex<HashMap<(String, String), Instant>>,
    /// Requests without a code per agent (when, which viewer), and the declined ones (viewer, agent): when.
    ask_log: Mutex<HashMap<String, Vec<(Instant, String)>>>,
    declined: Mutex<HashMap<(String, String), Instant>>,
    /// Asks without a code, by agent device: one at a time each.
    asks: Mutex<HashMap<String, PendingAsk>>,
    /// Where the update manifests this server hands out are (`<data>/update`).
    updates: std::path::PathBuf,
    /// The logins since the status last took them (status.rs).
    minute: Mutex<crate::status::Minute>,
    /// Whether it serves the programs now, its term (failover.rs).
    failover: Arc<crate::failover::Failover>,
}

/// Who a connection is, after login.
#[derive(Clone)]
struct Identity {
    user_id: i64,
    registration: String,
    user: String,
    device_id: String,
    device_name: String,
    role: Role,
    /// A viewer's instance (`checked_instance`); empty for an agent.
    instance: String,
    /// The connection's own id in `online`, given as it goes online (`Hub::join`).
    connection: u64,
}

impl Hub {
    pub fn new(
        store: Store,
        relays: Arc<Relays>,
        signup: bool,
        updates: std::path::PathBuf,
        failover: Arc<crate::failover::Failover>,
    ) -> Arc<Hub> {
        Arc::new(Hub {
            signup,
            signups: Mutex::new(HashMap::new()),
            membership_lock: store.membership_lock.clone(),
            removal_cursor: Mutex::new(0),
            store: Mutex::new(store),
            failures: Mutex::new(Failures::default()),
            waiting: Mutex::new(Waiting::default()),
            relays,
            online: Mutex::new(Online::default()),
            next_id: AtomicU64::new(1),
            help: Mutex::new(HashMap::new()),
            grants: Mutex::new(HashMap::new()),
            ask_log: Mutex::new(HashMap::new()),
            declined: Mutex::new(HashMap::new()),
            asks: Mutex::new(HashMap::new()),
            updates,
            minute: Mutex::new(crate::status::Minute::default()),
            failover,
        })
    }

    fn guard(&self, exclusive: bool) -> Result<std::fs::File, String> {
        crate::store::membership_guard(&self.membership_lock, exclusive)
    }

    fn require_membership(&self, identity: &Identity) -> Result<(), String> {
        let current = self
            .store
            .lock()
            .map_err(|e| e.to_string())?
            .registration(identity.user_id, &identity.device_id)?;
        if current.as_ref() == Some(&identity.registration) {
            Ok(())
        } else {
            Err("this device was removed from the account".into())
        }
    }

    pub fn poll_removals(&self) -> Result<(), String> {
        let _guard = self.guard(false)?;
        self.apply_removals()
    }

    /// Called under the membership file lock. The cursor serializes cleanup with every new join.
    fn apply_removals(&self) -> Result<(), String> {
        let mut cursor = self.removal_cursor.lock().map_err(|e| e.to_string())?;
        loop {
            let removed = self
                .store
                .lock()
                .map_err(|e| e.to_string())?
                .membership_removals(*cursor)?;
            if removed.is_empty() {
                return Ok(());
            }
            let mut users = std::collections::HashSet::new();
            for entry in removed {
                let device = &entry.device;
                let mut online = self.online.lock().map_err(|e| e.to_string())?;
                for role in [Role::Agent, Role::Viewer] {
                    if let Some(old) = online.0.remove(&(device.clone(), role)) {
                        for connection in old {
                            let _ =
                                connection
                                    .sender
                                    .send(Outgoing::Message(ServerMessage::Error {
                                        message: "this device was removed from the account".into(),
                                    }));
                            let _ = connection.sender.send(Outgoing::Kick);
                        }
                    }
                }
                drop(online);
                self.close_help(device);
                self.asks
                    .lock()
                    .map_err(|e| e.to_string())?
                    .retain(|_, ask| &ask.viewer_device != device);
                self.grants
                    .lock()
                    .map_err(|e| e.to_string())?
                    .retain(|(viewer, _), _| viewer != device);
                self.relays
                    .revoke_at(device, &["agent", "viewer"], entry.at);
                users.insert(entry.user_id);
                *cursor = entry.seq;
            }
            for user in users {
                self.push_devices(user);
            }
        }
    }

    /// Failover as the operator set it (on, the voters), and the relays of the server (for the status).
    pub fn failover_settings(&self) -> (bool, Vec<String>) {
        self.store
            .lock()
            .ok()
            .and_then(|store| store.failover_settings().ok())
            .unwrap_or_default()
    }

    /// Every relay that may join this server, by name.
    pub fn relay_names(&self) -> Vec<String> {
        self.store
            .lock()
            .ok()
            .and_then(|store| store.relays().ok())
            .unwrap_or_default()
            .into_iter()
            .map(|(name, _)| name)
            .collect()
    }

    /// A complete copy and an explicit grant for this candidate in that copy.
    pub fn has_approved_copy(&self, name: &str, key: &[u8; 32], accounts: &str, pin: &str) -> bool {
        self.store.lock().ok().is_some_and(|store| {
            store.replica_seq().is_ok_and(|seq| seq > 0)
                && store
                    .standby_grant(name, key, accounts, pin)
                    .is_ok_and(|grant| grant.is_some())
        })
    }

    /// Start an election before requesting promises. The change log also records settings briefly changed
    /// and restored between polls by an external administrator or a replication batch.
    pub fn election(&self, term: i64) -> Result<Election, String> {
        let store = self.store.lock().map_err(|e| e.to_string())?;
        let after = store
            .db
            .query_row("SELECT MAX(seq) FROM changes", [], |row| row.get(0))
            .map_err(|e| e.to_string())?;
        Ok(Election { term, after })
    }

    /// Hold out configuration writes (including the admin CLI on its own connection) from the final
    /// membership and credential check until the promotion decision is persisted.
    pub fn try_take_over(
        &self,
        election: &Election,
        electorate: &[String],
        name: &str,
        key: &[u8; 32],
        accounts: &str,
        pin: &str,
    ) -> Result<Option<usize>, String> {
        let store = self.store.lock().map_err(|e| e.to_string())?;
        let _snapshot = rusqlite::Transaction::new_unchecked(
            &store.db,
            rusqlite::TransactionBehavior::Immediate,
        )
        .map_err(|e| e.to_string())?;
        let (enabled, current) = store.failover_settings()?;
        let settings_stable: bool = store.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM changes WHERE seq=?1)
             AND NOT EXISTS(SELECT 1 FROM changes WHERE seq>?1 AND tbl='settings' AND key IN ('failover','failover.voters'))",
            [election.after], |row| row.get(0),
        ).map_err(|e| e.to_string())?;
        if !enabled
            || !settings_stable
            || current != electorate
            || store.replica_seq()? <= 0
            || store.standby_grant(name, key, accounts, pin)?.is_none()
        {
            self.failover.cancel_election();
            return Ok(None);
        }
        let mut voters = HashMap::new();
        for voter in current {
            let key = store.relay_key(&voter)?;
            voters.insert(voter, key);
        }
        self.failover
            .take_over(election.term, crate::failover::unix_now(), &voters)
    }

    /// The relay servers failover counts as linked here (failover.rs).
    pub fn linked_relays(&self) -> Vec<String> {
        self.relays.linked()
    }

    /// `message` to every relay server linked now.
    pub fn tell_relays(&self, message: &ToRelay) {
        self.relays.broadcast(message);
    }

    /// Fenced (failover.rs): every program's connection is closed (they try the standbys; this server refuses them
    /// until it serves again).
    pub fn fence(&self) {
        let Ok(online) = self.online.lock() else {
            return;
        };
        let mut closed = 0;
        for connections in online.0.values() {
            for connection in connections {
                let _ = connection.sender.send(Outgoing::Kick);
                closed += 1;
            }
        }
        eprintln!("failover: closed the connections of {closed} programs");
    }

    /// The programs online now (agents, viewers), and the logins since the last call (status.rs).
    pub fn take_status(&self) -> (usize, usize, crate::status::Minute) {
        let (mut agents, mut viewers) = (0, 0);
        if let Ok(online) = self.online.lock() {
            for ((_, role), connections) in &online.0 {
                match role {
                    Role::Agent => agents += connections.len(),
                    Role::Viewer => viewers += connections.len(),
                }
            }
        }
        let minute = self
            .minute
            .lock()
            .map(|mut minute| std::mem::take(&mut *minute))
            .unwrap_or_default();
        (agents, viewers, minute)
    }

    /// The relays as they stand, for the status, with this server's own figures for its own relay.
    pub fn relay_statuses(
        &self,
        own_usage: Option<crate::status::Usage>,
    ) -> Vec<crate::status::RelayStatus> {
        self.relays.statuses(own_usage)
    }

    pub async fn serve(
        self: Arc<Hub>,
        listen: SocketAddr,
        acceptor: TlsAcceptor,
    ) -> std::io::Result<()> {
        let listener = TcpListener::bind(listen).await?;
        loop {
            // A failed accept (no sockets left, a reset connection) is not the end of the server.
            let (tcp, peer) = match listener.accept().await {
                Ok(accepted) => accepted,
                Err(error) => {
                    eprintln!("accept: {error}");
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    continue;
                }
            };
            let entered = self
                .waiting
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .enter(network_of(peer.ip()));
            if !entered {
                // Too many connections waiting to log in (from there, or at all): this one is closed at once.
                continue;
            }
            let turn = WaitingTurn {
                hub: self.clone(),
                address: network_of(peer.ip()),
            };
            let hub = self.clone();
            let acceptor = acceptor.clone();
            tokio::spawn(async move {
                if let Err(error) = hub.connection(tcp, acceptor, turn).await {
                    eprintln!("{peer}: {error}");
                }
            });
        }
    }

    async fn connection(
        self: Arc<Hub>,
        tcp: TcpStream,
        acceptor: TlsAcceptor,
        waiting: WaitingTurn,
    ) -> Result<(), String> {
        let _ = tcp.set_nodelay(true);
        let address = tcp.peer_addr().ok().map(|peer| network_of(peer.ip()));
        let tls = timeout(Duration::from_secs(10), acceptor.accept(tcp))
            .await
            .map_err(|_| "TLS handshake timed out")?
            .map_err(|e| format!("TLS: {e}"))?;
        let limits = WebSocketConfig::default()
            .max_message_size(Some(MAX_MESSAGE))
            .max_frame_size(Some(MAX_MESSAGE));
        let socket = timeout(
            Duration::from_secs(10),
            tokio_tungstenite::accept_async_with_config(tls, Some(limits)),
        )
        .await
        .map_err(|_| "WebSocket handshake timed out")?
        .map_err(|e| format!("WebSocket: {e}"))?;
        let (mut sink, mut stream) = socket.split();

        let text = match timeout(Duration::from_secs(15), stream.next()).await {
            Ok(Some(Ok(Message::Text(text)))) => text,
            _ => return Err("no login".into()),
        };
        // A relay server joining (`queqiao-server relay`), not a program.
        if let Ok(FromRelay::Hello {
            name,
            nonce,
            term,
            promised,
        }) = serde_json::from_str::<FromRelay>(&text)
        {
            return self
                .relay_link(
                    sink,
                    stream,
                    name,
                    nonce,
                    (term, promised),
                    address,
                    waiting,
                )
                .await;
        }
        // A server that does not serve (failover.rs) takes relays only; a program reaches it only with the relays'
        // server name, which none uses, and is closed without a word (it tries the next server).
        if !self.failover.serving() {
            return Err("not serving: a program closed".into());
        }
        let first = serde_json::from_str::<ClientMessage>(&text).map_err(|e| e.to_string())?;
        // One form for logging in and signing up (the user, 2026-11-26): a name nobody has yet makes the account, on a
        // server that takes new ones, as a `Register` (its checks, its limit per address); any other name logs in.
        let first = match first {
            ClientMessage::Login {
                user,
                password,
                device_id,
                device_name,
                role,
                public_key,
                machine,
                create: true,
                platform,
                instance,
            } if self.signup && self.name_is_free(&user) => ClientMessage::Register {
                user,
                password,
                device_id,
                device_name,
                role,
                public_key,
                machine,
                platform,
                instance,
            },
            other => other,
        };
        let account_name = match &first {
            ClientMessage::Login { user, .. } | ClientMessage::Register { user, .. } => {
                Some(user.trim().to_lowercase())
            }
            _ => None,
        };
        // Each try counts before it is checked, so that tries at once on many connections count as many (the security
        // review of 2026-11-22: they were all checked, then counted); a right one, or one that was no guess, is
        // forgiven after. New accounts likewise: at most SIGNUPS_PER_HOUR made from one address.
        // A saved login that is valid logs in whatever the address's lockout (the security review of 2026-11-22: 20
        // wrong passwords from an address that many share, an office's or a school's, cut every PC behind it off).
        // Only one that is not valid counts as a try.
        let valid_resume = match &first {
            ClientMessage::Resume {
                refresh_token,
                device_id,
                role,
                ..
            } => self.resume_valid(refresh_token, device_id, *role),
            _ => false,
        };
        let counted = if valid_resume {
            Ok(())
        } else {
            self.begin_try(address, account_name.as_deref())
        };
        let registering = matches!(first, ClientMessage::Register { .. });
        let signup = match (&counted, registering) {
            (Ok(()), true) => Some(self.begin_signup(address)),
            _ => None,
        };
        // Password hashing takes tens of milliseconds: off the network threads.
        let hub = self.clone();
        let checked = match (counted, signup) {
            (Err(minutes), _) => Err(Refusal::from(format!(
                "too many failed logins: try again in {minutes} minutes"
            ))),
            (Ok(()), Some(Err(minutes))) => {
                self.forgive(address, account_name.as_deref(), false);
                Err(Refusal::from(format!(
                    "too many new accounts from this address: try again in {minutes} minutes"
                )))
            }
            (Ok(()), _) => {
                let checked = tokio::task::spawn_blocking(move || hub.authenticate(first))
                    .await
                    .map_err(|e| e.to_string())?;
                match &checked {
                    // Nothing was counted for it.
                    _ if valid_resume => {}
                    Ok(_) => self.forgive(address, account_name.as_deref(), true),
                    Err(refusal) if !refusal.guess => {
                        self.forgive(address, account_name.as_deref(), false)
                    }
                    Err(_) => {}
                }
                if registering && checked.is_err() {
                    self.cancel_signup(address);
                }
                checked
            }
        };
        // Logged in: a registration that got this far made the account.
        let created = registering && checked.is_ok();
        if let Ok(mut minute) = self.minute.lock() {
            match &checked {
                Err(_) => minute.refused += 1,
                Ok(_) if registering => minute.signups += 1,
                Ok(_) if valid_resume => minute.resumes += 1,
                Ok(_) => minute.logins += 1,
            }
        }
        let (mut identity, new_token, new_device) = match checked {
            Ok(result) => result,
            Err(Refusal { message, .. }) => {
                // A failed login waits a little, which slows down guessing.
                tokio::time::sleep(Duration::from_secs(1)).await;
                let reply = serde_json::to_string(&ServerMessage::Error {
                    message: message.clone(),
                })
                .unwrap_or_default();
                let _ = timeout(SEND_TIMEOUT, sink.send(Message::text(reply))).await;
                return Err(format!("login refused: {message}"));
            }
        };

        // Logged in: no longer counted among the connections waiting to.
        drop(waiting);
        // Where the device connects from: Wake-on-LAN looks for another device behind the same address.
        if let Some(address) = address {
            let _guard = self.guard(false)?;
            self.require_membership(&identity)?;
            if let Ok(store) = self.store.lock() {
                let _ = store.set_last_address(&identity.device_id, &address.to_string());
            }
        }
        let (sender, mut receiver) = Outbox::new();
        let overflow = sender.overflow.clone();
        identity.connection = self.next_id.fetch_add(1, Ordering::Relaxed);
        self.join(&identity, &sender, new_token, created, new_device)?;

        loop {
            tokio::select! {
                incoming = timeout(IDLE, stream.next()) => match incoming {
                    Ok(Some(Ok(Message::Text(text)))) => match serde_json::from_str::<ClientMessage>(&text) {
                        Ok(ClientMessage::ChangePassword { old_password, new_password }) => {
                            self.clone().change_password(&identity, old_password, new_password, &sender, address).await;
                        }
                        Ok(ClientMessage::CheckPassword { password }) => {
                            self.clone().check_password(&identity, password, &sender, address).await;
                        }
                        Ok(message) => self.handle(&identity, message, &sender, address),
                        Err(error) => {
                            let message = format!("bad message: {error}");
                            let _ = sender.send(Outgoing::Message(ServerMessage::Error { message }));
                        }
                    },
                    Ok(Some(Ok(Message::Ping(data)))) => {
                        if !matches!(timeout(SEND_TIMEOUT, sink.send(Message::Pong(data))).await, Ok(Ok(()))) {
                            break;
                        }
                    }
                    Ok(Some(Ok(Message::Close(_))) | None | Some(Err(_))) | Err(_) => break,
                    Ok(Some(Ok(_))) => {}
                },
                outgoing = receiver.recv() => match outgoing {
                    Some(Queued::Text(text)) => {
                        if self.require_membership(&identity).is_err() {
                            break;
                        }
                        let size = text.len();
                        let sent = timeout(SEND_TIMEOUT, sink.send(Message::text(text))).await;
                        sender.sent(size);
                        if !matches!(sent, Ok(Ok(()))) {
                            break;
                        }
                    }
                    Some(Queued::Kick) | None => {
                        let _ = timeout(SEND_TIMEOUT, sink.close()).await;
                        break;
                    }
                },
                () = overflow.notified() => {
                    eprintln!("{}: closed: it did not read what was sent to it ({MAX_QUEUED} bytes waiting)", identity.device_id);
                    break;
                }
            }
        }

        self.leave(&identity);
        Ok(())
    }

    /// Puts a logged-in connection online, welcomes it, closes the connections it takes the place of, and tells the
    /// account's programs.
    fn join(
        &self,
        identity: &Identity,
        sender: &Outbox,
        refresh_token: Option<String>,
        created: bool,
        news: DeviceNews,
    ) -> Result<(), String> {
        let _guard = self.guard(false)?;
        self.apply_removals()?;
        self.require_membership(identity)?;
        let key = (identity.device_id.clone(), identity.role);
        // Online and welcomed under one lock: what is pushed to the account's programs meanwhile (another device's
        // list, the leaving of the connection this one replaces) is queued after the welcome. Before, it could come
        // first, and a client waiting for its welcome took it for the answer (the user, 2026-12-06: a second viewer on
        // a Mac failed with "unexpected answer: Devices { ... }"). What else the welcome says is gathered before.
        let stored = self.stored_devices(identity.user_id);
        let mut features = features(self.signup);
        let relays = self.relays.addresses();
        let named_relays = self.relays.named();
        let standbys = if self.failover.standby() {
            Vec::new()
        } else {
            features.push(queqiao_core::account::features::APPROVED_STANDBYS.to_string());
            self.standbys()
        };
        let replaced = {
            let mut online = self.online.lock().map_err(|e| e.to_string())?;
            let replaced = online.insert(
                key,
                Connection {
                    id: identity.connection,
                    user_id: identity.user_id,
                    device_name: identity.device_name.clone(),
                    sender: sender.clone(),
                    instance: identity.instance.clone(),
                    sessions: VecDeque::new(),
                    controlled_by: String::new(),
                    rtts: HashMap::new(),
                    tcp: false,
                    report_credits: 0,
                    quality_routes: HashMap::new(),
                    quality_at: None,
                    update_asked: None,
                },
            );
            let welcome = ServerMessage::Welcome {
                user: identity.user.clone(),
                device_id: identity.device_id.clone(),
                refresh_token,
                devices: listed_devices(stored, &online, identity.user_id),
                features,
                created,
                relays,
                named_relays,
                standbys,
            };
            let _ = sender.send(Outgoing::Message(welcome));
            replaced
        };
        for old in replaced {
            let _ = old.sender.send(Outgoing::Kick);
        }
        self.push_devices(identity.user_id);
        // The account's other devices are told of a new device, or of a known one with a new key.
        let name = identity.device_name.clone();
        match news {
            DeviceNews::New => self.notify_account(
                identity.user_id,
                Some(identity.connection),
                ServerMessage::DeviceJoined { name },
            ),
            DeviceNews::KeyChanged => self.notify_account(
                identity.user_id,
                Some(identity.connection),
                ServerMessage::DeviceKeyChanged { name },
            ),
            DeviceNews::Known => {}
        }
        Ok(())
    }

    /// The connection ended: offline, unless a newer one took its place already (of its instance, or past the viewers'
    /// cap); the account's programs get the list again either way.
    fn leave(&self, identity: &Identity) {
        let key = (identity.device_id.clone(), identity.role);
        if let Ok(mut online) = self.online.lock()
            && online.remove(&key, identity.connection)
        {
            drop(online);
            // An agent that leaves takes its help requests and grants with it.
            if identity.role == Role::Agent {
                self.close_help(&identity.device_id);
            }
        }
        self.push_devices(identity.user_id);
    }

    /// Authenticate against the current relay key before accepting its statement about failover.
    fn authenticate_relay(
        &self,
        name: &str,
        relay_nonce: &str,
        server_nonce: &str,
        (term, promised): (i64, i64),
        (proof, term_proof): (&str, Option<&str>),
    ) -> Option<[u8; 32]> {
        if !valid_relay_name(name) || !nonce_valid(relay_nonce) || term < 0 || promised < 0 {
            return None;
        }
        let store = self.store.lock().ok()?;
        let key = store.relay_key(name).ok()??;
        if !proof_valid(&key, name, relay_nonce, server_nonce, proof) {
            return None;
        }
        if let Some(tag) = term_proof {
            let statement = term_statement(name, relay_nonce, server_nonce, term, promised);
            if !verify_tag(&key, &statement, tag) {
                return None;
            }
            if term > self.failover.term() {
                // Admin commands on other SQLite connections may rotate a key or change the electorate.
                // Keep that configuration stable through the decision to persist a higher term.
                let _snapshot = rusqlite::Transaction::new_unchecked(
                    &store.db,
                    rusqlite::TransactionBehavior::Immediate,
                )
                .ok()?;
                if store.relay_key(name).ok()? != Some(key) {
                    return None;
                }
                let (enabled, names) = store.failover_settings().ok()?;
                if enabled && names.iter().any(|voter| voter == name) {
                    let mut voters = HashMap::new();
                    for voter in names {
                        let current = store.relay_key(&voter).ok()?;
                        voters.insert(voter, current);
                    }
                    self.failover.witnessed(name, key, term, &voters);
                }
            }
        }
        Some(key)
    }

    /// A relay server joining (`link`): it proves it holds the key `add-relay` made for `name` (a wrong one counts as a
    /// failed login does, from its address), then reports where it is and its load until the link ends; revocations
    /// go to it from `Relays`. A relay taken out with `remove-relay`, or given a new key, is dropped at its next report.
    #[allow(clippy::too_many_arguments)]
    async fn relay_link(
        self: Arc<Hub>,
        mut sink: Sink,
        mut stream: Stream,
        name: String,
        relay_nonce: String,
        (relay_term, promised): (i64, i64),
        address: Option<IpAddr>,
        waiting: WaitingTurn,
    ) -> Result<(), String> {
        let send =
            |message: &ToRelay| Message::text(serde_json::to_string(message).unwrap_or_default());
        if let Err(minutes) = self.begin_try(address, None) {
            let message = format!("too many failed tries: try again in {minutes} minutes");
            let _ = timeout(SEND_TIMEOUT, sink.send(send(&ToRelay::Error { message }))).await;
            return Err("relay: too many failed tries".into());
        }
        let server_nonce = random_hex(32)?;
        let challenge = ToRelay::Challenge {
            nonce: server_nonce.clone(),
        };
        timeout(SEND_TIMEOUT, sink.send(send(&challenge)))
            .await
            .map_err(|_| "relay: sending timed out")?
            .map_err(|e| e.to_string())?;
        let (proof, term_proof) = match timeout(Duration::from_secs(15), stream.next()).await {
            Ok(Some(Ok(Message::Text(text)))) => match serde_json::from_str::<FromRelay>(&text) {
                Ok(FromRelay::Proof { proof, term_proof }) => (proof, term_proof),
                _ => (String::new(), None),
            },
            _ => return Err("relay: no proof".into()),
        };
        // The same answer for a name that is not a relay of this server and for a wrong key.
        let Some(key) = self.authenticate_relay(
            &name,
            &relay_nonce,
            &server_nonce,
            (relay_term, promised),
            (&proof, term_proof.as_deref()),
        ) else {
            tokio::time::sleep(Duration::from_secs(1)).await;
            let message = "refused: not a relay of this server, or not its key".to_string();
            let _ = timeout(SEND_TIMEOUT, sink.send(send(&ToRelay::Error { message }))).await;
            return Err("relay refused".into());
        };
        self.forgive(address, None, true);
        drop(waiting);
        // Old relays can still report load. Their unbound term only decides whether their own link can proceed.
        let term = self.failover.term();
        let behind = if relay_term > term {
            Some(format!(
                "this server is behind: term {relay_term} was served since (its term: {term})"
            ))
        } else if self.failover.superseded() {
            Some("this server no longer serves: another took over".to_owned())
        } else if promised > term {
            Some(format!(
                "term {promised} is promised to another server (this one's term: {term})"
            ))
        } else {
            None
        };
        if let Some(message) = behind {
            let _ = timeout(
                SEND_TIMEOUT,
                sink.send(send(&ToRelay::Error {
                    message: message.clone(),
                })),
            )
            .await;
            return Err(format!("relay {name}: {message}"));
        }
        timeout(SEND_TIMEOUT, sink.send(send(&ToRelay::Welcome)))
            .await
            .map_err(|_| "relay: sending timed out")?
            .map_err(|e| e.to_string())?;
        // Its term, and whether it serves in it (relays keep a served term: failover.rs).
        let term_message = ToRelay::Term {
            term: self.failover.term(),
            serving: self.failover.serving(),
        };
        timeout(SEND_TIMEOUT, sink.send(send(&term_message)))
            .await
            .map_err(|_| "relay: sending timed out")?
            .map_err(|e| e.to_string())?;
        let (relay_sender, mut receiver) = unbounded_channel::<String>();
        let (changes_sender, mut changes_receiver) = tokio::sync::mpsc::channel::<ToRelay>(1);
        let mut grant: Option<String> = None;
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        self.relays
            .joined(&name, key, id, relay_sender, term_proof.is_some());
        eprintln!("relay {name} joined");
        let result = loop {
            tokio::select! {
                incoming = timeout(IDLE, stream.next()) => match incoming {
                    Ok(Some(Ok(Message::Text(text)))) => {
                        let message = serde_json::from_str::<FromRelay>(&text);
                        // A standby: where it would serve the accounts, kept for the programs (`Welcome`), and the
                        // accounts' changes streamed to it from where it stands (once per link).
                        if let Ok(FromRelay::Promised { term }) = &message {
                            self.failover.promised(&name, key, *term);
                        }
                        // Only the account server streams its changes (a standby's copy is not to be copied); a
                        // copy from another term starts over (its changes are numbered by that term's server).
                        if let Ok(FromRelay::Replicate { after, accounts, pin, term: copied }) = &message
                            && grant.is_none()
                            && !self.failover.standby()
                        {
                            let after = if *copied == self.failover.term() { *after } else { 0 };
                            let approved = self.store.lock().ok()
                                .and_then(|store| store.standby_grant(&name, &key, accounts, pin).ok().flatten());
                            let Some(approved) = approved else {
                                break Err(format!("relay {name}: standby replication is not approved"));
                            };
                            grant = Some(approved.clone());
                            eprintln!("standby {name}: copying the accounts from change {after}");
                            tokio::spawn(self.clone().stream_changes(name.clone(), approved, changes_sender.clone(), after));
                        }
                        if let Ok(FromRelay::Load { address: at, capacity_mbps, rate_mbps, allocations, tcp, usage }) = message
                        {
                            if grant.as_deref().is_some_and(|grant| !self.standby_grant_current(&name, grant)) {
                                break Err(format!("relay {name}: standby approval changed"));
                            }
                            let still = self
                                .store
                                .lock()
                                .ok()
                                .and_then(|store| store.relay_key(&name).ok().flatten())
                                == Some(key);
                            if !still {
                                let message = "this relay was taken out of the server".to_string();
                                let _ = timeout(SEND_TIMEOUT, sink.send(send(&ToRelay::Error { message }))).await;
                                break Err(format!("relay {name}: taken out"));
                            }
                            let sane = |mbps: f64| if mbps.is_finite() { mbps.clamp(0.0, 1e6) } else { 0.0 };
                            if let Ok(at) = at.parse::<SocketAddr>()
                                && !at.ip().is_unspecified()
                                && at.port() != 0
                            {
                                self.relays.report(&name, id, at.to_string(), sane(capacity_mbps), sane(rate_mbps), allocations, tcp, usage);
                            }
                        }
                    }
                    Ok(Some(Ok(Message::Ping(data)))) => {
                        if !matches!(timeout(SEND_TIMEOUT, sink.send(Message::Pong(data))).await, Ok(Ok(()))) {
                            break Ok(());
                        }
                    }
                    Ok(Some(Ok(Message::Close(_))) | None | Some(Err(_))) | Err(_) => break Ok(()),
                    Ok(Some(Ok(_))) => {}
                },
                Some(batch) = changes_receiver.recv(), if grant.is_some() => {
                    // An approval can be withdrawn while a batch is queued or its producer waits.
                    if !grant.as_deref().is_some_and(|g| self.standby_grant_current(&name, g)) {
                        break Err(format!("relay {name}: standby approval changed"));
                    }
                    if !matches!(timeout(SEND_TIMEOUT, sink.send(send(&batch))).await, Ok(Ok(()))) {
                        break Ok(());
                    }
                },
                outgoing = receiver.recv() => match outgoing {
                    Some(text) => {
                        if !matches!(timeout(SEND_TIMEOUT, sink.send(Message::text(text))).await, Ok(Ok(()))) {
                            break Ok(());
                        }
                    }
                    None => break Ok(()),
                },
            }
        };
        self.relays.left(&name, id);
        eprintln!("relay {name} left");
        result
    }

    fn standby_grant_current(&self, name: &str, grant: &str) -> bool {
        self.store
            .lock()
            .ok()
            .is_some_and(|store| store.standby_grant_current(name, grant).unwrap_or(false))
    }

    /// A standby's copy of the accounts (replica.rs): a full copy when it has none or is too far behind, then each
    /// change as it is made (looked for every second), until its link ends.
    async fn stream_changes(
        self: Arc<Hub>,
        name: String,
        grant: String,
        sender: tokio::sync::mpsc::Sender<ToRelay>,
        mut after: i64,
    ) {
        loop {
            if sender.is_closed() || !self.standby_grant_current(&name, &grant) {
                return;
            }
            let batch = self
                .store
                .lock()
                .map_err(|e| e.to_string())
                .and_then(|store| store.next_for_standby(after));
            let messages = match batch {
                Ok(Batch::Copy { upto, rows }) => {
                    eprintln!(
                        "standby {name}: a full copy, {} rows, up to change {upto}",
                        rows.len()
                    );
                    after = upto;
                    let chunks: Vec<&[Change]> = rows.chunks(BATCH).collect();
                    if chunks.is_empty() {
                        vec![ToRelay::Changes {
                            reset: true,
                            upto,
                            changes: Vec::new(),
                        }]
                    } else {
                        let last = chunks.len() - 1;
                        chunks
                            .iter()
                            .enumerate()
                            .map(|(index, chunk)| ToRelay::Changes {
                                reset: index == 0,
                                upto: if index == last { upto } else { 0 },
                                changes: chunk.to_vec(),
                            })
                            .collect()
                    }
                }
                Ok(Batch::Changes(changes)) if changes.is_empty() => {
                    if sender.is_closed() {
                        return;
                    }
                    tokio::time::sleep(Duration::from_secs(1)).await;
                    continue;
                }
                Ok(Batch::Changes(changes)) => {
                    let upto = changes.last().map_or(after, |change| change.seq);
                    after = upto;
                    vec![ToRelay::Changes {
                        reset: false,
                        upto,
                        changes,
                    }]
                }
                Err(error) => {
                    eprintln!("standby {name}: {error}");
                    if sender.is_closed() {
                        return;
                    }
                    tokio::time::sleep(Duration::from_secs(5)).await;
                    continue;
                }
            };
            for message in messages {
                if sender.send(message).await.is_err() {
                    return;
                }
            }
            // One catching up does not get everything at once.
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// Keeps the change log to its last changes (replica.rs).
    pub fn prune_changes(&self) {
        if let Ok(cursor) = self.removal_cursor.lock()
            && let Ok(store) = self.store.lock()
            && let Err(error) = store.prune_membership_removals(*cursor)
        {
            eprintln!("device revocations: {error}");
        }
        if let Ok(store) = self.store.lock()
            && let Err(error) = store.prune_changes()
        {
            eprintln!("change log: {error}");
        }
    }

    /// The standbys the programs may fall back to (`Welcome`).
    fn standbys(&self) -> Vec<Standby> {
        self.store
            .lock()
            .ok()
            .and_then(|store| store.standbys().ok())
            .unwrap_or_default()
            .into_iter()
            .map(|(server, pin)| Standby { server, pin })
            .collect()
    }

    /// Wake-on-LAN for an offline device of the account: another agent of the account that connects from the
    /// same address (so most likely the same network) sends the magic packets.
    fn wake(&self, identity: &Identity, device_id: &str) -> Result<String, String> {
        let not_ours = || format!("{device_id} is not a device of this account");
        let store = self.store.lock().map_err(|e| e.to_string())?;
        let target = store.wake_info(device_id)?.ok_or_else(not_ours)?;
        let (name, macs, address) = (target.name, target.macs, target.address);
        if target.user_id != identity.user_id {
            return Err(not_ours());
        }
        let online = self.online.lock().map_err(|e| e.to_string())?;
        if online.newest(device_id, Role::Agent).is_some() {
            return Err(format!("{name} is online already"));
        }
        if macs.is_empty() {
            return Err(format!(
                "{name} has not told its network cards yet (it must have run Queqiao once)"
            ));
        }
        let helper = online.iter().find(|((device, role), connection)| {
            *role == Role::Agent
                && connection.user_id == identity.user_id
                && device != device_id
                && store
                    .wake_info(device)
                    .ok()
                    .flatten()
                    .is_some_and(|there| !address.is_empty() && there.address == address)
        });
        match helper {
            Some((_, connection)) => {
                let request = ServerMessage::WakeRequest {
                    name: name.clone(),
                    macs,
                };
                let _ = connection.sender.send(Outgoing::Message(request));
                Ok(format!(
                    "{} sends the wake-up packet to {name}",
                    connection.device_name
                ))
            }
            None => Err(format!(
                "no other device of this account is on {name}'s network right now (waking needs one there)"
            )),
        }
    }

    fn close_help(&self, device_id: &str) {
        if let Ok(mut help) = self.help.lock() {
            help.remove(device_id);
        }
        // An ask waiting for this PC gets its answer: no.
        if let Some(ask) = self
            .asks
            .lock()
            .ok()
            .and_then(|mut asks| asks.remove(device_id))
        {
            let message = "that PC stopped taking help requests".into();
            let _ = ask
                .viewer_sender
                .send(Outgoing::Message(ServerMessage::Error { message }));
        }
        if let Ok(mut grants) = self.grants.lock() {
            grants.retain(|(_, agent), _| agent != device_id);
        }
    }

    /// The person's answer to an ask without a code: yes grants as a right code would (and uses up the help
    /// request); no tells the viewer.
    fn answer_help(&self, identity: &Identity, request: u64, allow: bool) {
        let ask = self.asks.lock().ok().and_then(|mut asks| {
            asks.get(&identity.device_id)
                .is_some_and(|ask| ask.request == request)
                .then(|| asks.remove(&identity.device_id))
                .flatten()
        });
        let Some(ask) = ask else {
            return;
        };
        if !allow {
            // The same viewer may ask again only after ASK_AFTER_NO ("too many requests" until then).
            if let Ok(mut declined) = self.declined.lock() {
                declined.retain(|_, at| at.elapsed() < ASK_AFTER_NO);
                declined.insert(
                    (ask.viewer_device.clone(), identity.device_id.clone()),
                    Instant::now(),
                );
            }
            let message = "the person at that PC declined".into();
            let _ = ask
                .viewer_sender
                .send(Outgoing::Message(ServerMessage::Error { message }));
            return;
        }
        if let Ok(mut help) = self.help.lock() {
            help.remove(&identity.device_id);
        }
        if let Ok(mut grants) = self.grants.lock() {
            grants.retain(|_, at| at.elapsed() < GRANT_LIFETIME);
            grants.insert(
                (ask.viewer_device.clone(), identity.device_id.clone()),
                Instant::now(),
            );
        }
        let (viewer_key, agent_key) = self
            .store
            .lock()
            .ok()
            .map(|store| {
                (
                    store.public_key(&ask.viewer_device).unwrap_or_default(),
                    store.public_key(&identity.device_id).unwrap_or_default(),
                )
            })
            .unwrap_or_default();
        if let Some(agent) = self.online.lock().ok().and_then(|online| {
            online
                .newest(&identity.device_id, Role::Agent)
                .map(|c| c.sender.clone())
        }) {
            let _ = agent.send(Outgoing::Message(ServerMessage::HelpRequested {
                device: Device {
                    id: ask.viewer_device.clone(),
                    name: ask.viewer_name.clone(),
                    controllable: false,
                    online: true,
                    public_key: viewer_key,
                    controlled_by: String::new(),
                    platform: self.device_platform(&ask.viewer_device),
                },
                user: ask.viewer_user.clone(),
            }));
        }
        let _ = ask
            .viewer_sender
            .send(Outgoing::Message(ServerMessage::HelpGranted {
                device: Device {
                    id: identity.device_id.clone(),
                    name: identity.device_name.clone(),
                    controllable: true,
                    online: true,
                    public_key: agent_key,
                    controlled_by: String::new(),
                    platform: self.device_platform(&identity.device_id),
                },
            }));
    }

    /// Whether `from` may signal `to` across accounts (a help grant in either direction, for GRANT_LIFETIME: it no
    /// longer stays until the agent goes or closes help, as the security review of 2026-11-22 found).
    fn granted(&self, from: &str, to: &str) -> bool {
        self.grants.lock().is_ok_and(|grants| {
            [(from, to), (to, from)].iter().any(|(a, b)| {
                grants
                    .get(&(a.to_string(), b.to_string()))
                    .is_some_and(|at| at.elapsed() < GRANT_LIFETIME)
            })
        })
    }

    /// A viewer's help request: the right code for an agent taking requests grants signalling between the two
    /// (the code is then used up); wrong codes count against the address and the agent (5 close its requests).
    /// Unknown IDs and wrong codes get the same answer.
    fn request_help(
        &self,
        identity: &Identity,
        help_id: &str,
        code: &str,
        sender: &Outbox,
        address: Option<IpAddr>,
    ) {
        let refuse = |message: &str| {
            let _ = sender.send(Outgoing::Message(ServerMessage::Error {
                message: message.to_string(),
            }));
        };
        if identity.role != Role::Viewer {
            return refuse("only a viewer can ask to help");
        }
        if let Some(minutes) = self.locked(address, None) {
            return refuse(&format!("too many wrong tries: try again in {minutes} min"));
        }
        let wrong = "wrong help ID or code";
        let target = self
            .store
            .lock()
            .ok()
            .and_then(|store| store.device_by_help_id(help_id.trim()).ok().flatten());
        let Some((agent_id, agent_user, agent_name, agent_key)) = target else {
            self.record_failure(address, None);
            return refuse(wrong);
        };
        let agent_sender = self.online.lock().ok().and_then(|online| {
            online
                .newest(&agent_id, Role::Agent)
                .filter(|c| c.user_id == agent_user)
                .map(|c| c.sender.clone())
        });
        // No code: ask the person there (only while they take help requests; one ask at a time).
        if code.trim().is_empty() {
            let open = self
                .help
                .lock()
                .is_ok_and(|help| help.contains_key(&agent_id));
            let Some(agent_sender) = agent_sender.filter(|_| open) else {
                // Only refused asks count against the address (a real ask is not a guess).
                self.record_failure(address, None);
                return refuse(wrong);
            };
            let Ok(mut asks) = self.asks.lock() else {
                return refuse("server error");
            };
            if asks.contains_key(&agent_id) {
                return refuse("that PC is answering another request: try again in a minute");
            }
            // Not again and again ("too many requests"): after a no, the same viewer waits ASK_AFTER_NO;
            // a PC is asked ASKS_PER_WINDOW times in ASK_WINDOW at most.
            let declined_lately = self.declined.lock().is_ok_and(|declined| {
                declined
                    .get(&(identity.device_id.clone(), agent_id.clone()))
                    .is_some_and(|at| at.elapsed() < ASK_AFTER_NO)
            });
            let crowded = self.ask_log.lock().is_ok_and(|mut log| {
                let recent = log.entry(agent_id.clone()).or_default();
                recent.retain(|(at, _)| at.elapsed() < ASK_WINDOW);
                let full = recent.len() >= ASKS_PER_WINDOW;
                if !full && !declined_lately {
                    recent.push((Instant::now(), identity.device_id.clone()));
                }
                full
            });
            if declined_lately || crowded {
                return refuse("too many requests: please wait a moment, then ask again");
            }
            let request = self.next_id.fetch_add(1, Ordering::Relaxed);
            let viewer_key = self
                .store
                .lock()
                .ok()
                .and_then(|store| store.public_key(&identity.device_id).ok())
                .unwrap_or_default();
            asks.insert(
                agent_id.clone(),
                PendingAsk {
                    request,
                    viewer_device: identity.device_id.clone(),
                    viewer_name: identity.device_name.clone(),
                    viewer_user: identity.user.clone(),
                    viewer_sender: sender.clone(),
                },
            );
            let _ = agent_sender.send(Outgoing::Message(ServerMessage::HelpAsked {
                request,
                device: Device {
                    id: identity.device_id.clone(),
                    name: identity.device_name.clone(),
                    controllable: false,
                    online: true,
                    public_key: viewer_key,
                    controlled_by: String::new(),
                    platform: self.device_platform(&identity.device_id),
                },
                user: identity.user.clone(),
            }));
            // The viewer hears when the person answers.
            let _ = (agent_name, agent_key);
            return;
        }
        let hash: [u8; 32] = Sha256::digest(code.trim().as_bytes()).into();
        let verdict = {
            let Ok(mut help) = self.help.lock() else {
                return refuse("server error");
            };
            match (help.get_mut(&agent_id), &agent_sender) {
                (Some(offer), Some(_)) => {
                    // Compared in constant time.
                    let same = offer
                        .code_hash
                        .iter()
                        .zip(hash)
                        .fold(0u8, |acc, (a, b)| acc | (a ^ b))
                        == 0;
                    if same {
                        help.remove(&agent_id);
                        Ok(())
                    } else {
                        offer.wrong += 1;
                        let close = offer.wrong >= HELP_FAILURES;
                        if close {
                            help.remove(&agent_id);
                        }
                        Err(close)
                    }
                }
                _ => Err(false),
            }
        };
        match verdict {
            Ok(()) => {
                if let Ok(mut grants) = self.grants.lock() {
                    grants.retain(|_, at| at.elapsed() < GRANT_LIFETIME);
                    grants.insert(
                        (identity.device_id.clone(), agent_id.clone()),
                        Instant::now(),
                    );
                }
                let viewer_key = self
                    .store
                    .lock()
                    .ok()
                    .and_then(|store| store.public_key(&identity.device_id).ok())
                    .unwrap_or_default();
                if let Some(agent_sender) = agent_sender {
                    let _ = agent_sender.send(Outgoing::Message(ServerMessage::HelpRequested {
                        device: Device {
                            id: identity.device_id.clone(),
                            name: identity.device_name.clone(),
                            controllable: false,
                            online: true,
                            public_key: viewer_key,
                            controlled_by: String::new(),
                            platform: self.device_platform(&identity.device_id),
                        },
                        user: identity.user.clone(),
                    }));
                }
                let _ = sender.send(Outgoing::Message(ServerMessage::HelpGranted {
                    device: Device {
                        platform: self.device_platform(&agent_id),
                        id: agent_id,
                        name: agent_name,
                        controllable: true,
                        online: true,
                        public_key: agent_key,
                        controlled_by: String::new(),
                    },
                }));
            }
            Err(closed) => {
                self.record_failure(address, None);
                if closed && let Some(agent_sender) = agent_sender {
                    let reason = format!(
                        "{HELP_FAILURES} wrong codes were tried: open help again for a new code"
                    );
                    let _ =
                        agent_sender.send(Outgoing::Message(ServerMessage::HelpClosed { reason }));
                }
                refuse(wrong);
            }
        }
    }

    /// Minutes until `address` may ask again (wrong help IDs and codes count against it; the codes have their own
    /// limit as well, HELP_FAILURES).
    fn locked(&self, address: Option<IpAddr>, account: Option<&str>) -> Option<u64> {
        self.failures
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .wait(Instant::now(), address, account)
    }

    fn record_failure(&self, address: Option<IpAddr>, account: Option<&str>) {
        self.failures
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .count(Instant::now(), address, account);
    }

    /// Whether a saved login is valid: a SHA-256 lookup, no password hashing.
    fn resume_valid(&self, refresh_token: &str, device_id: &str, role: Role) -> bool {
        self.store.lock().is_ok_and(|store| {
            store
                .check_refresh_token(refresh_token, device_id, role_name(role))
                .ok()
                .flatten()
                .is_some()
        })
    }

    /// Counts a try (a password, or a saved login) for `address` and `account` before it is checked (Failures::begin).
    fn begin_try(&self, address: Option<IpAddr>, account: Option<&str>) -> Result<(), u64> {
        self.failures
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .begin(Instant::now(), address, account)
    }

    /// Takes a counted try back: it was right, or no guess (Failures::forgive).
    fn forgive(&self, address: Option<IpAddr>, account: Option<&str>, right: bool) {
        self.failures
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .forgive(address, account, right);
    }

    /// Whether `password` is the account's current one (Argon2, without the store's lock held while it runs).
    fn current_password_right(
        &self,
        user: &str,
        user_id: i64,
        password: &str,
    ) -> Result<bool, String> {
        let record = self
            .store
            .lock()
            .map_err(|e| e.to_string())?
            .password_record(user)?;
        Ok(record.check(password).is_some_and(|row| row.id == user_id))
    }

    /// Checks the account's current password and changes nothing: Settings > Change password asks for the new one
    /// only when it is right (the user, 2026-12-03: "The error password message should pop up immediately after I
    /// typed the wrong password"). Counted as a try for the account and the address, as a password change is.
    async fn check_password(
        self: Arc<Hub>,
        identity: &Identity,
        password: String,
        sender: &Outbox,
        address: Option<IpAddr>,
    ) {
        let account = identity.user.to_lowercase();
        if let Err(minutes) = self.begin_try(address, Some(&account)) {
            let message = format!("too many wrong passwords: try again in {minutes} minutes");
            let _ = sender.send(Outgoing::Message(ServerMessage::Error { message }));
            return;
        }
        let hub = self.clone();
        let current = identity.clone();
        let checked = tokio::task::spawn_blocking(move || {
            hub.require_membership(&current)?;
            let right = hub.current_password_right(&current.user, current.user_id, &password)?;
            hub.require_membership(&current)?;
            Ok(right)
        })
        .await
        .unwrap_or_else(|e| Err(e.to_string()));
        match checked {
            Ok(true) => {
                self.forgive(address, Some(&account), true);
                let _ = sender.send(Outgoing::Message(ServerMessage::PasswordChecked));
            }
            Ok(false) => {
                // As a failed login: slower guessing.
                tokio::time::sleep(Duration::from_secs(1)).await;
                let message = "the current password is wrong".to_string();
                let _ = sender.send(Outgoing::Message(ServerMessage::Error { message }));
            }
            Err(message) => {
                self.forgive(address, Some(&account), false);
                let _ = sender.send(Outgoing::Message(ServerMessage::Error { message }));
            }
        }
    }

    /// Checks the current password, sets the new one, revokes every saved login of the account, gives this
    /// connection a new one and closes the account's other connections.
    /// The current password counts as a try for the account and the address, as a login does (the security review of
    /// 2026-11-22: a saved login, stolen with one device, could otherwise guess it without limit and take the account).
    async fn change_password(
        self: Arc<Hub>,
        identity: &Identity,
        old_password: String,
        new_password: String,
        sender: &Outbox,
        address: Option<IpAddr>,
    ) {
        let account = identity.user.to_lowercase();
        if let Err(minutes) = self.begin_try(address, Some(&account)) {
            let message = format!("too many wrong passwords: try again in {minutes} minutes");
            let _ = sender.send(Outgoing::Message(ServerMessage::Error { message }));
            return;
        }
        let hub = self.clone();
        let (user_id, user, device_id, role) = (
            identity.user_id,
            identity.user.clone(),
            identity.device_id.clone(),
            identity.role,
        );
        let current = identity.clone();
        let changed = tokio::task::spawn_blocking(move || -> Result<String, String> {
            // As for a new account (check_new_account).
            if !(8..=128).contains(&new_password.chars().count())
                || new_password.eq_ignore_ascii_case(&user)
            {
                return Err("a password has 8 to 128 characters and is not the user name".into());
            }
            // Argon2 (the old password checked, the new one hashed) without the store's lock.
            if !hub.current_password_right(&user, user_id, &old_password)? {
                return Err("the current password is wrong".into());
            }
            let hash = crate::store::new_password_hash(&new_password)?;
            let _guard = hub.guard(false)?;
            hub.require_membership(&current)?;
            let store = hub.store.lock().map_err(|e| e.to_string())?;
            store.set_password_hash(user_id, &hash)?;
            store.issue_refresh_token(user_id, &device_id, role_name(role))
        })
        .await
        .unwrap_or_else(|e| Err(e.to_string()));
        let wrong = changed
            .as_ref()
            .is_err_and(|message| message.contains("current password is wrong"));
        if !wrong {
            self.forgive(address, Some(&account), changed.is_ok());
        }
        match changed {
            Ok(refresh_token) => {
                let _ = sender.send(Outgoing::Message(ServerMessage::PasswordChanged {
                    refresh_token,
                }));
                // The relay credentials of the account's other programs end with their saved logins (those of this
                // device's other viewers are this one's too: they are closed below all the same).
                for device in self.device_list(identity.user_id) {
                    for role in [Role::Agent, Role::Viewer] {
                        if (device.id.as_str(), role)
                            != (identity.device_id.as_str(), identity.role)
                        {
                            self.revoke_relay(&device.id, role);
                        }
                    }
                }
                self.disconnect_account(
                    identity.user_id,
                    Some(identity.connection),
                    "the account's password was changed: log in again",
                );
            }
            Err(message) => {
                if wrong {
                    // As a failed login: slower guessing.
                    tokio::time::sleep(Duration::from_secs(1)).await;
                }
                let _ = sender.send(Outgoing::Message(ServerMessage::Error { message }));
            }
        }
    }

    /// The relay credentials `role` of `device` was given stop working, on every relay (Relays::revoke).
    fn revoke_relay(&self, device: &str, role: Role) {
        self.relays.revoke(device, &[role_name(role)]);
    }

    /// Tells the account's connections (all but `except`) `message`.
    /// Whether no account has the name `user` yet (an error looking counts as taken: nothing is made then).
    fn name_is_free(&self, user: &str) -> bool {
        self.store
            .lock()
            .ok()
            .and_then(|store| store.user_exists(user).ok())
            .is_some_and(|exists| !exists)
    }

    fn notify_account(&self, user_id: i64, except: Option<u64>, notice: ServerMessage) {
        if let Ok(online) = self.online.lock() {
            for (_, connection) in online.iter() {
                if connection.user_id == user_id && Some(connection.id) != except {
                    let _ = connection.sender.send(Outgoing::Message(notice.clone()));
                }
            }
        }
    }

    /// Closes the account's connections (all but the connection `except`), telling them why.
    fn disconnect_account(&self, user_id: i64, except: Option<u64>, reason: &str) {
        self.disconnect(
            |_, connection| connection.user_id == user_id && Some(connection.id) != except,
            reason,
        );
    }

    fn disconnect(&self, which: impl Fn(&(String, Role), &Connection) -> bool, reason: &str) {
        if let Ok(online) = self.online.lock() {
            for (key, connection) in online.iter() {
                if which(key, connection) {
                    let error = ServerMessage::Error {
                        message: reason.to_string(),
                    };
                    let _ = connection.sender.send(Outgoing::Message(error));
                    let _ = connection.sender.send(Outgoing::Kick);
                }
            }
        }
    }

    /// Takes one of the SIGNUPS_PER_HOUR new accounts `address` may make, before the account is made, so that
    /// attempts at once (on many connections) count as many: Err(minutes to wait) when none is left.
    fn begin_signup(&self, address: Option<IpAddr>) -> Result<(), u64> {
        let Some(address) = address else {
            return Ok(());
        };
        let mut signups = self
            .signups
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let recent = signups.entry(address).or_default();
        recent.retain(|at| at.elapsed() < Duration::from_secs(3600));
        if recent.len() >= SIGNUPS_PER_HOUR {
            let oldest = recent.iter().min().map_or(0, |at| at.elapsed().as_secs());
            return Err((3600u64.saturating_sub(oldest) / 60).max(1));
        }
        recent.push(Instant::now());
        Ok(())
    }

    /// Gives back what begin_signup took: no account was made (everything is checked before one is).
    fn cancel_signup(&self, address: Option<IpAddr>) {
        if let Some(address) = address {
            let mut signups = self
                .signups
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(recent) = signups.get_mut(&address) {
                recent.pop();
            }
        }
    }

    fn authenticate(
        &self,
        first: ClientMessage,
    ) -> Result<(Identity, Option<String>, DeviceNews), Refusal> {
        if let ClientMessage::Register {
            user,
            password,
            device_id,
            device_name,
            role,
            public_key,
            machine,
            platform,
            instance,
        } = first
        {
            if !self.signup {
                return Err(
                    "this server does not take new accounts: ask whoever runs it"
                        .to_string()
                        .into(),
                );
            }
            // Everything first: nothing is made (and no password hashed) for an attempt that cannot succeed, and an
            // account once made logs in (the security review of 2026-11-22: a bad device id made the account, then
            // failed, and was not counted as a new account).
            check_new_account(&user, &password)?;
            check_device_fields(&device_id, &device_name)?;
            check_device_key(&public_key)?;
            // Both answers count as tries for the address (the security review of 2026-11-22: they told anyone which
            // names and device ids exist, without limit).
            let taken = |store: &crate::store::Store| -> Result<(), Refusal> {
                if store.device_owner(&device_id)?.is_some() {
                    return Err(guess(
                        "this device belongs to another account: remove it there first (More... in that account's device list)",
                    ));
                }
                if store.user_exists(&user)? {
                    return Err(guess("that user name is taken"));
                }
                Ok(())
            };
            taken(&*self.store.lock().map_err(|e| e.to_string())?)?;
            // Argon2 without the store's lock (the security review of 2026-11-22: every other connection waited for
            // it); looked at again once it is made.
            let hash = crate::store::new_password_hash(&password)?;
            {
                let store = self.store.lock().map_err(|e| e.to_string())?;
                taken(&store)?;
                store.add_user_hashed(&user, &hash).map_err(|error| {
                    if error.contains("UNIQUE") || error.contains("taken") {
                        guess("that user name is taken")
                    } else {
                        Refusal::from(error)
                    }
                })?;
            }
            // Logged in as with a password.
            return self.authenticate(ClientMessage::Login {
                user,
                password,
                device_id,
                device_name,
                role,
                public_key,
                machine,
                create: false,
                platform,
                instance,
            });
        }
        match first {
            ClientMessage::Login {
                user,
                password,
                device_id,
                device_name,
                role,
                public_key,
                machine,
                create: _,
                platform,
                instance,
            } => {
                // The device's fields, and whether it may log in to this account, before the password: once that is
                // right nothing refuses the login any more, and a new device is announced (the security review of
                // 2026-11-22: a bad field after a right password had its own answer, neither counted nor announced,
                // so a stolen password could be tried unseen).
                check_device_fields(&device_id, &device_name)?;
                check_device_key(&public_key)?;
                // A tag is 64 hex digits (SHA-256) or nothing.
                if !(machine.is_empty() || check_device_key(&machine).is_ok()) {
                    return Err("bad machine tag".to_string().into());
                }
                // Argon2 without the store's lock: the hash read, checked, then the store locked again.
                let (record, earlier_registration) = {
                    let store = self.store.lock().map_err(|e| e.to_string())?;
                    let record = store.password_record(&user)?;
                    store
                        .device_admissible(record.id, &device_id, &device_name, &machine)
                        .map_err(|message| guess(&message))?;
                    let registration = store.registration(record.id, &device_id)?;
                    (record, registration)
                };
                let row = record
                    .check(&password)
                    .ok_or_else(|| guess("wrong user name or password"))?;
                let _guard = self.guard(true)?;
                let store = self.store.lock().map_err(|e| e.to_string())?;
                if store.password_record(&user)?.id != row.id
                    || store.registration(row.id, &device_id)? != earlier_registration
                {
                    return Err("the account or device changed during login: log in again".into());
                }
                // The same PC reinstalled under a new device id: its earlier device goes (with its saved logins), so
                // the list holds each PC once.
                let replaced = store.same_machine(row.id, &device_id, &device_name, &machine)?;
                // The name the account gave the earlier device goes to the new one.
                let given_name = replaced
                    .iter()
                    .find_map(|old| store.custom_name(old).ok().flatten());
                for old in &replaced {
                    store.remove_device(row.id, old)?;
                }
                // A password login may give a known device a new key: its other devices are told (the security review
                // of 2026-11-22: it happened silently).
                let earlier_key = store.public_key(&device_id).unwrap_or_default();
                let new_device =
                    store.register_device(row.id, &device_id, &device_name, &public_key, true)?;
                if let Some(name) = given_name {
                    store.rename_device(row.id, &device_id, &name)?;
                }
                if !machine.is_empty() {
                    store.set_machine(&device_id, &machine)?;
                }
                // What it runs on (a phone is left out of device lists): kept as the login says, when it says.
                let platform = checked_platform(&platform);
                if !platform.is_empty() {
                    store.set_platform(&device_id, platform)?;
                }
                // A reinstalled PC is told to the other devices as a new key of the same PC.
                let news = if new_device && replaced.is_empty() {
                    DeviceNews::New
                } else if new_device
                    || (!earlier_key.is_empty() && !earlier_key.eq_ignore_ascii_case(&public_key))
                {
                    DeviceNews::KeyChanged
                } else {
                    DeviceNews::Known
                };
                let token = store.issue_refresh_token(row.id, &device_id, role_name(role))?;
                let registration = store
                    .registration(row.id, &device_id)?
                    .ok_or("device removed")?;
                // Others see the name the account gave it, if any (banners, prompts, waking).
                let device_name = store.shown_name(&device_id)?.unwrap_or(device_name);
                drop(store);
                if !replaced.is_empty() {
                    self.apply_removals()?;
                }
                let identity = Identity {
                    user_id: row.id,
                    registration,
                    user: row.name,
                    device_id,
                    device_name,
                    role,
                    instance: checked_instance(role, instance),
                    connection: 0,
                };
                Ok((identity, Some(token), news))
            }
            ClientMessage::Resume {
                refresh_token,
                device_id,
                device_name,
                role,
                public_key,
                platform,
                instance,
            } => {
                let _guard = self.guard(false)?;
                let store = self.store.lock().map_err(|e| e.to_string())?;
                let row = store
                    .check_refresh_token(&refresh_token, &device_id, role_name(role))?
                    .ok_or_else(|| {
                        guess("the saved login has expired or was revoked: log in again")
                    })?;
                check_device_fields(&device_id, &device_name)?;
                let news = if store.register_device(
                    row.id,
                    &device_id,
                    &device_name,
                    &public_key,
                    false,
                )? {
                    DeviceNews::New
                } else {
                    DeviceNews::Known
                };
                // A device registered before platforms gets its own now (a phone then leaves the lists).
                let platform = checked_platform(&platform);
                if !platform.is_empty() {
                    store.set_platform(&device_id, platform)?;
                }
                let device_name = store.shown_name(&device_id)?.unwrap_or(device_name);
                let identity = Identity {
                    user_id: row.id,
                    registration: store
                        .registration(row.id, &device_id)?
                        .ok_or("device removed")?,
                    user: row.name,
                    device_id,
                    device_name,
                    role,
                    instance: checked_instance(role, instance),
                    connection: 0,
                };
                Ok((identity, None, news))
            }
            _ => Err("log in first".into()),
        }
    }

    fn handle(
        &self,
        identity: &Identity,
        message: ClientMessage,
        sender: &Outbox,
        address: Option<IpAddr>,
    ) {
        let guard = self.guard(matches!(message, ClientMessage::RemoveDevice { .. }));
        let Ok(_guard) = guard else {
            let _ = sender.send(Outgoing::Kick);
            return;
        };
        if self
            .apply_removals()
            .and_then(|_| self.require_membership(identity))
            .is_err()
        {
            let _ = sender.send(Outgoing::Kick);
            return;
        }
        match message {
            ClientMessage::Signal {
                to,
                to_role,
                session,
                kind,
                body,
                signature,
            } => {
                let delivered = self.online.lock().ok().and_then(|mut online| {
                    // To a viewer: the one that signalled the session (Online::signal_target).
                    let target = online.signal_target(&to, to_role, &session)?;
                    // Between the devices of one account, or two that a help code joined.
                    if target.user_id != identity.user_id && !self.granted(&identity.device_id, &to)
                    {
                        return None;
                    }
                    let sent = target
                        .sender
                        .send(Outgoing::Message(ServerMessage::Signal {
                            from: identity.device_id.clone(),
                            from_name: identity.device_name.clone(),
                            from_role: identity.role,
                            session: session.clone(),
                            kind,
                            body,
                            signature,
                        }))
                        .is_ok();
                    // A viewer's session: what comes for it goes back to this connection, not to another viewer of
                    // the device (2026-12-05: two viewers started on one PC got each other's answers).
                    if sent && identity.role == Role::Viewer {
                        online.remember_session(&identity.device_id, identity.connection, &session);
                    }
                    Some(sent)
                });
                // The same answer whether the device is offline or another account's (nothing to learn).
                if delivered != Some(true) {
                    let message = format!("device {to} is not online");
                    let _ = sender.send(Outgoing::Message(ServerMessage::Error { message }));
                }
            }
            ClientMessage::GetIceServers {
                peer,
                prefer,
                tcp,
                recheck,
                ..
            } => {
                // Earlier viewers may ask to migrate a working session. Decline without
                // disturbing the pair's startup order, load reservations or quality history.
                if let Some((_, id)) = recheck {
                    let _ = sender.send(Outgoing::Message(ServerMessage::IceServers {
                        check_id: Some(id),
                        stun: None,
                        turn: None,
                        backups: Vec::new(),
                        punch: None,
                        carrier_stun: Vec::new(),
                    }));
                    return;
                }
                // Relay credentials only ever go to a logged-in device, for itself: for the relays nearest to it and
                // the session's other device, with room (Relays::assign), each made with that relay's key.
                let opposite = match identity.role {
                    Role::Agent => Role::Viewer,
                    Role::Viewer => Role::Agent,
                };
                let peer = peer.filter(|peer| *peer != identity.device_id);
                let ((mine, my_tcp), other) = match self.online.lock() {
                    Ok(mut online) => (
                        online
                            .get_mut(&identity.device_id, identity.role, identity.connection)
                            .map(|connection| {
                                // Said here too: its round trips may come only after this, right after a login.
                                connection.tcp |= tcp;
                                (connection.rtts.clone(), connection.tcp)
                            })
                            .unwrap_or_default(),
                        peer.as_ref().and_then(|peer| {
                            // Any of the peer's viewers speaks for its PC: the latest that measured the relays.
                            let connections = online.connections(peer, opposite);
                            let connection = connections
                                .iter()
                                .rev()
                                .find(|c| !c.rtts.is_empty())
                                .or(connections.last())?;
                            Some((connection.user_id, connection.rtts.clone(), connection.tcp))
                        }),
                    ),
                    Err(_) => ((HashMap::new(), false), None),
                };
                // Only a device it may have a session with counts: its own account's, or one a help code joined.
                let allowed = |user_id: i64| {
                    user_id == identity.user_id
                        || peer
                            .as_deref()
                            .is_some_and(|peer| self.granted(&identity.device_id, peer))
                };
                let (peer, theirs, their_tcp) = match other {
                    Some((user_id, rtts, tcp)) if allowed(user_id) => (peer, Some(rtts), tcp),
                    _ => (None, None, false),
                };
                // A relay that wants TCP only when both ends reach relays over TCP: it relays only between its own
                // allocations, so both must be on it.
                // This server's own relay after the others, if the operator set it so (`queqiao-server own-relay last`).
                let own_last = self
                    .store
                    .lock()
                    .ok()
                    .and_then(|store| store.own_relay_last().ok())
                    .unwrap_or(false);
                let pair = peer.as_deref().map(|other| match identity.role {
                    Role::Agent => (identity.device_id.as_str(), other),
                    Role::Viewer => (other, identity.device_id.as_str()),
                });
                let assigned = self.relays.assign(
                    pair,
                    &mine,
                    theirs.as_ref(),
                    prefer.as_deref(),
                    my_tcp && their_tcp,
                    own_last,
                );
                // What each session was given and why (the user, 2026-12-01: "automation chose hong kong 2 ... but
                // actually beijing is better"): the relays in order with both ends' round trips ("?": not measured,
                // ranked as 300 ms), whether a relay was asked for, whether both ends reach relays over TCP. No device
                // or account is named.
                let measured = |rtts: Option<&HashMap<String, u32>>, address: &str| {
                    rtts.and_then(|rtts| rtts.get(address))
                        .map_or_else(|| "?".to_string(), |ms| ms.to_string())
                };
                println!(
                    "relays for a {} session: {}{}{}",
                    role_name(identity.role),
                    assigned
                        .iter()
                        .map(|relay| format!(
                            "{} ({}+{} probe cost ms)",
                            if relay.label.is_empty() {
                                "main"
                            } else {
                                &relay.label
                            },
                            measured(Some(&mine), &relay.address),
                            measured(theirs.as_ref(), &relay.address)
                        ))
                        .collect::<Vec<_>>()
                        .join(", "),
                    if prefer.is_some() {
                        "; one asked for first"
                    } else {
                        ""
                    },
                    if my_tcp && their_tcp {
                        "; TCP both"
                    } else {
                        ""
                    }
                );
                if let Some(device) = peer
                    && let Ok(mut online) = self.online.lock()
                    && let Some(connection) =
                        online.get_mut(&identity.device_id, identity.role, identity.connection)
                {
                    // A single viewer connection may have sessions with several agents.
                    if connection.quality_routes.len() >= 64
                        && !connection.quality_routes.contains_key(&device)
                        && let Some(oldest) = connection
                            .quality_routes
                            .iter()
                            .min_by_key(|(_, (at, _))| *at)
                            .map(|(key, _)| key.clone())
                    {
                        connection.quality_routes.remove(&oldest);
                    }
                    connection.quality_routes.insert(
                        device,
                        (
                            Instant::now(),
                            assigned
                                .iter()
                                .filter_map(|r| {
                                    r.address
                                        .parse::<std::net::SocketAddr>()
                                        .ok()
                                        .map(|address| address.ip())
                                })
                                .collect(),
                        ),
                    );
                }
                let mut accesses = assigned.into_iter().map(|relay| {
                    let (username, password, expires) = crate::turn::credentials_with(
                        &relay.key,
                        identity.user_id,
                        &identity.device_id,
                        role_name(identity.role),
                    );
                    TurnAccess {
                        address: relay.address,
                        username,
                        password,
                        expires,
                        name: relay.label,
                        tcp: relay.tcp,
                    }
                });
                let turn = accesses.next();
                let backups = accesses.collect();
                let stun = turn.as_ref().map(|access| access.address.clone());
                // Punching as the operator set it (`queqiao-server punch`); a report may come for this session.
                let punch = self
                    .store
                    .lock()
                    .ok()
                    .and_then(|store| store.punch_settings().ok())
                    .unwrap_or_default();
                if punch.reports
                    && let Ok(mut online) = self.online.lock()
                    && let Some(connection) =
                        online.get_mut(&identity.device_id, identity.role, identity.connection)
                {
                    connection.report_credits = (connection.report_credits + 1).min(4);
                }
                // The carrier STUN servers as the operator set them (`queqiao-server carrier-stun`).
                let carrier_stun = self
                    .store
                    .lock()
                    .ok()
                    .and_then(|store| store.carrier_stun().ok())
                    .unwrap_or_default();
                let _ = sender.send(Outgoing::Message(ServerMessage::IceServers {
                    check_id: None,
                    stun,
                    turn: turn.map(Box::new),
                    backups,
                    punch: Some(punch),
                    carrier_stun,
                }));
            }
            ClientMessage::GetUpdate { name } => {
                // A logged-in device's, at most one a minute per connection; only the three manifests' names.
                let allowed = self.online.lock().is_ok_and(|mut online| {
                    match online.get_mut(&identity.device_id, identity.role, identity.connection) {
                        Some(connection)
                            if connection
                                .update_asked
                                .is_none_or(|at| at.elapsed() >= UPDATE_GAP) =>
                        {
                            connection.update_asked = Some(Instant::now());
                            true
                        }
                        _ => false,
                    }
                });
                let (manifest, signature) = if allowed {
                    update_copy(&self.updates, &name)
                } else {
                    (String::new(), String::new())
                };
                let _ = sender.send(Outgoing::Message(ServerMessage::Update {
                    name,
                    manifest,
                    signature,
                }));
            }
            ClientMessage::GetRelays => {
                let _ = sender.send(Outgoing::Message(ServerMessage::Relays {
                    bandwidth_pct: self.relays.bandwidth_pct(),
                    relays: self.relays.addresses(),
                    named_relays: self.relays.named(),
                }));
            }
            ClientMessage::RelayQuality {
                peer,
                relay,
                kbps,
                constrained,
            } => {
                if !(1..=2_000_000).contains(&kbps) {
                    return;
                }
                let picture = identity.role == Role::Viewer;
                let opposite = if picture { Role::Agent } else { Role::Viewer };
                let allowed = self.online.lock().is_ok_and(|mut online| {
                    let trusted = online.connections(&peer, opposite).iter().any(|other| {
                        other.user_id == identity.user_id
                            || self.granted(&identity.device_id, &peer)
                    });
                    let Some(connection) =
                        online.get_mut(&identity.device_id, identity.role, identity.connection)
                    else {
                        return false;
                    };
                    if trusted
                        && connection
                            .quality_routes
                            .get(&peer)
                            .is_some_and(|(_, ips)| ips.contains(&relay))
                        && connection
                            .quality_at
                            .is_none_or(|at| at.elapsed() >= Duration::from_secs(2))
                    {
                        connection.quality_at = Some(Instant::now());
                        true
                    } else {
                        false
                    }
                });
                if allowed {
                    self.relays.record_quality(
                        if picture { &peer } else { &identity.device_id },
                        if picture { &identity.device_id } else { &peer },
                        relay,
                        kbps,
                        constrained,
                        identity.role,
                    );
                }
            }
            ClientMessage::RelayRtts { rtts, tcp } => {
                // Only for relays this server hands out, within reason.
                let rtts: HashMap<String, u32> = rtts
                    .into_iter()
                    .take(32)
                    .filter(|rtt| self.relays.is_relay(&rtt.relay))
                    .map(|rtt| (rtt.relay, rtt.ms.saturating_add(rtt.penalty_ms).min(10_000)))
                    .collect();
                if let Ok(mut online) = self.online.lock()
                    && let Some(connection) =
                        online.get_mut(&identity.device_id, identity.role, identity.connection)
                {
                    connection.rtts = rtts;
                    connection.tcp = tcp;
                }
            }
            ClientMessage::PathReport { report } => {
                // Counted only when asked for (a credit from `IceServers`) and in the fixed words: by day, NAT kinds,
                // method and a duration bucket. Who sent it is not kept.
                let credited = report.valid()
                    && self.online.lock().is_ok_and(|mut online| {
                        match online.get_mut(
                            &identity.device_id,
                            identity.role,
                            identity.connection,
                        ) {
                            Some(connection) if connection.report_credits > 0 => {
                                connection.report_credits -= 1;
                                true
                            }
                            _ => false,
                        }
                    });
                if credited && let Ok(store) = self.store.lock() {
                    let _ = store.record_path(&report);
                }
            }
            ClientMessage::RemoveDevice { device_id } => {
                let removed = self
                    .store
                    .lock()
                    .ok()
                    .map(|store| store.remove_device(identity.user_id, &device_id));
                if let Some(Ok(true)) = removed {
                    if let Err(error) = self.apply_removals() {
                        eprintln!("device revocations: {error}");
                    }
                } else {
                    let message = format!("{device_id} is not a device of this account");
                    let _ = sender.send(Outgoing::Message(ServerMessage::Error { message }));
                }
            }
            ClientMessage::ChangePassword { .. } | ClientMessage::CheckPassword { .. } => {}
            // A device of the account renamed (any of them; an empty name gives it its own back): every device list
            // of the account shows it, and its connections go by it for now (their next login takes it too).
            ClientMessage::RenameDevice { device_id, name } => {
                let name = name.trim().to_string();
                let checked = if name.is_empty() {
                    Ok(())
                } else {
                    check_device_fields(&device_id, &name).map_err(|_| {
                        "a device name has 1 to 100 bytes, with no control characters".to_string()
                    })
                };
                let renamed = checked.and_then(|()| {
                    let store = self.store.lock().map_err(|e| e.to_string())?;
                    if !store.rename_device(identity.user_id, &device_id, &name)? {
                        return Err(format!("{device_id} is not a device of this account"));
                    }
                    Ok(store.shown_name(&device_id)?.unwrap_or(name))
                });
                match renamed {
                    Ok(shown) => {
                        if let Ok(mut online) = self.online.lock() {
                            for role in [Role::Agent, Role::Viewer] {
                                for connection in online
                                    .0
                                    .get_mut(&(device_id.clone(), role))
                                    .into_iter()
                                    .flatten()
                                {
                                    if connection.user_id == identity.user_id {
                                        connection.device_name = shown.clone();
                                    }
                                }
                            }
                        }
                        self.push_devices(identity.user_id);
                    }
                    Err(message) => {
                        let _ = sender.send(Outgoing::Message(ServerMessage::Error { message }));
                    }
                }
            }
            ClientMessage::OpenHelp { code } => {
                let code = code.trim();
                let fits = (6..=32).contains(&code.len())
                    && code.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
                if identity.role != Role::Agent || !fits {
                    let message =
                        "help needs the agent and a code of 6 to 32 letters or digits".into();
                    let _ = sender.send(Outgoing::Message(ServerMessage::Error { message }));
                    return;
                }
                let help_id = self
                    .store
                    .lock()
                    .ok()
                    .map(|store| store.help_id(&identity.device_id));
                match help_id {
                    Some(Ok(help_id)) => {
                        if let Ok(mut help) = self.help.lock() {
                            help.insert(
                                identity.device_id.clone(),
                                HelpOffer {
                                    code_hash: Sha256::digest(code.as_bytes()).into(),
                                    wrong: 0,
                                },
                            );
                        }
                        let _ = sender.send(Outgoing::Message(ServerMessage::HelpOpen { help_id }));
                    }
                    _ => {
                        let message = "no help ID for this device".into();
                        let _ = sender.send(Outgoing::Message(ServerMessage::Error { message }));
                    }
                }
            }
            ClientMessage::CloseHelp => self.close_help(&identity.device_id),
            ClientMessage::RefreshHelpId => {
                // Only an agent has a help ID.
                if identity.role != Role::Agent {
                    return;
                }
                let renewed = self
                    .store
                    .lock()
                    .ok()
                    .map(|store| store.new_help_id(&identity.device_id));
                match renewed {
                    Some(Ok(help_id)) => {
                        // While help is open the agent shows the new ID at once; otherwise the next opening does.
                        let open = self
                            .help
                            .lock()
                            .is_ok_and(|help| help.contains_key(&identity.device_id));
                        if open {
                            let _ =
                                sender.send(Outgoing::Message(ServerMessage::HelpOpen { help_id }));
                        }
                    }
                    _ => {
                        let message = "no new help ID for this device".into();
                        let _ = sender.send(Outgoing::Message(ServerMessage::Error { message }));
                    }
                }
            }
            ClientMessage::HelpAnswer { request, allow } => {
                self.answer_help(identity, request, allow)
            }
            ClientMessage::DeviceInfo { macs } => {
                let valid = macs.len() <= 16 && macs.iter().all(|mac| is_mac(mac));
                let stored = valid
                    && self
                        .store
                        .lock()
                        .is_ok_and(|store| store.set_macs(&identity.device_id, &macs).is_ok());
                if !stored {
                    let message = "bad device information".into();
                    let _ = sender.send(Outgoing::Message(ServerMessage::Error { message }));
                }
            }
            ClientMessage::Wake { device_id } => {
                let reply = match self.wake(identity, &device_id) {
                    Ok(message) => ServerMessage::Notice { message },
                    Err(message) => ServerMessage::Error { message },
                };
                let _ = sender.send(Outgoing::Message(reply));
            }
            ClientMessage::RequestHelp { help_id, code } => {
                self.request_help(identity, &help_id, &code, sender, address)
            }
            // An agent's word on who controls it: kept with its connection, shown in the account's device list.
            ClientMessage::ControlState { controller } => {
                if identity.role != Role::Agent {
                    return;
                }
                let controller = clean_controller(&controller);
                let changed = self.online.lock().is_ok_and(|mut online| {
                    match online.get_mut(&identity.device_id, Role::Agent, identity.connection) {
                        Some(connection) if connection.controlled_by != controller => {
                            connection.controlled_by = controller;
                            true
                        }
                        _ => false,
                    }
                });
                if changed {
                    self.push_devices(identity.user_id);
                }
            }
            // A device of the account ends the session controlling another of its devices: that one's agent is told.
            ClientMessage::EndControl { device_id } => {
                let agent = self.online.lock().ok().and_then(|online| {
                    online
                        .newest(&device_id, Role::Agent)
                        .filter(|c| c.user_id == identity.user_id)
                        .map(|c| c.sender.clone())
                });
                let reply = match agent {
                    Some(agent) => {
                        let by = identity.device_name.clone();
                        let _ = agent.send(Outgoing::Message(ServerMessage::EndControl { by }));
                        None
                    }
                    // The same answer whether it is offline or not the account's.
                    None => Some(format!("device {device_id} is not online")),
                };
                if let Some(message) = reply {
                    let _ = sender.send(Outgoing::Message(ServerMessage::Error { message }));
                }
            }
            ClientMessage::Logout => {
                if let Ok(store) = self.store.lock() {
                    let _ = store.revoke_token(&identity.device_id, role_name(identity.role));
                }
                self.revoke_relay(&identity.device_id, identity.role);
            }
            ClientMessage::Login { .. }
            | ClientMessage::Resume { .. }
            | ClientMessage::Register { .. } => {
                let message = "already logged in".into();
                let _ = sender.send(Outgoing::Message(ServerMessage::Error { message }));
            }
        }
    }

    /// What a device runs on, as messages to the programs name it ([`listed_platform`]; empty when unknown).
    fn device_platform(&self, device_id: &str) -> String {
        listed_platform(
            self.store
                .lock()
                .ok()
                .and_then(|store| store.platform(device_id).ok())
                .unwrap_or_default(),
        )
    }

    fn device_list(&self, user_id: i64) -> Vec<Device> {
        let stored = self.stored_devices(user_id);
        match self.online.lock() {
            Ok(online) => listed_devices(stored, &online, user_id),
            Err(_) => Vec::new(),
        }
    }

    /// The account's devices as the store keeps them (`device_list` adds who is online).
    fn stored_devices(&self, user_id: i64) -> Vec<StoredDevice> {
        self.store
            .lock()
            .ok()
            .and_then(|store| store.devices(user_id).ok())
            .unwrap_or_default()
    }

    /// Sends the account's device list to all its connected programs.
    fn push_devices(&self, user_id: i64) {
        let devices = self.device_list(user_id);
        if let Ok(online) = self.online.lock() {
            for (_, connection) in online.iter().filter(|(_, c)| c.user_id == user_id) {
                let devices = devices.clone();
                let _ = connection
                    .sender
                    .send(Outgoing::Message(ServerMessage::Devices { devices }));
            }
        }
    }
}

/// The account's stored devices as its programs see them: online (as agent or any of its viewers), controllable, by
/// whom controlled, and the name the online connection gives (renamed: the account's).
fn listed_devices(stored: Vec<StoredDevice>, online: &Online, user_id: i64) -> Vec<Device> {
    stored
        .into_iter()
        .map(|(id, name, public_key, platform)| {
            let agent = online
                .newest(&id, Role::Agent)
                .filter(|c| c.user_id == user_id);
            let viewer = online
                .connections(&id, Role::Viewer)
                .iter()
                .rev()
                .find(|c| c.user_id == user_id);
            let name = agent.or(viewer).map_or(name, |c| c.device_name.clone());
            let platform = listed_platform(platform);
            Device {
                controllable: agent.is_some(),
                online: agent.is_some() || viewer.is_some(),
                controlled_by: agent.map(|c| c.controlled_by.clone()).unwrap_or_default(),
                id,
                name,
                public_key,
                platform,
            }
        })
        .collect()
}

/// A device's platform as device lists name it. A HarmonyOS device goes out as "android": programs from before the
/// word "harmonyos" (the 0.1.0 release's, installed on PCs that do not update by themselves) know only "android" and
/// "ios" as phones, and would list a HarmonyOS phone as a PC. As "android" every program leaves it out, as the user
/// wants of every device that cannot be controlled (2026-12-01: "harmony, as android, didnt appear at the pc's device
/// list"). The store keeps "harmonyos".
fn listed_platform(platform: String) -> String {
    if platform == "harmonyos" {
        "android".to_string()
    } else {
        platform
    }
}

fn role_name(role: Role) -> &'static str {
    match role {
        Role::Agent => "agent",
        Role::Viewer => "viewer",
    }
}

/// "AA-BB-CC-DD-EE-FF" (or with colons): six hex pairs.
fn is_mac(text: &str) -> bool {
    let parts: Vec<&str> = text.split(['-', ':']).collect();
    parts.len() == 6
        && parts
            .iter()
            .all(|part| part.len() == 2 && part.chars().all(|c| c.is_ascii_hexdigit()))
}

/// A device's public key as the clients send it: 64 hex digits (Ed25519).
fn check_device_key(public_key: &str) -> Result<(), String> {
    if public_key.len() != 64 || !public_key.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err("bad device key".into());
    }
    Ok(())
}

/// Characters that change the direction of text (a right-to-left mark and the like): never in a name.
fn direction_mark(c: char) -> bool {
    matches!(c, '\u{200E}' | '\u{200F}' | '\u{061C}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}

fn check_device_fields(device_id: &str, device_name: &str) -> Result<(), String> {
    // Names are shown in prompts and banners: no line breaks or direction marks that could hide what follows (the
    // security review of 2026-11-22).
    if device_name
        .chars()
        .any(|c| c.is_control() || direction_mark(c))
    {
        return Err("bad device id or name".into());
    }
    let id_ok = (8..=64).contains(&device_id.len())
        && device_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-');
    if !id_ok || device_name.trim().is_empty() || device_name.len() > 100 {
        return Err("bad device id or name".into());
    }
    Ok(())
}

#[cfg(test)]
mod update_tests {
    use super::*;

    /// The update manifests this server keeps (the user, 2026-11-29): only the three by name, with their signatures,
    /// within size; nothing else from its folder.
    #[test]
    fn only_the_update_manifests_are_handed_out() {
        let folder = std::env::temp_dir().join(format!("qq_update_copy_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        let name = queqiao_core::account::UPDATE_MANIFESTS[0];
        assert_eq!(
            update_copy(&folder, name),
            (String::new(), String::new()),
            "none kept"
        );
        std::fs::write(folder.join(name), "{\"version\": \"0.2.0\"}\n").unwrap();
        assert_eq!(
            update_copy(&folder, name),
            (String::new(), String::new()),
            "no signature"
        );
        std::fs::write(folder.join(format!("{name}.sig")), "ab12\n").unwrap();
        assert_eq!(
            update_copy(&folder, name),
            ("{\"version\": \"0.2.0\"}\n".to_string(), "ab12".to_string())
        );
        // Other names, a path out of the folder: nothing.
        std::fs::write(folder.join("other.json"), "x").unwrap();
        std::fs::write(folder.join("other.json.sig"), "x").unwrap();
        for wrong in [
            "other.json",
            "../queqiao-update.json",
            "",
            "queqiao-update.json.sig",
        ] {
            assert_eq!(
                update_copy(&folder, wrong),
                (String::new(), String::new()),
                "{wrong}"
            );
        }
        // Too large: nothing.
        let deb = queqiao_core::account::UPDATE_MANIFESTS[1];
        std::fs::write(folder.join(deb), vec![b' '; UPDATE_FILE_MAX as usize + 1]).unwrap();
        std::fs::write(folder.join(format!("{deb}.sig")), "ab").unwrap();
        assert_eq!(update_copy(&folder, deb), (String::new(), String::new()));
        let _ = std::fs::remove_dir_all(&folder);
    }
}

#[cfg(test)]
mod failure_tests {
    use super::*;

    #[test]
    fn tries_at_once_count_as_many() {
        let now = Instant::now();
        let address: IpAddr = "198.51.100.7".parse().unwrap();
        // Ten tries for one account at once, as from ten connections: only ACCOUNT_FAILURES are checked.
        let mut failures = Failures::default();
        let results: Vec<_> = (0..10)
            .map(|_| failures.begin(now, Some(address), Some("alice")))
            .collect();
        assert_eq!(
            results.iter().filter(|r| r.is_ok()).count(),
            ACCOUNT_FAILURES as usize
        );
        assert!(results[9].unwrap_err() >= 1);
        // The right password (one of them): the account starts again.
        failures.forgive(Some(address), Some("alice"), true);
        assert!(failures.begin(now, Some(address), Some("alice")).is_ok());
        // Tries that were no guess are taken back, however many.
        let other: IpAddr = "203.0.113.9".parse().unwrap();
        for _ in 0..ADDRESS_FAILURES * 3 {
            assert!(failures.begin(now, Some(other), None).is_ok());
            failures.forgive(Some(other), None, false);
        }
        // One address, many accounts: ADDRESS_FAILURES at most.
        let mut failures = Failures::default();
        let passed = (0..ADDRESS_FAILURES + 5)
            .filter(|i| {
                failures
                    .begin(now, Some(address), Some(&format!("user{i}")))
                    .is_ok()
            })
            .count();
        assert_eq!(passed, ADDRESS_FAILURES as usize);
        // At the window's very end and after it: no panic, and tries again.
        assert!(
            failures
                .wait(now + ADDRESS_WINDOW, Some(address), None)
                .is_none()
        );
        let later = now + ADDRESS_WINDOW + Duration::from_secs(1);
        assert!(failures.begin(later, Some(address), Some("x")).is_ok());
    }

    #[test]
    fn one_address_does_not_lock_an_account_for_the_others() {
        let now = Instant::now();
        let mut failures = Failures::default();
        let attacker: IpAddr = "198.51.100.7".parse().unwrap();
        let owner: IpAddr = "203.0.113.9".parse().unwrap();
        for _ in 0..ACCOUNT_FAILURES {
            assert!(failures.begin(now, Some(attacker), Some("alice")).is_ok());
        }
        assert!(failures.begin(now, Some(attacker), Some("alice")).is_err());
        assert!(
            failures.begin(now, Some(owner), Some("alice")).is_ok(),
            "the owner, elsewhere, may still try"
        );
        // From many addresses together: ACCOUNT_TOTAL_FAILURES at most.
        let mut failures = Failures::default();
        let passed = (0..ACCOUNT_TOTAL_FAILURES * 2)
            .filter(|i| {
                let address = IpAddr::from([10, 0, (*i / 250) as u8, (*i % 250) as u8]);
                failures.begin(now, Some(address), Some("alice")).is_ok()
            })
            .count();
        assert_eq!(passed, ACCOUNT_TOTAL_FAILURES as usize);
    }

    #[test]
    fn ipv6_counts_by_its_network() {
        let a: IpAddr = "2001:db8:1:2:aaaa::1".parse().unwrap();
        let b: IpAddr = "2001:db8:1:2:bbbb::9".parse().unwrap();
        let other: IpAddr = "2001:db8:1:3::1".parse().unwrap();
        assert_eq!(network_of(a), network_of(b));
        assert_ne!(network_of(a), network_of(other));
        let mapped: IpAddr = "::ffff:198.51.100.7".parse().unwrap();
        let v4: IpAddr = "198.51.100.7".parse().unwrap();
        assert_eq!(network_of(mapped), v4);
        assert_eq!(network_of(v4), v4);
        // Endless addresses of one /64 share one count.
        let now = Instant::now();
        let mut failures = Failures::default();
        let passed = (0..ADDRESS_FAILURES * 2)
            .filter(|i| {
                let address = IpAddr::V6(Ipv6Addr::new(0x2001, 0xdb8, 1, 2, 0, 0, 0, *i as u16));
                failures.begin(now, Some(network_of(address)), None).is_ok()
            })
            .count();
        assert_eq!(passed, ADDRESS_FAILURES as usize);
    }
}

#[cfg(test)]
mod outbox_tests {
    use super::*;
    use futures_util::FutureExt;

    #[test]
    fn a_connection_that_does_not_read_is_closed_not_fed() {
        let (outbox, mut receiver) = Outbox::new();
        let big = ServerMessage::Error {
            message: "x".repeat(1 << 20),
        };
        // Four of 1 MB fit (a little over 4 MB with their quotes would not: three and a bit).
        let mut queued = 0;
        while outbox.send(Outgoing::Message(big.clone())).is_ok() {
            queued += 1;
            assert!(queued < 10, "the queue has no end");
        }
        assert!(queued >= 3);
        assert!(outbox.queued.load(Ordering::Relaxed) <= MAX_QUEUED);
        // The overflow closes the connection: its signal is there without room in the queue.
        assert!(outbox.overflow.notified().now_or_never().is_some());
        // What went out makes room again.
        if let Ok(Queued::Text(text)) = receiver.try_recv() {
            outbox.sent(text.len());
        }
        assert!(outbox.send(Outgoing::Message(big)).is_ok());
        // A kick always gets in.
        assert!(outbox.send(Outgoing::Kick).is_ok());
    }

    #[test]
    fn connections_waiting_to_log_in_are_limited() {
        let mut waiting = Waiting::default();
        let one: IpAddr = "198.51.100.7".parse().unwrap();
        let passed = (0..MAX_WAITING_PER_ADDRESS + 10)
            .filter(|_| waiting.enter(one))
            .count();
        assert_eq!(passed, MAX_WAITING_PER_ADDRESS as usize);
        waiting.leave(one);
        assert!(waiting.enter(one));
        // Many addresses: MAX_WAITING in all.
        let mut waiting = Waiting::default();
        let passed = (0..MAX_WAITING as u32 + 100)
            .filter(|i| {
                waiting.enter(IpAddr::from([
                    10,
                    (i >> 16) as u8,
                    (i >> 8) as u8,
                    *i as u8,
                ]))
            })
            .count();
        assert_eq!(passed, MAX_WAITING);
    }
}

#[cfg(test)]
mod platform_tests {
    use super::*;

    #[test]
    fn only_known_platform_words_are_kept() {
        for known in queqiao_core::account::PLATFORMS {
            assert_eq!(checked_platform(known), known);
        }
        // From the client: anything else is none (listed as a PC), never stored as sent.
        let long = "a".repeat(1000);
        for other in [
            "",
            "Android",
            "IOS",
            " ios",
            "android\n",
            "HarmonyOS",
            "ohos",
            "windows; DROP TABLE devices",
            long.as_str(),
        ] {
            assert_eq!(checked_platform(other), "", "{other:?}");
        }
    }

    /// Logins, a resume and a sign-up as the server takes them: what each says is kept, a device's next login gives it
    /// one when it had none, a word not known changes nothing, and the device list carries it.
    #[test]
    fn logins_and_resumes_keep_the_platform_and_the_device_list_carries_it() {
        let dir = std::env::temp_dir().join(format!("qq_hub_platform_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let store = Store::open(&dir.join("test.db")).unwrap();
        store.add_user("alice", "correct horse").unwrap();
        let failover =
            crate::failover::Failover::open(&dir, false, false, crate::failover::unix_now())
                .unwrap();
        let hub = Hub::new(
            store,
            Relays::new(None, 0.0, ""),
            true,
            dir.join("update"),
            failover,
        );
        let key = |n: u8| format!("{n:064x}");
        let login = |device: &str, name: &str, n: u8, role: Role, platform: &str| {
            hub.authenticate(ClientMessage::Login {
                user: "alice".into(),
                password: "correct horse".into(),
                device_id: device.into(),
                device_name: name.into(),
                role,
                public_key: key(n),
                machine: String::new(),
                create: false,
                platform: platform.into(),
                instance: String::new(),
            })
            .map_err(|refusal| refusal.message)
            .unwrap()
        };
        // By name (devices made in the same second have no fixed order in the list).
        let platforms = |user_id: i64| -> Vec<(String, String)> {
            let mut rows: Vec<(String, String)> = hub
                .device_list(user_id)
                .into_iter()
                .map(|d| (d.name, d.platform))
                .collect();
            rows.sort();
            rows
        };
        let named = |user_id: i64, name: &str| -> Device {
            hub.device_list(user_id)
                .into_iter()
                .find(|d| d.name == name)
                .unwrap()
        };
        // A phone as programs before it logged in (no platform), a PC that says what it is.
        let (phone, phone_token, _) = login("phone-0001", "Pixel", 1, Role::Viewer, "");
        let (pc, _, _) = login("pc-00000001", "Office PC", 2, Role::Agent, "windows");
        assert_eq!(
            platforms(pc.user_id),
            vec![
                ("Office PC".to_string(), "windows".to_string()),
                ("Pixel".to_string(), String::new())
            ]
        );
        assert!(!named(pc.user_id, "Pixel").is_phone(), "unknown: listed");
        // Its next start (a saved login) says it is a phone: kept, and the list says so.
        let resumed = hub
            .authenticate(ClientMessage::Resume {
                refresh_token: phone_token.unwrap(),
                device_id: "phone-0001".into(),
                device_name: "Pixel".into(),
                role: Role::Viewer,
                public_key: key(1),
                platform: "android".into(),
                instance: String::new(),
            })
            .map_err(|refusal| refusal.message)
            .unwrap();
        assert_eq!(resumed.0.user_id, phone.user_id);
        assert!(named(pc.user_id, "Pixel").is_phone());
        assert!(!named(pc.user_id, "Office PC").is_phone());
        assert_eq!(named(pc.user_id, "Pixel").platform, "android");
        // A login without one (an earlier program), or with a word not known, changes nothing.
        login("phone-0001", "Pixel", 1, Role::Viewer, "");
        login("phone-0001", "Pixel", 1, Role::Viewer, "Android 15");
        assert_eq!(named(pc.user_id, "Pixel").platform, "android");
        // A login that says another known word: changed.
        login("pc-00000001", "Office PC", 2, Role::Agent, "linux");
        assert_eq!(named(pc.user_id, "Office PC").platform, "linux");
        // A HarmonyOS phone (its core is a Linux build to Rust): kept as such, and in the lists as "android", which
        // programs from before the word leave out too.
        login("mate-0001", "Mate", 4, Role::Viewer, "harmonyos");
        assert_eq!(
            hub.store.lock().unwrap().platform("mate-0001").unwrap(),
            "harmonyos"
        );
        assert_eq!(named(pc.user_id, "Mate").platform, "android");
        assert!(named(pc.user_id, "Mate").is_phone());
        // A new account from the login form (a Login with `create` becomes a Register): its first device keeps it.
        let made = hub
            .authenticate(ClientMessage::Register {
                user: "bob".into(),
                password: "another horse staple".into(),
                device_id: "iphone-0001".into(),
                device_name: "iPhone".into(),
                role: Role::Viewer,
                public_key: key(3),
                machine: String::new(),
                platform: "ios".into(),
                instance: String::new(),
            })
            .map_err(|refusal| refusal.message)
            .unwrap();
        assert_eq!(
            platforms(made.0.user_id),
            vec![("iPhone".to_string(), "ios".to_string())]
        );
        drop(hub);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod instance_tests {
    use super::*;

    const AGENT: &str = "pc-agent-0001";
    const VIEWER: &str = "pc-viewer-001";

    fn key(n: u8) -> String {
        format!("{n:064x}")
    }

    /// A hub with the account alice, in a folder of its own (`name`).
    fn hub(name: &str) -> (Arc<Hub>, std::path::PathBuf) {
        test_hub(name, false)
    }

    fn test_hub(name: &str, standby: bool) -> (Arc<Hub>, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("qq_hub_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let store = Store::open(&dir.join("queqiao.db")).unwrap();
        store.add_user("alice", "correct horse").unwrap();
        let failover =
            crate::failover::Failover::open(&dir, standby, false, crate::failover::unix_now())
                .unwrap();
        let hub = Hub::new(
            store,
            Relays::new(None, 0.0, ""),
            false,
            dir.join("update"),
            failover,
        );
        (hub, dir)
    }

    #[tokio::test]
    async fn withdrawing_approval_stops_a_live_replication_stream() {
        let (hub, dir) = hub("revoke_standby");
        let address = "127.0.0.1:47222";
        let pin = "bc".repeat(32);
        let name = "standby";
        let grant = {
            let store = hub.store.lock().unwrap();
            let key = store.add_relay(name).unwrap();
            store.approve_standby(name, address, &pin).unwrap();
            store
                .standby_grant(name, &key, address, &pin)
                .unwrap()
                .unwrap()
        };
        let (sender, mut receiver) = tokio::sync::mpsc::channel(1);
        let producer =
            tokio::spawn(
                hub.clone()
                    .stream_changes(name.into(), grant.clone(), sender, 0),
            );
        assert!(matches!(
            receiver.recv().await,
            Some(ToRelay::Changes { reset: true, .. })
        ));
        hub.store.lock().unwrap().revoke_standby(name).unwrap();
        assert!(!hub.standby_grant_current(name, &grant));
        timeout(Duration::from_secs(3), producer)
            .await
            .unwrap()
            .unwrap();
        assert!(receiver.recv().await.is_none());
        drop(hub);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn promotion_uses_the_current_voter_credentials_and_admin_settings() {
        use crate::failover::{Inputs, PROMOTE_HOLD_S, Tick};
        let (hub, dir) = test_hub("promotion_settings", true);
        let admin = Store::open(&dir.join("queqiao.db")).unwrap();
        let candidate = admin.add_relay("candidate").unwrap();
        let addr = "127.0.0.1:47101";
        let pin = key(1);
        admin.approve_standby("candidate", addr, &pin).unwrap();
        admin
            .db
            .execute(
                "INSERT OR REPLACE INTO replica_state (id,seq) VALUES (1,1)",
                [],
            )
            .unwrap();
        let old = admin.add_relay("voter").unwrap();
        admin.set_setting("failover.voters", "voter").unwrap();
        admin.set_setting("failover", "on").unwrap();
        let electorate = vec!["voter".to_string()];
        let start = |now| {
            let inputs = Inputs {
                now,
                enabled: true,
                voters: 1,
                linked: 1,
                has_copy: true,
            };
            assert_eq!(hub.failover.tick(inputs), Tick::Same);
            assert_eq!(
                hub.failover.tick(Inputs {
                    now: now + PROMOTE_HOLD_S,
                    ..inputs
                }),
                Tick::Ask { term: 1 }
            );
        };
        let finish = |election: &Election| {
            hub.try_take_over(election, &electorate, "candidate", &candidate, addr, &pin)
                .unwrap()
        };
        start(1000);
        let first = hub.election(1).unwrap();
        hub.failover.promised("voter", old, 1);
        let new = admin.add_relay("voter").unwrap();
        assert_eq!(finish(&first), None);
        hub.failover.promised("voter", new, 1);
        admin.set_setting("failover.voters", "replacement").unwrap();
        admin.set_setting("failover.voters", "voter").unwrap();
        assert_eq!(finish(&first), None);
        start(2000);
        let second = hub.election(1).unwrap();
        hub.failover.promised("voter", new, 1);
        admin.set_setting("failover", "off").unwrap();
        admin.set_setting("failover", "on").unwrap();
        assert_eq!(finish(&second), None);
        assert!(!hub.failover.state().promoted);
        start(3000);
        let third = hub.election(1).unwrap();
        hub.failover.promised("voter", new, 1);
        assert_eq!(finish(&third), Some(1));
        assert!(hub.failover.state().promoted);
        drop(admin);
        drop(hub);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn only_authenticated_enabled_voters_can_confirm_a_new_term() {
        let (hub, dir) = hub("authenticated_terms");
        let key = hub.store.lock().unwrap().add_relay("voter").unwrap();
        let nonce = "a".repeat(64);
        let challenge = "b".repeat(64);
        let proof = crate::link::proof(&key, "voter", &nonce, &challenge);
        let signed =
            crate::link::sign_statement(&key, &term_statement("voter", &nonce, &challenge, 1, 0));
        let authenticate = |term, proof: &str, tag| {
            hub.authenticate_relay("voter", &nonce, &challenge, (term, 0), (proof, tag))
        };
        // Admin has not enabled automatic failover.
        assert_eq!(authenticate(1, &proof, Some(&signed)), Some(key));
        assert!(hub.failover.serving());
        hub.store
            .lock()
            .unwrap()
            .set_setting("failover", "on")
            .unwrap();
        assert!(authenticate(1, "invalid", Some(&signed)).is_none());
        assert!(authenticate(2, &proof, Some(&signed)).is_none());
        // Relays predating the witness signature can still connect at the current term.
        assert_eq!(authenticate(0, &proof, None), Some(key));
        assert_eq!(authenticate(1, &proof, None), Some(key));
        hub.store
            .lock()
            .unwrap()
            .set_setting("failover.voters", "west")
            .unwrap();
        assert_eq!(authenticate(1, &proof, Some(&signed)), Some(key));
        assert!(hub.failover.serving());
        assert!(!dir.join("failover.json").exists());
        hub.store
            .lock()
            .unwrap()
            .set_setting("failover.voters", "voter")
            .unwrap();
        assert_eq!(authenticate(1, &proof, Some(&signed)), Some(key));
        assert!(hub.failover.superseded());
        drop(hub);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// The program `role` of `device` (key `n`) logged in with the password: its saved login, for `connect`.
    fn login(hub: &Hub, device: &str, n: u8, role: Role) -> String {
        let (_, token, _) = hub
            .authenticate(ClientMessage::Login {
                user: "alice".into(),
                password: "correct horse".into(),
                device_id: device.into(),
                device_name: device.into(),
                role,
                public_key: key(n),
                machine: String::new(),
                create: false,
                platform: "windows".into(),
                instance: String::new(),
            })
            .map_err(|refusal| refusal.message)
            .unwrap();
        token.unwrap()
    }

    /// One connection as the hub sees it, and what it was sent.
    struct Client {
        identity: Identity,
        sender: Outbox,
        receiver: UnboundedReceiver<Queued>,
    }

    impl Client {
        /// What was queued for it since the last look: messages, and None for the order to close.
        fn received(&mut self) -> Vec<Option<ServerMessage>> {
            let mut all = Vec::new();
            while let Ok(item) = self.receiver.try_recv() {
                all.push(match item {
                    Queued::Text(text) => Some(serde_json::from_str(&text).unwrap()),
                    Queued::Kick => None,
                });
            }
            all
        }

        /// The sessions of the signals it was sent since the last look, and whether it was closed.
        fn signals(&mut self) -> (Vec<String>, bool) {
            let received = self.received();
            let sessions = received
                .iter()
                .filter_map(|message| match message {
                    Some(ServerMessage::Signal { session, .. }) => Some(session.clone()),
                    _ => None,
                })
                .collect();
            (sessions, received.iter().any(Option::is_none))
        }

        /// Whether it was closed since the last look.
        fn closed(&mut self) -> bool {
            self.signals().1
        }
    }

    /// A connection of `device`'s program `role` (key `n`) resuming the saved login `token` as `instance`, put online
    /// as `connection` does.
    fn connect(hub: &Hub, token: &str, device: &str, n: u8, role: Role, instance: &str) -> Client {
        let (mut identity, _, news) = hub
            .authenticate(ClientMessage::Resume {
                refresh_token: token.into(),
                device_id: device.into(),
                device_name: device.into(),
                role,
                public_key: key(n),
                platform: String::new(),
                instance: instance.into(),
            })
            .map_err(|refusal| refusal.message)
            .unwrap();
        let (sender, receiver) = Outbox::new();
        identity.connection = hub.next_id.fetch_add(1, Ordering::Relaxed);
        hub.join(&identity, &sender, None, false, news).unwrap();
        let mut client = Client {
            identity,
            sender,
            receiver,
        };
        // Welcomed first, as ever.
        assert!(matches!(
            client.received().first(),
            Some(Some(ServerMessage::Welcome { .. }))
        ));
        client
    }

    fn signal(hub: &Hub, from: &Client, to: &str, to_role: Role, session: &str) {
        hub.handle(
            &from.identity,
            ClientMessage::Signal {
                to: to.into(),
                to_role,
                session: session.into(),
                kind: "offer".into(),
                body: String::new(),
                signature: String::new(),
            },
            &from.sender,
            None,
        );
    }

    /// The viewer instances online for `device`, the oldest first.
    fn instances(hub: &Hub, device: &str) -> Vec<String> {
        let online = hub.online.lock().unwrap();
        online
            .connections(device, Role::Viewer)
            .iter()
            .map(|c| c.instance.clone())
            .collect()
    }

    fn listed(hub: &Hub, user_id: i64, device: &str) -> Device {
        hub.device_list(user_id)
            .into_iter()
            .find(|d| d.id == device)
            .unwrap()
    }

    #[test]
    fn even_a_proven_relay_cannot_replace_an_active_assignment() {
        let (hub, dir) = hub("relay_quality");
        let agent_token = login(&hub, AGENT, 2, Role::Agent);
        let viewer_token = login(&hub, VIEWER, 1, Role::Viewer);
        let mut agent = connect(&hub, &agent_token, AGENT, 2, Role::Agent, "");
        let mut viewer = connect(&hub, &viewer_token, VIEWER, 1, Role::Viewer, "one");
        let near: IpAddr = "192.0.2.1".parse().unwrap();
        let other: IpAddr = "192.0.2.2".parse().unwrap();
        for (name, ip, id) in [("near", near, 1), ("other", other, 2)] {
            let (tx, _) = tokio::sync::mpsc::unbounded_channel();
            hub.relays.joined(name, [0; 32], id, tx, true);
            hub.relays
                .report(name, id, format!("{ip}:3478"), 100.0, 0.0, 0, false, None);
        }
        let send = |c: &Client, msg| hub.handle(&c.identity, msg, &c.sender, None);
        let report = |relay, constrained| ClientMessage::RelayQuality {
            peer: VIEWER.into(),
            relay,
            kbps: 10_000,
            constrained,
        };
        let ask = |c: &mut Client, peer: &str, recheck| {
            send(
                c,
                ClientMessage::GetIceServers {
                    peer: Some(peer.into()),
                    prefer: None,
                    tcp: true,
                    verify_backup: false,
                    recheck,
                },
            );
            c.received()
                .into_iter()
                .flatten()
                .find_map(|msg| match msg {
                    ServerMessage::IceServers { check_id, turn, .. } => {
                        Some((check_id, turn.map(|t| t.name)))
                    }
                    _ => None,
                })
                .unwrap()
        };
        // This report predates any assignment to the agent. It must never authorize a live switch.
        send(&agent, report(other, false));
        assert_eq!(ask(&mut agent, VIEWER, None).1.as_deref(), Some("near"));
        send(&agent, report(near, true));
        assert_eq!(
            ask(&mut viewer, AGENT, Some((near, 101))),
            (Some(101), None)
        );
        // A legacy recheck must not write to the pair cache, even after a good report.
        send(&agent, report(other, false));
        assert_eq!(
            ask(&mut viewer, AGENT, Some((near, 102))),
            (Some(102), None)
        );
        // Advance the per-connection reporting interval without sleeping.
        hub.online
            .lock()
            .unwrap()
            .get_mut(AGENT, Role::Agent, agent.identity.connection)
            .unwrap()
            .quality_at = None;
        send(&agent, report(other, false));
        assert_eq!(
            ask(&mut viewer, AGENT, Some((near, 103))),
            (Some(103), None)
        );
        assert_eq!(ask(&mut agent, VIEWER, None), (None, Some("near".into())));
        // Viewer reports also leave the active route alone.
        ask(&mut viewer, AGENT, None);
        let picture = |peer: &str, relay| ClientMessage::RelayQuality {
            peer: peer.into(),
            relay,
            kbps: 10_000,
            constrained: true,
        };
        send(&viewer, picture(AGENT, "192.0.2.99".parse().unwrap()));
        assert_eq!(
            ask(&mut viewer, AGENT, Some((other, 104))),
            (Some(104), None)
        );
        send(&viewer, picture(AGENT, other));
        assert_eq!(
            ask(&mut viewer, AGENT, Some((near, 105))),
            (Some(105), None)
        );
        drop(hub);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Two viewers started on one PC (the user, 2026-12-05: they knocked each other off the server): both stay online,
    /// and the PC is online while either is.
    #[test]
    fn two_viewer_instances_of_one_device_are_online_at_once() {
        let (hub, dir) = hub("two_viewers");
        let token = login(&hub, VIEWER, 1, Role::Viewer);
        let mut one = connect(&hub, &token, VIEWER, 1, Role::Viewer, "one");
        let mut two = connect(&hub, &token, VIEWER, 1, Role::Viewer, "two");
        assert!(!one.closed() && !two.closed());
        assert_eq!(instances(&hub, VIEWER), ["one", "two"]);
        let user_id = one.identity.user_id;
        assert!(listed(&hub, user_id, VIEWER).online);
        // The first one ends: the second goes on, the PC still online.
        hub.leave(&one.identity);
        assert_eq!(instances(&hub, VIEWER), ["two"]);
        assert!(listed(&hub, user_id, VIEWER).online);
        assert!(!two.closed());
        hub.leave(&two.identity);
        assert!(instances(&hub, VIEWER).is_empty());
        assert!(!listed(&hub, user_id, VIEWER).online);
        drop(hub);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Each viewer gets only the signals of the sessions it signalled; a session not known goes to the only viewer, or to
    /// the one logged in last.
    #[test]
    fn each_viewer_instance_receives_only_its_own_sessions_signals() {
        let (hub, dir) = hub("own_sessions");
        let agent_token = login(&hub, AGENT, 2, Role::Agent);
        let viewer_token = login(&hub, VIEWER, 1, Role::Viewer);
        let mut agent = connect(&hub, &agent_token, AGENT, 2, Role::Agent, "");
        let mut one = connect(&hub, &viewer_token, VIEWER, 1, Role::Viewer, "one");
        let mut two = connect(&hub, &viewer_token, VIEWER, 1, Role::Viewer, "two");
        signal(&hub, &one, AGENT, Role::Agent, "s-one");
        signal(&hub, &two, AGENT, Role::Agent, "s-two");
        assert_eq!(agent.signals().0, ["s-one", "s-two"]);
        // The answers, the second's first.
        signal(&hub, &agent, VIEWER, Role::Viewer, "s-two");
        signal(&hub, &agent, VIEWER, Role::Viewer, "s-one");
        signal(&hub, &agent, VIEWER, Role::Viewer, "s-one");
        assert_eq!(one.signals(), (vec!["s-one".into(), "s-one".into()], false));
        assert_eq!(two.signals(), (vec!["s-two".into()], false));
        // A session neither signalled: the one logged in last.
        signal(&hub, &agent, VIEWER, Role::Viewer, "s-unknown");
        assert!(one.signals().0.is_empty());
        assert_eq!(two.signals().0, ["s-unknown"]);
        // A session that moved to the other viewer goes there from then on.
        signal(&hub, &one, AGENT, Role::Agent, "s-two");
        signal(&hub, &agent, VIEWER, Role::Viewer, "s-two");
        assert_eq!(one.signals().0, ["s-two"]);
        assert!(two.signals().0.is_empty());
        // The second leaves: its sessions are forgotten, and what comes for them goes to the only viewer left.
        signal(&hub, &two, AGENT, Role::Agent, "s-three");
        hub.leave(&two.identity);
        signal(&hub, &agent, VIEWER, Role::Viewer, "s-three");
        assert_eq!(one.signals().0, ["s-three"]);
        // Every signal reached its viewer: the agent heard of no device offline.
        let received = agent.received();
        assert!(
            !received
                .iter()
                .any(|message| matches!(message, Some(ServerMessage::Error { .. }) | None))
        );
        drop(hub);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A viewer logged in again (its connection lost, or moved to a better network) takes only its own earlier
    /// connection's place, and keeps its sessions.
    #[test]
    fn a_same_instance_relogin_replaces_only_itself() {
        let (hub, dir) = hub("relogin");
        let agent_token = login(&hub, AGENT, 2, Role::Agent);
        let viewer_token = login(&hub, VIEWER, 1, Role::Viewer);
        let mut agent = connect(&hub, &agent_token, AGENT, 2, Role::Agent, "");
        let mut one = connect(&hub, &viewer_token, VIEWER, 1, Role::Viewer, "one");
        let mut two = connect(&hub, &viewer_token, VIEWER, 1, Role::Viewer, "two");
        signal(&hub, &one, AGENT, Role::Agent, "s-one");
        let mut again = connect(&hub, &viewer_token, VIEWER, 1, Role::Viewer, "one");
        assert!(one.closed(), "its earlier connection is closed");
        assert!(!two.closed(), "the other viewer stays");
        assert_eq!(instances(&hub, VIEWER), ["two", "one"]);
        // Its session's signals come to the new connection (an ICE restart's answer after a network change).
        signal(&hub, &agent, VIEWER, Role::Viewer, "s-one");
        assert_eq!(again.signals(), (vec!["s-one".into()], false));
        assert!(two.signals().0.is_empty());
        // The replaced one's end takes nothing offline.
        hub.leave(&one.identity);
        assert_eq!(instances(&hub, VIEWER), ["two", "one"]);
        // The agent logged in again replaces its earlier connection, as ever.
        let mut agent_again = connect(&hub, &agent_token, AGENT, 2, Role::Agent, "");
        assert!(agent.closed());
        signal(&hub, &again, AGENT, Role::Agent, "s-one");
        assert_eq!(agent_again.signals().0, ["s-one"]);
        drop(hub);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Viewers from before instances (every program released so far) have one place per device, as before; an
    /// instance that is not one counts as none; an agent has one place whatever it says.
    #[test]
    fn a_viewer_without_an_instance_is_replaced_as_before() {
        let (hub, dir) = hub("no_instance");
        let agent_token = login(&hub, AGENT, 2, Role::Agent);
        let viewer_token = login(&hub, VIEWER, 1, Role::Viewer);
        let mut first = connect(&hub, &viewer_token, VIEWER, 1, Role::Viewer, "");
        let mut newer = connect(&hub, &viewer_token, VIEWER, 1, Role::Viewer, "");
        assert!(first.closed());
        assert_eq!(instances(&hub, VIEWER), [""]);
        // Beside a viewer that names its instance.
        let mut named = connect(&hub, &viewer_token, VIEWER, 1, Role::Viewer, "abc-123");
        assert!(!newer.closed());
        assert_eq!(instances(&hub, VIEWER), ["", "abc-123"]);
        // Too long, or with other characters: none, which takes the place of the one without.
        let long = "a".repeat(queqiao_core::account::MAX_INSTANCE + 1);
        for wrong in [long.as_str(), "a b", "x\n", "\u{4e00}"] {
            connect(&hub, &viewer_token, VIEWER, 1, Role::Viewer, wrong);
            assert_eq!(instances(&hub, VIEWER), ["abc-123", ""], "{wrong:?}");
        }
        assert!(newer.closed() && !named.closed());
        // An agent naming instances: still one per device.
        let mut agent = connect(&hub, &agent_token, AGENT, 2, Role::Agent, "one");
        connect(&hub, &agent_token, AGENT, 2, Role::Agent, "two");
        assert!(agent.closed());
        let online = hub.online.lock().unwrap();
        let agents = online.connections(AGENT, Role::Agent);
        assert_eq!(agents.len(), 1);
        assert!(agents[0].instance.is_empty());
        drop(online);
        drop(hub);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// At most MAX_VIEWERS viewers of one device: past them, the oldest is closed.
    #[test]
    fn viewers_of_one_device_are_capped() {
        let (hub, dir) = hub("cap");
        let token = login(&hub, VIEWER, 1, Role::Viewer);
        let mut clients: Vec<Client> = (0..MAX_VIEWERS + 2)
            .map(|i| connect(&hub, &token, VIEWER, 1, Role::Viewer, &format!("i{i}")))
            .collect();
        let closed: Vec<bool> = clients.iter_mut().map(Client::closed).collect();
        assert_eq!(closed[..2], [true, true]);
        assert!(closed[2..].iter().all(|closed| !closed));
        let expected: Vec<String> = (2..MAX_VIEWERS + 2).map(|i| format!("i{i}")).collect();
        assert_eq!(instances(&hub, VIEWER), expected);
        drop(hub);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Removing a device closes every viewer of it, and tells each why; a password change closes every connection but
    /// the one that changed it, this device's other viewers too.
    #[test]
    fn removing_the_device_closes_every_instance() {
        let (hub, dir) = hub("remove");
        let agent_token = login(&hub, AGENT, 2, Role::Agent);
        let viewer_token = login(&hub, VIEWER, 1, Role::Viewer);
        let mut agent = connect(&hub, &agent_token, AGENT, 2, Role::Agent, "");
        let mut viewers: Vec<Client> = ["", "one", "two"]
            .iter()
            .map(|instance| connect(&hub, &viewer_token, VIEWER, 1, Role::Viewer, instance))
            .collect();
        let told = |client: &mut Client, reason: &str| {
            let received = client.received();
            received.iter().any(Option::is_none)
                && received.iter().any(|message| {
                    matches!(message, Some(ServerMessage::Error { message }) if message == reason)
                })
        };
        // A password change on the first viewer: the others and the agent are closed.
        hub.disconnect_account(
            agent.identity.user_id,
            Some(viewers[0].identity.connection),
            "changed",
        );
        assert!(!told(&mut viewers[0], "changed"));
        assert!(told(&mut viewers[1], "changed") && told(&mut viewers[2], "changed"));
        assert!(told(&mut agent, "changed"));
        // The device removed from the agent: each of its viewers.
        hub.handle(
            &agent.identity,
            ClientMessage::RemoveDevice {
                device_id: VIEWER.into(),
            },
            &agent.sender,
            None,
        );
        for viewer in &mut viewers {
            assert!(told(viewer, "this device was removed from the account"));
        }
        assert!(!agent.closed());
        drop(hub);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A CLI withdrawal applies across current, pending and subsequently re-enrolled instances.
    #[test]
    fn cli_withdrawal_invalidates_live_and_pending_memberships() {
        let (hub, dir) = hub("cli_withdrawal");
        let token = login(&hub, VIEWER, 1, Role::Viewer);
        let mut old = connect(&hub, &token, VIEWER, 1, Role::Viewer, "one");
        let mut idle = connect(&hub, &token, VIEWER, 1, Role::Viewer, "two");
        let original = old.identity.clone();
        let admin = vec![
            "alice".into(),
            VIEWER.into(),
            "--data".into(),
            dir.to_str().unwrap().into(),
        ];
        crate::remove_device(&admin).unwrap();
        // The next message can arrive before the periodic cleanup. It must not reach the handler.
        hub.handle(&old.identity, ClientMessage::GetRelays, &old.sender, None);
        assert!(
            !old.received()
                .iter()
                .flatten()
                .any(|m| matches!(m, ServerMessage::Relays { .. }))
        );
        assert!(idle.closed());
        assert!(instances(&hub, VIEWER).is_empty());
        let token = login(&hub, VIEWER, 1, Role::Viewer);
        let fresh = connect(&hub, &token, VIEWER, 1, Role::Viewer, "again");
        assert_ne!(fresh.identity.registration, original.registration);
        let (late, _) = Outbox::new();
        assert!(
            hub.join(&original, &late, None, false, DeviceNews::Known)
                .is_err()
        );
        assert!(hub.require_membership(&fresh.identity).is_ok());
        let (tx, mut rx) = unbounded_channel();
        hub.relays.joined("late", [1; 32], 42, tx, true);
        let programs: std::collections::HashSet<_> = std::iter::from_fn(|| rx.try_recv().ok())
            .filter_map(
                |message| match serde_json::from_str::<ToRelay>(&message).unwrap() {
                    ToRelay::Revoke {
                        device, programs, ..
                    } if device == VIEWER => Some(programs),
                    _ => None,
                },
            )
            .flatten()
            .collect();
        assert_eq!(
            programs,
            std::collections::HashSet::from(["agent".to_string(), "viewer".to_string()])
        );

        crate::remove_user(&[
            "alice".into(),
            "--data".into(),
            dir.to_str().unwrap().into(),
        ])
        .unwrap();
        hub.store
            .lock()
            .unwrap()
            .add_user("alice", "correct horse")
            .unwrap();
        let second_token = login(&hub, VIEWER, 1, Role::Viewer);
        let recreated = connect(&hub, &second_token, VIEWER, 1, Role::Viewer, "recreated");
        assert_ne!(original.user_id, recreated.identity.user_id);
        assert!(hub.require_membership(&fresh.identity).is_err());
        drop(hub);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// What a viewer connection remembers stays bounded: its MAX_SESSIONS latest, no session id over MAX_SESSION_ID.
    #[test]
    fn remembered_sessions_are_bounded() {
        let mut online = Online::default();
        let connection = |id: u64, instance: &str| Connection {
            id,
            user_id: 1,
            device_name: "PC".into(),
            sender: Outbox::new().0,
            instance: instance.into(),
            sessions: VecDeque::new(),
            controlled_by: String::new(),
            rtts: HashMap::new(),
            tcp: false,
            report_credits: 0,
            quality_routes: HashMap::new(),
            quality_at: None,
            update_asked: None,
        };
        let key = (VIEWER.to_string(), Role::Viewer);
        assert!(online.insert(key.clone(), connection(1, "one")).is_empty());
        assert!(online.insert(key.clone(), connection(2, "two")).is_empty());
        for i in 0..MAX_SESSIONS + 10 {
            online.remember_session(VIEWER, 1, &format!("s{i}"));
        }
        let target = |online: &Online, session: &str| {
            online
                .signal_target(VIEWER, Role::Viewer, session)
                .unwrap()
                .id
        };
        assert_eq!(
            online.connections(VIEWER, Role::Viewer)[0].sessions.len(),
            MAX_SESSIONS
        );
        // The oldest are forgotten (the one logged in last gets them), the latest kept.
        assert_eq!(target(&online, "s0"), 2);
        assert_eq!(target(&online, &format!("s{}", MAX_SESSIONS + 9)), 1);
        assert_eq!(target(&online, "s10"), 1);
        // One used again is the latest: not forgotten next.
        online.remember_session(VIEWER, 1, "s10");
        online.remember_session(VIEWER, 1, "another");
        assert_eq!(target(&online, "s10"), 1);
        assert_eq!(target(&online, "s11"), 2);
        // Too long, or none: not remembered.
        let long = "s".repeat(MAX_SESSION_ID + 1);
        online.remember_session(VIEWER, 1, &long);
        online.remember_session(VIEWER, 1, "");
        assert_eq!(target(&online, &long), 2);
        assert!(
            online.connections(VIEWER, Role::Viewer)[0]
                .sessions
                .iter()
                .all(|s| !s.is_empty() && s.len() <= MAX_SESSION_ID)
        );
        // Gone with its connection.
        assert!(online.remove(&key, 1));
        assert!(!online.remove(&key, 1));
        assert_eq!(target(&online, "s10"), 2);
        assert!(online.remove(&key, 2));
        assert!(online.signal_target(VIEWER, Role::Viewer, "s10").is_none());
        assert!(online.0.is_empty());
    }
}
