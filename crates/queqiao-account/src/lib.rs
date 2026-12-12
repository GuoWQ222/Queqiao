//! The client side of queqiao-server: a TLS WebSocket that only accepts the server certificate whose
//! SHA-256 fingerprint was pinned, login or resume, the account's device list, and the signaling of a
//! session ([`SessionSignal`], which carries a WebRTC offer and answer through the server).
//!
//! The connection runs on its own thread ("queqiao-account"); the program talks to it through channels.

mod config;
/// Sealed for the person running this (Windows: DPAPI; Linux and macOS: their own key, kept in the keyring or the
/// keychain, and ChaCha20-Poly1305): for secrets in settings.
pub fn protect_secret(data: &[u8]) -> Result<Vec<u8>, String> {
    config::protect(data).map_err(|e| e.to_string())
}

pub fn unprotect_secret(data: &[u8]) -> Result<Vec<u8>, String> {
    config::unprotect(data).map_err(|e| e.to_string())
}

pub mod connections;
/// The desktop's keyring (D-Bus): not on HarmonyOS, whose Rust target is also `target_os = "linux"`.
#[cfg(all(target_os = "linux", not(target_env = "ohos")))]
mod keyring;
/// macOS: the login keychain, with the keyring's API.
#[cfg(target_os = "macos")]
#[path = "keychain_mac.rs"]
mod keyring;
mod keys;
mod local_password;
mod notes;
mod relay_rtt;
mod standbys;
mod tls;

use std::collections::VecDeque;
use std::net::{IpAddr, SocketAddr};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use queqiao_core::account::{
    NamedRelay, PathReport, PunchSettings, ServerMessage, TurnAccess, signed_bytes,
};
use queqiao_transport::{Error, IceServers, Interruption, SessionRequest, Signaling, TurnServer};
use tungstenite::Message;

pub use config::{DeviceIdentity, SavedLogin, folder as data_folder};

/// A user name as typed, as the server knows it: spaces around it left out, and full-width letters, digits and signs
/// (what a Chinese input method types in its full-width mode, and the ideographic space) as their ASCII selves. A name
/// is ASCII letters, digits, dots, dashes and underscores (the server's rule), so nothing else changes; the server
/// compares names without regard to case. Passwords are sent as typed.
pub fn typed_user_name(typed: &str) -> String {
    typed
        .chars()
        .map(|c| match c {
            '\u{FF01}'..='\u{FF5E}' => char::from_u32(c as u32 - 0xFEE0).unwrap_or(c),
            '\u{3000}' => ' ',
            _ => c,
        })
        .collect::<String>()
        .trim()
        .to_string()
}

/// A refused login or sign-up as the login forms show it, in the person's language: the server answers in English
/// words of its own (a person read "wrong user name or password" in small English letters as "nothing happens when I
/// click Log in", 2026-12-05). Anything else is shown as it came.
pub fn login_refusal_text(error: &str) -> String {
    use queqiao_core::text::{tr, trf};
    let minutes = |prefix: &str| {
        error
            .strip_prefix(prefix)
            .and_then(|rest| rest.strip_suffix(" minutes"))
            .filter(|n| n.chars().all(|c| c.is_ascii_digit()))
            .map(str::to_string)
    };
    if error == "wrong user name or password" {
        tr("Wrong user name or password.").to_string()
    } else if let Some(n) = minutes("too many failed logins: try again in ") {
        trf(
            "Too many failed logins: try again in {minutes} minutes.",
            &[("minutes", &n)],
        )
    } else if let Some(n) = minutes("too many new accounts from this address: try again in ") {
        trf(
            "Too many new accounts from this network: try again in {minutes} minutes.",
            &[("minutes", &n)],
        )
    } else if error == "that user name is taken" {
        tr("That user name is taken.").to_string()
    } else if error.contains("devices, the most it may have") {
        tr("This account has as many devices as it may have: remove one of them first.").to_string()
    } else {
        error.to_string()
    }
}

/// The server's answer when this PC's device is another account's (it logged out of that one, which keeps it there):
/// logging in to this account takes a new device ([`DeviceIdentity::renew`]).
pub fn belongs_elsewhere(error: &str) -> bool {
    error.contains("this device belongs to another account")
}

/// What this program runs on, as its logins tell the server (`ClientMessage::Login`'s `platform`): device lists leave
/// phones out (`Device::is_phone`). One of `queqiao_core::account::PLATFORMS`, or empty on any other system. Test builds
/// (`test-files`) take QUEQIAO_FORCE=platform:<word> instead (`platform:android`: a phone, for the device lists' tests;
/// `platform:none`: nothing, as programs before it said).
pub fn platform() -> String {
    if cfg!(feature = "test-files")
        && let Some(forced) = queqiao_core::forced("platform")
    {
        return if forced == "none" {
            String::new()
        } else {
            forced
        };
    }
    built_for().to_string()
}

/// This running program's instance, as a viewer's logins name it (`ClientMessage::Login`'s `instance`): random, made
/// once per process, the same in each of its logins (a reconnect, a move to a better network) until it ends. The
/// server keeps a connection per instance, so two viewers started on one PC no longer take each other's place, and
/// each gets its own sessions' signals (2026-12-05). An agent names none: one per device, as before.
fn instance(role: Role) -> String {
    static INSTANCE: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    match role {
        Role::Viewer => INSTANCE.get_or_init(|| config::random_hex(8)).clone(),
        Role::Agent => String::new(),
    }
}

/// The system this program was built for.
fn built_for() -> &'static str {
    if cfg!(target_os = "windows") {
        "windows"
    } else if cfg!(target_os = "android") {
        "android"
    } else if cfg!(target_os = "ios") {
        "ios"
    } else if cfg!(target_os = "macos") {
        "macos"
    } else if cfg!(target_env = "ohos") {
        // HarmonyOS NEXT: Rust's target_os is "linux" there, but it is a phone (never listed, never controlled).
        "harmonyos"
    } else if cfg!(target_os = "linux") {
        "linux"
    } else {
        ""
    }
}
pub use keys::{DeviceKey, KnownDevices, Pin, verify};
pub use local_password::{check_local_password, hash_local_password};
pub use notes::{DeviceNote, DeviceNotes};
pub use queqiao_core::account::{ClientMessage, Device, Role};

/// What the server tells the program after the welcome.
#[derive(Clone, Debug)]
pub enum AccountEvent {
    Devices(Vec<Device>),
    /// A device the account had not had logged in to it (its name).
    DeviceJoined(String),
    /// A device of the account logged in with a new key (its name).
    DeviceKeyChanged(String),
    Signal {
        from: String,
        from_name: String,
        from_role: Role,
        session: String,
        kind: String,
        body: String,
        /// The sender's signature; check it with [`Account::check_signal`] before acting on the signal.
        signature: String,
    },
    /// The server refused something (for example a signal to a device that is offline).
    Error(String),
    /// Something the person should know (e.g. a new device logged in to the account).
    Notice(String),
    /// The answer to `CheckPassword`: the password is right.
    PasswordChecked,
    /// The answer to `ChangePassword`: the new refresh token.
    PasswordChanged(String),
    /// The answer to `GetIceServers`.
    IceServers {
        check_id: Option<u64>,
        stun: Option<String>,
        turn: Option<TurnAccess>,
        backups: Vec<TurnAccess>,
        punch: Option<PunchSettings>,
        carrier_stun: Vec<String>,
        supplementary_stun: Vec<SocketAddr>,
    },
    /// Agent: help requests are open under this help ID.
    HelpOpen(String),
    /// Agent: help requests were closed (why).
    HelpClosed(String),
    /// Agent: `device` of account `user` gave the help code; its session request may follow.
    HelpRequested {
        device: Device,
        user: String,
    },
    /// Viewer: the help code was right; a session with `device` may start.
    HelpGranted(Device),
    /// Agent: `device` of account `user` asks to help without a code; answer with `answer_help`.
    HelpAsked {
        request: u64,
        device: Device,
        user: String,
    },
    /// Agent: send Wake-on-LAN packets for the account's offline device `name`.
    WakeRequest {
        name: String,
        macs: Vec<String>,
    },
    /// Agent: `by`, a device of the account, ended the session controlling this PC.
    EndControl(String),
    /// The server's copy of an update manifest (`Account::ask_update`): its exact text and signature, both empty when
    /// it keeps none. Checked by the program itself (queqiao_update::check_raw).
    Update {
        name: String,
        manifest: String,
        signature: String,
    },
    Closed(String),
}

