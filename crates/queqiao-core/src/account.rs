//! Messages between a device (agent or viewer) and queqiao-server, as JSON over one TLS WebSocket.
//!
//! A connection starts with `Login` (user name and password) or `Resume` (a refresh token from an earlier
//! login); the server answers `Welcome`. After that the server pushes the account's device list as it
//! changes, and forwards `Signal`s between the account's own devices (the WebRTC offer and answer of a
//! session), and between two devices of different accounts only after a help code was given (`RequestHelp`).
//! Every PC on an account can be both agent (controlled) and viewer (controlling); a phone (Android, iOS) only
//! controls, so device lists leave it out ([`Device::is_phone`], from the platform its programs name at login).
//!
//! Each device has its own Ed25519 key; the server publishes the public keys in the device list, and every
//! signal carries the sender's signature over [`signed_bytes`], which the receiving device checks against the
//! key it pinned for the sender. So the server can route sessions but cannot change what they agree on (the
//! DTLS fingerprints in the offer and answer).

use serde::{Deserialize, Serialize};

/// Which program a connection comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Agent,
    Viewer,
}

/// One device of the account, as the device list shows it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Device {
    pub id: String,
    pub name: String,
    /// Its agent is connected: it can be controlled now.
    pub controllable: bool,
    /// Any of its programs is connected.
    pub online: bool,
    /// The device's Ed25519 public key, hex (64 characters).
    pub public_key: String,
    /// The device controlling it now (its name, as its agent reported it); empty when nobody does. One device
    /// controls a PC at a time (the user, 2026-11-26): others see it, and taking control ends that one's
    /// session. Empty from servers before it.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub controlled_by: String,
    /// What it runs on, as its programs said at their last login ([`PLATFORMS`]); empty when unknown (from servers
    /// before it, or a device that has not logged in since).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub platform: String,
}

/// The platforms a program names at login (`ClientMessage::Login`'s `platform`): a server stores no other word.
/// "harmonyos": Huawei's HarmonyOS NEXT (the phone app in mobile/harmony; Rust calls it `target_os = "linux"` with
/// `target_env = "ohos"`). A server from before it stores nothing for that word, so such a phone is listed as a PC there
/// until the server is updated.
pub const PLATFORMS: [&str; 6] = ["windows", "linux", "macos", "android", "ios", "harmonyos"];

/// The platforms of phones and tablets: they control PCs, but are never controlled (the user, 2026-11-29: "Android and
/// iOS prohibits being controlled. Their device names shouldnt appear on pc's device list"). HarmonyOS alike, every
/// HarmonyOS device, phone, tablet or PC (the user, 2026-11-30: "Harmony OS only controls and prohibits being
/// controlled").
pub const PHONE_PLATFORMS: [&str; 3] = ["android", "ios", "harmonyos"];

impl Device {
    /// A phone or tablet (Android, iOS), or any HarmonyOS device, which nobody can control: every device list leaves
    /// it out (the desktop viewer's, the agent's main window, the phone apps'). An unknown platform counts as a PC, so
    /// a device list from an earlier server, or a device that has not logged in since, shows as before.
    pub fn is_phone(&self) -> bool {
        PHONE_PLATFORMS.contains(&self.platform.as_str())
    }
}

/// What a server can do beyond the first protocol, listed in `Welcome` (programs send those messages only to a
/// server that names them).
/// `GetIceServers::prefer` from a viewer whose relay choice is automatic, and from its agent following it back there: a
/// relay chosen before for the pair is forgotten (the server keeps a pair's order a while, so that both ends get the
/// same, a chosen relay first in it), and the relays ranked again. Before, a session whose viewer went back to
/// automatic stayed on the relay chosen (2026-12-02: Hong Kong 2, Beijing being nearer). A server before it takes it for
/// an address no relay has: nothing changes there.
pub const AUTOMATIC_RELAY: &str = "auto";

pub mod features {
    /// The primary's Welcome lists only standby endpoints approved by its administrator.
    pub const APPROVED_STANDBYS: &str = "approved_standbys";
    /// `ControlState` and `EndControl`; the device list's `controlled_by`.
    pub const CONTROL_STATE: &str = "control_state";
    /// `Login` with `create`: a new name makes the account.
    pub const LOGIN_OR_CREATE: &str = "login_or_create";
    /// Several relays (the user, 2026-11-26: spread the relayed traffic over the servers): `Welcome` lists them for
    /// `RelayRtts`, `GetIceServers` names the session's other device, and `IceServers` carries `backups`.
    pub const RELAYS: &str = "relays";
    pub const RELAY_QUALITY: &str = "relay_quality";
    /// Punching set by the server (`IceServers::punch`), and the sessions' anonymous path reports (`PathReport`) when it
    /// asks for them.
    pub const PUNCH: &str = "punch";
    /// The update feed's signed manifests (`GetUpdate`, `Update`): where the programs look when the feed in the
    /// repository cannot be reached (the user, 2026-11-29: the feed out of the release, the account server as the
    /// fallback).
    pub const UPDATES: &str = "updates";
    /// `GetRelays` and its answer `Relays`: the relays now, for a program to measure again (2026-12-01: measured only
    /// at login, a program that logged in while relays were rejoining kept gaps for hours, which the ranking counted
    /// as far away).
    pub const RELAY_LIST: &str = "relay_list";
    /// A viewer's logins name its instance (`ClientMessage::Login`'s `instance`): several viewers of one PC are online at
    /// once, each with its own sessions' signals (2026-12-05: a second viewer on a PC took the first one's place, and
    /// got its sessions' answers).
    pub const VIEWER_INSTANCES: &str = "viewer_instances";
}