pub struct Account {
    commands: Sender<ClientMessage>,
    events: Receiver<AccountEvent>,
    setup_cancel: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    pending: VecDeque<AccountEvent>,
    local_ip: IpAddr,
    /// How the server connection was made (each network card tried), for the reports.
    route: Vec<String>,
    pub user: String,
    pub device_id: String,
    pub devices: Vec<Device>,
    thread: Option<JoinHandle<()>>,
    key: DeviceKey,
    known: KnownDevices,
    /// Server-confirmed invitations, including a helper also listed under My devices.
    helpers: Vec<HelpGrant>,
    /// The connection to the server ended (seen by `still_trusted`).
    closed: bool,
    role: Role,
    /// What the server can do beyond the first protocol (`queqiao_core::account::features`).
    features: Vec<String>,
    /// This login made the account (a new name in the one login form).
    pub created: bool,
    /// Making the connection again when it is lost during a session (`keep_connected`): the login (its refresh token)
    /// and this device, the attempt under way, when the connection was lost, when to try next and how often it was
    /// tried, whether the server refused the login (then the session ends at once), when this connection was made,
    /// and how often a new one took over.
    login: SavedLogin,
    identity: DeviceIdentity,
    reconnecting: Option<Receiver<Result<Account, OpenError>>>,
    lost_at: Option<Instant>,
    next_attempt: Instant,
    attempts: u32,
    refused: bool,
    opened_at: Instant,
    pub reconnections: u32,
    /// The connection follows this PC's best network ([`Account::watch_network`]).
    network: NetworkWatch,
    /// Path reports the server asked for (one per `IceServers` with `PunchSettings::reports`, at most 4 waiting).
    report_credits: u32,
    /// The relay servers the account offers, by name (the viewer's choice of relay server): the server's list at login,
    /// and those its sessions were given since (all a server before the list names).
    relays: Vec<NamedRelay>,
    monitor: queqiao_core::relay_monitor::RelayMonitor,
    /// Told each device list that comes during a session (`on_devices_during_session`).
    devices_hook: Option<DevicesHook>,
}

/// What is told a device list that comes during a session.
type DevicesHook = Box<dyn Fn(&[Device]) + Send>;

/// Sends to the server while a session holds the account (`Account::messenger`).
#[derive(Clone)]
pub struct Messenger(Sender<ClientMessage>);

impl Messenger {
    /// Whether it went to the connection's thread: false once that connection is gone (the account moved to another
    /// network since, or the connection ended), when the caller sends it later through the account.
    pub fn send(&self, message: ClientMessage) -> bool {
        self.0.send(message).is_ok()
    }
}

/// How long a session goes on without the server connection while it is made again (a network change: the old one
/// is gone, the new network may take a few seconds). The other side stays trusted meanwhile: its key was checked when
/// the session started, and a refused login (this device removed, its login revoked) ends the session at once.
pub const RECONNECT_GRACE: Duration = Duration::from_secs(60);

/// How often the connection's network is looked at ([`Account::watch_network`]).
const WATCH_EVERY: Duration = Duration::from_secs(1);
/// How long a better network must have been there before the connection moves to it (a Wi-Fi just joined may not reach
/// the internet yet).
const MOVE_AFTER: Duration = Duration::from_secs(3);
/// The least time between two moves (a Wi-Fi coming and going does not toss the connection back and forth).
const MOVE_GAP: Duration = Duration::from_secs(30);
/// Pushes to the account passed over at most while waiting for the welcome (`Account::open`).
const MAX_PUSHES_BEFORE_WELCOME: usize = 32;

/// What [`Account::watch_network`] keeps: when it last looked, the better network seen and since when, a move to it
/// under way (a new connection made there), and when the last move began.
struct NetworkWatch {
    checked: Instant,
    better: Option<(std::net::Ipv4Addr, Instant)>,
    moving: Option<Receiver<Result<Account, OpenError>>>,
    moved_at: Option<Instant>,
}

impl NetworkWatch {
    fn new() -> NetworkWatch {
        NetworkWatch {
            checked: Instant::now(),
            better: None,
            moving: None,
            moved_at: None,
        }
    }
}

/// A login that did not work: `refused` when the server answered no (as opposed to not being reached).
struct OpenError {
    error: Error,
    refused: bool,
}

impl From<Error> for OpenError {
    fn from(error: Error) -> OpenError {
        OpenError {
            error,
            refused: false,
        }
    }
}

impl From<std::io::Error> for OpenError {
    fn from(error: std::io::Error) -> OpenError {
        Error::from(error).into()
    }
}

/// How a connection logs in.
enum Credentials<'a> {
    /// The saved refresh token.
    Saved,
    /// A name and password; `create`: a name the server does not know makes the account (one form for both).
    Password(&'a str, &'a str, bool),
    /// A new account with this name and password.
    NewAccount(&'a str, &'a str),
}

impl Account {
    /// A viewer with an already visible window can abandon a pending handshake.
    /// Other account users retain their usual blocking waits.
    pub fn cancel_setup_on(&mut self, flag: std::sync::Arc<std::sync::atomic::AtomicBool>) {
        self.setup_cancel = Some(flag);
    }

    pub fn setup_cancelled(&self) -> bool {
        self.setup_cancel
            .as_ref()
            .is_some_and(|flag| flag.load(std::sync::atomic::Ordering::Relaxed))
    }

    fn setup_wait(&self, left: Duration) -> Duration {
        if self.setup_cancel.is_some() {
            left.min(Duration::from_millis(100))
        } else {
            left
        }
    }

    /// Connects to `login.server`, checking the pinned certificate, and logs in: with the password when
    /// one is given (the new refresh token is put into `login`), otherwise with the saved refresh token.
    /// The device's key comes with `device`; the keys of other devices are pinned in `known_devices.json`
    /// (in memory for a device made with [`DeviceIdentity::in_memory`]).
    pub fn connect(
        login: &mut SavedLogin,
        device: &DeviceIdentity,
        role: Role,
        password: Option<(&str, &str)>,
    ) -> Result<Account, Error> {
        let credentials = match password {
            Some((user, password)) => Credentials::Password(user, password, false),
            None => Credentials::Saved,
        };
        Self::open(login, device, role, credentials)
    }

    /// The saved login again, after the connection was lost: as `connect` with its refresh token, the error saying
    /// whether the server refused the login (`true`: the token revoked, the device removed; trying again will not
    /// help) rather than not being reached.
    pub fn reconnect(
        login: &mut SavedLogin,
        device: &DeviceIdentity,
        role: Role,
    ) -> Result<Account, (Error, bool)> {
        Self::open_with(login, device, role, Credentials::Saved)
            .map_err(|failed| (failed.error, failed.refused))
    }

    /// One form for logging in and signing up (the user, 2026-11-26): a known name logs in with its password; a name
    /// the server does not know makes the account and logs in (on a server that takes new accounts; `created` then
    /// says so, for the person to be told). An earlier server refuses a new name as a wrong login.
    pub fn log_in_or_create(
        login: &mut SavedLogin,
        device: &DeviceIdentity,
        role: Role,
        user: &str,
        password: &str,
    ) -> Result<Account, Error> {
        Self::open(
            login,
            device,
            role,
            Credentials::Password(user, password, true),
        )
    }

    /// A new account (on a server that takes new accounts: `serve --allow-signup`), logged in at once: the refresh
    /// token is put into `login`.
    pub fn register(
        login: &mut SavedLogin,
        device: &DeviceIdentity,
        role: Role,
        user: &str,
        password: &str,
    ) -> Result<Account, Error> {
        Self::open(login, device, role, Credentials::NewAccount(user, password))
    }

    fn open(
        login: &mut SavedLogin,
        device: &DeviceIdentity,
        role: Role,
        credentials: Credentials<'_>,
    ) -> Result<Account, Error> {
        Self::open_with(login, device, role, credentials).map_err(|failed| failed.error)
    }

    /// As `open`; the error says whether the server refused the login (as opposed to not being reached).
    fn open_with(
        login: &mut SavedLogin,
        device: &DeviceIdentity,
        role: Role,
        credentials: Credentials<'_>,
    ) -> Result<Account, OpenError> {
        let key = device
            .key
            .clone()
            .ok_or_else(|| Error("the device has no key".into()))?;
        let known = if device.in_memory {
            KnownDevices::with_pins(device.preset_pins.clone().unwrap_or_default())
        } else {
            KnownDevices::load()?
        };
        // The account server; when it cannot be reached, the standbys it named, in order (one of them may have been
        // made the account server: it has everyone's logins). Test devices keep them only in test builds' files.
        let keeps_standbys = !device.in_memory || cfg!(feature = "test-files");
        let standbys = if keeps_standbys {
            standbys::load(&login.server, &login.pin)
        } else {
            Vec::new()
        };
        let mut reached = reach(&login.server, &login.pin);
        let mut via_standby = false;
        if reached.is_err() {
            for standby in &standbys {
                if let Ok((socket, mut route, local_ip)) = reach(&standby.server, &standby.pin) {
                    route.push(format!(
                        "{} could not be reached: connected to its standby {}",
                        login.server, standby.server
                    ));
                    reached = Ok((socket, route, local_ip));
                    via_standby = true;
                    break;
                }
            }
        }
        let (mut socket, route, local_ip) = reached?;

        let first = match credentials {
            Credentials::Password(user, password, create) => ClientMessage::Login {
                user: typed_user_name(user),
                password: password.to_string(),
                device_id: device.id.clone(),
                device_name: device.name.clone(),
                role,
                public_key: key.public_hex().to_string(),
                machine: device.machine(),
                create,
                platform: platform(),
                instance: instance(role),
            },
            Credentials::NewAccount(user, password) => ClientMessage::Register {
                user: typed_user_name(user),
                password: password.to_string(),
                device_id: device.id.clone(),
                device_name: device.name.clone(),
                role,
                public_key: key.public_hex().to_string(),
                machine: device.machine(),
                platform: platform(),
                instance: instance(role),
            },
            Credentials::Saved => ClientMessage::Resume {
                refresh_token: login.refresh_token.clone().ok_or_else(|| {
                    Error("no saved login: give the user name and password".into())
                })?,
                device_id: device.id.clone(),
                device_name: device.name.clone(),
                role,
                public_key: key.public_hex().to_string(),
                platform: platform(),
                instance: instance(role),
            },
        };
        socket
            .send(Message::text(
                serde_json::to_string(&first).map_err(tls::err)?,
            ))
            .map_err(tls::err)?;
        // The welcome, or the refusal. What the server pushes to the account's programs can come first: a server
        // before 2026-12-06 lists the new connection among them before its welcome goes, and a login replacing this
        // device's earlier one pushes the device list as that one leaves (the user, 2026-12-06: a second viewer started
        // on a Mac, for Send files while a session ran, failed with "unexpected answer: Devices { ... }"). The welcome
        // carries the list anyway: those are passed over, a few only (a server sending nothing else is not waited on).
        let mut passed_over = 0;
        let welcome = loop {
            match socket.read().map_err(tls::err)? {
                Message::Text(text) => match serde_json::from_str::<ServerMessage>(&text) {
                    Ok(answer @ (ServerMessage::Welcome { .. } | ServerMessage::Error { .. })) => {
                        break answer;
                    }
                    Ok(_) | Err(_) if passed_over < MAX_PUSHES_BEFORE_WELCOME => passed_over += 1,
                    Ok(other) => break other,
                    Err(error) => return Err(tls::err(error).into()),
                },
                Message::Close(_) => {
                    return Err(Error("the server closed the connection".into()).into());
                }
                _ => {}
            }
        };
        let (user, device_id, devices, features, created, relays, named_relays) = match welcome {
            ServerMessage::Welcome {
                user,
                device_id,
                refresh_token,
                devices,
                features,
                created,
                relays,
                named_relays,
                standbys: named,
            } => {
                if let Some(token) = refresh_token {
                    login.refresh_token = Some(token);
                }
                // Only the configured primary can grant this trust. Its legacy Welcome clears earlier grants.
                if keeps_standbys
                    && let Some(approved) = standbys::from_welcome(via_standby, &features, &named)
                {
                    standbys::save(&login.server, &login.pin, approved)?;
                }
                (
                    user,
                    device_id,
                    devices,
                    features,
                    created,
                    relays,
                    named_relays,
                )
            }
            ServerMessage::Error { message } => {
                return Err(OpenError {
                    error: Error(message),
                    refused: true,
                });
            }
            other => return Err(Error(format!("unexpected answer: {other:?}")).into()),
        };

        let (command_sender, command_receiver) = mpsc::channel();
        let (event_sender, event_receiver) = mpsc::channel();
        // The relays measured again in the background, on a server that lists them on request.
        let monitor = queqiao_core::relay_monitor::RelayMonitor::default();
        let lists = features
            .iter()
            .any(|f| f == queqiao_core::account::features::RELAY_LIST);
        let probes = (lists
            || features
                .iter()
                .any(|f| f == queqiao_core::account::features::RELAYS))
        .then(|| {
            relay_rtt::Probes::new(
                local_ip,
                &login.server,
                &login.pin,
                monitor.clone(),
                relays,
                named_relays.clone(),
                lists,
            )
        });
        let thread = std::thread::Builder::new()
            .name("queqiao-account".into())
            .spawn(move || {
                let reason = tls::run(socket, command_receiver, &event_sender, probes);
                let _ = event_sender.send(AccountEvent::Closed(reason));
            })?;
        // How this network's router opens ports (UPnP, NAT-PMP, PCP), found in the background: a session then waits only
        // for its own port.
        queqiao_transport::prepare_port_mapping(local_ip);
        Ok(Account {
            commands: command_sender,
            events: event_receiver,
            setup_cancel: None,
            pending: VecDeque::new(),
            devices_hook: None,
            local_ip,
            route,
            user,
            device_id,
            devices,
            thread: Some(thread),
            key,
            known,
            role,
            helpers: Vec::new(),
            closed: false,
            features,
            created,
            login: login.clone(),
            identity: device.clone(),
            reconnecting: None,
            lost_at: None,
            next_attempt: Instant::now(),
            attempts: 0,
            refused: false,
            opened_at: Instant::now(),
            reconnections: 0,
            report_credits: 0,
            network: NetworkWatch::new(),
            relays: Vec::new(),
            monitor,
        }
        .with_relays(named_relays))
    }

    /// With these relay servers known by name (`learn_relays`).
    fn with_relays(mut self, named: Vec<NamedRelay>) -> Account {
        self.learn_relays(named);
        self
    }

    /// The relay servers the account offers, in display order: the viewer's control center offers them as its choice
    /// of relay server (the user, 2026-11-29). All the server hands out, from a server that lists them at login; from
    /// one before that, those this PC's sessions were given (the nearest few).
    pub fn relays(&self) -> Vec<NamedRelay> {
        self.relays.clone()
    }

    /// Relays by name (from the server's list, or a session's relays): each name once, the latest address, by place.
    fn learn_relays(&mut self, named: impl IntoIterator<Item = NamedRelay>) {
        for relay in named {
            if relay.name.is_empty() {
                continue;
            }
            match self
                .relays
                .iter_mut()
                .find(|known| queqiao_core::account::same_relay_name(&known.name, &relay.name))
            {
                Some(known) => *known = relay,
                None => self.relays.push(relay),
            }
        }
        NamedRelay::sort_for_display(&mut self.relays);
    }

    /// How to ask the server for the relay `wanted` (a name, or already an address): by its IP address where its name
    /// is known (servers before named relays match only addresses), else as given.
    fn relay_to_ask_for(&self, wanted: &str) -> String {
        self.relays
            .iter()
            .find(|relay| queqiao_core::account::same_relay_name(&relay.name, wanted))
            .and_then(|relay| relay.address.parse::<SocketAddr>().ok())
            .map_or_else(|| wanted.to_string(), |address| address.ip().to_string())
    }