/// The update manifests an account server may hand out (`ClientMessage::GetUpdate`): Windows', the .deb's, the .rpm's
/// and the macOS .pkg's, as queqiao-update names them.
pub const UPDATE_MANIFESTS: [&str; 4] = [
    "queqiao-update.json",
    "queqiao-update-deb.json",
    "queqiao-update-rpm.json",
    "queqiao-update-pkg.json",
];

/// The longest instance a login names (`ClientMessage::Login`'s `instance`): letters, digits and dashes. A server takes a
/// longer one, or one with other characters, as none.
pub const MAX_INSTANCE: usize = 64;

/// A standby account server that keeps a live copy of the accounts: where a program connects when the account server
/// cannot be reached, and its certificate's SHA-256 (the account server, whose certificate is pinned, vouches for it).
/// It takes logins only once it has been made the account server (`queqiao-server serve` on its copy).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Standby {
    /// host:port (TCP) of its accounts.
    pub server: String,
    pub pin: String,
}

/// Punching as the account server's operator set it (`ServerMessage::IceServers`), for each session: the
/// server switches it, so a change needs no new program.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PunchSettings {
    /// Punching at all (off: ICE alone).
    pub enabled: bool,
    /// The most rounds a relayed session punches (0: rounds for as long as it is relayed).
    #[serde(default)]
    pub rounds: u32,
    /// The server collects the sessions' anonymous path reports (`ClientMessage::PathReport`).
    #[serde(default)]
    pub reports: bool,
}

impl Default for PunchSettings {
    /// A server before `features::PUNCH`: punching on, no limit, no reports.
    fn default() -> PunchSettings {
        PunchSettings {
            enabled: true,
            rounds: 0,
            reports: false,
        }
    }
}

/// How one session's path went, anonymous: the NAT kinds of the two sides (`punch` classification: "open", "cone",
/// "linear", "pool", "random", "unknown", or "none" where there was none), whether it went direct, how (which candidates), and
/// how long that took. No address, port, device, account or time of day goes in it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PathReport {
    pub local_nat: String,
    pub remote_nat: String,
    pub direct: bool,
    /// "ice" (the candidates ICE gathered), "punch" (an address punching found), "punch-socket" (one of punching's
    /// own sockets), "relay" (never direct within the first minute).
    pub method: String,
    /// From the session's start to its first direct path (0 when relayed).
    pub ms: u32,
}