    /// Whether the server can do `feature` (`queqiao_core::account::features`).
    pub fn supports(&self, feature: &str) -> bool {
        self.features.iter().any(|f| f == feature)
    }

    /// Agent: tells the account who controls this device now (None: nobody), on a server that shows it.
    pub fn set_control_state(&self, controller: Option<&str>) {
        if self.supports(queqiao_core::account::features::CONTROL_STATE) {
            self.send(ClientMessage::ControlState {
                controller: controller.unwrap_or_default().to_string(),
            });
        }
    }

    /// Ends the session controlling the account's device `device_id` (its "Disconnect"), on a server that can.
    pub fn end_control(&self, device_id: &str) -> Result<(), Error> {
        if !self.supports(queqiao_core::account::features::CONTROL_STATE) {
            return Err(Error(
                "the server cannot end another device's session (update it)".into(),
            ));
        }
        self.send(ClientMessage::EndControl {
            device_id: device_id.to_string(),
        });
        Ok(())
    }

    /// Checks a signal from another device: it must come from a device of the account whose key matches the
    /// key this PC pinned for it (pinned now if it is the first contact), signed over what it says.
    pub fn check_signal(
        &mut self,
        from: &str,
        from_role: Role,
        session: &str,
        kind: &str,
        body: &str,
        signature: &str,
    ) -> Result<(), Error> {
        let helper = self
            .helpers
            .iter()
            .map(|grant| &grant.device)
            .find(|d| d.id == from);
        let Some(device) = self.devices.iter().find(|d| d.id == from).or(helper) else {
            return Err(Error(format!(
                "a signal from {from}, which is not a device of this account (nor joined by a help code)"
            )));
        };
        let (key, name) = (device.public_key.clone(), device.name.clone());
        if key.is_empty() {
            return Err(Error(format!(
                "{name} has no device key (an older Queqiao): refused"
            )));
        }
        if let Pin::Changed(_) = self.known.check(from, &key) {
            return Err(Error(format!(
                "the key of {name} differs from the one this PC first saw: refused. If {name} was reinstalled, \
                 confirm its new key (--trust-new-key {from})"
            )));
        }
        let message = signed_bytes(
            session,
            kind,
            from,
            from_role,
            &self.device_id,
            self.role,
            body,
        );
        if !verify(&key, &message, signature) {
            return Err(Error(format!(
                "a signal claiming to be from {name} is not signed by its key: refused"
            )));
        }
        Ok(())
    }

    /// Removes `device` from the account (its saved logins end, it is disconnected); the device list
    /// update follows, or an `AccountEvent::Error`.
    pub fn remove_device(&self, device: &str) {
        self.send(ClientMessage::RemoveDevice {
            device_id: device.to_string(),
        });
    }

    /// Gives `device` (this one or another of the account) a name the server keeps for the account; empty: its own
    /// name back. The device list update follows, or an `AccountEvent::Error`.
    pub fn rename_device(&self, device: &str, name: &str) {
        self.send(ClientMessage::RenameDevice {
            device_id: device.to_string(),
            name: name.to_string(),
        });
    }

    /// Checks the account's current password, changing nothing (Settings > Change password asks for the new one only
    /// when it is right). A wrong one counts as a login try, as in a change. Ok(false): the server is from before this
    /// check (it answers "bad message"), so only the change itself checks it.
    pub fn check_password(&mut self, password: &str) -> Result<bool, Error> {
        self.send(ClientMessage::CheckPassword {
            password: password.to_string(),
        });
        let deadline = Instant::now() + Duration::from_secs(15);
        let mut other = Vec::new();
        let result = loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break Err(Error("the server did not answer the password check".into()));
            }
            match self.next_event(left) {
                Some(AccountEvent::PasswordChecked) => break Ok(true),
                Some(AccountEvent::Error(message))
                    if message.starts_with("bad message") && message.contains("check_password") =>
                {
                    break Ok(false);
                }
                Some(AccountEvent::Error(message)) => break Err(Error(message)),
                Some(AccountEvent::Closed(reason)) => break Err(Error(reason)),
                Some(event) => other.push(event),
                None => {}
            }
        };
        for event in other.into_iter().rev() {
            self.pending.push_front(event);
        }
        result
    }

    /// Changes the account's password; returns this device's new refresh token (save it: every saved login
    /// of the account, this one's included, was revoked, and the account's other connections were closed).
    pub fn change_password(
        &mut self,
        old_password: &str,
        new_password: &str,
    ) -> Result<String, Error> {
        self.send(ClientMessage::ChangePassword {
            old_password: old_password.to_string(),
            new_password: new_password.to_string(),
        });
        let deadline = Instant::now() + Duration::from_secs(15);
        let mut other = Vec::new();
        let result = loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break Err(Error(
                    "the server did not answer the password change".into(),
                ));
            }
            match self.next_event(left) {
                Some(AccountEvent::PasswordChanged(token)) => break Ok(token),
                Some(AccountEvent::Error(message)) => break Err(Error(message)),
                Some(AccountEvent::Closed(reason)) => break Err(Error(reason)),
                Some(event) => other.push(event),
                None => {}
            }
        };
        for event in other.into_iter().rev() {
            self.pending.push_front(event);
        }
        result
    }

    /// Accepts a new key for `device` (after the person confirmed it, e.g. a reinstalled PC).
    pub fn trust_new_key(&mut self, device: &str) -> Result<(), Error> {
        self.known.forget(device)
    }

    fn signature(&self, to: &str, to_role: Role, session: &str, kind: &str, body: &str) -> String {
        self.key.sign(&signed_bytes(
            session,
            kind,
            &self.device_id,
            self.role,
            to,
            to_role,
            body,
        ))
    }

    /// Our address as seen on the connection to the server (the one other devices can reach).
    pub fn local_ip(&self) -> IpAddr {
        self.local_ip
    }

    /// How the server connection was made: each network card tried and what came of it.
    pub fn route(&self) -> String {
        self.route.join("; ")
    }

    /// Asks the server for its copy of the update manifest `name` ([`AccountEvent::Update`] follows): when the feed in
    /// the repository cannot be reached (the user, 2026-11-29). An error for a server without the copies.
    pub fn ask_update(&self, name: &str) -> Result<(), Error> {
        if !self.supports(queqiao_core::account::features::UPDATES) {
            return Err(Error("the account server keeps no update copies".into()));
        }
        self.send(ClientMessage::GetUpdate {
            name: name.to_string(),
        });
        Ok(())
    }

    pub fn send(&self, message: ClientMessage) {
        let _ = self.commands.send(message);
    }

    /// Sends to the server while a session holds the account (the main window's Rename, Wake, chosen meanwhile), for
    /// this connection: see `Messenger::send`.
    pub fn messenger(&self) -> Messenger {
        Messenger(self.commands.clone())
    }

    /// `hook` is told each device list that comes while a session takes the events in (`still_trusted`). The program's
    /// own loop reads none then, so a window listing the devices showed the old list until the session ended (the
    /// user, 2026-12-06, renaming a Mac while controlling it: the old name stayed).
    pub fn on_devices_during_session(&mut self, hook: impl Fn(&[Device]) + Send + 'static) {
        self.devices_hook = Some(Box::new(hook));
    }

    /// The next event, waiting at most `timeout`. Device list updates are also kept in `devices`.
    /// During a session (while the main loop does not read events): what arrived is taken in and stays queued for
    /// `next_event`. Whether `device` may go on: still on the account, or a helper let in, and this login still on
    /// (a device taken out of the account is logged out; a changed password closes the account's other
    /// connections, this one too).
    pub fn still_trusted(&mut self, device: &str) -> bool {
        loop {
            match self.events.try_recv() {
                Ok(event) => {
                    match &event {
                        AccountEvent::Devices(devices) => {
                            self.devices = devices.clone();
                            if let Some(hook) = &self.devices_hook {
                                hook(devices);
                            }
                        }
                        AccountEvent::Closed(_) => self.closed = true,
                        _ => {}
                    }
                    self.pending.push_back(event);
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => break,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.closed = true;
                    break;
                }
            }
        }
        self.keep_connected();
        // Without the connection for a moment (it is being made again): the session goes on, up to RECONNECT_GRACE.
        let connection = !self.closed
            || (!self.refused
                && self
                    .lost_at
                    .is_some_and(|lost| lost.elapsed() < RECONNECT_GRACE));
        connection
            && (self.devices.iter().any(|d| d.id == device)
                || self.helpers.iter().any(|g| g.device.id == device))
    }

    /// Whether the connection to the server is up now (during a session it may be lost and made again).
    pub fn online(&self) -> bool {
        !self.closed
    }

    /// During a session (called through `still_trusted`, once a second): once the server connection is lost, makes it
    /// again in the background with the saved refresh token (1, 2, 4, then every 8 s), and takes the new one in when it
    /// is made (its address too: after a network change the session gathers on it). A refused login is final. Tests:
    /// QUEQIAO_FORCE=account-drop:<seconds> ends this connection that long after it was made, once.
    fn keep_connected(&mut self) {
        self.watch_network();
        if !self.closed
            && self.reconnections == 0
            && queqiao_core::forced("account-drop")
                .and_then(|seconds| seconds.parse::<u64>().ok())
                .is_some_and(|seconds| self.opened_at.elapsed() >= Duration::from_secs(seconds))
        {
            // Dropping the command channel ends the connection thread, as a lost connection does.
            let (sender, _) = mpsc::channel();
            drop(std::mem::replace(&mut self.commands, sender));
            self.closed = true;
            self.pending
                .push_back(AccountEvent::Closed("QUEQIAO_FORCE=account-drop".into()));
        }
        // The server closes the older connection as a move's new one logs in: that one takes over (watch_network).
        if !self.closed || self.refused || self.network.moving.is_some() {
            return;
        }
        let now = Instant::now();
        self.lost_at.get_or_insert(now);
        if let Some(attempt) = &self.reconnecting {
            match attempt.try_recv() {
                Ok(Ok(fresh)) => {
                    self.take_over(fresh);
                    return;
                }
                Ok(Err(failed)) => {
                    self.reconnecting = None;
                    self.refused = failed.refused;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => return,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => self.reconnecting = None,
            }
        }
        if self.refused || now < self.next_attempt {
            return;
        }
        self.attempts += 1;
        self.next_attempt = now + Duration::from_secs(1 << self.attempts.min(4).saturating_sub(1));
        let (sender, receiver) = mpsc::channel();
        let (mut login, identity, role) = (self.login.clone(), self.identity.clone(), self.role);
        let spawned = std::thread::Builder::new()
            .name("queqiao-account-again".into())
            .spawn(move || {
                let _ = sender.send(Account::open_with(
                    &mut login,
                    &identity,
                    role,
                    Credentials::Saved,
                ));
            });
        if spawned.is_ok() {
            self.reconnecting = Some(receiver);
        }
    }

    /// Once a second ([`Account::keep_connected`] in a session, [`Account::next_event`] between sessions): the
    /// connection follows this PC's best network (the user, 2026-11-27, "Do as you suggest": Wi-Fi or a cable before
    /// mobile data, the other kept as the way back).
    /// - Its address is gone (that network went away): the connection is closed at once and made again on the network
    ///   left. Before, a connection on a vanished network was noticed only after 60 s of silence; a session's restart,
    ///   which needs the server, ran out of time meanwhile (the test laptop's mobile data switched off while on Wi-Fi
    ///   too: frozen, then ended after 40 s, 2026-11-27).
    /// - A network the system routes before this one (Windows puts Wi-Fi and Ethernet before mobile data) has been up
    ///   for [`MOVE_AFTER`]: a new connection is made there and takes this one's place (the server closes the older
    ///   one), at most once in [`MOVE_GAP`]. A session follows the connection's address (restart.rs): it gathers on the
    ///   new network, whose candidates then come first.
    fn watch_network(&mut self) {
        let now = Instant::now();
        if let Some(moving) = &self.network.moving {
            match moving.try_recv() {
                Ok(Ok(fresh)) => {
                    self.network.moving = None;
                    self.take_over(fresh);
                    return;
                }
                Ok(Err(_)) | Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.network.moving = None
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
            }
        }
        if self.closed || now < self.network.checked + WATCH_EVERY {
            return;
        }
        self.network.checked = now;
        let IpAddr::V4(ip) = self.local_ip else {
            return;
        };
        if ip.is_loopback() || ip.is_unspecified() {
            return;
        }
        if std::net::UdpSocket::bind((ip, 0)).is_err() {
            // Dropping the command channel ends the connection thread, as a lost connection does; made again at once.
            let (sender, _) = mpsc::channel();
            drop(std::mem::replace(&mut self.commands, sender));
            self.closed = true;
            self.attempts = 0;
            self.next_attempt = now;
            self.pending.push_back(AccountEvent::Closed(format!(
                "this PC's network changed: {ip} is no longer one of its addresses"
            )));
            return;
        }
        if self.network.moving.is_some() || self.refused {
            return;
        }
        let uplinks = queqiao_transport::uplinks();
        let Some(first) = uplinks
            .first()
            .copied()
            .filter(|first| *first != ip && uplinks.contains(&ip))
        else {
            self.network.better = None;
            return;
        };
        let since = match self.network.better {
            Some((same, since)) if same == first => since,
            _ => {
                self.network.better = Some((first, now));
                now
            }
        };
        let rested = self.network.moved_at.is_none_or(|at| now >= at + MOVE_GAP);
        if now < since + MOVE_AFTER || !rested {
            return;
        }
        // The new connection goes out of the first uplink (reach tries them in route order).
        self.network.moved_at = Some(now);
        let (sender, receiver) = mpsc::channel();
        let (mut login, identity, role) = (self.login.clone(), self.identity.clone(), self.role);
        let spawned = std::thread::Builder::new()
            .name("queqiao-account-move".into())
            .spawn(move || {
                let _ = sender.send(Account::open_with(
                    &mut login,
                    &identity,
                    role,
                    Credentials::Saved,
                ));
            });
        if spawned.is_ok() {
            self.network.moving = Some(receiver);
        }
    }

    /// A new connection takes the lost one's place: what was queued stays (the lost connection's Closed goes), the
    /// devices let in by a help code stay; a new refresh token is kept as the login kept it.
    fn take_over(&mut self, fresh: Account) {
        let mut pending = std::mem::take(&mut self.pending);
        pending.retain(|event| !matches!(event, AccountEvent::Closed(_)));
        let helpers = std::mem::take(&mut self.helpers);
        let relays = std::mem::take(&mut self.relays);
        let devices_hook = self.devices_hook.take();
        let reconnections = self.reconnections + 1;
        let old_moved_at = self.network.moved_at;
        // The old one goes; its thread is not waited for (after a lost connection it has ended; after the test switch
        // it ends when its socket does).
        let mut old = std::mem::replace(self, fresh);
        drop(old.thread.take());
        drop(old);
        self.pending = pending;
        self.helpers = helpers;
        self.devices_hook = devices_hook;
        // The new connection's list of relays; without one (a server before the list), the names sessions were given.
        if self.relays.is_empty() {
            self.relays = relays;
        }
        self.reconnections = reconnections;
        self.network.moved_at = old_moved_at;
        if !self.identity.in_memory {
            let _ = self.login.save(self.role);
        }
    }

    /// An event `next_event` gave that is not the caller's to handle (a running session's signal, taken by its
    /// `SessionSignal`): back at the front of the queue.
    pub fn put_back(&mut self, event: AccountEvent) {
        self.pending.push_front(event);
    }

    pub fn next_event(&mut self, timeout: Duration) -> Option<AccountEvent> {
        // Between sessions too: a connection whose network went away is noticed in a second, not after 60 s of
        // silence, and the program makes it again on the network left; a better network is moved to.
        self.watch_network();
        let event = match self.pending.pop_front() {
            Some(event) => Some(event),
            None => match self.events.recv_timeout(timeout) {
                Ok(event) => Some(event),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => {
                    Some(AccountEvent::Closed("connection thread ended".into()))
                }
            },
        };
        // A move to a better network under way when this connection closes (the server closes the older connection
        // as the new one logs in): the new one takes over, and nothing is lost.
        if matches!(event, Some(AccountEvent::Closed(_)))
            && let Some(moving) = self.network.moving.take()
            && let Ok(Ok(fresh)) = moving.recv_timeout(Duration::from_secs(15))
        {
            self.take_over(fresh);
            return None;
        }
        match &event {
            Some(AccountEvent::Devices(devices)) => self.devices = devices.clone(),
            Some(AccountEvent::HelpRequested { device, user }) => self.add_helper(device, user),
            Some(AccountEvent::HelpGranted(device)) => self.add_helper(device, ""),
            _ => {}
        }
        event
    }

    /// Invitation updates received by `still_trusted` while the agent's session holds the account.
    pub fn take_help_update(&mut self) -> Option<AccountEvent> {
        let at = self.pending.iter().position(|event| {
            matches!(
                event,
                AccountEvent::HelpOpen(_)
                    | AccountEvent::HelpClosed(_)
                    | AccountEvent::HelpRequested { .. }
            )
        })?;
        let event = self.pending.remove(at)?;
        if let AccountEvent::HelpRequested { device, user } = &event {
            self.add_helper(device, user);
        }
        Some(event)
    }

    fn add_helper(&mut self, device: &Device, user: &str) {
        self.helpers.retain(|grant| grant.device.id != device.id);
        self.helpers.push(HelpGrant {
            device: device.clone(),
            user: user.to_string(),
            received: Instant::now(),
            pending: true,
        });
    }

    /// The account named by the server in its help grant.
    pub fn helper_account(&self, device: &str) -> Option<&str> {
        self.helpers
            .iter()
            .find(|grant| grant.device.id == device)
            .map(|grant| grant.user.as_str())
    }

    /// Called only after the viewer's hello signature has been checked. A help
    /// marker expresses intent. Only the server's grant can authorize it.
    pub fn take_session_helper(
        &mut self,
        device: &str,
        body: &str,
    ) -> Result<Option<String>, Error> {
        let own = self.devices.iter().any(|d| d.id == device);
        let grant = self.helpers.iter_mut().find(|g| g.device.id == device);
        session_helper(grant, own, body)
    }

    /// Agent: takes help requests with `code` (answered by `AccountEvent::HelpOpen` with the help ID).
    pub fn open_help(&self, code: &str) {
        self.send(ClientMessage::OpenHelp {
            code: code.to_string(),
        });
    }

    /// The keys of the account's devices as this device pinned them (handed to the agent at the sign-in screen).
    pub fn pins(&self) -> Vec<(String, String)> {
        self.known.pins()
    }

    pub fn close_help(&self) {
        self.send(ClientMessage::CloseHelp);
    }

    /// Agent: a new help ID (the old one stops working at once).
    pub fn refresh_help_id(&self) {
        self.send(ClientMessage::RefreshHelpId);
    }

    /// Agent: the person's answer to `AccountEvent::HelpAsked`.
    pub fn answer_help(&self, request: u64, allow: bool) {
        self.send(ClientMessage::HelpAnswer { request, allow });
    }

    /// Viewer: asks to help the device with `help_id`, even if it belongs to this account.
    pub fn request_help(&mut self, help_id: &str, code: &str) -> Result<Device, Error> {
        self.send(ClientMessage::RequestHelp {
            help_id: help_id.to_string(),
            code: code.to_string(),
        });
        // Without a code the person there decides (their prompt waits 25 s).
        let wait = if code.trim().is_empty() { 45 } else { 15 };
        let deadline = Instant::now() + Duration::from_secs(wait);
        let mut other = Vec::new();
        let result = loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break Err(Error("no answer to the help request".into()));
            }
            match self.next_event(left) {
                Some(AccountEvent::HelpGranted(device)) => break Ok(device),
                Some(AccountEvent::Error(message)) => break Err(Error(message)),
                Some(AccountEvent::Closed(reason)) => break Err(Error(reason)),
                Some(event) => other.push(event),
                None => {}
            }
        };
        for event in other.into_iter().rev() {
            self.pending.push_front(event);
        }
        result
    }

    /// Signaling for one session with the program `role` on `device`.
    pub fn session(&mut self, device: &str, role: Role, session: &str) -> SessionSignal<'_> {
        SessionSignal {
            account: self,
            device: device.to_string(),
            role,
            session: session.to_string(),
        }
    }
}