impl PathReport {
    /// The NAT kinds and methods a report may name (anything else is refused by the server).
    pub const NATS: [&'static str; 7] = ["open", "cone", "linear", "pool", "random", "unknown", "none"];
    pub const METHODS: [&'static str; 4] = ["ice", "punch", "punch-socket", "relay"];

    /// Within the fixed words and bounds.
    pub fn valid(&self) -> bool {
        PathReport::NATS.contains(&self.local_nat.as_str())
            && PathReport::NATS.contains(&self.remote_nat.as_str())
            && PathReport::METHODS.contains(&self.method.as_str())
            && self.direct == (self.method != "relay")
            && self.ms <= 600_000
    }
}

/// How long a STUN check to one relay took from this device (`ClientMessage::RelayRtts`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RelayRtt {
    /// The relay's STUN address as `Welcome` listed it.
    pub relay: String,
    /// Typical round trip in the UI. On the wire this may already include the probe penalty.
    pub ms: u32,
    /// Additional ranking cost from slow and unanswered probes on the same transport.
    #[serde(default, skip_serializing_if = "is_zero_cost")]
    pub penalty_ms: u32,
}

fn is_zero_cost(cost: &u32) -> bool {
    *cost == 0
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientMessage {
    Login {
        user: String,
        password: String,
        device_id: String,
        device_name: String,
        role: Role,
        /// The device's Ed25519 public key, hex. A password login may register a new key (a reinstalled
        /// device); a resume may not change it.
        public_key: String,
        /// A tag of the PC this program runs on (a salted hash of its machine id, not the id itself): a password
        /// login from a PC reinstalled under a new device id replaces the account's earlier device of the same PC
        /// and name (it stayed in the list, offline, 2026-11-26). Empty from programs before it.
        #[serde(default, skip_serializing_if = "String::is_empty")]
        machine: String,
        /// One form for both (the user, 2026-11-26): a name the server does not know makes a new account with this
        /// password, on a server that takes new accounts (`features::LOGIN_OR_CREATE`); a known name logs in as ever.
        /// Earlier servers ignore it (a new name is then refused as a wrong login).
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        create: bool,
        /// What this program runs on (one of [`PLATFORMS`]): the server keeps it with the device, and device lists
        /// leave phones out (`Device::is_phone`). Empty from programs before it (the server keeps what it had).
        #[serde(default, skip_serializing_if = "String::is_empty")]
        platform: String,
        /// A viewer's: the running program's own random id ([`MAX_INSTANCE`] letters, digits or dashes at most), the
        /// same in each of its logins while it runs. The server keeps a connection per instance, so several viewers of
        /// one PC are online at once (each logged in again takes only its own earlier connection's place), and a
        /// session's signals go to the viewer that started it. Empty from an agent and from programs before it (one
        /// viewer per device, as before); servers before it ignore it (serde's default) and keep one viewer per
        /// device.
        #[serde(default, skip_serializing_if = "String::is_empty")]
        instance: String,
    },
    Resume {
        refresh_token: String,
        device_id: String,
        device_name: String,
        role: Role,
        public_key: String,
        /// As `Login`'s: a device registered before it gets its platform at its next start.
        #[serde(default, skip_serializing_if = "String::is_empty")]
        platform: String,
        /// As `Login`'s.
        #[serde(default, skip_serializing_if = "String::is_empty")]
        instance: String,
    },
    /// A new account (only on a server that takes new accounts), then logged in as with `Login`.
    Register {
        user: String,
        password: String,
        device_id: String,
        device_name: String,
        role: Role,
        public_key: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        machine: String,
        /// As `Login`'s (a `Login` with `create` for a new name becomes a `Register` on the server).
        #[serde(default, skip_serializing_if = "String::is_empty")]
        platform: String,
        /// As `Login`'s.
        #[serde(default, skip_serializing_if = "String::is_empty")]
        instance: String,
    },
    /// Forward to the program `to_role` on device `to` (same account only).
    Signal {
        to: String,
        to_role: Role,
        session: String,
        kind: String,
        body: String,
        /// The sender's Ed25519 signature over [`signed_bytes`], hex.
        signature: String,
    },
    /// Revoke this device's refresh token: the next start needs the password again.
    Logout,
    /// The STUN and TURN servers for a session, with fresh relay credentials. `peer`: the session's other device
    /// (its id), so that both ends get the same relay, the one nearest to both (only to a server with
    /// `features::RELAYS`; without it the message is as before).
    GetIceServers {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        peer: Option<String>,
        /// Legacy viewers could request a trial. New servers decline all live rechecks.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        verify_backup: bool,
        /// Kept to correlate an empty reply with a legacy in-session recheck.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        recheck: Option<(std::net::IpAddr, u64)>,
        /// The relay at this IP address, or with this name, first, if the server hands it out: the viewer's choice of
        /// relay server (the user, 2026-11-29), or the test switch `QUEQIAO_FORCE=relay:<name or IP>`. Servers before
        /// names match only the address.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        prefer: Option<String>,
        /// This program reaches relays over TCP (as `RelayRtts::tcp`, which may come only later after a login).
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        tcp: bool,
    },
    /// The relays now (only to a server with `features::RELAY_LIST`; answered with `Relays`): measured again 30 s after
    /// the login and periodically thereafter.
    GetRelays,
    /// The agent reports delivery or the viewer reports received picture quality on its assigned relay.
    RelayQuality {
        peer: String,
        relay: std::net::IpAddr,
        kbps: u32,
        constrained: bool,
    },
    /// How far each relay of `Welcome`'s list is from this device (only to a server with `features::RELAYS`). `tcp`:
    /// this program reaches relays over TCP (TURN over TCP) and measured those `NamedRelay::tcp` marks so; only such
    /// programs are given those relays, and only for sessions with another such program. Such a program says so at
    /// once after logging in (no round trips yet), then sends the round trips. False from programs before it.
    RelayRtts {
        rtts: Vec<RelayRtt>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        tcp: bool,
    },
    /// Viewer: how one session's path went, anonymous (no address, device or account goes in it, and the server keeps
    /// only counts by day). Only to a server whose `IceServers` asked for them (`PunchSettings::reports`), at most
    /// once per `IceServers` it gave.
    PathReport { report: PathReport },
    /// Remove a device of this account: its saved logins end and it is disconnected.
    RemoveDevice { device_id: String },
    /// Give a device of this account a name of the account's (kept by the server, shown instead of the device's
    /// own; an empty one gives it its own back). Every device list of the account follows (`Devices`); a server
    /// from before it answers with an `Error`.
    RenameDevice { device_id: String, name: String },
    /// Check the account's current password, changing nothing: Settings > Change password asks for the new one only
    /// when it is right. Counts as a login try, as `ChangePassword` does. Answered by `PasswordChecked` or an `Error`;
    /// a server from before it answers with an `Error` ("bad message").
    CheckPassword { password: String },
    /// Change the account's password: every saved login of the account ends and the account's other
    /// connections are closed; this connection gets a new refresh token (`PasswordChanged`).
    ChangePassword {
        old_password: String,
        new_password: String,
    },
    /// Agent: someone of another account may help, with this code (once). Answered by `HelpOpen`; a new code
    /// replaces the old one.
    OpenHelp { code: String },
    /// Agent: no more help requests.
    CloseHelp,
    /// Agent: a new help ID for this device (the old one stops working at once). While help is open, answered by
    /// `HelpOpen` with the new ID.
    RefreshHelpId,
    /// Viewer: help the device with this help ID, with the code its person read out (empty: ask the person to
    /// allow it). Answered by `HelpGranted` (the device to start a session with) or an error.
    RequestHelp { help_id: String, code: String },
    /// Agent: the person's answer to `HelpAsked`.
    HelpAnswer { request: u64, allow: bool },
    /// Agent: this PC's network cards (MAC addresses, "AA-BB-CC-DD-EE-FF"), for Wake-on-LAN.
    DeviceInfo { macs: Vec<String> },
    /// Wake a device of this account that is offline, through another device of the account on its network.
    Wake { device_id: String },
    /// Agent: the device controlling it now (its name), empty when the session ended; the account's device list shows
    /// it (`Device::controlled_by`). Only to a server with `features::CONTROL_STATE`.
    ControlState { controller: String },
    /// End the session controlling the account's device `device_id` (its banner's "Disconnect"): the server tells
    /// that device's agent (`ServerMessage::EndControl`). Only to a server with `features::CONTROL_STATE`.
    EndControl { device_id: String },
    /// The update manifest `name` (one of [`UPDATE_MANIFESTS`]) and its signature, as the account server keeps them
    /// (`ServerMessage::Update`): when the feed in the repository cannot be reached. Only to a server with
    /// `features::UPDATES`; at most one a minute.
    GetUpdate { name: String },
}

/// A relay the account server hands out, by the name it gives it ("los-angeles-1") and where it is (host:port, UDP).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NamedRelay {
    pub name: String,
    pub address: String,
    /// Reached over TCP (`TurnAccess::tcp`): a program that can measures it so (`RelayRtts`). False from servers
    /// before it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub tcp: bool,
}

impl NamedRelay {
    /// The order shown in desktop and phone menus. Never applied to a session's TURN candidates.
    pub fn sort_for_display(relays: &mut [Self]) {
        relays.sort_by_cached_key(|relay| relay_list_order(&relay.name));
    }
}

/// Public name used in menus, TURN descriptions and older clients that display names verbatim.
/// Enrollment and failover continue to identify the relay by its original ASCII name.
pub fn relay_public_name(name: &str) -> &str {
    if name.eq_ignore_ascii_case("beijing-4") {
        "北京4"
    } else if name.eq_ignore_ascii_case("guangzhou-2") {
        "广州2"
    } else if name.eq_ignore_ascii_case("guangzhou-3") {
        "广州3"
    } else if name.eq_ignore_ascii_case("wuhan-2") {
        "武汉2"
    } else if name.eq_ignore_ascii_case("heyuan") {
        "河源"
    } else if name.eq_ignore_ascii_case("wulanchabu") {
        "乌兰察布"
    } else {
        name
    }
}

/// Match a saved relay selection with either spelling advertised by the account server.
pub fn same_relay_name(left: &str, right: &str) -> bool {
    relay_public_name(left).eq_ignore_ascii_case(relay_public_name(right))
}

/// Mainland cities in the README's order, then other mainland cities, Hong Kong and finally overseas by name.
/// The server's list and status and the clients' menus use the same key, including for relays learned later.
pub fn relay_list_order(name: &str) -> (usize, String, Option<u64>) {
    const LISTED_FIRST: [(&str, &str); 14] = [
        ("beijing", "北京"),
        ("shanghai", "上海"),
        ("guangzhou", "广州"),
        ("chengdu", "成都"),
        ("shenzhen", "深圳"),
        ("chongqing", "重庆"),
        ("hangzhou", "杭州"),
        ("nanjing", "南京"),
        ("wuhan", "武汉"),
        ("xian", "西安"),
        ("qingdao", "青岛"),
        ("heyuan", "河源"),
        ("wulanchabu", "乌兰察布"),
        ("hong-kong", "香港"),
    ];
    let mut place = name.to_ascii_lowercase().replace(['_', ' '], "-");
    // Keep the unnumbered relay first and compare suffixes as numbers (2 before 10).
    let city = place.trim_end_matches(|c: char| c.is_ascii_digit());
    let number = place[city.len()..].parse::<u64>().ok().filter(|_| !city.is_empty());
    if number.is_some() {
        place.truncate(city.trim_end_matches('-').len());
    }
    if let Some((rank, &(id, _))) = LISTED_FIRST
        .iter()
        .enumerate()
        .find(|(_, (id, chinese))| place == *id || place == *chinese)
    {
        (rank, id.to_owned(), number)
    } else {
        (LISTED_FIRST.len(), place, number)
    }
}

/// Relay access for one device: TURN long-term credentials that the server's TURN part accepts for new
/// allocations until `expires` (Unix seconds); an allocation made in time lives on while it is refreshed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnAccess {
    /// host:port of the TURN server (UDP).
    pub address: String,
    pub username: String,
    pub password: String,
    pub expires: u64,
    /// The relay's name, for the session window to show where the session goes ("shanghai"); none from servers
    /// before it.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    /// Reach this relay over TCP (TURN over TCP, RFC 8656), not UDP: a relay whose provider sends UDP from it by a
    /// slower route (`queqiao-server relay --prefer-tcp`). Only to programs that said they can (`RelayRtts::tcp`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub tcp: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerMessage {
    Welcome {
        user: String,
        device_id: String,
        /// A new refresh token after a password login (keep it; the old one, if any, is replaced).
        refresh_token: Option<String>,
        devices: Vec<Device>,
        /// What this server can do beyond the first protocol (`features`); none from servers before it.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        features: Vec<String>,
        /// This login made the account (`Login` with `create` and a new name): the person is told, so a mistyped
        /// name is noticed.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        created: bool,
        /// The relays' STUN addresses (host:port, UDP), for the device to measure (`RelayRtts`); none from servers
        /// before `features::RELAYS`.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        relays: Vec<String>,
        /// The relays with a name, by name: the viewer offers them as its choice of relay server (the user,
        /// 2026-11-29); none from servers before it (a viewer then knows the names its sessions were given).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        named_relays: Vec<NamedRelay>,
        /// The standby account servers, for when this one cannot be reached (the program keeps them with its login).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        standbys: Vec<Standby>,
    },
    Devices {
        devices: Vec<Device>,
    },
    Signal {
        from: String,
        from_name: String,
        from_role: Role,
        session: String,
        kind: String,
        body: String,
        signature: String,
    },
    Error {
        message: String,
    },
    IceServers {
        /// Correlates the empty response to a legacy relay recheck.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        check_id: Option<u64>,
        /// host:port of a STUN server (UDP), if any.
        stun: Option<String>,
        /// The relay to use.
        turn: Option<Box<TurnAccess>>,
        /// Other relays in order, for when `turn` does not answer.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        backups: Vec<TurnAccess>,
        /// Punching as the server's operator set it (`queqiao-server punch`); none from servers before
        /// `features::PUNCH` (punching on, no reports).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        punch: Option<PunchSettings>,
        /// host:port of STUN servers on one carrier's addresses each (China Telecom, Unicom or Mobile only), as the
        /// server's operator set them (`queqiao-server carrier-stun`); none from servers before. A PC on several lines
        /// whose router picks the line by the destination's carrier shows each its address on that carrier's line,
        /// which the relays (on every carrier's routes at once) never see.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        carrier_stun: Vec<String>,
    },
    /// Something the person should know.
    Notice {
        message: String,
    },
    /// The answer to `GetRelays`: as `Welcome`'s `relays` and `named_relays`, now.
    Relays {
        relays: Vec<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        named_relays: Vec<NamedRelay>,
        /// Measured forwarding bandwidth as a percentage of configured capacity, by relay address.
        /// Omitted where no capacity or no recent report is available.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        bandwidth_pct: Vec<(String, u16)>,
    },
    /// A device the account has not had logged in to it (each device words this in its own language).
    DeviceJoined {
        name: String,
    },
    /// A device of the account logged in with a new key (its identity changed: a password login may do that).
    DeviceKeyChanged {
        name: String,
    },
    /// The answer to `CheckPassword`: the password is the account's current one.
    PasswordChecked,
    /// The password was changed: keep this refresh token (all earlier ones were revoked).
    PasswordChanged {
        refresh_token: String,
    },
    /// To an agent: help requests are open; the person gives `help_id` and the code to whoever helps.
    HelpOpen {
        help_id: String,
    },
    /// To an agent: help requests are closed (e.g. too many wrong codes were tried).
    HelpClosed {
        reason: String,
    },
    /// To an agent: `device` of account `user` gave the right code; its session request may follow (the code
    /// is used up). Its key is in `device`.
    HelpRequested {
        device: Device,
        user: String,
    },
    /// To an agent taking help requests: `device` of account `user` asks to help without a code; answer with
    /// `HelpAnswer`.
    HelpAsked {
        request: u64,
        device: Device,
        user: String,
    },
    /// To a viewer: the code was right; `device` (of another account) may be asked for a session now.
    HelpGranted {
        device: Device,
    },
    /// To an agent: send Wake-on-LAN magic packets for `macs` (the account's offline device `name`, on this
    /// agent's network).
    WakeRequest {
        name: String,
        macs: Vec<String>,
    },
    /// To an agent: `by`, a device of the account, ended the session controlling this PC (`ClientMessage::EndControl`).
    EndControl {
        by: String,
    },
    /// The update manifest `name` asked for (`ClientMessage::GetUpdate`): its exact text and its signature (hex),
    /// both empty when the server keeps none. The program checks the signature itself: the server is only a copy.
    Update {
        name: String,
        manifest: String,
        signature: String,
    },
}