struct HelpGrant {
    device: Device,
    user: String,
    received: Instant,
    pending: bool,
}

// Matches the server's help grant lifetime. Existing sessions keep their
// pinned keys, but a new help session needs a current server grant.
const HELP_GRANT_LIFETIME: Duration = Duration::from_secs(300);

fn session_helper(
    grant: Option<&mut HelpGrant>,
    own: bool,
    body: &str,
) -> Result<Option<String>, Error> {
    let help = body
        .split_ascii_whitespace()
        .skip(3)
        .any(|word| word == "help");
    // Older viewers do not mark the hello. The next signed hello from the
    // granted device is the help request, even when it belongs to this account.
    // Consume the hint once so later clicks on My devices keep their own policy.
    if own && !help && !grant.as_ref().is_some_and(|g| g.pending) {
        return Ok(None);
    }
    let Some(grant) = grant else {
        return Err(Error("no current help invitation on that PC".into()));
    };
    grant.pending = false;
    if grant.received.elapsed() >= HELP_GRANT_LIFETIME {
        return Err(Error("the help invitation on that PC has expired".into()));
    }
    Ok(Some(grant.user.clone()))
}

impl Drop for Account {
    fn drop(&mut self) {
        // Dropping the command channel ends the connection thread.
        let (sender, _) = mpsc::channel();
        drop(std::mem::replace(&mut self.commands, sender));
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// A new random session id.
pub fn new_session_id() -> String {
    config::random_hex(8)
}

/// Carries one session's offer and answer through the server.
pub struct SessionSignal<'a> {
    account: &'a mut Account,
    device: String,
    role: Role,
    session: String,
}

impl Signaling for SessionSignal<'_> {
    fn peer_trusted(&mut self) -> bool {
        self.account.still_trusted(&self.device)
    }

    /// An agent's session: another device's hello (checked: a device of the account, or one a help code joined, with
    /// its pinned key's signature; anything else is dropped), or a device of the account ending this session.
    fn interruption(&mut self) -> Option<Interruption> {
        if self.account.role != Role::Agent {
            return None;
        }
        // What arrived is taken in first (it waits in `pending` for the program's own loop).
        let _ = self.account.still_trusted(&self.device);
        let at = self.account.pending.iter().position(|event| match event {
            AccountEvent::Signal {
                from_role: Role::Viewer,
                kind,
                session,
                ..
            } => kind == "hello" && *session != self.session,
            AccountEvent::EndControl(_) => true,
            _ => false,
        })?;
        // Process any preceding help grant first, even when the grant and
        // hello were received together while another session was active.
        if let AccountEvent::Signal { from, .. } = &self.account.pending[at]
            && self.account.pending.iter().take(at).any(|event| {
                matches!(
                    event, AccountEvent::HelpRequested { device, .. } if device.id == *from
                )
            })
        {
            return None;
        }
        match self.account.pending.remove(at)? {
            AccountEvent::EndControl(by) => Some(Interruption::Ended { by }),
            AccountEvent::Signal {
                from,
                from_name,
                from_role,
                session,
                kind,
                body,
                signature,
            } => {
                self.account
                    .check_signal(&from, from_role, &session, &kind, &body, &signature)
                    .ok()?;
                let helper = match self.account.take_session_helper(&from, &body) {
                    Ok(helper) => helper,
                    Err(error) => {
                        let _ = self
                            .account
                            .session(&from, from_role, &session)
                            .send("error", &error.0);
                        return None;
                    }
                };
                Some(Interruption::Request(SessionRequest {
                    from,
                    from_name,
                    helper,
                    session,
                    body,
                    signature,
                }))
            }
            _ => None,
        }
    }

    fn answer_request(&mut self, request: &SessionRequest, kind: &str, body: &str) {
        let signature =
            self.account
                .signature(&request.from, Role::Viewer, &request.session, kind, body);
        self.account.send(ClientMessage::Signal {
            to: request.from.clone(),
            to_role: Role::Viewer,
            session: request.session.clone(),
            kind: kind.to_string(),
            body: body.to_string(),
            signature,
        });
    }

    /// Back at the front, as it came: the program's loop checks it again (signature, account, consent) once this
    /// session ended.
    fn requeue(&mut self, request: SessionRequest) {
        self.account.pending.push_front(AccountEvent::Signal {
            from: request.from,
            from_name: request.from_name,
            from_role: Role::Viewer,
            session: request.session,
            kind: "hello".to_string(),
            body: request.body,
            signature: request.signature,
        });
    }

    fn set_controller(&mut self, controller: Option<&str>) {
        self.account.set_control_state(controller);
    }

    /// A message of `kind` from the other side of this session that came meanwhile (an ICE restart's request, offer or
    /// answer), its signature and key checked as at the start; anything else stays queued.
    fn take(&mut self, kind: &str) -> Option<String> {
        // What arrived is taken in first (and the connection kept up).
        let _ = self.account.still_trusted(&self.device);
        let at = self.account.pending.iter().position(|event| {
            matches!(event, AccountEvent::Signal { from, session, kind: got, .. }
                if *from == self.device && *session == self.session && got == kind)
        })?;
        match self.account.pending.remove(at)? {
            AccountEvent::Signal {
                from,
                from_role,
                session,
                kind,
                body,
                signature,
                ..
            } => self
                .account
                .check_signal(&from, from_role, &session, &kind, &body, &signature)
                .ok()
                .map(|()| body),
            _ => None,
        }
    }

    fn online(&mut self) -> bool {
        let _ = self.account.still_trusted(&self.device);
        self.account.online()
    }

    /// Only what the server asked for (one per session it gave the relays of, with reports on), and only valid words.
    fn report_path(&mut self, report: &PathReport) {
        if self.account.report_credits == 0 || !report.valid() {
            return;
        }
        self.account.report_credits -= 1;
        self.account.send(ClientMessage::PathReport {
            report: report.clone(),
        });
    }

    fn relays(&mut self) -> Vec<NamedRelay> {
        self.account.relays()
    }

    fn relay_monitor(&self) -> Option<queqiao_core::relay_monitor::RelayMonitor> {
        Some(self.account.monitor.clone())
    }

    fn send(&mut self, kind: &str, body: &str) -> Result<(), Error> {
        let signature = self
            .account
            .signature(&self.device, self.role, &self.session, kind, body);
        self.account.send(ClientMessage::Signal {
            to: self.device.clone(),
            to_role: self.role,
            session: self.session.clone(),
            kind: kind.to_string(),
            body: body.to_string(),
            signature,
        });
        Ok(())
    }

    fn expect(&mut self, kind: &str) -> Result<String, Error> {
        let deadline = Instant::now() + Duration::from_secs(30);
        let mut other = Vec::new();
        let result = loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break Err(Error(format!("no {kind} from the other side within 30 s")));
            }
            if self.account.setup_cancelled() {
                break Err(Error("viewer window closed".into()));
            }
            match self.account.next_event(self.account.setup_wait(left)) {
                Some(AccountEvent::Signal {
                    from,
                    from_role,
                    session,
                    kind: got,
                    body,
                    signature,
                    ..
                }) if from == self.device && session == self.session => {
                    // Nothing from the other side is used before its signature and key are checked.
                    if let Err(error) = self
                        .account
                        .check_signal(&from, from_role, &session, &got, &body, &signature)
                    {
                        break Err(error);
                    }
                    if got == kind {
                        break Ok(body);
                    }
                    // The other side refused (declined by the person there, control turned off, ...).
                    if got == "error" {
                        break Err(Error(body));
                    }
                    break Err(Error(format!("expected {kind}, got {got}: {body}")));
                }
                Some(AccountEvent::Closed(reason)) => break Err(Error(reason)),
                Some(AccountEvent::Error(message)) => break Err(Error(message)),
                Some(event) => other.push(event),
                None => {}
            }
        };
        // Events for the program (device list changes, other sessions) are kept for it, in order.
        for event in other.into_iter().rev() {
            self.account.pending.push_front(event);
        }
        result
    }

    fn local_ip(&self) -> Result<IpAddr, Error> {
        Ok(self.account.local_ip)
    }

    /// Asks the server for its STUN and TURN servers and fresh relay credentials (waits up to 5 s). A server with
    /// several relays is told the other device, so both ends get the same one, the nearest to both, and the relay
    /// `prefer` (the viewer's choice, or the test switch relay:<name or IP>) to put first.
    fn ice_servers(&mut self, prefer: Option<&str>) -> Result<IceServers, Error> {
        self.fetch_ice_servers(prefer)
    }

    fn report_relay_quality(&mut self, relay: IpAddr, kbps: u32, constrained: bool) -> bool {
        if !self
            .account
            .supports(queqiao_core::account::features::RELAY_QUALITY)
        {
            return false;
        }
        self.account.send(ClientMessage::RelayQuality {
            peer: self.device.clone(),
            relay,
            kbps,
            constrained,
        });
        true
    }
}

impl SessionSignal<'_> {
    /// Keep help distinct from ordinary account control, including a reconnect.
    /// Older agents ignore the extra word; the whole hello is signed as usual.
    pub fn hello_for_help(&mut self) -> Result<queqiao_transport::Hello, Error> {
        let body = format!("{} help", queqiao_transport::hello_body("viewer"));
        self.send("hello", &body)?;
        queqiao_transport::check_hello(&self.expect("hello")?, "viewer")
    }

    /// The current account connection, including a replacement after a network change.
    pub fn account_mut(&mut self) -> &mut Account {
        self.account
    }

    fn fetch_ice_servers(&mut self, prefer: Option<&str>) -> Result<IceServers, Error> {
        // Measurements run independently of both the handshake and the ICE request.
        let relays = self
            .account
            .supports(queqiao_core::account::features::RELAYS);
        let peer = relays.then(|| self.device.clone());
        let prefer = prefer
            .filter(|_| relays)
            .map(|wanted| self.account.relay_to_ask_for(wanted));
        self.account.send(ClientMessage::GetIceServers {
            peer,
            verify_backup: false,
            recheck: None,
            prefer,
            tcp: relay_rtt::over_tcp(),
        });
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut other = Vec::new();
        let result = loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break Err(Error(
                    "the server did not send its STUN and TURN servers".into(),
                ));
            }
            if self.account.setup_cancelled() {
                break Err(Error("viewer window closed".into()));
            }
            match self.account.next_event(self.account.setup_wait(left)) {
                Some(AccountEvent::IceServers {
                    check_id: None,
                    stun,
                    turn,
                    backups,
                    punch,
                    carrier_stun,
                    supplementary_stun,
                }) => {
                    break self.account.decode_ice_servers(
                        stun,
                        turn,
                        backups,
                        punch,
                        carrier_stun,
                        supplementary_stun,
                    );
                }
                Some(AccountEvent::Closed(reason)) => break Err(Error(reason)),
                Some(event) => other.push(event),
                None => {}
            }
        };
        for event in other.into_iter().rev() {
            self.account.pending.push_front(event);
        }
        result
    }
}

impl Account {
    fn decode_ice_servers(
        &mut self,
        stun: Option<String>,
        turn: Option<TurnAccess>,
        backups: Vec<TurnAccess>,
        punch: Option<PunchSettings>,
        carrier_stun: Vec<String>,
        supplementary_stun: Vec<SocketAddr>,
    ) -> Result<IceServers, Error> {
        // A report may go for each session the server asked one of (`report_path`).
        let punch = punch.unwrap_or_default();
        if punch.reports {
            self.report_credits = (self.report_credits + 1).min(4);
        }
        let server = |access: TurnAccess| -> Result<TurnServer, Error> {
            Ok(TurnServer {
                address: resolve(&access.address)?,
                username: access.username,
                password: access.password,
                name: access.name,
                tcp: access.tcp && relay_rtt::over_tcp(),
            })
        };
        // The relays' names, for the viewer's choice of relay server (a server before its list names only
        // these).
        self.learn_relays(turn.iter().chain(&backups).map(|access| NamedRelay {
            name: access.name.clone(),
            address: access.address.clone(),
            tcp: access.tcp,
        }));
        let turn = match turn {
            Some(access) => Some(server(access)?),
            None => None,
        };
        // A backup whose name does not resolve is left out, not the session.
        let backups = backups.into_iter().filter_map(|a| server(a).ok()).collect();
        let stun = match stun {
            Some(address) => Some(resolve(&address)?),
            None => None,
        };
        // One whose name does not resolve is left out, as a backup relay is.
        let carrier_stun = carrier_stun
            .iter()
            .filter_map(|address| resolve(address).ok())
            .collect();
        Ok(IceServers {
            stun,
            turn,
            backups,
            punch,
            carrier_stun,
            supplementary_stun,
        })
    }
}