/// What a signal's signature covers: a fixed label, the session, the kind, sender and receiver (device ids and
/// programs) and the body, each on its own line (the label and the ids have no newlines; the body comes last).
pub fn signed_bytes(
    session: &str,
    kind: &str,
    from: &str,
    from_role: Role,
    to: &str,
    to_role: Role,
    body: &str,
) -> Vec<u8> {
    let role = |role: Role| match role {
        Role::Agent => "agent",
        Role::Viewer => "viewer",
    };
    format!(
        "queqiao-signal-v1\n{session}\n{kind}\n{from}\n{}\n{to}\n{}\n{body}",
        role(from_role),
        role(to_role)
    )
    .into_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relay_menu_groups_places_and_keeps_numbered_relays_with_their_addresses() {
        let expected = [
            "beijing",
            "beijing-2",
            "beijing-3",
            "北京4",
            "Beijing 10",
            "shanghai",
            "guangzhou",
            "广州2",
            "广州3",
            "chengdu",
            "wuhan",
            "武汉2",
            "河源",
            "hong-kong",
            "hong_kong-2",
            "los-angeles-1",
            "los-angeles-2",
            "tokyo",
        ]
        .map(|name| NamedRelay {
            name: name.into(),
            address: format!("{name}.example:3478"),
            tcp: name.ends_with('2'),
        });
        // In the old A-Z menu Shanghai and Wuhan followed Los Angeles.
        let mut relays = expected.clone();
        relays.sort_by(|a, b| a.name.cmp(&b.name));
        NamedRelay::sort_for_display(&mut relays);
        assert_eq!(relays, expected);
    }

    #[test]
    fn messages_round_trip_as_tagged_json() {
        let message = ClientMessage::Signal {
            to: "d1".into(),
            to_role: Role::Agent,
            session: "s".into(),
            kind: "offer".into(),
            body: "v=0".into(),
            signature: "00".into(),
        };
        let text = serde_json::to_string(&message).unwrap();
        assert!(text.contains("\"type\":\"signal\"") && text.contains("\"to_role\":\"agent\""));
        assert_eq!(
            serde_json::from_str::<ClientMessage>(&text).unwrap(),
            message
        );
        let welcome = ServerMessage::Welcome {
            user: "u".into(),
            device_id: "d".into(),
            refresh_token: None,
            devices: vec![],
            features: vec![],
            created: false,
            relays: vec!["198.51.100.7:3478".into()],
            named_relays: vec![NamedRelay {
                name: "beijing".into(),
                address: "198.51.100.7:3478".into(),
                tcp: false,
            }],
            standbys: vec![Standby {
                server: "198.51.100.8:47100".into(),
                pin: "ab".repeat(32),
            }],
        };
        let text = serde_json::to_string(&welcome).unwrap();
        assert_eq!(
            serde_json::from_str::<ServerMessage>(&text).unwrap(),
            welcome
        );
        // The update manifest keeps its exact bytes through the message (the signature is over them).
        let manifest = "{\n  \"version\": \"0.2.0\",\n  \"notes\": \"é \\\" ✓\"\n}";
        let update = ServerMessage::Update {
            name: UPDATE_MANIFESTS[0].into(),
            manifest: manifest.into(),
            signature: "ab".repeat(64),
        };
        let text = serde_json::to_string(&update).unwrap();
        assert!(text.contains("\"type\":\"update\""));
        match serde_json::from_str::<ServerMessage>(&text).unwrap() {
            ServerMessage::Update { manifest: back, .. } => {
                assert_eq!(back.as_bytes(), manifest.as_bytes())
            }
            other => panic!("{other:?}"),
        }
        let ask = ClientMessage::GetUpdate {
            name: UPDATE_MANIFESTS[1].into(),
        };
        let text = serde_json::to_string(&ask).unwrap();
        assert!(text.contains("\"type\":\"get_update\""));
        assert_eq!(serde_json::from_str::<ClientMessage>(&text).unwrap(), ask);
    }

    #[test]
    fn new_fields_stay_out_of_the_way_of_earlier_programs() {
        // An earlier server's Welcome and device (no features, no controller) read as none.
        let earlier = r#"{"type":"welcome","user":"u","device_id":"d","refresh_token":null,"devices":[{"id":"a","name":"PC","controllable":true,"online":true,"public_key":"00"}]}"#;
        match serde_json::from_str::<ServerMessage>(earlier).unwrap() {
            ServerMessage::Welcome {
                features,
                created,
                devices,
                ..
            } => {
                assert!(features.is_empty() && !created);
                assert!(devices[0].controlled_by.is_empty());
                assert!(devices[0].platform.is_empty() && !devices[0].is_phone());
            }
            other => panic!("{other:?}"),
        }
        // A login without `create` is written as before (an earlier server reads it the same).
        let login = ClientMessage::Login {
            user: "u".into(),
            password: "p".into(),
            device_id: "d".into(),
            device_name: "n".into(),
            role: Role::Viewer,
            public_key: "00".into(),
            machine: String::new(),
            create: false,
            platform: String::new(),
            instance: String::new(),
        };
        assert!(!serde_json::to_string(&login).unwrap().contains("create"));
        let control = ClientMessage::ControlState {
            controller: "Office PC".into(),
        };
        let text = serde_json::to_string(&control).unwrap();
        assert!(text.contains("\"type\":\"control_state\""));
        assert_eq!(
            serde_json::from_str::<ClientMessage>(&text).unwrap(),
            control
        );
    }

    #[test]
    fn relays_are_added_without_changing_what_earlier_programs_send_and_read() {
        // Without a peer, GetIceServers is the earlier message exactly, and the earlier message still reads.
        let plain = ClientMessage::GetIceServers {
            verify_backup: false,
            recheck: None,
            peer: None,
            prefer: None,
            tcp: false,
        };
        assert_eq!(
            serde_json::to_string(&plain).unwrap(),
            r#"{"type":"get_ice_servers"}"#
        );
        assert_eq!(
            serde_json::from_str::<ClientMessage>(r#"{"type":"get_ice_servers"}"#).unwrap(),
            plain
        );
        let named = ClientMessage::GetIceServers {
            verify_backup: false,
            recheck: None,
            peer: Some("d2".into()),
            prefer: Some("198.51.100.8".into()),
            tcp: true,
        };
        let text = serde_json::to_string(&named).unwrap();
        assert_eq!(serde_json::from_str::<ClientMessage>(&text).unwrap(), named);
        // An earlier server's IceServers has no backups; an earlier program reads a new one (it ignores them).
        let earlier = r#"{"type":"ice_servers","stun":"198.51.100.7:3478","turn":null}"#;
        match serde_json::from_str::<ServerMessage>(earlier).unwrap() {
            ServerMessage::IceServers {
                backups,
                punch,
                carrier_stun,
                ..
            } => assert!(backups.is_empty() && punch.is_none() && carrier_stun.is_empty()),
            other => panic!("{other:?}"),
        }
        let access = TurnAccess {
            address: "198.51.100.8:3478".into(),
            username: "1:2:d:agent".into(),
            password: "p".into(),
            expires: 1,
            name: "beijing".into(),
            tcp: false,
        };
        assert!(!serde_json::to_string(&access).unwrap().contains("tcp"));
        // Over TCP: said only then; a program before it reads the relay as any other.
        let over_tcp = TurnAccess {
            tcp: true,
            ..access.clone()
        };
        let text = serde_json::to_string(&over_tcp).unwrap();
        assert!(text.contains("\"tcp\":true"));
        assert_eq!(serde_json::from_str::<TurnAccess>(&text).unwrap(), over_tcp);
        let new = ServerMessage::IceServers {
            check_id: None,
            stun: Some("198.51.100.7:3478".into()),
            turn: Some(Box::new(access.clone())),
            backups: vec![access],
            punch: Some(PunchSettings {
                enabled: false,
                rounds: 2,
                reports: true,
            }),
            carrier_stun: Vec::new(),
        };
        let text = serde_json::to_string(&new).unwrap();
        assert!(text.contains("\"backups\""));
        // No carrier STUN servers: nothing said of them (the message is the earlier one).
        assert!(!text.contains("carrier_stun"));
        assert_eq!(serde_json::from_str::<ServerMessage>(&text).unwrap(), new);
        let carriers = ServerMessage::IceServers {
            check_id: None,
            stun: None,
            turn: None,
            backups: Vec::new(),
            punch: None,
            carrier_stun: vec!["198.51.100.9:3478".into(), "203.0.113.9:3478".into()],
        };
        let text = serde_json::to_string(&carriers).unwrap();
        assert!(text.contains(r#""carrier_stun":["198.51.100.9:3478","203.0.113.9:3478"]"#));
        assert_eq!(
            serde_json::from_str::<ServerMessage>(&text).unwrap(),
            carriers
        );
        let rtts = ClientMessage::RelayRtts {
            rtts: vec![RelayRtt {
                relay: "198.51.100.7:3478".into(),
                ms: 31,
                penalty_ms: 0,
            }],
            tcp: true,
        };
        let text = serde_json::to_string(&rtts).unwrap();
        assert!(text.contains("\"type\":\"relay_rtts\""));
        assert_eq!(serde_json::from_str::<ClientMessage>(&text).unwrap(), rtts);
        // From a program before it: no TCP.
        let before = r#"{"type":"relay_rtts","rtts":[]}"#;
        assert_eq!(
            serde_json::from_str::<ClientMessage>(before).unwrap(),
            ClientMessage::RelayRtts {
                rtts: vec![],
                tcp: false
            }
        );
    }

    #[test]
    fn platforms_go_with_logins_and_device_lists_and_stay_out_of_earlier_ones() {
        // Programs before it: their Login, Resume and Register read with no platform.
        let earlier_login = r#"{"type":"login","user":"u","password":"p","device_id":"d","device_name":"n","role":"viewer","public_key":"00"}"#;
        let earlier_resume = r#"{"type":"resume","refresh_token":"t","device_id":"d","device_name":"n","role":"agent","public_key":"00"}"#;
        let earlier_register = r#"{"type":"register","user":"u","password":"p","device_id":"d","device_name":"n","role":"viewer","public_key":"00"}"#;
        for text in [earlier_login, earlier_resume, earlier_register] {
            match serde_json::from_str::<ClientMessage>(text).unwrap() {
                ClientMessage::Login { platform, .. }
                | ClientMessage::Resume { platform, .. }
                | ClientMessage::Register { platform, .. } => assert!(platform.is_empty()),
                other => panic!("{other:?}"),
            }
        }
        // Without one, each is written as before (an earlier server reads it the same).
        let resume = ClientMessage::Resume {
            refresh_token: "t".into(),
            device_id: "d".into(),
            device_name: "n".into(),
            role: Role::Agent,
            public_key: "00".into(),
            platform: String::new(),
            instance: String::new(),
        };
        assert_eq!(serde_json::to_string(&resume).unwrap(), earlier_resume);
        // With one, it goes there and back; an earlier server ignores the field (serde's default).
        let login = ClientMessage::Login {
            user: "u".into(),
            password: "p".into(),
            device_id: "d".into(),
            device_name: "n".into(),
            role: Role::Viewer,
            public_key: "00".into(),
            machine: String::new(),
            create: true,
            platform: "android".into(),
            instance: String::new(),
        };
        let text = serde_json::to_string(&login).unwrap();
        assert!(text.contains("\"platform\":\"android\""), "{text}");
        assert_eq!(serde_json::from_str::<ClientMessage>(&text).unwrap(), login);
        let register = ClientMessage::Register {
            user: "u".into(),
            password: "p".into(),
            device_id: "d".into(),
            device_name: "n".into(),
            role: Role::Viewer,
            public_key: "00".into(),
            machine: String::new(),
            platform: "ios".into(),
            instance: String::new(),
        };
        let text = serde_json::to_string(&register).unwrap();
        assert_eq!(
            serde_json::from_str::<ClientMessage>(&text).unwrap(),
            register
        );
        // A device list: the platform when known, nothing written when not.
        let mut device = Device {
            id: "a".into(),
            name: "Phone".into(),
            controllable: false,
            online: true,
            public_key: "00".into(),
            controlled_by: String::new(),
            platform: String::new(),
        };
        assert!(!serde_json::to_string(&device).unwrap().contains("platform"));
        device.platform = "ios".into();
        let devices = ServerMessage::Devices {
            devices: vec![device.clone()],
        };
        let text = serde_json::to_string(&devices).unwrap();
        assert!(text.contains("\"platform\":\"ios\""), "{text}");
        assert_eq!(
            serde_json::from_str::<ServerMessage>(&text).unwrap(),
            devices
        );
    }

    #[test]
    fn a_viewer_instance_goes_with_logins_and_stays_out_of_earlier_ones() {
        // Programs before it (and agents): their Login, Resume and Register read with no instance, and are written as
        // before without one.
        let earlier_login = r#"{"type":"login","user":"u","password":"p","device_id":"d","device_name":"n","role":"viewer","public_key":"00"}"#;
        let earlier_resume = r#"{"type":"resume","refresh_token":"t","device_id":"d","device_name":"n","role":"viewer","public_key":"00"}"#;
        let earlier_register = r#"{"type":"register","user":"u","password":"p","device_id":"d","device_name":"n","role":"viewer","public_key":"00"}"#;
        for text in [earlier_login, earlier_resume, earlier_register] {
            let message = serde_json::from_str::<ClientMessage>(text).unwrap();
            match &message {
                ClientMessage::Login { instance, .. }
                | ClientMessage::Resume { instance, .. }
                | ClientMessage::Register { instance, .. } => assert!(instance.is_empty()),
                other => panic!("{other:?}"),
            }
            assert_eq!(serde_json::to_string(&message).unwrap(), text);
        }
        // With one, each goes there and back.
        let instance = "0123456789abcdef".to_string();
        let messages = [
            ClientMessage::Login {
                user: "u".into(),
                password: "p".into(),
                device_id: "d".into(),
                device_name: "n".into(),
                role: Role::Viewer,
                public_key: "00".into(),
                machine: String::new(),
                create: false,
                platform: "windows".into(),
                instance: instance.clone(),
            },
            ClientMessage::Resume {
                refresh_token: "t".into(),
                device_id: "d".into(),
                device_name: "n".into(),
                role: Role::Viewer,
                public_key: "00".into(),
                platform: String::new(),
                instance: instance.clone(),
            },
            ClientMessage::Register {
                user: "u".into(),
                password: "p".into(),
                device_id: "d".into(),
                device_name: "n".into(),
                role: Role::Viewer,
                public_key: "00".into(),
                machine: String::new(),
                platform: String::new(),
                instance: instance.clone(),
            },
        ];
        for message in messages {
            let text = serde_json::to_string(&message).unwrap();
            assert!(text.contains(r#""instance":"0123456789abcdef""#), "{text}");
            assert_eq!(
                serde_json::from_str::<ClientMessage>(&text).unwrap(),
                message
            );
        }
        // A server before it reads such a login as it reads any field it does not know: passed over (no
        // `deny_unknown_fields` on these messages), as here a field from after this one.
        let later = r#"{"type":"resume","refresh_token":"t","device_id":"d","device_name":"n","role":"viewer","public_key":"00","instance":"ab","something_later":7}"#;
        match serde_json::from_str::<ClientMessage>(later).unwrap() {
            ClientMessage::Resume { instance, .. } => assert_eq!(instance, "ab"),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn only_phone_platforms_are_phones() {
        let with = |platform: &str| Device {
            id: "a".into(),
            name: "n".into(),
            controllable: false,
            online: false,
            public_key: "00".into(),
            controlled_by: String::new(),
            platform: platform.into(),
        };
        assert!(with("android").is_phone());
        assert!(with("ios").is_phone());
        assert!(with("harmonyos").is_phone());
        // PCs, and a device whose platform is not known (an earlier server or program): shown as before.
        for pc in ["windows", "linux", "macos", ""] {
            assert!(!with(pc).is_phone(), "{pc}");
        }
        // Only the exact words a server stores.
        assert!(!with("Android").is_phone());
        assert!(!with("iosx").is_phone());
        assert!(!with("HarmonyOS").is_phone());
        assert!(!with("ohos").is_phone());
        for phone in PHONE_PLATFORMS {
            assert!(PLATFORMS.contains(&phone));
        }
    }
}