/// Connects to `server` (straight out of this PC's network card, each of its addresses in turn) and opens TLS with
/// `pin` and the WebSocket: the socket, the way it went (for the reports), and this PC's address on it.
fn reach(server: &str, pin: &str) -> Result<(tls::Socket, Vec<String>, IpAddr), Error> {
    // By name too past a proxy's made-up addresses (resolve_server), each address in turn.
    let addresses = queqiao_transport::resolve_server(server)?;
    let mut failures = Vec::new();
    let mut connected = None;
    for address in addresses {
        // Straight out of this PC's network card, past a proxy's TUN adapter, for a server on the internet.
        let (tcp, tried) =
            queqiao_transport::connect_direct_noted(address, Duration::from_secs(10));
        match tcp {
            Ok(tcp) => {
                // The way it went, after any address that did not answer first.
                let mut route = failures.clone();
                route.extend(tried);
                connected = Some((tcp, route));
                break;
            }
            Err(e) => failures.push(format!("{address}: {e} ({})", tried.join("; "))),
        }
    }
    let (tcp, route) = connected
        .ok_or_else(|| Error(format!("cannot reach {server}: {}", failures.join("; "))))?;
    tcp.set_nodelay(true)?;
    let local_ip = tcp.local_addr()?.ip();
    let socket = tls::open(tcp, server, pin)?;
    Ok((socket, route, local_ip))
}

fn resolve(address: &str) -> Result<SocketAddr, Error> {
    queqiao_transport::resolve_server(address)?
        .into_iter()
        .find(SocketAddr::is_ipv4)
        .ok_or_else(|| Error(format!("no IPv4 address for {address}")))
}

#[cfg(test)]
mod session_helper_tests {
    use super::*;

    fn invitation() -> HelpGrant {
        HelpGrant {
            device: Device {
                id: "pc".into(),
                name: "Helper PC".into(),
                online: true,
                controllable: false,
                public_key: "key".into(),
                controlled_by: String::new(),
                platform: "windows".into(),
            },
            user: "owner".into(),
            received: Instant::now(),
            pending: true,
        }
    }

    #[test]
    fn same_account_help_does_not_become_device_control() {
        let ordinary = queqiao_transport::hello_body("viewer");
        let help = format!("{ordinary} help");
        assert_eq!(session_helper(None, true, &ordinary).unwrap(), None);
        assert!(session_helper(None, true, &help).is_err());
        let mut grant = invitation();
        // New viewers mark both the first session and a reconnect.
        for _ in 0..2 {
            assert_eq!(
                session_helper(Some(&mut grant), true, &help)
                    .unwrap()
                    .as_deref(),
                Some("owner")
            );
        }
        assert_eq!(
            session_helper(Some(&mut grant), true, &ordinary).unwrap(),
            None
        );
        grant.received -= HELP_GRANT_LIFETIME;
        assert!(session_helper(Some(&mut grant), true, &help).is_err());
    }

    #[test]
    fn legacy_viewer_uses_the_grant_once_then_returns_to_the_device_list() {
        let hello = queqiao_transport::hello_body("viewer");
        let mut grant = invitation();
        assert_eq!(
            session_helper(Some(&mut grant), true, &hello)
                .unwrap()
                .as_deref(),
            Some("owner")
        );
        assert_eq!(
            session_helper(Some(&mut grant), true, &hello).unwrap(),
            None
        );
        assert_eq!(
            session_helper(Some(&mut grant), false, &hello)
                .unwrap()
                .as_deref(),
            Some("owner")
        );
        assert!(session_helper(None, false, &hello).is_err());
        grant.received -= HELP_GRANT_LIFETIME;
        assert!(session_helper(Some(&mut grant), false, &hello).is_err());
    }
}

#[cfg(test)]
mod belongs_elsewhere_tests {
    #[test]
    fn both_of_the_servers_answers_are_known() {
        // A login (store.rs), and a new account on this device (hub.rs).
        assert!(super::belongs_elsewhere(
            "this device belongs to another account"
        ));
        assert!(super::belongs_elsewhere(
            "this device belongs to another account: remove it there first (More... in that account's device list)"
        ));
        assert!(!super::belongs_elsewhere("wrong user name or password"));
    }

    #[test]
    fn the_servers_login_refusals_are_told_in_the_persons_words() {
        use queqiao_core::text::{is_known, tr, trf};
        assert_eq!(
            super::login_refusal_text("wrong user name or password"),
            tr("Wrong user name or password.")
        );
        assert_eq!(
            super::login_refusal_text("too many failed logins: try again in 12 minutes"),
            trf(
                "Too many failed logins: try again in {minutes} minutes.",
                &[("minutes", "12")]
            )
        );
        assert_eq!(
            super::login_refusal_text(
                "this account has 64 devices, the most it may have: remove one first"
            ),
            tr("This account has as many devices as it may have: remove one of them first.")
        );
        // What it does not know is shown as it came.
        assert_eq!(
            super::login_refusal_text("something else"),
            "something else"
        );
        // Each in Chinese too.
        for text in [
            "Wrong user name or password.",
            "Too many failed logins: try again in {minutes} minutes.",
            "Too many new accounts from this network: try again in {minutes} minutes.",
            "That user name is taken.",
            "This account has as many devices as it may have: remove one of them first.",
        ] {
            assert!(is_known(text), "{text}");
        }
    }

    #[test]
    fn typed_user_names_lose_spaces_and_full_width_forms() {
        assert_eq!(super::typed_user_name("alice"), "alice");
        // A phone keyboard's space after a suggested word; a Chinese input method's full-width mode and its space.
        assert_eq!(super::typed_user_name(" alice "), "alice");
        assert_eq!(super::typed_user_name("\u{FF21}\u{FF22}\u{FF23}"), "ABC");
        assert_eq!(
            super::typed_user_name("\u{3000}user_1\u{FF0E}22\u{3000}"),
            "user_1.22"
        );
        // Inside a name nothing changes (the server refuses what is not a name).
        assert_eq!(super::typed_user_name("a b"), "a b");
    }

    #[test]
    fn a_viewer_names_one_instance_while_it_runs_and_an_agent_none() {
        use queqiao_core::account::{MAX_INSTANCE, Role};
        let first = super::instance(Role::Viewer);
        // As the server takes it: letters, digits or dashes, MAX_INSTANCE at most.
        assert!(!first.is_empty() && first.len() <= MAX_INSTANCE, "{first}");
        assert!(first.chars().all(|c| c.is_ascii_hexdigit()), "{first}");
        // Each login of this program (a reconnect, a move to another network) names the same one, from any thread.
        assert_eq!(super::instance(Role::Viewer), first);
        let elsewhere = std::thread::spawn(|| super::instance(Role::Viewer))
            .join()
            .unwrap();
        assert_eq!(elsewhere, first);
        assert!(super::instance(Role::Agent).is_empty());
    }

    #[test]
    fn this_build_names_a_platform_the_server_keeps() {
        let built = super::built_for();
        assert!(queqiao_core::account::PLATFORMS.contains(&built), "{built}");
        // A desktop build is no phone (the tests run on the PCs); a HarmonyOS build is one.
        #[cfg(all(
            any(windows, target_os = "linux", target_os = "macos"),
            not(target_env = "ohos")
        ))]
        assert!(!queqiao_core::account::PHONE_PLATFORMS.contains(&built));
        #[cfg(any(target_os = "android", target_os = "ios", target_env = "ohos"))]
        assert!(queqiao_core::account::PHONE_PLATFORMS.contains(&built));
        // Without the test switch, the platform it was built for.
        if queqiao_core::forced("platform").is_none() {
            assert_eq!(super::platform(), built);
        }
    }
}
