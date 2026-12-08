//! The viewer's session with one agent, on every system (docs/LINUX.md step 3): the agent's screen in a window,
//! this window's input to the agent, the clipboard, files, sound, command lines and the session menu. What differs
//! per system comes through `crate::platform` (Windows: win.rs; Linux: linux.rs) and the platform layers of the
//! crates; moved from win.rs.

use crate::hotkeys;
use crate::system_keys::SystemKey;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use queqiao_audio::{Player, TEST_TONE_HZ};
use queqiao_capture::{Context, Device};
use queqiao_codec::{DecodedFrame, DecoderChoice, H264Decoder};
use queqiao_core::protocol::{
    Command, InputEvent, MAX_CLIPBOARD_TEXT, Message, MouseButton, Quality, SCREEN_ADDED,
    SCREEN_OWN, SCREEN_VIRTUAL,
};
use queqiao_core::text::{tr, trf};
use queqiao_core::viewer_settings::{
    DisplayChoice, PictureTrial, RelayChoice, SessionChoices, SuperScreenChoice,
};
use queqiao_display::{
    PictureScale, Placement, Presenter, ScreenAction, ScreenTab, TabKind, Window, WindowEvent,
    ask_text, popup_menu, show_error,
};
use queqiao_files::{ImageReceiver, ImageSender, image_fingerprint, test_picture};
use queqiao_files::{Outcome, Transfers, downloads_folder};
use queqiao_input::{ClipContent, Clipboard};
use queqiao_terminal::{TerminalMessage, TerminalWindow, WindowEvent as TerminalEvent};
use queqiao_transport::{Addresses, Peer, PeerEvent, Role, Signaling, Stream};

use crate::options::{Options, Then};
use crate::platform::describe;

/// The session window's menu items for the controlled PC (system-menu ids: multiples of 16).
pub(crate) const MENU_CTRL_ALT_DEL: u16 = 0x1000;

pub(crate) const MENU_LOCK: u16 = 0x1010;

pub(crate) const MENU_RESTART: u16 = 0x1020;

pub(crate) const MENU_SOUND: u16 = 0x1030;

pub(crate) const MENU_FULL_SCREEN: u16 = 0x1040;

pub(crate) const MENU_PRIVACY: u16 = 0x1050;

pub(crate) const MENU_TERMINAL: u16 = 0x1060;

pub(crate) const MENU_GAME_MOUSE: u16 = 0x1070;

pub(crate) const MENU_MUTE_SPEAKERS: u16 = 0x1080;

pub(crate) const MENU_SHORTCUTS: u16 = 0x1090;

pub(crate) const MENU_ON_TOP: u16 = 0x10A0;

pub(crate) const MENU_CUSTOM_BITRATE: u16 = 0x10B0;

pub(crate) const MENU_TRANSFERS: u16 = 0x10C0;

pub(crate) const MENU_RESTART_QUEQIAO: u16 = 0x10D0;

pub(crate) const MENU_COMMAND_LINES: u16 = 0x10E0;

pub(crate) const MENU_SEND_FILES: u16 = 0x10F0;

// System-menu command ids are multiples of 16: Windows reports them masked with 0xFFF0.
/// The picture at its own size, one of that PC's pixels to one of this screen's, with scroll bars where it is larger
/// than the window (the user, 2026-12-04); [`MENU_FIT_WINDOW`] the other way. Before, a one-off: the window made the
/// picture's size, the picture still fitted to it.
pub(crate) const MENU_ACTUAL_SIZE: u16 = 0x1640;

/// The picture scaled to the window (the default).
pub(crate) const MENU_FIT_WINDOW: u16 = 0x17D0;

pub(crate) const MENU_HOTKEYS: u16 = 0x1650;

pub(crate) const MENU_POINTER_SHAPE: u16 = 0x1660;

pub(crate) const MENU_MICROPHONE: u16 = 0x16D0;

/// The card of the session's figures at the bottom right.
pub(crate) const MENU_FIGURES: u16 = 0x16E0;

/// The file transfer window (the bar's first button; the control center's Tools).
pub(crate) const MENU_FILE_TRANSFER: u16 = 0x1720;

/// The control center's volume slider (WindowEvent::Value).
pub(crate) const MENU_VOLUME: u16 = 0x1730;

/// That PC's next screen (the control center; also its key, Ctrl+Alt+Right unless changed).
pub(crate) const MENU_NEXT_SCREEN: u16 = 0x1740;

/// That PC's previous screen (the control center; also its key, Ctrl+Alt+Left unless changed).
pub(crate) const MENU_PREVIOUS_SCREEN: u16 = 0x17A0;

/// A virtual screen added beside that PC's own (the control center's Screen group; on Windows also the title bar's
/// "+"), and the one shown taken away again (also its tab's close button).
pub(crate) const MENU_ADD_SCREEN: u16 = 0x17B0;
pub(crate) const MENU_REMOVE_SCREEN: u16 = 0x17C0;
/// A screen's own window back into the session window (its control center's; detached.rs).
pub(crate) const MENU_BACK_TO_SESSION: u16 = 0x1790;

/// End the session (the control center's last item).
pub(crate) const MENU_END: u16 = 0x1750;

/// Lock that PC when the session ends (the control center's Security).
pub(crate) const MENU_LOCK_AFTER: u16 = 0x1760;

/// Restore that PC's sound settings when the session ends (the control center's Security, under muting its
/// speakers); off, speakers muted from here stay muted.
pub(crate) const MENU_RESTORE_SPEAKERS: u16 = 0x17E0;
pub(crate) const MENU_MICROPHONE_DEFAULT: u16 = 0x17F0;

/// Port mapping: a port on this PC that leads to one on that PC (or a computer it reaches).
pub(crate) const MENU_PORT_MAPPING: u16 = 0x1770;

/// That PC's resolution (the control center's Screen group): back to its own, the size fitting this window, and its
/// sizes (MENU_DISPLAY_MODES + 16 * index, at most 24).
pub(crate) const MENU_DISPLAY_OWN: u16 = 0x1780;
pub(crate) const MENU_DISPLAY_MODES: u16 = 0x1800;
pub(crate) const MAX_DISPLAY_MODES: u16 = 24;

/// Super Screen (the control center's Screen group): off, the size of this window, and control::SUPER_SIZES
/// (MENU_SUPER_SIZES + 16 * index).
pub(crate) const MENU_SUPER_OFF: u16 = 0x1980;
pub(crate) const MENU_SUPER_FIT: u16 = 0x1990;
pub(crate) const MENU_SUPER_SIZES: u16 = 0x19A0;
/// Super Screen's scale: automatic (things there as large in this window as this PC's own), or one of
/// `control::SUPER_SCALES` (+16 each).
pub(crate) const MENU_SUPER_SCALE_AUTO: u16 = 0x1A00;
pub(crate) const MENU_SUPER_SCALES: u16 = 0x1A10;

/// The control center's Network group (the user, 2026-11-29): always through a relay server, the relay server
/// automatic, or one of the account's (MENU_RELAY_SERVERS + 16 * index, at most MAX_RELAY_SERVERS).
pub(crate) const MENU_RELAY_ALWAYS: u16 = 0x1B00;
pub(crate) const MENU_RELAY_AUTO: u16 = 0x1B10;
pub(crate) const MENU_RELAY_SERVERS: u16 = 0x1B20;
pub(crate) const MAX_RELAY_SERVERS: u16 = 24;

/// The picture's codec: (menu id, preference, label).
pub(crate) const MENU_CODEC: [(u16, queqiao_core::protocol::CodecPreference, &str); 4] = [
    (
        0x16A0,
        queqiao_core::protocol::CodecPreference::Automatic,
        "Automatic",
    ),
    (
        0x16B0,
        queqiao_core::protocol::CodecPreference::H264,
        "H.264",
    ),
    (
        0x16C0,
        queqiao_core::protocol::CodecPreference::Av1,
        "AV1 (both PCs need it)",
    ),
    (
        0x16F0,
        queqiao_core::protocol::CodecPreference::H265,
        "H.265 (both PCs need it)",
    ),
];

/// H.265's 4:4:4 colour (sharp coloured text) and 10 bits (smooth gradients): toggles in
/// the Picture codec menu, used when the picture is H.265 and both PCs can.
pub(crate) const MENU_CHROMA444: u16 = 0x1700;

pub(crate) const MENU_TEN_BIT: u16 = 0x1710;

/// The game mouse's speed: (menu id, percent, label).
pub(crate) const MENU_MOUSE_SPEED: [(u16, u32, &str); 3] = [
    (0x1670, 50, "Slow (x0.5)"),
    (0x1680, 100, "Normal"),
    (0x1690, 200, "Fast (x2)"),
];

/// The window's opacity: (menu id, percent, label).
pub(crate) const MENU_OPACITY: [(u16, u8, &str); 4] = [
    (0x1600, 100, "Opaque"),
    (0x1610, 80, "80 %"),
    (0x1620, 60, "60 %"),
    (0x1630, 40, "40 %"),
];

/// The boss key's id with Windows.
pub(crate) const BOSS_HOTKEY: i32 = 1;

/// The other PC's screens: menu ids from here, 16 apart.
pub(crate) const MENU_SCREENS: u16 = 0x1400;

/// Resolution: that screen's own, or its short side at most 1080 or 720 pixels.
pub(crate) const MENU_RESOLUTION: [(u16, u16, &str); 3] = [
    (0x1300, 0, "As that screen"),
    (0x1310, 1080, "1080p"),
    (0x1320, 720, "720p"),
];

/// The game-mouse test's relative moves (mouse counts).
pub(crate) const TEST_DELTAS: [(i16, i16); 4] = [(40, 0), (0, 40), (-40, 0), (0, -40)];

/// Picture settings: frame rate (at most 30, 60, or what that screen shows) and quality.
/// The frame rates offered (above 60: those this PC's monitor shows, LOCAL_HZ_SLACK; the other PC sends at most what
/// its own screen shows), and 0: the most both screens show (the user, 2026-12-02: "Support higher frame rates ...
/// Both computer screens should support the highest fps").
pub(crate) const MENU_FPS: [(u16, u8, &str); 8] = [
    (0x1100, 30, "30 frames per second"),
    (0x1110, 60, "60 frames per second"),
    (0x1130, 90, "90 frames per second"),
    (0x1140, 120, "120 frames per second"),
    (0x1150, 144, "144 frames per second"),
    (0x1160, 165, "165 frames per second"),
    (0x1170, 240, "240 frames per second"),
    (0x1120, 0, "The most both screens show"),
    // (translated where the menu is made)
];

/// A monitor at 59.94 or 143.9 Hz reports 59 or 143: a rate this close to it is offered still.
const LOCAL_HZ_SLACK: u32 = 2;

/// The frame rate asked of the other PC for `choice` (MENU_FPS): "the most both screens show" is this PC's monitor's
/// rate (the other PC takes at most its own), or 0 (the other PC's own) when this one is not known.
fn fps_to_ask(choice: u8, local_hz: Option<u32>) -> u8 {
    match (choice, local_hz) {
        (0, Some(hz)) => hz.clamp(30, 240) as u8,
        _ => choice,
    }
}

/// The refresh rate a Super Screen is asked at for the frame rate chosen (MENU_FPS): that rate (the user, 2026-12-04:
/// "implement higher fps for superscreen, up to 240Hz"; it was always 60), at least 60 Hz (a lower choice sends
/// fewer of its frames, as of a PC's own screen) and 60 when "the most both screens show" is chosen and this PC's
/// monitor's rate is not known.
fn super_refresh(choice: u8, local_hz: Option<u32>) -> u8 {
    match fps_to_ask(choice, local_hz) {
        0 => 60,
        fps => fps.clamp(60, 240),
    }
}

pub(crate) const MENU_QUALITY: [(u16, Quality, &str); 3] = [
    (
        0x1200,
        Quality::Smooth,
        "Smooth (fewer bits, slow networks)",
    ),
    (0x1210, Quality::Balanced, "Balanced"),
    (0x1220, Quality::Sharp, "Sharp (twice the bits, for text)"),
];

/// A new command line's window size until its window reports its own.
pub(crate) const TERMINAL_SIZE: (u16, u16) = (120, 30);

/// The start of the clipboard text the tests send (each side checks it got the other's).
pub(crate) const CLIPBOARD_TEST_TEXT: &str = "Queqiao clipboard test";

/// The input test: pointer positions as fractions of the remote screen, then F24 down and up.
pub(crate) const TEST_POINTS: [(f64, f64); 5] = [
    (0.25, 0.25),
    (0.75, 0.25),
    (0.75, 0.75),
    (0.25, 0.75),
    (0.5, 0.5),
];

pub(crate) const TEST_SCANCODE: u16 = 0x76;

/// --gamepad-test's steps: queqiao_input::GAMEPAD_TEST's states, then controllers 1 and 2 gone.
const GAMEPAD_TEST_STEPS: usize = queqiao_input::GAMEPAD_TEST.len() + 2;

/// The input test's events in order: the pointer to each test point, a left click there with --input-test-click
/// (where the desktop gives the keyboard to the window clicked), the test key down and up, the game mouse's moves.
pub(crate) fn input_test_steps(options: &Options) -> Vec<InputEvent> {
    let mut steps: Vec<InputEvent> = TEST_POINTS
        .iter()
        .map(|(x, y)| InputEvent::MouseMove {
            x: (x * 65535.0) as u16,
            y: (y * 65535.0) as u16,
        })
        .collect();
    if options.input_test_click {
        for down in [true, false] {
            steps.push(InputEvent::MouseButton {
                button: MouseButton::Left,
                down,
            });
        }
    }
    for down in [true, false] {
        steps.push(InputEvent::Key {
            scancode: TEST_SCANCODE,
            extended: false,
            down,
        });
    }
    if options.game_mouse_test {
        steps.extend(
            TEST_DELTAS
                .iter()
                .map(|(dx, dy)| InputEvent::MouseDelta { dx: *dx, dy: *dy }),
        );
    }
    steps
}

/// Tests: the control center opened by the bar's button: when, the step, the button's corner on the screen.
type PanelTest = (Instant, u8, Option<(i32, i32)>);

/// Tests: how many steps the window test (--window-test) takes.
const WINDOW_TEST_STEPS: u8 = 15;

/// A notice the agent sent at most this long before ending the session explains why it ended.
const NOTICE_BEFORE_LEAVE: Duration = Duration::from_secs(3);

/// A session that is not connected after this long is given up ("no connection was made within 30 seconds" says so).
pub(crate) const CONNECT_LIMIT: Duration = Duration::from_secs(30);

#[derive(Default)]
pub(crate) struct Stats {
    pub(crate) received: u32,
    pub(crate) lost: u32,
    /// After a loss: how often the last good picture was kept, and the frames held back until a keyframe.
    pub(crate) holds: u32,
    pub(crate) held_back: u32,
    /// Frames before the first picture that were not keyframes (each asks the agent for one).
    pub(crate) waiting_for_keyframe: u32,
    pub(crate) decoded: u32,
    pub(crate) shown: u32,
    /// Pictures decoded but not shown: newer frames were waiting already (the viewer was behind).
    pub(crate) passed_over: u32,
    pub(crate) bytes: usize,
    pub(crate) decode_ms: Vec<f64>,
    /// Arrival of the frame -> on screen, per frame time.
    pub(crate) viewer_ms: HashMap<u64, f64>,
    /// Screen change -> sent, reported by the agent per frame time.
    pub(crate) agent_ms: HashMap<u64, f64>,
    pub(crate) rtt_ms: Vec<f64>,
    pub(crate) inputs_sent: u32,
    /// Where the viewer's loop spends its time: handling window messages, frame arrival -> picked up by
    /// the loop, putting a picture on screen.
    pub(crate) pump_ms: Vec<f64>,
    pub(crate) pickup_ms: Vec<f64>,
    pub(crate) show_ms: Vec<f64>,
}

/// The session's state once a second: delay (round trip), frames shown per second, data received and whether the
/// session is direct or relayed, for the report (the card of figures shows them; the window's title is the other PC's
/// name only, the user, 2026-12-03). A notice from the controlled PC shows for a few seconds: in the session window's
/// own title bar (Windows), else in its title.
pub(crate) struct TitleStatus {
    pub(crate) agent: String,
    pub(crate) relayed: bool,
    /// The relay's name from the account server ("shanghai"), when relayed and it has one.
    pub(crate) relay: String,
    /// How this side's packets travel: "UDP", or "TCP" through a relay reached over TCP; empty until a path is known.
    pub(crate) transport: &'static str,
    pub(crate) title: String,
    /// The window's title as last set.
    pub(crate) shown: String,
    pub(crate) notice: Option<(String, Instant)>,
    /// Counters at the last update, for the rates.
    pub(crate) last: (Instant, u32, usize),
}

pub(crate) const NOTICE_SHOWN: Duration = Duration::from_secs(6);

impl TitleStatus {
    fn new(agent: &str) -> TitleStatus {
        TitleStatus {
            agent: agent.to_string(),
            relayed: false,
            relay: String::new(),
            transport: "",
            title: String::new(),
            shown: String::new(),
            notice: None,
            last: (Instant::now(), 0, 0),
        }
    }

    fn notice(&mut self, text: &str) {
        let short: String = text.chars().take(120).collect();
        self.notice = Some((short, Instant::now() + NOTICE_SHOWN));
        // Shown at once rather than at the next update.
        self.last.0 -= Duration::from_secs(1);
    }

    /// Once a second: the title anew; the frames per second and the data rate, for the card of figures.
    fn update(&mut self, window: &Window, stats: &Stats) -> Option<(f64, String)> {
        let now = Instant::now();
        let (at, shown, bytes) = self.last;
        let seconds = now.duration_since(at).as_secs_f64();
        if seconds < 1.0 {
            return None;
        }
        let fps = f64::from(stats.shown.saturating_sub(shown)) / seconds;
        let kbit = stats.bytes.saturating_sub(bytes) as f64 * 8.0 / seconds / 1e3;
        // A still screen sends little: kbit/s then, so it does not read as 0.0.
        let rate = if kbit < 1000.0 {
            format!("{kbit:.0} kbit/s")
        } else {
            format!("{:.1} Mbit/s", kbit / 1e3)
        };
        let delay = match stats.rtt_ms.last() {
            Some(rtt) => format!("{rtt:.0} ms"),
            None => "- ms".into(),
        };
        let path = if self.relayed { "relayed" } else { "direct" };
        // The relay's place after the word (the user, 2026-11-26: "add the relay's name").
        let place = if self.relayed && !self.relay.is_empty() {
            format!(" ({})", queqiao_core::text::relay_place(&self.relay))
        } else {
            String::new()
        };
        // English for the report (tests read it).
        let mut title = format!(
            "Queqiao - {} | {delay} | {fps:.0} fps | {rate} | {path}{place}",
            self.agent
        );
        let mut notice = None;
        if let Some((text, until)) = &self.notice {
            if now < *until {
                title = format!("{title} | {text}");
                notice = Some(text.clone());
            } else {
                self.notice = None;
            }
        }
        let mut shown = format!("{} - {}", tr("Queqiao"), self.agent);
        if !window.set_bar_notice(notice.as_deref())
            && let Some(text) = &notice
        {
            shown = format!("{shown} | {text}");
        }
        if shown != self.shown {
            window.set_title(&shown);
            self.shown = shown;
        }
        self.title = title;
        self.last = (now, stats.shown, stats.bytes);
        Some((fps, rate))
    }
}

thread_local! {
    /// Why this thread's last session ended when its connection was lost (not ended by either side): [`take_lost`].
    static LOST: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

/// Why the session that last ended on this thread lost its connection (that PC was not reached again in
/// `RESTART_LIMIT`): None when either side ended it (the person, that PC's person, a device taking over), when it never
/// connected, or when it is still asked for again.
pub(crate) fn take_lost() -> Option<String> {
    LOST.with_borrow_mut(Option::take)
}

/// Delay samples kept for a session's report at most (a long session, or a side that floods them).
pub(crate) const MAX_SAMPLES: usize = 200_000;

/// One session: the agent's screen in a window, this window's input to the agent.
pub(crate) fn session(
    options: &Options,
    device: &Device,
    context: &Context,
    signal: &mut dyn Signaling,
    agent: &str,
    addresses: Addresses,
    lines: &mut Vec<String>,
) -> Result<bool, String> {
    let started = Instant::now();
    // As the control center's Network group was left (the relay switch and the relay server).
    let relay = RelayChoice::load();
    let always = relay.always;
    let peer = Peer::start_with_relay(Role::Viewer, signal, addresses, relay).map_err(|e| {
        let error = e.to_string();
        if always && error.starts_with(queqiao_transport::NO_RELAY) {
            // Opened from the desktop (--open): the switch never gives way by itself; the device list offers the
            // direct connection once (the security check of 2026-11-29, L-3).
            lines.push(format!("session failed: {error}"));
            tr("No relay server can carry this session now, and “Always through a relay server” is on. In the device list, clicking the PC twice connects directly this once.").to_string()
        } else {
            error
        }
    })?;
    run_session(
        options, device, context, peer, started, agent, signal, lines,
    )
}

/// The Network group as things are now: `choice`, the relay servers the account offers (by name), whether the session
/// was given a relay (a change then reaches it at once).
/// The watchdog's name for a window event, and what tells it apart (a menu item's id).
fn window_step(event: &WindowEvent) -> (&'static str, u32) {
    match event {
        WindowEvent::Menu(id) => ("a menu command", u32::from(*id)),
        WindowEvent::Value { id, .. } => ("a slider", u32::from(*id)),
        WindowEvent::Key { scancode, .. } => ("a key", u32::from(*scancode)),
        WindowEvent::FilesDropped(_) => ("files dropped", 0),
        _ => ("a window event", 0),
    }
}

/// The watchdog's name for a network event.
fn peer_step(event: &PeerEvent) -> &'static str {
    match event {
        PeerEvent::Video { .. } => "a network event: video",
        PeerEvent::TrackVideo { .. } => "a network event: video of a screen's own window",
        PeerEvent::TrackKeyframeRequested(_) => "a network event: a keyframe request",
        PeerEvent::Audio { .. } => "a network event: sound",
        PeerEvent::Data(_) => "a network event: a message",
        PeerEvent::StreamData(..) => "a network event: stream data",
        PeerEvent::Path(_) => "a network event: the path",
        PeerEvent::Closed(_) => "a network event: closed",
        _ => "a network event",
    }
}

fn relay_panel_now(
    peer: &Peer,
    signal: &mut dyn Signaling,
    choice: RelayChoice,
) -> crate::control::RelayPanel {
    crate::control::RelayPanel {
        choice,
        servers: signal
            .relays()
            .into_iter()
            .map(|relay| relay.name)
            .collect(),
        live: peer.relay_given(),
    }
}

/// The Network group's marks: the relay switch, and the relay server chosen (Automatic without one).
fn show_relay_choice(window: &Window, relay: &crate::control::RelayPanel) {
    window.check_menu_item(MENU_RELAY_ALWAYS, relay.choice.always);
    window.check_menu_item(MENU_RELAY_AUTO, relay.choice.server.is_empty());
    for (index, name) in relay.names().iter().enumerate() {
        window.check_menu_item(MENU_RELAY_SERVERS + 16 * index as u16, relay.chosen(name));
    }
}

/// Tests (--relay-test): the Network group's choices as a person makes them, through the window's menu commands, from
/// 3 s after the first picture: always through a relay on (the path must become relayed), the first relay server
/// chosen (relayed through it), then both back as before the test (direct again). Each step waits up to
/// RELAY_TEST_WAIT for an ICE restart that brought the other side back since it began, no restart under way, and the
/// path it expects (one that came since it began); a failure turns both back too.
#[derive(Default)]
pub(crate) struct RelayTest {
    step: u8,
    since: Option<Instant>,
    /// The ICE restarts that brought the other side back, when the step began.
    restarts: u32,
    relay: String,
    seen: Vec<String>,
    passed: bool,
}

const RELAY_TEST_WAIT: Duration = Duration::from_secs(15);

impl RelayTest {
    /// The menu commands due now: `since_first`, the time since the first picture; `path`, the last path and when it
    /// came; `first_relay`, the first relay server the group offers; `restarts` and `busy`, the session's ICE restarts
    /// that brought the other side back, and whether one is under way or wanted.
    pub(crate) fn events(
        &mut self,
        since_first: Option<Duration>,
        path: Option<&(String, Instant)>,
        first_relay: Option<(String, usize)>,
        (restarts, busy): (u32, bool),
        lines: &mut Vec<String>,
    ) -> Vec<WindowEvent> {
        let menu = WindowEvent::Menu;
        let Some(since) = self.since else {
            if since_first.is_some_and(|at| at >= Duration::from_secs(3)) {
                self.step = 1;
                self.since = Some(Instant::now());
                self.restarts = restarts;
                lines.push("relay test: always through a relay server on".into());
                return vec![menu(MENU_RELAY_ALWAYS)];
            }
            return Vec::new();
        };
        // The path that came after this step began, once a restart since then is over.
        let fresh = path
            .filter(|(_, at)| *at > since && restarts > self.restarts && !busy)
            .map(|(path, _)| path.as_str());
        let waited = since.elapsed().as_millis();
        let back = || vec![menu(MENU_RELAY_ALWAYS), menu(MENU_RELAY_AUTO)];
        match self.step {
            1 if fresh.is_some_and(|path| path.starts_with("relayed")) => {
                self.seen
                    .push(format!("relayed {waited} ms after the switch"));
                let Some((relay, at)) = first_relay else {
                    return self.fail("no relay server to choose", lines, back());
                };
                lines.push(format!("relay test: relay server {relay} chosen"));
                self.relay = relay;
                self.step = 2;
                self.since = Some(Instant::now());
                self.restarts = restarts;
                // Each relay server's menu command, 16 apart (show_relay_choice).
                vec![menu(MENU_RELAY_SERVERS + 16 * at as u16)]
            }
            2 if fresh.is_some_and(|path| {
                path.starts_with("relayed")
                    && queqiao_transport::relay_name(path)
                        .is_some_and(|name| name.eq_ignore_ascii_case(&self.relay))
            }) =>
            {
                self.seen.push(format!(
                    "through {} {waited} ms after choosing it",
                    self.relay
                ));
                lines.push(
                    "relay test: both back (relay switch off, relay server automatic)".into(),
                );
                self.step = 3;
                self.since = Some(Instant::now());
                self.restarts = restarts;
                back()
            }
            3 if fresh.is_some_and(|path| path.starts_with("direct")) => {
                self.seen.push(format!("direct again {waited} ms after"));
                lines.push(format!("relay test: PASS ({})", self.seen.join(", ")));
                self.step = 4;
                self.passed = true;
                Vec::new()
            }
            1..=3 if since.elapsed() > RELAY_TEST_WAIT => {
                let step = self.step;
                let undo = if step < 3 { back() } else { Vec::new() };
                self.fail(
                    &format!("step {step}: not the path expected in time"),
                    lines,
                    undo,
                )
            }
            _ => Vec::new(),
        }
    }

    fn fail(
        &mut self,
        why: &str,
        lines: &mut Vec<String>,
        undo: Vec<WindowEvent>,
    ) -> Vec<WindowEvent> {
        lines.push(format!(
            "relay test: FAIL ({why}; {})",
            self.seen.join(", ")
        ));
        self.step = 4;
        undo
    }
}

/// A session once its peer is set up: the window, the picture, input, sound, files, command lines.
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_session(
    options: &Options,
    device: &Device,
    context: &Context,
    peer: Peer,
    started: Instant,
    agent: &str,
    signal: &mut dyn Signaling,
    lines: &mut Vec<String>,
) -> Result<bool, String> {
    lines.push(format!("agent: {agent}"));
    // The session loop's watchdog, and the viewer's own session log (watchdog.rs): a step that blocks is written down
    // as it happens.
    let watchdog = crate::watchdog::Watchdog::start(
        &format!("{} {agent}", queqiao_core::local_time_minutes()),
        started,
    );
    // ICE started again inside the session after a network change on either side (queqiao_transport::Restarter): its
    // signaling goes through `signal` (the account's session, or a link to the account's thread).
    let mut restarter = queqiao_transport::Restarter::new(Role::Viewer);
    // The session window's choices as the person left them (viewer_settings::SessionChoices; the user, 2026-12-02:
    // "Queqiao should retain the values the user selected next time"), for sessions a person starts; a choice given
    // on the command line goes first. Tests run by hand neither read nor change them. Kept by device (the user,
    // 2026-12-03: "the settings should be device by device"): a session with one of the account's PCs (from the main
    // window) starts with that PC's own; one without its own yet, or helping someone, with those last made here.
    let remember = options.opened || options.help_go;
    let own_device = options.device.clone().filter(|_| options.opened);
    let (saved, saved_own) = if remember {
        SessionChoices::load_for(own_device.as_deref())
    } else {
        (SessionChoices::default(), false)
    };
    // Super Screen as the person last left it with this PC (viewer_settings::SuperScreenChoice; the user, 2026-12-02:
    // "I turned super-screen on, close the remote window and reopen it. It's not super-screen?"), in sessions opened
    // from the main window with one of the account's PCs (someone helping from another account cannot have it). It is
    // asked for again once that PC told its screens, unless the session is for files or a command line only. What the
    // person chooses is kept at once; what that PC did with it is not (a refusal leaves the choice for the next time).
    let mut super_kept = own_device
        .as_deref()
        .map(SuperScreenChoice::load)
        .unwrap_or_default();
    // The codec to ask for, and what this PC can decode.
    let mut codec_choice = options.codec.or(saved.codec()).unwrap_or_default();
    // AV1 at all (asked for by hand), and on the GPU (what "Automatic" needs: the CPU is too slow for a big screen).
    let can_decode_av1 = queqiao_codec::can_decode(queqiao_core::protocol::VideoCodec::Av1);
    let av1_on_gpu = can_decode_av1 && queqiao_codec::av1_decodes_on_gpu(device);
    let av1_for = |choice: queqiao_core::protocol::CodecPreference| match choice {
        queqiao_core::protocol::CodecPreference::Automatic => av1_on_gpu,
        _ => can_decode_av1,
    };
    // H.265: what this PC decodes (Intel's decoder: 4:4:4 and 10-bit too), and whether 4:4:4 and 10 bits are wanted.
    // And the codecs in which the decoders made below take recovery frames (recover.rs); none with the test switch
    // QUEQIAO_FORCE=recovery:off (a keyframe after each loss, as before them: to compare).
    let recovery_off = queqiao_core::forced("recovery").as_deref() == Some("off");
    let (hevc_caps, recovery_caps) = queqiao_codec::decode_caps(device, context);
    let recovery_caps = if recovery_off { 0 } else { recovery_caps };
    lines.push(format!(
        "H.265 this PC decodes: {}; recovery frames its decoders take: {}",
        queqiao_core::protocol::hevc::describe(hevc_caps),
        match recovery_caps {
            0 => "none",
            queqiao_core::protocol::recovery::H264 => "H.264",
            queqiao_core::protocol::recovery::H265 => "H.265",
            _ => "H.264, H.265",
        }
    ));
    // 4:4:4 colour by default where this PC decodes it: the agent sends H.265 4:4:4 when its encoder makes it too, else
    // 4:2:0 as before. In 4:2:0 (one colour for each 2x2 pixels) text drawn with ClearType, whose edge pixels are
    // coloured for the panel's red, green and blue stripes, came out yellow (2026-11-28, the user's laptop;
    // in 4:4:4 it stays black). The control center's switch turns it off.
    let chroma444_decodes = hevc_caps & queqiao_core::protocol::hevc::CHROMA444 != 0;
    let (mut chroma444, mut ten_bit) = (
        options.chroma444
            || (chroma444_decodes && !options.chroma420 && saved.chroma444 != Some(false)),
        options.ten_bit || saved.ten_bit == Some(true),
    );
    // Which codec to send (and whether this PC can decode AV1): first of all, before the window and the decoders are
    // made (the transport keeps it until the control channel opens). The agent's picture waits for it (our hello says
    // "codec"), so that it starts in this codec instead of starting again with a second keyframe (2026-11-28).
    peer.send_data(
        Message::Command(Command::VideoCodec {
            prefer: codec_choice,
            can_decode_av1: av1_for(codec_choice),
            can_decode_hevc: hevc_caps,
            chroma444,
            ten_bit,
            recovery: recovery_caps,
        })
        .encode(),
    );
    // Opened for files or a command line only (the device list's Send files and Command line; the user, 2026-12-02:
    // "open a remote terminal or start a file transfer directly, without opening the remote desktop view", and
    // 2026-12-03: "The remote desktop window flashes on screen and closes almost immediately"): the session's window is
    // never shown, the file transfer or command line window comes at once (that PC's side once it is connected), the
    // other PC makes no pictures and sends no sound (Pause, its first command after the codec), and the session ends
    // with the last of those windows (and the last file on its way).
    // Connect clicked for this device meanwhile makes it the whole session (window_claim.rs).
    let mut side_only = options.then.is_some();
    if side_only {
        peer.send_data(Message::Command(Command::Pause(true)).encode());
    }
    let width = options.width.unwrap_or(1280);
    let title = format!("Queqiao - {agent}");
    // The window as it was left with this PC (SessionChoices::window; the user, 2026-12-03: Super Screen fitting the
    // window came back at 200 % in a window of 1280 pixels after it was left maximized): maximized, or its drawing
    // area's size, then full screen over it (below). Not given --width.
    let window_kept = saved
        .window()
        .filter(|_| options.width.is_none() && !side_only);
    let size_kept = window_kept
        .filter(|kept| !kept.maximized)
        .map(|kept| kept.size);
    // The window's own state while not in full screen (maximized, else its drawing area's size): what is kept.
    let mut window_under = (
        window_kept.is_some_and(|kept| kept.maximized),
        size_kept.unwrap_or((width as u32, (width * 9 / 16) as u32)),
    );
    let mut window = if side_only {
        Window::new_hidden(&title, width, width * 9 / 16)
    } else if window_under.0 {
        Window::new_maximized(&title, width, width * 9 / 16)
    } else {
        // A Mac's window is made in points: its size in pixels comes just after.
        match size_kept.filter(|_| !cfg!(target_os = "macos")) {
            Some((kept_width, kept_height)) => {
                Window::new(&title, kept_width as i32, kept_height as i32)
            }
            None => Window::new(&title, width, width * 9 / 16),
        }
    }
    .map_err(|e| format!("window: {}", describe(e)))?;
    // At most the screen's free area.
    if let Some((kept_width, kept_height)) = size_kept {
        window.set_client_size(kept_width, kept_height);
    }
    // Connect chosen in the main window: the session's window takes the keyboard (it stayed with the main window,
    // 2026-12-02), unless the person went on to another program while the connection was made.
    #[cfg(windows)]
    lines.push(if side_only {
        "window: hidden (files or a command line only)".to_string()
    } else if window.take_keyboard_from_queqiao() {
        "window: in front, with the keyboard".to_string()
    } else {
        "window: shown without the keyboard (another program is in front)".to_string()
    });
    let mut presenter = Presenter::new(device, context, &window)
        .map_err(|e| format!("presenter: {}", describe(e)))?;
    // The picture last shown, kept (moved, not copied) to show again where the window lost it (Linux: X11 keeps no
    // picture of it; a Mac's window shows it again at its new size), and where the part of it shown moved (its own
    // size, scrolled: that PC's screen may be still and send nothing new). Windows: the decoder's texture, written again
    // only after crate::decoder's RING newer pictures (shown in its place then).
    let mut last_shown: Option<DecodedFrame> = None;
    // Where the last picture shown was placed in the window (crate::view).
    let mut shown_placement: Option<Placement> = None;
    let mut decoder = H264Decoder::new(device, context, DecoderChoice::from_env())
        .map_err(|e| format!("decoder: {}", describe(e)))?;
    lines.push(format!("decoder: {}", decoder.name()));
    // The codec the frames come in (the decoder is made anew when it changes), and the frames of each.
    let mut decoder_codec = queqiao_core::protocol::VideoCodec::H264;
    // Recovery from a loss without a keyframe (recover.rs), when the agent's encoder makes recovery frames and the
    // decoder takes them; frames kept while waiting for the agent's answer go through again from the recovery frame on.
    let mut recovery = crate::recover::Recovery::telling(recovery_caps);
    if let Some(tell) = recovery.decoder_takes(
        decoder_codec,
        !recovery_off && queqiao_codec::takes_recovery_frames(decoder.name(), decoder_codec),
    ) {
        lines.push(format!(
            "recovery frames: {} {} them, unlike what the agent was told",
            decoder.name(),
            if tell == Message::Recovery(true) {
                "takes"
            } else {
                "does not take"
            }
        ));
        peer.send_data(tell.encode());
    }
    // The window's own device once it came to a screen another GPU shows (gpu_follow.rs; else the one given), and
    // whether the pictures wait for a keyframe there.
    #[cfg(windows)]
    let mut own_gpu: Option<(Device, Context)> = None;
    #[cfg(windows)]
    let mut gpu_follow = crate::gpu_follow::GpuFollow::new();
    #[cfg(windows)]
    let mut gpu_waits_keyframe = false;
    let mut replay: std::collections::VecDeque<PeerEvent> = std::collections::VecDeque::new();
    // Of the events next: frames going through again (the next ones taken are replay's).
    let mut replaying = 0usize;
    // That PC's encoder as it said (Message::Encoder): the session card's encoding line.
    let mut remote_encoder: Option<(String, bool)> = None;
    // Decoders for the other codecs the picture may come in, made before they are needed: making Windows' AV1 decoder
    // takes a while, and doing it when the first AV1 frame comes would hold this window (and its keyboard hook) just
    // after the first picture. "Automatic" may bring AV1 or H.265 (the agent picks by its own GPU): one of each.
    let mut spare_decoders: Vec<(queqiao_core::protocol::VideoCodec, H264Decoder)> = Vec::new();
    let hevc_on_gpu = hevc_caps & queqiao_core::protocol::hevc::MAIN != 0;
    let spare_codecs: Vec<queqiao_core::protocol::VideoCodec> = {
        use queqiao_core::protocol::{CodecPreference, VideoCodec};
        let mut codecs = Vec::new();
        if matches!(
            codec_choice,
            CodecPreference::Automatic | CodecPreference::Av1
        ) && av1_for(codec_choice)
        {
            codecs.push(VideoCodec::Av1);
        }
        if matches!(
            codec_choice,
            CodecPreference::Automatic | CodecPreference::H265
        ) && hevc_on_gpu
        {
            codecs.push(VideoCodec::H265);
        }
        codecs
    };
    for spare in spare_codecs {
        let making = Instant::now();
        match H264Decoder::with_codec(spare, device, context, DecoderChoice::from_env()) {
            Ok(made) => {
                lines.push(format!(
                    "decoder for {} ready: {} (made in {} ms)",
                    spare.name(),
                    made.name(),
                    making.elapsed().as_millis()
                ));
                spare_decoders.push((spare, made));
            }
            Err(error) => lines.push(format!("decoder for {}: {}", spare.name(), describe(error))),
        }
    }
    // Frames of each codec: H.264, AV1, H.265.
    let mut frames_by_codec = [0u32; 3];
    lines.extend(peer.candidates().iter().cloned());
    let end = options.seconds.map(|s| started + Duration::from_secs(s));
    let mut stats = Stats::default();
    let (mut connected_after, mut first_picture_after) = (None, None);
    let mut channel_open = false;
    // This PC's game controllers played there (pads.rs), once the agent says it takes them (Message::InputKinds).
    let mut pads: Option<crate::pads::PadThread> = None;
    // The clipboard both ways (text); the last text from the agent is neither set again nor sent back.
    let clipboard = Clipboard::start()
        .map_err(|error| lines.push(format!("clipboard: not shared ({error})")))
        .ok();
    let (mut clipboard_in, mut clipboard_out) = (0u32, 0u32);
    let mut clipboard_last_in: Option<String> = None;
    let mut clipboard_test_received = false;
    let mut clipboard_test_at: Option<Instant> = None;
    let mut picture_size = (0u32, 0u32);
    let mut held_keys: HashSet<(u16, bool)> = HashSet::new();
    // This PC's Caps Lock told to that PC (caps_lock.rs): what was told (shared with the screens' own windows), the
    // state here at each of the session window's events, and a window of this viewer coming to the front. Not for files
    // or a command line only, nor the input test: their keys do not go.
    let mut tells_caps_lock = !side_only && !options.input_test;
    let caps_told = crate::caps_lock::CapsLockTold::default();
    let mut caps_here = crate::caps_lock::CapsLockHere::default();
    let mut caps_front = crate::caps_lock::FrontWatch::new();
    let mut next_ping = Instant::now();
    let mut ping_id = 0u32;
    let mut test_step = 0usize;
    let mut next_test_step: Option<Instant> = None;
    // --gamepad-test: the states sent, then each controller gone.
    let mut pad_step = 0usize;
    let mut next_pad_step: Option<Instant> = None;
    let mut decoded: Vec<DecodedFrame> = Vec::new();
    // Files both ways: dropped on the window, or from the agent into Downloads\Queqiao.
    let mut transfers = Transfers::new(downloads_folder(), true);
    // Clipboard images both ways, on their own stream.
    let (mut images, mut image_in) = (ImageSender::default(), ImageReceiver::default());
    let (mut images_received, mut images_sent, mut image_test_received) = (0u32, 0u32, false);
    // The image last received: not put on the clipboard again, nor sent back (as for text).
    let mut last_image_in: Option<u64> = None;
    // Files from the other side's clipboard copies, by copy; they go on this clipboard as they arrive.
    let mut clip_files: HashMap<u32, Vec<PathBuf>> = HashMap::new();
    let mut clip_files_set = 0u32;
    if let Some(path) = &options.clipboard_files_test {
        let _ = transfers.send_clipboard(std::slice::from_ref(path));
    }
    for path in &options.send_files {
        let _ = transfers.send(path);
    }
    let mut status = TitleStatus::new(agent);
    // The other PC's sound; "Play that PC's sound" in the window menu turns it off there (no data then).
    let player = Player::start(options.sound_device.clone(), options.sound_test);
    let mut sound_on = !options.mute && saved.sound != Some(false);
    // The window's own keys (changed with Hotkeys...).
    let mut keys = hotkeys::Keys::load();
    if options.boss_key_test {
        keys.boss_key = "Ctrl+Alt+F11".into();
    }
    let full_screen_label = trf(
        "Full screen ({key})",
        &[("key", &keys.full_screen().text())],
    );
    let game_mouse_label = trf("Game mouse ({key})", &[("key", &keys.game_mouse().text())]);
    player.set_muted(!sound_on);
    window.add_menu_items(&[
        (MENU_CTRL_ALT_DEL, tr("Send Ctrl+Alt+Del")),
        (MENU_LOCK, tr("Lock that PC")),
        (MENU_RESTART, tr("Restart that PC...")),
        (MENU_RESTART_QUEQIAO, tr("Restart Queqiao on that PC")),
        (MENU_SOUND, tr("Play that PC's sound")),
        (MENU_MUTE_SPEAKERS, tr("Mute that PC's speakers")),
        (
            MENU_RESTORE_SPEAKERS,
            tr("Restore that PC's sound settings when the session ends"),
        ),
        (MENU_PRIVACY, tr("Darken that PC's screen")),
        (MENU_TERMINAL, tr("Open a command line on that PC")),
        (MENU_COMMAND_LINES, tr("Command lines...")),
        (MENU_PORT_MAPPING, tr("Port mapping...")),
        (MENU_FULL_SCREEN, full_screen_label.as_str()),
        (MENU_ON_TOP, tr("Always on top")),
        (MENU_SEND_FILES, tr("Send files...")),
        (MENU_FIGURES, tr("Session figures")),
        (MENU_TRANSFERS, tr("Transfers...")),
        (MENU_CUSTOM_BITRATE, tr("Custom bitrate...")),
        (MENU_GAME_MOUSE, game_mouse_label.as_str()),
        (MENU_SHORTCUTS, shortcuts_label()),
    ]);
    // That PC's screen darkened as last left with it (SessionChoices::privacy), or asked for (--privacy).
    let mut privacy_on = options.privacy || saved.privacy == Some(true);
    // This PC's microphone as last left with that PC: sent once the channel opens (not in a session for files or a
    // command line only), and kept as wanted (not as it went: a microphone that could not be sent stays chosen for the
    // next time).
    let mut microphone_wanted = saved.microphone == Some(true);
    // Windows shortcuts go to that PC while the window is in front (on unless turned off).
    window.set_send_shortcuts(saved.shortcuts != Some(false));
    window.check_menu_item(MENU_SHORTCUTS, window.is_sending_shortcuts());
    let mut on_top = saved.on_top == Some(true);
    if on_top {
        window.set_always_on_top(true);
    }
    window.check_menu_item(MENU_ON_TOP, on_top);
    // The picture fitted to the window, or at its own size, as it was left with this PC.
    if saved.actual_size == Some(true) {
        window.set_picture_scale(PictureScale::Actual);
    }
    show_picture_scale(&window);
    // The boss key: registered with Windows (it works with the window hidden); hidden: the window and its sound.
    let register_boss = |window: &Window, keys: &hotkeys::Keys, lines: &mut Vec<String>| -> bool {
        window.unregister_hotkey(BOSS_HOTKEY);
        let Some(boss) = keys.boss_key() else {
            return false;
        };
        let (modifiers, vk) = boss.system();
        let registered = window.register_hotkey(BOSS_HOTKEY, modifiers, vk);
        lines.push(format!(
            "boss key {}: {}",
            boss.text(),
            if registered {
                "registered"
            } else {
                "not registered (another program has it)"
            }
        ));
        registered
    };
    let boss_registered = register_boss(&window, &keys, lines);
    let mut boss_hidden = false;
    let mut boss_test: Option<(Instant, u8, bool)> = options
        .boss_key_test
        .then(|| (Instant::now() + Duration::from_secs(1), 0, false));
    // The file transfer window (two panes and the transfer list), while open.
    let mut files_ui = crate::files_ui::FilesUi::new(agent);
    if let Some(folder) = &options.browse_test {
        files_ui.test = Some(crate::files_ui::BrowseTest::new(folder));
    }
    // Tests: the file window's picture is taken once its test is over.
    let mut files_picture_due = options.browse_test.is_some() && options.ui_pictures.is_some();
    let mut files_done_at: Option<Instant> = None;
    // That PC's Windows password, while it asks for it (locked); the tests' passwords instead.
    let mut password_form: Option<queqiao_display::PasswordForm> = None;
    let mut test_passwords: std::collections::VecDeque<String> =
        options.test_passwords.iter().cloned().collect();
    let mut cancel_test_done = false;
    // The secure-desktop test: when it started, its step, and the pictures shown when that step began.
    let mut secure_test: Option<(Instant, u8, u64)> = None;
    // The typing test (Linux sign-in and lock screens): when the first picture came, and the step.
    let mut type_test: Option<(Instant, u8)> = None;
    // Tests: when the first picture came, and whether the text test's text went.
    let mut text_test: (Option<Instant>, bool) = (None, false);
    let mut speakers_muted = options.mute_speakers || saved.mute_speakers == Some(true);
    window.check_menu_item(MENU_MUTE_SPEAKERS, speakers_muted);
    // On unless chosen off for that PC: what an agent does without being told.
    let mut restore_speakers =
        !options.keep_speakers_muted && saved.restore_speakers != Some(false);
    window.check_menu_item(MENU_RESTORE_SPEAKERS, restore_speakers);
    // This PC's monitor: rates above it are not offered (the picture could not show them).
    let local_hz = window.refresh_hz();
    lines.push(format!(
        "this PC's monitor: {}",
        local_hz.map_or("refresh rate not known".to_string(), |hz| format!(
            "{hz} Hz"
        ))
    ));
    let fps_items: Vec<(u16, &str)> = MENU_FPS
        .iter()
        .filter(|(_, fps, _)| {
            *fps <= 60 || local_hz.is_some_and(|hz| u32::from(*fps) <= hz + LOCAL_HZ_SLACK)
        })
        .map(|(id, _, text)| (*id, tr(text)))
        .collect();
    let quality_items: Vec<(u16, &str)> = MENU_QUALITY
        .iter()
        .map(|(id, _, text)| (*id, tr(text)))
        .collect();
    window.add_submenu(tr("Frame rate"), &fps_items);
    window.add_submenu(tr("Picture quality"), &quality_items);
    let resolution_items: Vec<(u16, &str)> = MENU_RESOLUTION
        .iter()
        .map(|(id, _, text)| (*id, tr(text)))
        .collect();
    window.add_submenu(tr("Picture size"), &resolution_items);
    let opacity_items: Vec<(u16, &str)> = MENU_OPACITY
        .iter()
        .map(|(id, _, text)| (*id, tr(text)))
        .collect();
    window.add_submenu(tr("Opacity"), &opacity_items);
    window.add_menu_items(&[
        (MENU_FIT_WINDOW, tr("Fit the window")),
        (MENU_ACTUAL_SIZE, tr("Actual size (1:1)")),
        (MENU_HOTKEYS, tr("Hotkeys...")),
        (MENU_POINTER_SHAPE, tr("That PC's pointer shape")),
        (MENU_MICROPHONE, tr("Send my microphone")),
        (
            MENU_MICROPHONE_DEFAULT,
            tr("Make it that PC's default microphone"),
        ),
    ]);
    // This PC's microphone to that PC (off until the person turns it on).
    let mut microphone: Option<queqiao_audio::Capture> = None;
    // While it is sent: the programs there that hear it (Message::MicrophoneUse), shown by the bar's microphone
    // button, and those already asked to be restarted (recording from another microphone), not asked again.
    let mut microphone_listening: Vec<String> = Vec::new();
    let mut microphone_told: Vec<(String, String)> = Vec::new();
    // That PC's default microphone is the one this one comes out of while it is sent (on unless chosen off for it).
    let mut microphone_as_default = saved.microphone_default != Some(false);
    window.check_menu_item(MENU_MICROPHONE_DEFAULT, microphone_as_default);
    let speed_items: Vec<(u16, &str)> = MENU_MOUSE_SPEED
        .iter()
        .map(|(id, _, text)| (*id, tr(text)))
        .collect();
    window.add_submenu(tr("Game mouse speed"), &speed_items);
    let codec_items: Vec<(u16, &str)> = MENU_CODEC
        .iter()
        .map(|(id, _, text)| (*id, tr(text)))
        .chain([
            (MENU_CHROMA444, tr("4:4:4 colour (H.265)")),
            (MENU_TEN_BIT, tr("10-bit colour (H.265)")),
        ])
        .collect();
    window.add_submenu(tr("Picture codec"), &codec_items);
    for (item, choice, _) in MENU_CODEC {
        window.check_menu_item(item, choice == codec_choice);
    }
    window.check_menu_item(MENU_CHROMA444, chroma444);
    window.check_menu_item(MENU_TEN_BIT, ten_bit);
    // That PC's pointer shape as this window's cursor (the last one, to show again when turned back on).
    let mut pointer_shape_on = saved.pointer_shape != Some(false);
    window.check_menu_item(MENU_POINTER_SHAPE, pointer_shape_on);
    let mut last_pointer: Option<queqiao_core::protocol::PointerShape> = None;
    let mut pointer_hidden = false;
    let mut pointer_shapes = 0u32;
    // The pointer shapes kept for that PC to name again by their fingerprint (Message::PointerShapeAgain; our hello
    // says "shapes"): the first POINTER_SHAPES_KEPT sent in full, as that PC counts them. And how many came so, and how
    // many named one not kept (none should).
    let mut shapes_kept: Vec<(u64, queqiao_core::protocol::PointerShape)> = Vec::new();
    let (mut pointer_again, mut pointer_unknown) = (0u32, 0u32);
    // Drawing on that PC's screen (annotate.rs): its menu items, its mode, its test; the window as drawing mode has it
    // (the pen's pointer while drawing, that PC's pointer again after).
    crate::annotate::add_menu(&window);
    let mut drawing = crate::annotate::Drawing::new();
    if let Some(pen) = saved.pen {
        drawing.keep_pen(&window, pen);
    }
    let mut draw_test = options
        .annotate_test
        .then(crate::annotate::DrawTest::default);
    let mut flood = options.annotate_flood.map(crate::annotate::Flood::new);
    // Pointer moves at most one each 4 ms, the latest (pointer.rs); tests: a window dragged by input.
    let mut move_gate = crate::pointer::MoveGate::new();
    let mut drag_test = options.drag_test.map(crate::pointer::DragTest::new);
    macro_rules! show_drawing {
        () => {
            crate::annotate::show(
                &mut window,
                &drawing,
                last_pointer.as_ref().filter(|_| pointer_shape_on),
                pointer_shape_on && pointer_hidden,
            )
        };
    }
    // The game mouse's speed in percent, and the part of a count not sent yet (so slow loses nothing).
    let mut mouse_speed = saved
        .mouse_speed
        .filter(|speed| MENU_MOUSE_SPEED.iter().any(|(_, value, _)| value == speed))
        .unwrap_or(100);
    let mut mouse_rest = (0i32, 0i32);
    let show_speed = |window: &Window, speed: u32| {
        for (id, value, _) in MENU_MOUSE_SPEED {
            window.check_menu_item(id, value == speed);
        }
    };
    show_speed(&window, mouse_speed);
    let show_opacity = |window: &Window, percent: u8| {
        for (id, value, _) in MENU_OPACITY {
            window.check_menu_item(id, value == percent);
        }
    };
    let opacity = options
        .opacity
        .or(saved.opacity)
        .unwrap_or(100)
        .clamp(20, 100);
    window.set_opacity(opacity);
    show_opacity(&window, opacity);
    if options.opacity.is_some() {
        lines.push(format!(
            "window: opacity {opacity} % asked, {} % as Windows has it",
            window.opacity()
        ));
    }
    let mut resolution = options
        .resolution
        .or(saved
            .resolution
            .filter(|short| MENU_RESOLUTION.iter().any(|(_, value, _)| value == short)))
        .unwrap_or(0);
    let show_resolution = |window: &Window, resolution: u16| {
        for (id, short, _) in MENU_RESOLUTION {
            window.check_menu_item(id, short == resolution);
        }
    };
    show_resolution(&window, resolution);
    // That PC's screens, once it has told them (a submenu then; told again when they change, by a Queqiao that adds
    // virtual screens): their sizes, which are its own or added (ScreenKinds; all its own from an older Queqiao), and
    // how many more it would add.
    let mut screen_count = 0u8;
    let mut current_screen = 0u8;
    let mut screens_told = false;
    let mut screen_sizes: Vec<(u16, u16)> = Vec::new();
    let mut screen_kinds: Vec<u8> = Vec::new();
    let mut screens_more = 0u8;
    // That PC's screens in windows of their own (Windows and Linux, detached.rs: a tab dragged off the title bar): how
    // many it may show at once besides the session window's (Message::ScreenStreams; none from an older Queqiao), and
    // the windows.
    let mut stream_tracks = 0u8;
    #[cfg(any(windows, target_os = "linux"))]
    let mut detached: Vec<crate::detached::Detached> = Vec::new();
    // The control center as the screens' own windows last got it (`Window::panel_changes`; None: send it again).
    #[cfg(any(windows, target_os = "linux"))]
    let mut panel_sent: Option<u64> = None;
    // Which of that PC's screens, and its resolution, as the person last chose them with it (SessionChoices::screen
    // and ::display): asked for again once that PC told its screens and their sizes, unless a Super Screen is.
    let mut screen_wanted = saved.screen;
    let mut display_wanted = saved.display();
    // The resolution asked for again once (after the next DisplayModes that is that screen's: `display_skip` more
    // come first, those of the screen shown before the one asked for).
    let mut display_kept_asked = false;
    let mut display_skip = 0u8;
    // The control center (the bar's "Control center"): the menu's choices in groups; built again when
    // that PC's screens or the keys change. Its check marks follow the menu's.
    let mut screen_list = crate::control::ScreenList::default();
    let mut volume = saved.volume.unwrap_or(100);
    if volume != 100 {
        player.set_volume(volume);
    }
    // That PC's resolution as it last told it (the control center offers its sizes).
    let mut that_resolution: Option<crate::control::ThatResolution> = None;
    // Super Screen as that PC last told it, and the scale last chosen with this PC: for the Super Screen asked for
    // again, and the menu's marks.
    let mut super_state = crate::control::SuperScreen {
        scale: Some(super_kept.scale).filter(|scale| crate::control::SUPER_SCALES.contains(scale)),
        ..Default::default()
    };
    // The kept Super Screen asked for (once, when that PC first told its screens).
    let mut super_kept_asked = false;
    // The person's Super Screen choice kept for this PC.
    macro_rules! keep_super {
        () => {
            if let Some(device) = own_device.as_deref()
                && let Err(error) = super_kept.save(device)
            {
                lines.push(format!("super screen: not kept: {error}"));
            }
        };
    }
    // Tests (--screen-tabs-test): 0 waiting, 1 "+" clicked, 2 the added screen shown, 3 the first tab clicked, 4 the
    // added tab closed, 9 done; since when; that PC's screens before.
    let mut tabs_test: (u8, Instant, u8) = (0, Instant::now(), 0);
    // Tests (--actual-size-test): the step, since when, all well so far, the input sent before the bar was used, the
    // part shown's left before the track was clicked.
    #[cfg(any(windows, target_os = "macos"))]
    let mut actual_test: (u8, Instant, bool, u32, u32) = (0, Instant::now(), true, 0, 0);
    // Events for the session window's next turn, as if they were its own: the session's choices in the screens' own
    // windows' control centers (detached.rs), and the tabs test's.
    let mut later_events: Vec<WindowEvent> = Vec::new();
    // The tabs test's screen in a window of its own: its bar's and control center's test's outcome (detached.rs).
    #[cfg_attr(not(any(windows, target_os = "linux")), allow(unused_mut))]
    let mut detach_test: Option<bool> = None;
    // Tests (--super-screen-test): 0 nothing asked, 1 asked, 2 on (since then), 3 off asked, 4 done.
    let mut super_test: (u8, Instant) = (0, Instant::now());
    // Tests (--display-mode-test): 0 nothing asked yet, 1 the size asked for, 2 its own asked for again, 3 done.
    let mut display_mode_step = 0u8;
    let build_panel = |window: &Window,
                       screens: &crate::control::ScreenList,
                       keys: &hotkeys::Keys,
                       volume: u8,
                       display: Option<&crate::control::ThatResolution>,
                       super_screen: &crate::control::SuperScreen,
                       relay: &crate::control::RelayPanel| {
        window.set_panel(crate::control::items(
            screens,
            display,
            super_screen,
            relay,
            keys,
            volume,
        ));
        show_relay_choice(window, relay);
        window.check_menu_item(MENU_SUPER_OFF, !super_screen.on);
        window.check_menu_item(
            MENU_SUPER_FIT,
            super_screen.on && !crate::control::SUPER_SIZES.contains(&super_screen.size),
        );
        for (index, size) in crate::control::SUPER_SIZES.iter().enumerate() {
            window.check_menu_item(
                MENU_SUPER_SIZES + 16 * index as u16,
                super_screen.on && *size == super_screen.size,
            );
        }
        window.check_menu_item(MENU_SUPER_SCALE_AUTO, super_screen.scale.is_none());
        for (index, scale) in crate::control::SUPER_SCALES.iter().enumerate() {
            window.check_menu_item(
                MENU_SUPER_SCALES + 16 * index as u16,
                super_screen.scale == Some(*scale),
            );
        }
        if let Some(display) = display {
            for (id, on) in crate::control::resolution_checks(display) {
                window.check_menu_item(id, on);
            }
        }
    };
    // The Network group (the user, 2026-11-29: a relay switch and a choice of relay server): the choice the session
    // started with, the relay servers the account offers, whether a change reaches this session; looked at again once
    // a second (the account learns the relays' names from its sessions where its server does not list them).
    // The kept choice, which the session started with, or which a session started directly this once (the device list,
    // past "Always through a relay server") leaves on: a change made here keeps the switch as it was kept.
    let mut relay_panel = relay_panel_now(&peer, signal, RelayChoice::load());
    let mut relay_checked = Instant::now();
    lines.push(format!(
        "relay choice: always through a relay {}, relay server {}; relay servers the account offers: {}",
        if relay_panel.choice.always { "on" } else { "off" },
        if relay_panel.choice.server.is_empty() {
            "automatic"
        } else {
            &relay_panel.choice.server
        },
        if relay_panel.servers.is_empty() {
            "none".to_string()
        } else {
            relay_panel.servers.join(", ")
        }
    ));
    build_panel(
        &window,
        &screen_list,
        &keys,
        volume,
        None,
        &super_state,
        &relay_panel,
    );
    // That PC's screens shown as it last told them: the Screens menu, the control center's Screen group and the title
    // bar's tabs (Windows).
    macro_rules! show_screens {
        () => {{
            let labels = screen_labels(&screen_sizes, &screen_kinds, super_state.on);
            screen_list = crate::control::ScreenList {
                names: labels
                    .iter()
                    .zip(&screen_sizes)
                    .map(|((label, _), (width, height))| format!("{label} ({width}x{height})"))
                    .collect(),
                can_add: screens_more > 0 && !side_only,
                removable: screen_kinds.get(usize::from(current_screen)) == Some(&SCREEN_ADDED),
            };
            let items: Vec<(u16, &str)> = screen_list
                .names
                .iter()
                .enumerate()
                .map(|(index, name)| (MENU_SCREENS + 16 * index as u16, name.as_str()))
                .collect();
            window.replace_submenu(tr("Screens"), &items, MENU_SCREENS..MENU_SCREENS + 16 * 16);
            for index in 0..screen_count {
                window.check_menu_item(
                    MENU_SCREENS + 16 * u16::from(index),
                    index == current_screen,
                );
            }
            build_panel(
                &window,
                &screen_list,
                &keys,
                volume,
                that_resolution.as_ref(),
                &super_state,
                &relay_panel,
            );
            // The tabs: the screens not in windows of their own; dragged off, one more may be (Windows and Linux).
            #[cfg(any(windows, target_os = "linux"))]
            let away: Vec<u8> = detached.iter().map(|one| one.screen).collect();
            #[cfg(not(any(windows, target_os = "linux")))]
            let away: Vec<u8> = Vec::new();
            let tabs: Vec<ScreenTab> = labels
                .into_iter()
                .enumerate()
                .map(|(index, (label, kind))| ScreenTab {
                    label,
                    kind,
                    screen: index.min(255) as u8,
                })
                .filter(|tab| !away.contains(&tab.screen))
                .collect();
            let current_tab = tabs
                .iter()
                .position(|tab| tab.screen == current_screen)
                .unwrap_or(0);
            window.set_screen_tabs(agent, &tabs, current_tab, screen_list.can_add);
            window.set_detach(
                stream_tracks as usize > away.len()
                    && tabs.len() >= 2
                    && !super_state.on
                    && !side_only,
            );
        }};
    }
    window.set_screen_tabs(agent, &[], 0, false);
    // That PC's screen `index` chosen (the menu, the control center, a tab, its keys): asked for again with this PC
    // next time, unless it is a virtual screen added in this session (it goes when the session ends).
    macro_rules! screen_picked {
        ($index:expr) => {{
            current_screen = $index;
            // A screen in a window of its own chosen here: back in this window (Windows and Linux).
            #[cfg(any(windows, target_os = "linux"))]
            if let Some(at) = detached.iter().position(|one| one.screen == current_screen) {
                let one = detached.remove(at);
                peer.send_data(Message::Command(Command::StopStream(one.track)).encode());
                for line in one.close() {
                    lines.push(format!("screen {}'s window: {line}", current_screen + 1));
                }
                lines.push(format!(
                    "{} ms: screen {} chosen here: back in the session window",
                    started.elapsed().as_millis(),
                    current_screen + 1
                ));
            }
            // That PC puts the screen left at its own resolution: the one chosen went with it.
            display_wanted = None;
            if screen_kinds.get(usize::from(current_screen)) != Some(&SCREEN_ADDED) {
                screen_wanted = Some(current_screen);
            }
            show_screens!();
        }};
    }
    // A screen's own window goes back into the session window (Windows and Linux): its track stops, its tab comes back;
    // shown there when the person asked for it back (its button, or dropped on the bar), not when it ended by itself.
    #[cfg(any(windows, target_os = "linux"))]
    macro_rules! merge {
        ($at:expr, $why:expr, $show:expr) => {{
            let one = detached.remove($at);
            let (screen, track) = (one.screen, one.track);
            peer.send_data(Message::Command(Command::StopStream(track)).encode());
            for line in one.close() {
                lines.push(format!("screen {}'s window: {line}", screen + 1));
            }
            lines.push(format!(
                "{} ms: screen {} back in the session window ({})",
                started.elapsed().as_millis(),
                screen + 1,
                $why
            ));
            if $show && screen < screen_count {
                screen_picked!(screen);
                peer.send_data(Message::Command(Command::Screen(screen)).encode());
                let _ = window.take_keyboard_from_queqiao();
            } else {
                show_screens!();
            }
        }};
    }
    // That PC's pointer shape in the screens' own windows too, as the session window shows it (Windows has one pointer
    // for its whole desktop; the user, 2026-12-03: "a separate window's pointer shape is just the same as the main
    // screen"); none while the person turned it off.
    #[cfg(any(windows, target_os = "linux"))]
    macro_rules! pointer_to_windows {
        () => {{
            let shape = last_pointer.as_ref().filter(|_| pointer_shape_on);
            for one in detached.iter_mut() {
                one.set_pointer(shape.cloned());
            }
        }};
    }
    // A tab dragged off the title bar (Windows and Linux): that screen on a track of its own, in a window of its own
    // following the pointer; the session window shows another of the screens if it showed that one.
    #[cfg(any(windows, target_os = "linux"))]
    macro_rules! detach {
        ($screen:expr) => {{
            let screen: u8 = $screen;
            let used: Vec<u8> = detached.iter().map(|one| one.track).collect();
            let free = (1..=stream_tracks).find(|track| !used.contains(track));
            let labels = screen_labels(&screen_sizes, &screen_kinds, super_state.on);
            let label = labels.into_iter().nth(usize::from(screen));
            match (free, label) {
                (Some(track), Some((label, kind)))
                    if !super_state.on && !detached.iter().any(|one| one.screen == screen) =>
                {
                    // As large as the screen fits into most of this window's picture.
                    let (width, height) = screen_sizes
                        .get(usize::from(screen))
                        .map_or((1920, 1080), |(width, height)| {
                            (u32::from(*width).max(1), u32::from(*height).max(1))
                        });
                    let room = window.client_size();
                    let scale = (f64::from(room.0) * 0.75 / f64::from(width))
                        .min(f64::from(room.1) * 0.75 / f64::from(height))
                        .min(1.0);
                    let size = (
                        ((f64::from(width) * scale) as u32).max(480),
                        ((f64::from(height) * scale) as u32).max(270),
                    );
                    let tab = ScreenTab { label, kind, screen };
                    detached.push(crate::detached::Detached::open(
                        agent,
                        tab,
                        size,
                        track,
                        peer.track_sender(),
                        window.raw_handle(),
                        options.screen_tabs_test.clone(),
                        caps_told.clone(),
                    ));
                    // Its bar's microphone button as the session window's.
                    if let Some(new) = detached.last_mut() {
                        let (label, look) =
                            microphone_look(microphone.is_some(), &microphone_listening);
                        new.set_button(MENU_MICROPHONE, label, look);
                    }
                    pointer_to_windows!();
                    // The control center to it at once (to all of them again).
                    panel_sent = None;
                    lines.push(format!(
                        "{} ms: screen {} dragged off the title bar: in a window of its own ({}x{}, track {track})",
                        started.elapsed().as_millis(),
                        screen + 1,
                        size.0,
                        size.1
                    ));
                    // The session window showed it: the first screen not in a window of its own instead.
                    let away: Vec<u8> = detached.iter().map(|one| one.screen).collect();
                    match (0..screen_count).find(|index| !away.contains(index)) {
                        Some(next) if screen == current_screen => {
                            screen_picked!(next);
                            peer.send_data(Message::Command(Command::Screen(next)).encode());
                        }
                        _ => show_screens!(),
                    }
                    // Then that PC shows it on its track (after the picture left it: never captured twice).
                    let command = Command::StreamScreen { track, screen };
                    peer.send_data(Message::Command(command).encode());
                }
                _ => lines.push(format!(
                    "screen {} dragged off the title bar: not now ({} of {stream_tracks} more screens shown)",
                    screen + 1,
                    detached.len()
                )),
            }
        }};
    }
    // A choice in the Network group: kept for the next sessions, and this session gathers again as it says and restarts
    // ICE when it was given a relay (a direct connection has none: from the next session); said in the title.
    macro_rules! change_relay {
        ($choice:expr, $said:expr) => {{
            let choice: RelayChoice = $choice;
            if let Err(error) = choice.save() {
                lines.push(format!("relay choice: not kept: {error}"));
            }
            lines.push(format!(
                "relay choice: always through a relay {}, relay server {}",
                if choice.always { "on" } else { "off" },
                if choice.server.is_empty() {
                    "automatic"
                } else {
                    &choice.server
                }
            ));
            peer.set_relay_choice(choice.clone());
            relay_panel.choice = choice;
            show_relay_choice(&window, &relay_panel);
            let then = if relay_panel.live {
                restarter.gather_again(lines);
                tr("The session reconnects with it.")
            } else {
                tr("It applies from the next session (this one has no relay server).")
            };
            status.notice(&format!("{} {then}", $said));
        }};
    }
    // Tests (--relay-test): the Network group's choices as a person makes them; the last path and when it came.
    let mut relay_test = options.relay_test.then(RelayTest::default);
    let mut last_path: Option<(String, Instant)> = None;
    let mut lock_after = saved.lock_after == Some(true);
    window.check_menu_item(MENU_LOCK_AFTER, lock_after);
    let (mut fps_cap, mut quality) = options.picture.unwrap_or((
        saved
            .fps
            .filter(|fps| MENU_FPS.iter().any(|(_, value, _)| value == fps))
            .unwrap_or(60),
        saved.quality().unwrap_or(Quality::Balanced),
    ));
    // The bitrate's ceiling asked for ("Custom bitrate..."; 0: as the quality says).
    let mut custom_kbit = options.max_bitrate.or(saved.max_bitrate).unwrap_or(0);
    let show_picture_choice = |window: &Window, fps_cap: u8, quality: Quality| {
        for (id, fps, _) in MENU_FPS {
            window.check_menu_item(id, fps == fps_cap);
        }
        for (id, level, _) in MENU_QUALITY {
            window.check_menu_item(id, level == quality);
        }
    };
    show_picture_choice(&window, fps_cap, quality);
    let mut terminals = TerminalWindows::default();
    // Port mapping (on the command lines' stream).
    let mut tunnels = queqiao_tunnel::Tunnels::new();
    // Tests (--tunnel-test): the page fetched through the mapping comes back here.
    let (tunnel_answer, tunnel_result) = std::sync::mpsc::channel::<String>();
    let mut tunnel_test_started = false;
    // The file picker runs on a thread of its own (the session goes on meanwhile); the files chosen come back here.
    let (picked_files, picked) = std::sync::mpsc::channel::<Vec<PathBuf>>();
    let pick_title = trf("Send files to {name}", &[("name", agent)]);
    let owner = window.hwnd().0 as isize;
    let start_picker = || {
        let (title, back) = (pick_title.clone(), picked_files.clone());
        std::thread::spawn(move || {
            let owner = queqiao_display::owner_from_raw(owner);
            let _ = back.send(queqiao_display::pick_files(Some(owner), &title));
        });
    };
    // What the main window asked for (files or a command line only, see `side_only`): its window now. That PC's
    // folders are asked for once the files channel opens; the command line is opened there once the session is.
    match options.then {
        Some(Then::Terminal) => terminals.open_early(agent, lines),
        Some(Then::Files) => files_ui.open(&mut transfers, lines),
        None => {}
    }
    if side_only {
        lines.push("files or command line only: no desktop view, no pictures".into());
    }
    // Queqiao's bar at the top (tucked away when the pointer leaves it; in a window as in full screen, below the
    // window's title bar with the screens' tabs): the other PC's name with the delay's dot
    // and the session's time, file transfer, Ctrl+Alt+Del, full screen, the control center (everything else, grouped)
    // and End; the card of figures at the bottom right. The window's menu (Alt+Space) stays.
    use queqiao_display::{BAR_MORE, Figures, SessionOverlay};
    let mut overlay = SessionOverlay::new(window.hwnd(), agent, bar_buttons())
        .map_err(|e| lines.push(format!("overlay: {}", describe(e))))
        .ok();
    // The bar's microphone button (on each window's bar) as the microphone is: off, on, or heard there.
    macro_rules! show_microphone {
        () => {{
            let (label, look) = microphone_look(microphone.is_some(), &microphone_listening);
            #[cfg(any(windows, target_os = "linux"))]
            for one in detached.iter_mut() {
                one.set_button(MENU_MICROPHONE, label.clone(), look);
            }
            if let Some(overlay) = overlay.as_mut() {
                overlay.set_button(MENU_MICROPHONE, &label, look);
            }
        }};
    }
    // Keys go to that PC for its own input method: this PC's never composes in the session window.
    lines.push(format!(
        "this PC's input method in the session window: {}",
        if window.has_input_method() {
            "on"
        } else {
            "off"
        }
    ));
    // The card of figures (the network's state) shows from the start, unless the person turned it off last time; they
    // drag it about or close it.
    if let Some(overlay) = overlay.as_mut() {
        let card = saved.figures != Some(false);
        overlay.set_card(card);
        window.check_menu_item(MENU_FIGURES, card);
        // The bar where the person dragged it last (a user's report, 2026-12-07: it covered text there).
        overlay.set_bar_place(saved.bar);
    }
    if options.figures
        && let Some(overlay) = overlay.as_mut()
    {
        overlay.keep_bar_out(true);
        // "Full screen" as under the pointer: its highlight (and its tip on a bar without labels) in the picture.
        overlay.hover_for_test(Some(2));
        window.check_menu_item(MENU_FIGURES, true);
    }
    // Tests: the picture of the window with its overlays, taken once, a few seconds after the first picture.
    let mut overlay_picture = options.ui_pictures.clone();
    let mut course: Vec<String> = Vec::new();
    let mut course_at = (Instant::now(), 0usize, 0u32, 0u32);
    // After a loss: the last good picture kept until a keyframe comes.
    let mut held_after_loss = false;
    // When a picture was last shown (one is shown at least every 100 ms while the viewer is behind).
    let mut last_presented = Instant::now();
    // Tests (--frame-times): a line for each picture shown, its time stamp and when (µs since 1970).
    let mut frame_times = options
        .frame_times
        .as_ref()
        .and_then(|path| std::fs::File::create(path).ok())
        .map(std::io::BufWriter::new);
    // Tests: pictures after a loss and after a keyframe (taken, and when due).
    let mut moment_pictures = (0u32, 0u32);
    let mut due_pictures: Vec<(Instant, String)> = Vec::new();
    // Then one with the bar let go, tucked into its tab (unless the pointer is at the top of the window).
    let mut tucked_picture: Option<(PathBuf, Instant)> = None;
    // Tests: the control center opened by the bar's button (when, the step, the button's corner on the screen).
    let mut panel_test: Option<PanelTest> = None;
    // Tests: the window test's next step.
    let mut window_test_step: u8 = 0;
    window.check_menu_item(MENU_PRIVACY, privacy_on);
    window.set_full_screen(options.full_screen || window_kept.is_some_and(|kept| kept.full_screen));
    window.check_menu_item(MENU_SOUND, sound_on);
    let mut closed = None;
    LOST.with_borrow_mut(|lost| *lost = None);
    // The agent's last notice and when it came (shown if the agent ends the session right after it).
    let mut last_notice: Option<(String, Instant)> = None;

    // The choices as they are now (SessionChoices), compared with what the session started with: what the person
    // changed is kept for the next sessions, once a second at most (and at the end).
    macro_rules! choices_now {
        () => {{
            let mut now = SessionChoices {
                fps: Some(fps_cap),
                max_bitrate: Some(custom_kbit),
                chroma444: Some(chroma444),
                ten_bit: Some(ten_bit),
                resolution: Some(resolution),
                sound: Some(sound_on),
                volume: Some(volume),
                mute_speakers: Some(speakers_muted),
                restore_speakers: Some(restore_speakers),
                lock_after: Some(lock_after),
                opacity: Some(window.opacity()),
                on_top: Some(on_top),
                actual_size: Some(window.picture_scale() == PictureScale::Actual),
                pointer_shape: Some(pointer_shape_on),
                mouse_speed: Some(mouse_speed),
                shortcuts: Some(window.is_sending_shortcuts()),
                figures: overlay.as_ref().map(|overlay| overlay.card_shown()),
                privacy: Some(privacy_on),
                microphone: Some(microphone_wanted),
                microphone_default: Some(microphone_as_default),
                screen: screen_wanted,
                pen: Some(drawing.pen()),
                bar: overlay.as_ref().and_then(|overlay| overlay.bar_place()),
                ..Default::default()
            };
            now.set_quality(quality);
            now.set_codec(codec_choice);
            if let Some(display) = display_wanted {
                now.set_display(display);
            }
            // The window: its own state followed while not in full screen (not while minimized: its size then is
            // none, nor while hidden by the boss key); as kept in a session without one shown.
            if side_only {
                now.window = saved.window.clone();
            } else {
                let full_screen = window.is_full_screen();
                if !full_screen && !boss_hidden {
                    let size = window.client_size();
                    if window.is_maximized() {
                        window_under.0 = true;
                    } else if size.0 >= 320 && size.1 >= 200 {
                        window_under = (false, size);
                    }
                }
                now.set_window(queqiao_core::viewer_settings::WindowChoice {
                    full_screen,
                    maximized: window_under.0,
                    size: window_under.1,
                });
            }
            now
        }};
    }
    let start_choices = choices_now!();
    // A change to the picture's choices (codec, colour, size, that PC's resolution and screen) is kept only once pictures
    // came with it: one that PC cannot make would otherwise end every later session at its start.
    let mut picture_trial = PictureTrial::new(&start_choices);
    if remember {
        lines.push(format!(
            "session choices: {}; at most {} frames per second (0: as many as that screen shows)",
            if saved_own {
                "that PC's own"
            } else {
                "those last made on this PC"
            },
            start_choices.fps.unwrap_or(0)
        ));
    }
    // That PC's own as kept, and the choices made in this session (for those last made here, where a PC without its
    // own starts).
    let mut kept_choices = saved.clone();
    let mut chosen_here = SessionChoices::default();
    // A PC without its own choices gets them at the first keeping (those it started with): from then on, choices made
    // with other PCs no longer change them.
    let mut kept_once = saved_own || own_device.is_none();
    let mut choices_checked = Instant::now();
    // The choices to keep now, saved when they differ from those kept (the value: that PC's own and those made in this
    // session, as kept then).
    macro_rules! keep_choices {
        ($ended_here:expr) => {{
            let mut now = choices_now!();
            picture_trial.hold(
                &mut now,
                Instant::now(),
                u64::from(stats.shown),
                $ended_here,
            );
            let next = SessionChoices::merged(&kept_choices, &start_choices, &now);
            let chosen = SessionChoices::merged(&chosen_here, &start_choices, &now);
            if (next != kept_choices || chosen != chosen_here || !kept_once)
                && let Err(error) = SessionChoices::keep(own_device.as_deref(), &next, &chosen)
            {
                lines.push(format!("session choices: not kept: {error}"));
            }
            (next, chosen)
        }};
    }

    'session: loop {
        watchdog.step("the loop's own work", 0);
        if remember && choices_checked.elapsed() >= Duration::from_secs(1) {
            choices_checked = Instant::now();
            (kept_choices, chosen_here) = keep_choices!(false);
            kept_once = true;
        }
        if let Some(overlay) = overlay.as_mut() {
            overlay.tick();
            if overlay.take_card_closed() {
                window.check_menu_item(MENU_FIGURES, false);
                lines.push("card of figures: closed with its button".to_string());
            }
        }
        if let Some(shown) = first_picture_after
            && started.elapsed() > shown + Duration::from_secs(options.picture_at.unwrap_or(3))
            && let Some(folder) = overlay_picture.take()
        {
            let path = folder.join("viewer_session.bmp");
            match queqiao_display::save_screen_picture(window.hwnd(), &path) {
                Ok(()) => lines.push(format!("session picture: {}", path.display())),
                Err(error) => lines.push(format!("session picture: {error}")),
            }
            if let Some(overlay) = overlay.as_mut() {
                // The bar's "Control center" as a click on it gives it; then (panel_test) whether it opened, the
                // Picture group open beside it in a picture, closed again.
                if overlay.click_for_test(BAR_MORE) {
                    panel_test = Some((Instant::now(), 0, overlay.anchor_of(BAR_MORE)));
                } else {
                    lines.push("bar: no Control center button to click".to_string());
                }
                overlay.keep_bar_out(false);
                overlay.hover_for_test(None);
            }
            tucked_picture = Some((folder, Instant::now() + Duration::from_millis(2000)));
        }
        if let Some((since, step, anchor)) = panel_test
            && let Some(folder) = &options.ui_pictures
        {
            let at = since.elapsed();
            if step == 0 && at > Duration::from_millis(400) {
                lines.push(format!(
                    "control center open after the click: {}",
                    window.panel_open()
                ));
                // A picture of it as the click opened it (the column), closed, then opened again with the Picture group
                // beside it (or a menu inside Screen: its first, "Other resolutions", or its second, "Other scaling
                // rates").
                if window.panel_open() {
                    let path = folder.join("viewer_panel_column.bmp");
                    match window.save_panel_picture(&path) {
                        Ok(()) => lines.push(format!("control center column: {}", path.display())),
                        Err(error) => lines.push(format!("control center column: {error}")),
                    }
                    window.open_panel(anchor.unwrap_or((0, 0)), &[]);
                }
                let groups: Vec<usize> = match options.ui_panel_inner {
                    Some(nth) => {
                        let inner = crate::control::screen_items(
                            &screen_list,
                            that_resolution.as_ref(),
                            &super_state,
                        )
                        .iter()
                        .enumerate()
                        .filter(|(_, item)| {
                            matches!(item, queqiao_display::PanelItem::Group { .. })
                        })
                        .nth(nth)
                        .map(|(index, _)| index);
                        std::iter::once(0).chain(inner).collect()
                    }
                    None => vec![
                        options
                            .ui_panel_group
                            .unwrap_or(crate::control::GROUP_PICTURE),
                    ],
                };
                window.open_panel(anchor.unwrap_or((0, 0)), &groups);
                panel_test = Some((since, 1, anchor));
            } else if step == 1 && at > Duration::from_millis(1300) {
                let path = folder.join("viewer_panel.bmp");
                match window.save_panel_picture(&path) {
                    Ok(()) => lines.push(format!("control center picture: {}", path.display())),
                    Err(error) => lines.push(format!("control center picture: {error}")),
                }
                panel_test = Some((since, 2, anchor));
            } else if step == 2 && at > Duration::from_millis(1700) {
                if window.panel_open() {
                    window.open_panel(anchor.unwrap_or((0, 0)), &[]);
                }
                lines.push(format!("control center closed: {}", !window.panel_open()));
                panel_test = None;
            }
        }
        // Window test (--window-test): from 2 s after the first picture, a step every 1.2 s. As the person does it:
        // the pointer at the top brings the bar out (it is not kept out), full screen on and off, maximised, minimised.
        if options.window_test
            && window_test_step < WINDOW_TEST_STEPS
            && let Some(shown) = first_picture_after
            && let Some(overlay) = overlay.as_mut()
            && started.elapsed()
                > shown + Duration::from_millis(2000 + 1200 * u64::from(window_test_step))
        {
            let ((bar_shown, bar_front), (card_shown, card_front)) = overlay.shown_for_test();
            let (bar_seen, bar_place) = overlay.bar_seen_for_test();
            let state = format!(
                "bar shown {bar_shown}, in front {bar_front}, seen {bar_seen}; card shown {card_shown}, in front {card_front} ({bar_place})"
            );
            match window_test_step {
                0 => {
                    overlay.set_card(true);
                    window.set_full_screen(true);
                }
                1 | 3 | 6 | 8 | 11 => overlay.point_at_top_for_test(),
                2 => {
                    lines.push(format!("window test: in full screen: {state}"));
                    window.set_full_screen(false);
                }
                4 => {
                    lines.push(format!("window test: after full screen: {state}"));
                    window.set_maximized(true);
                }
                5 => window.set_full_screen(true),
                7 => {
                    lines.push(format!("window test: maximized, in full screen: {state}"));
                    window.set_full_screen(false);
                }
                9 => {
                    lines.push(format!(
                        "window test: maximized, after full screen: {state}"
                    ));
                    window.set_maximized(false);
                    window.set_minimized(true);
                }
                // Figures came (once a second) while minimised.
                10 => {
                    lines.push(format!("window test: minimized: {state}"));
                    window.set_minimized(false);
                }
                12 => {
                    lines.push(format!("window test: restored: {state}"));
                    // Dragged far out to the top left, then to the bottom right: it stays inside the window.
                    let first = overlay.drag_card_for_test(-5000, -5000);
                    let second = overlay.drag_card_for_test(10000, 10000);
                    lines.push(format!(
                        "window test: card inside the window after dragging it out: {}",
                        first && second
                    ));
                }
                // The bar dragged as the mouse drags it (a press moved past the drag distance): far out to the bottom
                // right, then to the top left, it stays inside the window, clicks nothing and its place is kept; then
                // back at the top centre.
                13 => {
                    let first = overlay.drag_bar_for_test(10000, 10000);
                    let second = overlay.drag_bar_for_test(-10000, -10000);
                    let kept = overlay.bar_place();
                    overlay.set_bar_place(None);
                    lines.push(format!(
                        "window test: bar inside the window after dragging it out: {} (kept {kept:?})",
                        first && second && kept.is_some()
                    ));
                }
                _ => {
                    overlay.close_card_for_test();
                    let ((_, _), (card_shown, _)) = overlay.shown_for_test();
                    lines.push(format!(
                        "window test: card closed by its button: {}",
                        !overlay.card_shown() && !card_shown
                    ));
                    lines.push("window test: done".to_string());
                }
            }
            window_test_step += 1;
        }
        if let Some(folder) = &options.ui_pictures {
            let now = Instant::now();
            for (_, name) in due_pictures.iter().filter(|(at, _)| *at <= now) {
                let path = folder.join(name);
                match queqiao_display::save_screen_picture(window.hwnd(), &path) {
                    Ok(()) => lines.push(format!(
                        "{} ms: picture {}",
                        started.elapsed().as_millis(),
                        path.display()
                    )),
                    Err(error) => lines.push(format!("picture {name}: {error}")),
                }
            }
            due_pictures.retain(|(at, _)| *at > now);
        }
        if let Some((folder, since)) = &tucked_picture
            && since.elapsed() > Duration::from_millis(2500)
        {
            let path = folder.join("viewer_session_tucked.bmp");
            match queqiao_display::save_screen_picture(window.hwnd(), &path) {
                Ok(()) => lines.push(format!("session picture: {}", path.display())),
                Err(error) => lines.push(format!("session picture: {error}")),
            }
            tucked_picture = None;
        }
        // Files from the picker go as dropped ones do.
        while let Ok(paths) = picked.try_recv() {
            for path in &paths {
                match transfers.send(path) {
                    Ok(()) => lines.push(format!("sending {}", path.display())),
                    Err(error) => lines.push(format!("not sent: {error}")),
                }
            }
        }
        // The report: once a second for the first two minutes, what arrived (Mbit/s), frames shown, L: frames after a
        // loss among them.
        if course.len() < 120 && course_at.0.elapsed() >= Duration::from_secs(1) {
            let seconds = course_at.0.elapsed().as_secs_f64();
            course.push(format!(
                "{:.1}@{:.0}{}",
                (stats.bytes - course_at.1) as f64 * 8.0 / seconds / 1e6,
                f64::from(stats.shown - course_at.2) / seconds,
                if stats.lost > course_at.3 { "L" } else { "" }
            ));
            course_at = (Instant::now(), stats.bytes, stats.shown, stats.lost);
        }
        if let Some((fps, rate)) = status.update(&window, &stats)
            && let Some(overlay) = overlay.as_mut()
        {
            let codec = match decoder_codec {
                queqiao_core::protocol::VideoCodec::Av1 => "AV1",
                queqiao_core::protocol::VideoCodec::H265 => "H.265",
                queqiao_core::protocol::VideoCodec::H264 => "H.264",
            };
            // The decoder's own word (NVDEC's name has no "D3D11" in it: the card said "CPU" for it, 2026-11-27).
            let place = if decoder.is_hardware() { "GPU" } else { "CPU" };
            let figures = Figures {
                relayed: status.relayed,
                transport: status.transport,
                relay: if status.relayed {
                    queqiao_core::text::relay_place(&status.relay)
                } else {
                    String::new()
                },
                delay_ms: stats.rtt_ms.last().copied(),
                fps,
                rate,
                encoding: match &remote_encoder {
                    Some((picture, gpu)) => {
                        format!("{picture} · {}", if *gpu { "GPU" } else { "CPU" })
                    }
                    None => codec.to_string(),
                },
                decoding: format!("{codec} · {place}"),
                picture: picture_size,
                elapsed: started.elapsed(),
                delays: stats.rtt_ms.iter().rev().take(40).rev().copied().collect(),
            };
            // The screens' own windows' bars too (their name's delay dot and the session's time).
            #[cfg(any(windows, target_os = "linux"))]
            for one in detached.iter_mut() {
                one.set_figures(figures.clone());
            }
            overlay.set_figures(figures);
        }
        if end.is_some_and(|end| Instant::now() > end) {
            break;
        }
        if connected_after.is_none() && started.elapsed() > CONNECT_LIMIT {
            closed = Some(format!(
                "could not connect within {} s",
                CONNECT_LIMIT.as_secs()
            ));
            // Files or a command line only: no session window showed the connecting, and the window that came would
            // go without a word.
            if side_only && options.may_ask() {
                show_error(
                    tr("Queqiao"),
                    &trf(
                        "Could not connect to {name}: {error}",
                        &[
                            ("name", agent),
                            ("error", tr("no connection was made within 30 seconds")),
                        ],
                    ),
                );
            }
            break;
        }
        let pump_start = Instant::now();
        let open = window.pump();
        stats.pump_ms.push(pump_start.elapsed().as_secs_f64() * 1e3);
        // On a screen another GPU shows: drawn there from now on (gpu_follow.rs).
        #[cfg(windows)]
        {
            let (device_now, context_now) = own_gpu
                .as_ref()
                .map_or((device, context), |(device, context)| (device, context));
            match gpu_follow.step(
                &window,
                &mut presenter,
                device_now,
                context_now,
                decoder_codec,
            )? {
                Some(crate::gpu_follow::Change::Moved {
                    device: new_device,
                    context: new_context,
                    decoder: new_decoder,
                    line,
                }) => {
                    // What the device before made goes with it; the next picture is decoded there from a keyframe.
                    last_shown = None;
                    decoded.clear();
                    spare_decoders.clear();
                    decoder = new_decoder;
                    own_gpu = Some((new_device, new_context));
                    gpu_waits_keyframe = true;
                    shown_placement = None;
                    peer.request_keyframe();
                    lines.push(format!("{} ms: {line}", started.elapsed().as_millis()));
                    if let Some(tell) = recovery.decoder_takes(
                        decoder_codec,
                        !recovery_off
                            && queqiao_codec::takes_recovery_frames(decoder.name(), decoder_codec),
                    ) {
                        peer.send_data(tell.encode());
                    }
                    peer.picture_recovers(recovery.on());
                }
                Some(crate::gpu_follow::Change::Stayed(line)) => {
                    shown_placement = None;
                    lines.push(format!("{} ms: {line}", started.elapsed().as_millis()));
                }
                None => {}
            }
        }
        // The last picture again where the window lost it (Linux and macOS), or where it is to be placed otherwise now
        // (scrolled, resized, fitted or at its own size): the remote screen may send no new one.
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        let lost = window.needs_repaint();
        #[cfg(windows)]
        let lost = false;
        if let Some(picture) = &last_shown {
            let size = (picture.width, picture.height);
            let placement = window.placement(size);
            if lost || shown_placement != Some(placement) {
                let _ = presenter.show(&picture.texture, size, &window);
                shown_placement = Some(placement);
            }
        }
        for slow in window.take_slow_messages() {
            lines.push(format!(
                "slow at {} ms: {slow}",
                started.elapsed().as_millis()
            ));
        }
        if !open {
            closed = Some("the window was closed".to_string());
            break;
        }
        // Tests (--annotate-flood): drawing steps far faster than a person's, straight to that PC.
        if let Some(flood) = flood.as_mut()
            && first_picture_after.is_some()
        {
            for message in flood.messages() {
                peer.send_data(message.encode());
            }
        }
        // Tests (--annotate-test): drawing through the window's own events, as a person's.
        let mut test_events = std::mem::take(&mut later_events);
        if let Some(test) = draw_test.as_mut() {
            let since_first = first_picture_after.map(|at| started.elapsed().saturating_sub(at));
            let (events, picture_due) = test.events(
                since_first,
                &mut drawing,
                picture_size,
                window.client_size(),
            );
            test_events.extend(events);
            if picture_due {
                due_pictures.push((Instant::now(), "viewer_annotation.bmp".into()));
            }
        }
        if let Some(test) = relay_test.as_mut() {
            let since_first = first_picture_after.map(|at| started.elapsed().saturating_sub(at));
            // The relay server to choose: the one --relay-test-server names (its place in the list), else the first.
            let names = relay_panel.names();
            let first_relay = match &options.relay_test_server {
                Some(wanted) => names
                    .iter()
                    .position(|name| name.eq_ignore_ascii_case(wanted))
                    .map(|at| (names[at].clone(), at)),
                None => names.first().map(|name| (name.clone(), 0)),
            };
            test_events.extend(test.events(
                since_first,
                last_path.as_ref(),
                first_relay,
                (restarter.restarts, restarter.busy()),
                lines,
            ));
        }
        // A window of this viewer came to the front: this PC's Caps Lock told afresh (caps_lock.rs).
        if tells_caps_lock
            && caps_front.came(Instant::now(), crate::caps_lock::in_front)
            && channel_open
            && let Some(message) = caps_told.again(queqiao_input::caps_lock_state())
        {
            peer.send_data(message.encode());
        }
        // What another viewer of this PC was started for, handed to this window, the device's one here
        // (window_claim.rs; the user, 2026-12-06: "each remote device can have at most one connection window open"):
        // Connect brings it to the front, and makes a files or command line only session the whole one (that PC
        // sends pictures again, a keyframe first); Send files and Command line open here.
        for ask in crate::window_claim::asks() {
            match ask {
                crate::window_claim::Ask::Front if side_only => {
                    side_only = false;
                    tells_caps_lock = !options.input_test;
                    peer.send_data(Message::Command(Command::Pause(false)).encode());
                    window.come_forward();
                    lines.push(
                        "Connect clicked for this device: the files or command line only session shows its desktop now"
                            .into(),
                    );
                }
                crate::window_claim::Ask::Front => {
                    // Hidden by the boss key: shown again with its sound, as by the key.
                    if boss_hidden {
                        later_events.push(WindowEvent::Hotkey(BOSS_HOTKEY));
                    }
                    window.come_forward();
                    lines.push(
                        "Connect clicked for this device: its window brought to the front".into(),
                    );
                }
                crate::window_claim::Ask::Files => {
                    lines.push("Send files clicked for this device: in this window".into());
                    files_ui.open(&mut transfers, lines);
                }
                crate::window_claim::Ask::Terminal => {
                    lines.push("Command line clicked for this device: from this window".into());
                    if channel_open {
                        terminals.open(&peer, agent, false, lines);
                    } else {
                        terminals.open_early(agent, lines);
                    }
                }
            }
        }
        let events = window.take_events();
        // Caps Lock here at each of them, read only when a key goes down among them.
        caps_here.batch(&events, queqiao_input::caps_lock_state);
        for event in events.into_iter().chain(test_events) {
            let (step, detail) = window_step(&event);
            watchdog.step(step, detail);
            let caps_lock_here = caps_here.at(&event);
            // The title bar's tabs (Windows): a tab is that screen's menu item, "+" the control center's "Add a
            // virtual screen"; a tab's close button takes that added screen away.
            let event = match event {
                WindowEvent::Screen(ScreenAction::Show(index)) => {
                    WindowEvent::Menu(MENU_SCREENS + 16 * u16::from(index))
                }
                WindowEvent::Screen(ScreenAction::Add) => WindowEvent::Menu(MENU_ADD_SCREEN),
                WindowEvent::Screen(ScreenAction::Detach { screen, .. }) => {
                    #[cfg(any(windows, target_os = "linux"))]
                    detach!(screen);
                    #[cfg(not(any(windows, target_os = "linux")))]
                    let _ = screen;
                    continue;
                }
                // Only a screen's own window asks it (detached.rs).
                WindowEvent::Screen(ScreenAction::Merge) => continue,
                WindowEvent::Screen(ScreenAction::Remove(index)) => {
                    if screen_kinds.get(usize::from(index)) == Some(&SCREEN_ADDED) {
                        let command = Command::RemoveScreen(index);
                        peer.send_data(Message::Command(command).encode());
                        lines.push(format!("sent command: {command:?}"));
                    }
                    continue;
                }
                other => other,
            };
            // Every command chosen (a click on the bar or the control center; Super Screen's among them).
            if let WindowEvent::Menu(id) = event {
                watchdog.note(&format!("menu command {id:#x}"));
            }
            // The control center's volume slider.
            if let WindowEvent::Value { id, value } = event {
                if id == MENU_VOLUME {
                    volume = value;
                    player.set_volume(value);
                }
                continue;
            }
            if let WindowEvent::Menu(id) = event {
                let command = match id {
                    MENU_CTRL_ALT_DEL => Some(Command::CtrlAltDel),
                    MENU_LOCK => Some(Command::Lock),
                    MENU_RESTART_QUEQIAO => Some(Command::RestartQueqiao),
                    id if MENU_FPS.iter().any(|(item, _, _)| *item == id) => {
                        let refresh_before = super_refresh(fps_cap, local_hz);
                        fps_cap = MENU_FPS.iter().find(|(item, _, _)| *item == id).map_or(60, |(_, fps, _)| *fps);
                        show_picture_choice(&window, fps_cap, quality);
                        let picture = Command::Picture { fps: fps_to_ask(fps_cap, local_hz), quality };
                        // A Super Screen on refreshes at the frame rate chosen: made again at the new rate, after the
                        // picture's new rate (which the new screen then gives).
                        let refresh = super_refresh(fps_cap, local_hz);
                        if super_state.on && refresh != refresh_before {
                            peer.send_data(Message::Command(picture).encode());
                            lines.push(format!("sent command: {picture:?}"));
                            Some(Command::SuperScreen {
                                width: super_state.size.0,
                                height: super_state.size.1,
                                refresh,
                                scale: super_state.scale_for(super_state.size, window.client_size(), window.dpi()),
                            })
                        } else {
                            Some(picture)
                        }
                    }
                    id if MENU_QUALITY.iter().any(|(item, _, _)| *item == id) => {
                        quality = MENU_QUALITY
                            .iter()
                            .find(|(item, _, _)| *item == id)
                            .map_or(Quality::Balanced, |(_, level, _)| *level);
                        show_picture_choice(&window, fps_cap, quality);
                        Some(Command::Picture { fps: fps_to_ask(fps_cap, local_hz), quality })
                    }
                    id if id >= MENU_SCREENS && id < MENU_SCREENS + 16 * u16::from(screen_count) => {
                        let index = ((id - MENU_SCREENS) / 16) as u8;
                        screen_picked!(index);
                        Some(Command::Screen(index))
                    }
                    // A virtual screen beside that PC's own, as large as the screen this window is on, things on it
                    // as large in this window as on this PC's own (as Super Screen's scale); that PC shows it then.
                    MENU_ADD_SCREEN if screens_more > 0 && !side_only => {
                        let size = window
                            .monitor_rect()
                            .map(|area| {
                                (
                                    (area.right - area.left).clamp(640, 7680) as u16,
                                    (area.bottom - area.top).clamp(480, 4320) as u16,
                                )
                            })
                            .unwrap_or((1920, 1080));
                        let scale = super_state.scale_for(size, window.client_size(), window.dpi());
                        display_wanted = None;
                        Some(Command::AddScreen {
                            width: size.0,
                            height: size.1,
                            scale,
                        })
                    }
                    MENU_REMOVE_SCREEN
                        if screen_kinds.get(usize::from(current_screen)) == Some(&SCREEN_ADDED) =>
                    {
                        Some(Command::RemoveScreen(current_screen))
                    }
                    MENU_SUPER_OFF => {
                        super_kept.set_size(None);
                        keep_super!();
                        Some(Command::SuperScreen { width: 0, height: 0, refresh: 0, scale: 0 })
                    }
                    MENU_SUPER_FIT => {
                        let (width, height) = super_fit(window.client_size());
                        let scale = super_state.scale_for((width, height), window.client_size(), window.dpi());
                        super_kept.set_fit((width, height));
                        keep_super!();
                        Some(Command::SuperScreen { width, height, refresh: super_refresh(fps_cap, local_hz), scale })
                    }
                    id if (MENU_SUPER_SIZES..MENU_SUPER_SIZES + 16 * crate::control::SUPER_SIZES.len() as u16).contains(&id) => {
                        let (width, height) = crate::control::SUPER_SIZES[usize::from((id - MENU_SUPER_SIZES) / 16)];
                        let scale = super_state.scale_for((width, height), window.client_size(), window.dpi());
                        super_kept.set_size(Some((width, height)));
                        keep_super!();
                        Some(Command::SuperScreen { width, height, refresh: super_refresh(fps_cap, local_hz), scale })
                    }
                    // The scale: remembered for the next Super Screen, and changed at once on the one that is on (only
                    // the scale; the virtual screen stays).
                    id if id == MENU_SUPER_SCALE_AUTO
                        || (MENU_SUPER_SCALES..MENU_SUPER_SCALES + 16 * crate::control::SUPER_SCALES.len() as u16).contains(&id) =>
                    {
                        super_state.scale = (id != MENU_SUPER_SCALE_AUTO)
                            .then(|| crate::control::SUPER_SCALES[usize::from((id - MENU_SUPER_SCALES) / 16)]);
                        super_kept.scale = super_state.scale.unwrap_or(0);
                        keep_super!();
                        window.check_menu_item(MENU_SUPER_SCALE_AUTO, super_state.scale.is_none());
                        for (index, scale) in crate::control::SUPER_SCALES.iter().enumerate() {
                            window.check_menu_item(MENU_SUPER_SCALES + 16 * index as u16, super_state.scale == Some(*scale));
                        }
                        super_state.on.then(|| Command::SuperScreen {
                            width: super_state.size.0,
                            height: super_state.size.1,
                            refresh: super_refresh(fps_cap, local_hz),
                            scale: super_state.scale_for(super_state.size, window.client_size(), window.dpi()),
                        })
                    }
                    MENU_DISPLAY_OWN => {
                        display_wanted = Some(DisplayChoice::Own);
                        Some(Command::DisplayMode { width: 0, height: 0 })
                    }
                    id if (MENU_DISPLAY_MODES..MENU_DISPLAY_MODES + 16 * MAX_DISPLAY_MODES).contains(&id) => that_resolution
                        .as_ref()
                        .and_then(|display| display.sizes.get(usize::from((id - MENU_DISPLAY_MODES) / 16)).copied())
                        .map(|(width, height)| {
                            display_wanted = Some(DisplayChoice::Size(width, height));
                            Command::DisplayMode { width, height }
                        }),
                    id if MENU_RESOLUTION.iter().any(|(item, _, _)| *item == id) => {
                        resolution = MENU_RESOLUTION.iter().find(|(item, _, _)| *item == id).map_or(0, |(_, short, _)| *short);
                        show_resolution(&window, resolution);
                        Some(Command::Resolution(resolution))
                    }
                    MENU_TERMINAL => {
                        terminals.open(&peer, agent, false, lines);
                        None
                    }
                    id if crate::annotate::menu_ids().contains(&id) => {
                        for message in drawing.menu(id, Instant::now()) {
                            peer.send_data(message.encode());
                        }
                        show_drawing!();
                        if drawing.is_on() {
                            status.notice(tr("Drawing on that PC's screen: Esc ends it."));
                        }
                        None
                    }
                    MENU_PORT_MAPPING => {
                        port_mapping_menu(|items| popup_menu(window.hwnd(), items), &mut tunnels, lines);
                        None
                    }
                    // The Network group (the user, 2026-11-29): the relay switch, the relay server.
                    MENU_RELAY_ALWAYS => {
                        let mut choice = relay_panel.choice.clone();
                        choice.always = !choice.always;
                        let said = if choice.always {
                            tr("Always through a relay server: on.")
                        } else {
                            tr("Always through a relay server: off.")
                        };
                        change_relay!(choice, said);
                        None
                    }
                    MENU_RELAY_AUTO => {
                        let choice = RelayChoice { server: String::new(), ..relay_panel.choice.clone() };
                        change_relay!(choice, tr("Relay server: automatic."));
                        None
                    }
                    id if (MENU_RELAY_SERVERS..MENU_RELAY_SERVERS + 16 * MAX_RELAY_SERVERS).contains(&id) => {
                        if let Some(name) = relay_panel.names().get(usize::from((id - MENU_RELAY_SERVERS) / 16)).cloned() {
                            let said = trf("Relay server: {name}.", &[("name", &queqiao_core::text::relay_place(&name))]);
                            let choice = RelayChoice { server: name, ..relay_panel.choice.clone() };
                            change_relay!(choice, said);
                        }
                        None
                    }
                    MENU_SEND_FILES => {
                        start_picker();
                        None
                    }
                    MENU_FIGURES => {
                        if let Some(overlay) = overlay.as_mut() {
                            let on = !overlay.card_shown();
                            overlay.set_card(on);
                            window.check_menu_item(MENU_FIGURES, on);
                            lines.push(format!("card of figures: {}", if on { "on" } else { "off" }));
                        }
                        None
                    }
                    MENU_COMMAND_LINES => {
                        // Each command line: show (or detach), rename, end.
                        let open = terminals.list();
                        let labels: Vec<(u16, String)> = open
                            .iter()
                            .enumerate()
                            .flat_map(|(at, (_, name, shown))| {
                                let base = 0x2000 + (at as u16) * 4;
                                [
                                    if *shown {
                                        (base + 1, trf("{name}: detach (it keeps running)", &[("name", name)]))
                                    } else {
                                        (base, trf("{name}: show", &[("name", name)]))
                                    },
                                    (base + 2, trf("{name}: rename...", &[("name", name)])),
                                    (base + 3, trf("{name}: end", &[("name", name)])),
                                ]
                            })
                            .collect();
                        let items: Vec<(u16, &str, bool)> =
                            labels.iter().map(|(id, label)| (*id, label.as_str(), false)).collect();
                        if items.is_empty() {
                            std::thread::spawn(|| {
                                queqiao_display::show_info(tr("Queqiao"), tr("No command lines are open."))
                            });
                        } else if let Some(chosen) = popup_menu(window.hwnd(), &items) {
                            let at = usize::from((chosen - 0x2000) / 4);
                            let action = match (chosen - 0x2000) % 4 {
                                0 => LineAction::Show,
                                1 => LineAction::Detach,
                                2 => LineAction::Rename,
                                _ => LineAction::End,
                            };
                            if let Some((id, _, _)) = open.get(at) {
                                terminals.act(*id, action, &peer, lines);
                            }
                        }
                        None
                    }
                    MENU_PRIVACY => {
                        privacy_on = !privacy_on;
                        window.check_menu_item(MENU_PRIVACY, privacy_on);
                        Some(if privacy_on { Command::PrivacyOn } else { Command::PrivacyOff })
                    }
                    MENU_TRANSFERS | MENU_FILE_TRANSFER => {
                        files_ui.open(&mut transfers, lines);
                        None
                    }
                    MENU_NEXT_SCREEN | MENU_PREVIOUS_SCREEN if screen_count > 1 => {
                        let step = if id == MENU_NEXT_SCREEN { 1 } else { -1 };
                        screen_picked!(stepped_screen(current_screen, screen_count, step));
                        Some(Command::Screen(current_screen))
                    }
                    MENU_LOCK_AFTER => {
                        lock_after = !lock_after;
                        window.check_menu_item(MENU_LOCK_AFTER, lock_after);
                        Some(Command::LockAfter(lock_after))
                    }
                    MENU_END => {
                        closed = Some("ended here (control center)".to_string());
                        break 'session;
                    }
                    id if MENU_OPACITY.iter().any(|(item, _, _)| *item == id) => {
                        let percent = MENU_OPACITY.iter().find(|(item, _, _)| *item == id).map_or(100, |(_, percent, _)| *percent);
                        window.set_opacity(percent);
                        show_opacity(&window, percent);
                        None
                    }
                    // The picture at its own size in the window as it is (scroll bars where it is larger), or fitted to it.
                    MENU_ACTUAL_SIZE | MENU_FIT_WINDOW => {
                        window.set_picture_scale(if id == MENU_ACTUAL_SIZE {
                            PictureScale::Actual
                        } else {
                            PictureScale::Fit
                        });
                        show_picture_scale(&window);
                        None
                    }
                    // The control center's item, the window menu's and the bar's button.
                    MENU_MICROPHONE => {
                        let command = if microphone.take().is_some() {
                            microphone_wanted = false;
                            microphone_listening.clear();
                            microphone_told.clear();
                            window.check_menu_item(MENU_MICROPHONE, false);
                            Some(Command::Microphone(false))
                        } else {
                            microphone_wanted = true;
                            match peer.audio_sender() {
                                Ok(sender) => {
                                    microphone = Some(queqiao_audio::Capture::from_source(
                                        queqiao_audio::Source::Microphone(None),
                                        Box::new(move |packet, time| sender.send(packet, time)),
                                    ));
                                    window.check_menu_item(MENU_MICROPHONE, true);
                                    Some(Command::Microphone(true))
                                }
                                Err(error) => {
                                    lines.push(format!("microphone: not sent ({error})"));
                                    None
                                }
                            }
                        };
                        show_microphone!();
                        command
                    }
                    MENU_MICROPHONE_DEFAULT => {
                        microphone_as_default = !microphone_as_default;
                        window.check_menu_item(MENU_MICROPHONE_DEFAULT, microphone_as_default);
                        Some(Command::MicrophoneAsDefault(microphone_as_default))
                    }
                    MENU_POINTER_SHAPE => {
                        pointer_shape_on = !pointer_shape_on;
                        window.check_menu_item(MENU_POINTER_SHAPE, pointer_shape_on);
                        window.set_remote_cursor(
                            last_pointer
                                .as_ref()
                                .filter(|_| pointer_shape_on)
                                .and_then(queqiao_display::RemoteCursor::from_shape),
                        );
                        window.set_pointer_hidden(pointer_shape_on && pointer_hidden);
                        #[cfg(any(windows, target_os = "linux"))]
                        pointer_to_windows!();
                        None
                    }
                    id if MENU_CODEC.iter().any(|(item, _, _)| *item == id) => {
                        codec_choice = MENU_CODEC.iter().find(|(item, _, _)| *item == id).map_or_else(Default::default, |(_, choice, _)| *choice);
                        for (item, choice, _) in MENU_CODEC {
                            window.check_menu_item(item, choice == codec_choice);
                        }
                        Some(Command::VideoCodec {
                            prefer: codec_choice,
                            can_decode_av1: av1_for(codec_choice),
                            can_decode_hevc: hevc_caps,
                            chroma444,
                            ten_bit,
                            recovery: recovery.told(),
                        })
                    }
                    MENU_CHROMA444 | MENU_TEN_BIT => {
                        if id == MENU_CHROMA444 {
                            chroma444 = !chroma444;
                        } else {
                            ten_bit = !ten_bit;
                        }
                        window.check_menu_item(MENU_CHROMA444, chroma444);
                        window.check_menu_item(MENU_TEN_BIT, ten_bit);
                        Some(Command::VideoCodec {
                            prefer: codec_choice,
                            can_decode_av1: av1_for(codec_choice),
                            can_decode_hevc: hevc_caps,
                            chroma444,
                            ten_bit,
                            recovery: recovery.told(),
                        })
                    }
                    id if MENU_MOUSE_SPEED.iter().any(|(item, _, _)| *item == id) => {
                        mouse_speed = MENU_MOUSE_SPEED.iter().find(|(item, _, _)| *item == id).map_or(100, |(_, speed, _)| *speed);
                        show_speed(&window, mouse_speed);
                        mouse_rest = (0, 0);
                        None
                    }
                    MENU_HOTKEYS => {
                        // Each key in turn (Cancel keeps it); an empty boss key turns it off.
                        let mut changed = keys.clone();
                        let asks: [(&str, &mut String, bool); 5] = [
                            (tr("Full screen key (for example Ctrl+Alt+F):"), &mut changed.full_screen, false),
                            (tr("Game mouse key (for example Ctrl+Alt+M):"), &mut changed.game_mouse, false),
                            (tr("Boss key, hides this window at once (for example Ctrl+Alt+H; empty: none):"), &mut changed.boss_key, true),
                            (tr("Previous screen key (for example Ctrl+Alt+Left):"), &mut changed.previous_screen, false),
                            (tr("Next screen key (for example Ctrl+Alt+Right):"), &mut changed.next_screen, false),
                        ];
                        for (prompt, value, may_be_empty) in asks {
                            if let Some(typed) = ask_text(tr("Queqiao"), prompt, value) {
                                let typed = typed.trim().to_string();
                                match hotkeys::Hotkey::parse(&typed) {
                                    Some(key) => *value = key.text(),
                                    None if typed.is_empty() && may_be_empty => value.clear(),
                                    None => show_error(
                                        tr("Queqiao"),
                                        &trf("Not a key Queqiao can use: {key}. A key is Ctrl and/or Alt (Shift may be added) with one letter, digit, F1 to F12 or Enter, Space, Home and the like.", &[("key", &typed)]),
                                    ),
                                }
                            }
                        }
                        if changed != keys {
                            keys = changed;
                            if let Err(error) = keys.save() {
                                lines.push(format!("hotkeys: not kept: {error}"));
                            }
                            window.rename_menu_item(MENU_FULL_SCREEN, &trf("Full screen ({key})", &[("key", &keys.full_screen().text())]));
                            window.rename_menu_item(MENU_GAME_MOUSE, &trf("Game mouse ({key})", &[("key", &keys.game_mouse().text())]));
                            register_boss(&window, &keys, lines);
                            build_panel(&window, &screen_list, &keys, volume, that_resolution.as_ref(), &super_state, &relay_panel);
                            lines.push("hotkeys changed".into());
                        }
                        None
                    }
                    MENU_ON_TOP => {
                        on_top = !on_top;
                        window.set_always_on_top(on_top);
                        window.check_menu_item(MENU_ON_TOP, on_top);
                        None
                    }
                    MENU_CUSTOM_BITRATE => {
                        let typed = ask_text(tr("Queqiao"), tr("Highest bitrate in Mbit/s (0: as the quality setting says):"), "");
                        typed
                            .and_then(|text| text.trim().replace(',', ".").parse::<f64>().ok())
                            .filter(|mbit| mbit.is_finite() && *mbit >= 0.0)
                            .map(|mbit| Command::MaxBitrate((mbit * 1000.0).min(f64::from(u32::MAX)) as u32))
                    }
                    MENU_SHORTCUTS => {
                        let on = !window.is_sending_shortcuts();
                        window.set_send_shortcuts(on);
                        window.check_menu_item(MENU_SHORTCUTS, window.is_sending_shortcuts());
                        None
                    }
                    MENU_MUTE_SPEAKERS => {
                        speakers_muted = !speakers_muted;
                        window.check_menu_item(MENU_MUTE_SPEAKERS, speakers_muted);
                        Some(Command::MuteSpeakers(speakers_muted))
                    }
                    MENU_RESTORE_SPEAKERS => {
                        restore_speakers = !restore_speakers;
                        window.check_menu_item(MENU_RESTORE_SPEAKERS, restore_speakers);
                        Some(Command::RestoreSpeakersAfter(restore_speakers))
                    }
                    MENU_GAME_MOUSE => {
                        let on = !window.is_game_mouse();
                        window.set_game_mouse(on);
                        window.check_menu_item(MENU_GAME_MOUSE, on);
                        None
                    }
                    MENU_FULL_SCREEN => {
                        let on = !window.is_full_screen();
                        window.set_full_screen(on);
                        None
                    }
                    MENU_SOUND => {
                        sound_on = !sound_on;
                        player.set_muted(!sound_on);
                        window.check_menu_item(MENU_SOUND, sound_on);
                        Some(if sound_on { Command::SoundOn } else { Command::SoundOff })
                    }
                    MENU_RESTART
                        if window.confirm(
                            "Queqiao",
                            &format!("Restart {agent}? Programs there may ask to save their work; unsaved work can be lost."),
                        ) =>
                    {
                        Some(Command::Restart)
                    }
                    _ => None,
                };
                if let Some(Command::MaxBitrate(kbit)) = command {
                    custom_kbit = kbit;
                }
                if let Some(command) = command {
                    peer.send_data(Message::Command(command).encode());
                    lines.push(format!("sent command: {command:?}"));
                }
                continue;
            }
            // The boss key: the window and its sound hidden at once, or back.
            if event == WindowEvent::Hotkey(BOSS_HOTKEY) {
                boss_hidden = !boss_hidden;
                if boss_hidden && window.is_game_mouse() {
                    window.set_game_mouse(false);
                    window.check_menu_item(MENU_GAME_MOUSE, false);
                }
                // Files or a command line only: the session's window stays hidden.
                if !side_only {
                    window.set_visible(!boss_hidden);
                }
                if sound_on {
                    player.set_muted(boss_hidden);
                    let command = if boss_hidden {
                        Command::SoundOff
                    } else {
                        Command::SoundOn
                    };
                    peer.send_data(Message::Command(command).encode());
                }
                lines.push(format!(
                    "boss key: window {}",
                    if boss_hidden { "hidden" } else { "shown" }
                ));
                continue;
            }
            // The full-screen key (Ctrl+Alt+F unless changed): full screen on or off. Every other key goes to that PC.
            if let WindowEvent::Key {
                scancode,
                extended,
                down: true,
            } = event
                && keys.full_screen().matches(scancode, extended, &held_keys)
            {
                let on = !window.is_full_screen();
                window.set_full_screen(on);
                continue;
            }
            // The game-mouse key (Ctrl+Alt+M unless changed).
            if let WindowEvent::Key {
                scancode,
                extended,
                down: true,
            } = event
                && keys.game_mouse().matches(scancode, extended, &held_keys)
            {
                let on = !window.is_game_mouse();
                window.set_game_mouse(on);
                window.check_menu_item(MENU_GAME_MOUSE, on);
                continue;
            }
            // The screen keys (Ctrl+Alt+Left and Ctrl+Alt+Right unless changed): that PC's previous or next screen, as
            // the control center's items. Taken here even when that PC has one screen (the keys never go there).
            if let WindowEvent::Key {
                scancode,
                extended,
                down: true,
            } = event
            {
                let step = if keys
                    .previous_screen()
                    .matches(scancode, extended, &held_keys)
                {
                    -1
                } else if keys.next_screen().matches(scancode, extended, &held_keys) {
                    1
                } else {
                    0
                };
                if step != 0 {
                    if screen_count > 1 {
                        screen_picked!(stepped_screen(current_screen, screen_count, step));
                        peer.send_data(Message::Command(Command::Screen(current_screen)).encode());
                        lines.push(format!(
                            "screen key: that PC's screen {} of {screen_count}",
                            current_screen + 1
                        ));
                    }
                    continue;
                }
            }
            // Leaving the window gives the pointer back.
            if event == WindowEvent::FocusLost && window.is_game_mouse() {
                window.set_game_mouse(false);
                window.check_menu_item(MENU_GAME_MOUSE, false);
            }
            if let WindowEvent::FilesDropped(paths) = &event {
                for path in paths {
                    match transfers.send(path) {
                        Ok(()) => lines.push(format!("sending {}", path.display())),
                        Err(error) => lines.push(format!("not sent: {error}")),
                    }
                }
                continue;
            }
            // Drawing mode (annotate.rs): the mouse draws on that PC's screen instead of controlling it; Esc ends it.
            if drawing.takes_events() {
                let outcome =
                    drawing.event(&event, &window.placement(picture_size), Instant::now());
                for message in &outcome.messages {
                    peer.send_data(message.encode());
                }
                if outcome.ended {
                    show_drawing!();
                }
                if outcome.taken {
                    continue;
                }
            }
            if options.input_test {
                continue;
            }
            // The game mouse's speed (the part of a count left over is carried to the next move).
            let event = match event {
                WindowEvent::MouseDelta { dx, dy } if mouse_speed != 100 => {
                    WindowEvent::MouseDelta {
                        dx: scaled_move(dx, mouse_speed, &mut mouse_rest.0),
                        dy: scaled_move(dy, mouse_speed, &mut mouse_rest.1),
                    }
                }
                other => other,
            };
            // This PC's Caps Lock first, where that PC was told otherwise (caps_lock.rs).
            if tells_caps_lock
                && let Some(message) = caps_told.before(&event, caps_lock_here, &held_keys)
            {
                peer.send_data(message.encode());
            }
            for message in translate(event, &window.placement(picture_size), &mut held_keys) {
                for message in move_gate.send(message, Instant::now()) {
                    peer.send_data(message.encode());
                    stats.inputs_sent += 1;
                }
            }
        }
        // Tests (--drag-test): a window there dragged by input, through the same translation and gate as the mouse's.
        if let Some(test) = drag_test.as_mut()
            && channel_open
        {
            let since_first = first_picture_after.map(|at| started.elapsed().saturating_sub(at));
            let window_size = window.client_size();
            let placement = window.placement(picture_size);
            for event in test.events(since_first, picture_size, window_size, Instant::now()) {
                for message in translate(event, &placement, &mut held_keys) {
                    for message in move_gate.send(message, Instant::now()) {
                        peer.send_data(message.encode());
                        stats.inputs_sent += 1;
                    }
                }
            }
        }
        // The screens' own windows (Windows and Linux): dragged over this window's title bar it shows where they would
        // go; let go there, their button, closed or failed: back in this window.
        #[cfg(any(windows, target_os = "linux"))]
        {
            let mut back: Vec<(usize, String, bool)> = Vec::new();
            let mut hint = None;
            for (at, one) in detached.iter_mut().enumerate() {
                for asked in one.take() {
                    use crate::detached::FromWindow;
                    match asked {
                        FromWindow::Moving { x, y } => hint = Some(window.bar_contains(x, y)),
                        FromWindow::Dropped { x, y } => {
                            hint = Some(false);
                            if window.bar_contains(x, y) {
                                back.push((at, "let go over its title bar".into(), true));
                            }
                        }
                        FromWindow::Merge => back.push((at, "its button".into(), true)),
                        FromWindow::Session(event) => later_events.push(event),
                        FromWindow::Failed(error) => back.push((at, error, false)),
                        FromWindow::TestDone(ok) => {
                            detach_test = Some(ok);
                            back.push((at, "its test ended".into(), false));
                        }
                    }
                }
            }
            if let Some(on) = hint {
                window.set_drop_hint(on);
            }
            // The control center to their own as it is now (their own settings in place there), once it changed.
            if detached.is_empty() {
                panel_sent = None;
            } else if panel_sent != Some(window.panel_changes()) {
                panel_sent = Some(window.panel_changes());
                let (items, checks) = window.panel_snapshot();
                for one in detached.iter_mut() {
                    one.set_panel(items.clone(), checks.clone());
                }
            }
            back.dedup_by_key(|(at, _, _)| *at);
            for (at, why, show) in back.into_iter().rev() {
                merge!(at, why, show);
            }
        }
        // The last position of a move, once its turn has come (no newer one followed).
        for message in move_gate.due(Instant::now()) {
            peer.send_data(message.encode());
            stats.inputs_sent += 1;
        }
        // Drawing mode: points the throttle held back; that PC never answering it (a Queqiao before drawing there).
        let (messages, unanswered) = drawing.poll(Instant::now());
        for message in &messages {
            peer.send_data(message.encode());
        }
        if unanswered {
            status.notice(tr(
                "That PC's Queqiao cannot show drawings (it may be an older version): drawing ended.",
            ));
            lines.push("drawing: that PC did not answer drawing mode: ended here".into());
            show_drawing!();
        }
        // Boss key test: pressed once (hidden?), again (shown?).
        if let Some((due, step, hidden_seen)) = boss_test
            && first_picture_after.is_some()
            && Instant::now() >= due
        {
            let next = Instant::now() + Duration::from_millis(700);
            boss_test = match step {
                0 => {
                    window.press_hotkey(BOSS_HOTKEY);
                    Some((next, 1, false))
                }
                1 => {
                    let hidden = !window.is_visible();
                    window.press_hotkey(BOSS_HOTKEY);
                    Some((next, 2, hidden))
                }
                _ => {
                    let shown = window.is_visible();
                    let passed = boss_registered && hidden_seen && shown;
                    lines.push(format!(
                        "boss key test: {} (registered: {boss_registered}, hidden: {hidden_seen}, shown again: {shown})",
                        if passed { "PASS" } else { "FAIL" }
                    ));
                    None
                }
            };
        }
        // Tests: the picture at its own size in a window smaller than it, its scroll bar used, then fitted again; a step
        // every 1.5 s once a picture shows (Windows and macOS).
        #[cfg(any(windows, target_os = "macos"))]
        if let Some(folder) = options.actual_size_test.as_ref()
            && first_picture_after.is_some()
            && picture_size.0 > 0
            && actual_test.0 < 6
            && actual_test.1.elapsed() >= Duration::from_millis(1500)
        {
            actual_test.1 = Instant::now();
            let placed = window.placement(picture_size);
            let client = window.client_size();
            let picture = |name: &str, lines: &mut Vec<String>| {
                let path = folder.join(name);
                if let Err(error) = queqiao_display::save_screen_picture(window.hwnd(), &path) {
                    lines.push(format!("actual size test: no picture {name}: {error}"));
                }
            };
            match actual_test.0 {
                0 => {
                    let size = (picture_size.0 * 3 / 5, picture_size.1 * 3 / 5);
                    window.set_client_size(size.0, size.1);
                    lines.push(format!(
                        "actual size test: the window at {}x{} for pictures of {}x{}",
                        size.0, size.1, picture_size.0, picture_size.1
                    ));
                }
                1 => window.choose_for_test(MENU_ACTUAL_SIZE),
                2 => {
                    let actual = window.picture_scale() == PictureScale::Actual;
                    let cropped = placed.source.width == placed.dest.width
                        && placed.source.width < picture_size.0
                        && placed.source.height < picture_size.1;
                    let bars = placed.area.0 < client.0 && placed.area.1 < client.1;
                    let shown = shown_placement == Some(placed);
                    let corner = placed.to_screen(0, 0) == (0, 0);
                    actual_test.2 &= actual && cropped && bars && shown && corner;
                    lines.push(format!(
                        "actual size test: 1:1 {actual}, cropped {cropped} ({:?} of {}x{} in {:?}), scroll bars {bars} \
                        (window {client:?}), shown so {shown}, top left is that screen's {corner}",
                        placed.source, picture_size.0, picture_size.1, placed.area
                    ));
                    picture("viewer_actual_size.bmp", lines);
                    actual_test.3 = stats.inputs_sent;
                    // 200 px, or a fifth of the window in a small one (a small picture's thumb is long: taken to the
                    // track's end there would leave no track beside it for the next step's click).
                    let distance = (placed.area.0 / 5).min(200) as i32;
                    let dragged = window.scroll_bar_for_test(Some(distance));
                    actual_test.2 &= dragged;
                    lines.push(format!(
                        "actual size test: the bottom bar's thumb dragged {distance} px {dragged}"
                    ));
                }
                3 => {
                    let moved = placed.source.left > 0;
                    let shown = shown_placement == Some(placed);
                    let expected = (u64::from(placed.source.left) * 65535
                        / u64::from(picture_size.0 - 1)) as u16;
                    let maps = placed.to_screen(0, 0).0 == expected;
                    actual_test.2 &= moved && shown && maps;
                    lines.push(format!(
                        "actual size test: scrolled to {:?} {moved}, shown so {shown}, the window's left edge is that \
                        screen's column {} {maps}",
                        (placed.source.left, placed.source.top),
                        placed.source.left
                    ));
                    picture("viewer_actual_size_scrolled.bmp", lines);
                    actual_test.4 = placed.source.left;
                    let clicked = window.scroll_bar_for_test(None);
                    actual_test.2 &= clicked;
                    lines.push(format!(
                        "actual size test: the bottom bar's track clicked {clicked}"
                    ));
                }
                4 => {
                    // Further right: most of a window, or to the picture's right edge.
                    let paged = placed.source.left > actual_test.4;
                    let untouched = stats.inputs_sent == actual_test.3;
                    actual_test.2 &= paged && untouched;
                    lines.push(format!(
                        "actual size test: after the track's click at {:?} {paged}; nothing sent to that PC by the bar \
                        {untouched} ({} inputs before, {} now)",
                        (placed.source.left, placed.source.top),
                        actual_test.3,
                        stats.inputs_sent
                    ));
                    window.choose_for_test(MENU_FIT_WINDOW);
                }
                _ => {
                    let fitted = window.picture_scale() == PictureScale::Fit;
                    let whole = placed.area == client
                        && placed.dest == queqiao_display::fit_span(picture_size, client)
                        && placed.source.width == picture_size.0;
                    actual_test.2 &= fitted && whole;
                    lines.push(format!(
                        "actual size test: fitted again {fitted}, the whole picture in the whole window {whole} \
                        ({:?} in {client:?}): {}",
                        placed.dest,
                        if actual_test.2 { "PASS" } else { "FAIL" }
                    ));
                }
            }
            actual_test.0 += 1;
        }
        // Tests: the title bar's tabs used as the mouse does (Windows): a virtual screen added, another screen shown,
        // the added one closed.
        if let Some(folder) = options.screen_tabs_test.as_ref()
            && screens_told
            && tabs_test.0 < 9
        {
            let added = screen_kinds.iter().position(|kind| *kind == SCREEN_ADDED);
            let waited = tabs_test.1.elapsed();
            let (tabs, shown, can_add) = window.screen_tabs();
            let names: Vec<&str> = tabs.iter().map(|tab| tab.label.as_str()).collect();
            let click = |what: &str, lines: &mut Vec<String>| {
                let clicked = window.click_title_bar_for_test(what);
                lines.push(format!(
                    "screen tabs test: {what} {} (tabs: {}; shown {}; \"+\" {})",
                    if clicked { "clicked" } else { "NOT FOUND" },
                    names.join(", "),
                    shown + 1,
                    if can_add { "offered" } else { "not offered" }
                ));
                clicked
            };
            match tabs_test.0 {
                0 if waited >= Duration::from_secs(4) => {
                    tabs_test = (1, Instant::now(), screen_count);
                    if screens_more == 0 || !click("add", lines) {
                        lines.push("screen tabs test: FAIL no screen can be added".into());
                        tabs_test.0 = 9;
                    }
                }
                1 if added.is_some_and(|added| added == usize::from(current_screen))
                    && screen_count == tabs_test.2 + 1 =>
                {
                    lines.push(format!(
                        "screen tabs test: added and shown: screen {} of {screen_count} ({}x{})",
                        current_screen + 1,
                        screen_sizes[usize::from(current_screen)].0,
                        screen_sizes[usize::from(current_screen)].1
                    ));
                    tabs_test = (2, Instant::now(), tabs_test.2);
                }
                2 if waited >= Duration::from_secs(4) => {
                    let path = folder.join("viewer_tabs.bmp");
                    match queqiao_display::save_screen_picture(window.hwnd(), &path) {
                        Ok(()) => lines.push(format!("screen tabs picture: {}", path.display())),
                        Err(error) => lines.push(format!("screen tabs picture: {error}")),
                    }
                    let first = if added == Some(0) { "tab 1" } else { "tab 0" };
                    tabs_test = (3, Instant::now(), tabs_test.2);
                    click(first, lines);
                }
                // The added screen in a window of its own (Windows and Linux), as its tab dragged off: its bar's and
                // control center's test there (detached.rs); then back in this window.
                3 if !cfg!(any(windows, target_os = "linux")) => {
                    tabs_test = (6, Instant::now(), tabs_test.2);
                }
                3 if waited >= Duration::from_secs(4)
                    && let Some(added) =
                        added.filter(|added| *added != usize::from(current_screen)) =>
                {
                    tabs_test = (5, Instant::now(), tabs_test.2);
                    lines.push(format!(
                        "screen tabs test: screen {} dragged off into a window of its own",
                        added + 1
                    ));
                    later_events.push(WindowEvent::Screen(ScreenAction::Detach {
                        screen: added.min(255) as u8,
                        x: 0,
                        y: 0,
                    }));
                }
                5 => {
                    if detach_test.is_some() {
                        tabs_test = (6, Instant::now(), tabs_test.2);
                    } else if waited > Duration::from_secs(30) {
                        lines.push(
                            "screen tabs test: FAIL at step 5 (30 s): that window's own test"
                                .into(),
                        );
                        tabs_test.0 = 9;
                    }
                }
                6 if waited >= Duration::from_secs(4)
                    && added.is_some_and(|added| added != usize::from(current_screen)) =>
                {
                    tabs_test = (4, Instant::now(), tabs_test.2);
                    let close = format!("close {}", added.unwrap_or(0));
                    click(&close, lines);
                }
                4 if added.is_none() && screen_count == tabs_test.2 => {
                    let detached_ok =
                        !cfg!(any(windows, target_os = "linux")) || detach_test == Some(true);
                    lines.push(format!(
                        "screen tabs test: {} (the added screen went; {screen_count} screens, screen {} shown; in a \
                         window of its own: its bar and control center {})",
                        if detached_ok { "PASS" } else { "FAIL" },
                        current_screen + 1,
                        match detach_test {
                            Some(true) => "passed",
                            Some(false) => "FAILED",
                            None => "not tested",
                        }
                    ));
                    tabs_test.0 = 9;
                }
                1 | 3 | 4 | 6 if waited > Duration::from_secs(30) => {
                    lines.push(format!(
                        "screen tabs test: FAIL at step {} (30 s)",
                        tabs_test.0
                    ));
                    tabs_test.0 = 9;
                }
                _ => {}
            }
        }
        // Tests: Super Screen asked off once held long enough.
        if super_test.0 == 5
            && let Some(hold) = options.super_screen_hold
            && super_test.1.elapsed() >= Duration::from_secs(hold)
        {
            lines.push(format!("super screen test: held {hold} s, asked off"));
            peer.send_data(
                Message::Command(Command::SuperScreen {
                    width: 0,
                    height: 0,
                    refresh: 0,
                    scale: 0,
                })
                .encode(),
            );
            super_test.0 = 3;
        }
        if options.input_test
            && channel_open
            && first_picture_after.is_some()
            && let Some(due) = next_test_step.or_else(|| {
                Some(Instant::now() + Duration::from_secs(options.input_test_at.unwrap_or(1)))
            })
        {
            next_test_step = Some(due);
            let steps = input_test_steps(options);
            if Instant::now() >= due && test_step < steps.len() {
                let event = steps[test_step];
                peer.send_data(Message::Input(event).encode());
                stats.inputs_sent += 1;
                test_step += 1;
                next_test_step = Some(due + Duration::from_millis(300));
            }
        }
        // Game controllers: queqiao_input::GAMEPAD_TEST half a second apart, then controller 1 gone, then 2; after the
        // input test's steps (300 ms each) if both.
        if options.gamepad_test
            && channel_open
            && first_picture_after.is_some()
            && pad_step < GAMEPAD_TEST_STEPS
        {
            let due = *next_pad_step.get_or_insert_with(|| {
                let input_test = if options.input_test {
                    Duration::from_millis(300) * input_test_steps(options).len() as u32
                } else {
                    Duration::ZERO
                };
                Instant::now()
                    + Duration::from_secs(options.input_test_at.unwrap_or(1))
                    + input_test
            });
            if Instant::now() >= due {
                let message = match queqiao_input::GAMEPAD_TEST.get(pad_step) {
                    Some(&(index, state)) => Message::Gamepad { index, state },
                    None => {
                        Message::GamepadGone((pad_step - queqiao_input::GAMEPAD_TEST.len()) as u8)
                    }
                };
                peer.send_data(message.encode());
                pad_step += 1;
                next_pad_step = Some(due + Duration::from_millis(500));
            }
        }
        if channel_open {
            match clipboard.as_ref().and_then(Clipboard::changed) {
                Some(ClipContent::Text(text))
                    if clipboard_last_in.as_ref() != Some(&text)
                        && text.len() <= MAX_CLIPBOARD_TEXT =>
                {
                    peer.send_data(Message::ClipboardText(text).encode());
                    clipboard_out += 1;
                }
                // Files copied here go over at once (not those that came from the other side).
                Some(ClipContent::Files(paths)) => {
                    let own = downloads_folder();
                    let paths: Vec<PathBuf> = paths
                        .into_iter()
                        .filter(|path| !path.starts_with(&own))
                        .collect();
                    if !paths.is_empty() && clipboard_size(&paths) <= CLIPBOARD_FILES_LIMIT {
                        let _ = transfers.send_clipboard(&paths);
                        lines.push(format!("clipboard files: sending {}", paths.len()));
                    }
                }
                // Queued (compressed) to go on the clipboard stream.
                Some(ClipContent::Image(image))
                    if last_image_in != Some(image_fingerprint(&image))
                        && images.send(&image).is_ok() =>
                {
                    images_sent += 1
                }
                _ => {}
            }
            let due = *clipboard_test_at.get_or_insert(Instant::now() + Duration::from_secs(1));
            if options.clipboard_test && clipboard_test_at.is_some() && Instant::now() >= due {
                let text = format!("{CLIPBOARD_TEST_TEXT} (from the viewer)");
                peer.send_data(Message::ClipboardText(text).encode());
                clipboard_out += 1;
                if images.send(&test_picture(1)).is_ok() {
                    images_sent += 1;
                }
                // Sent once: far in the future from now on.
                clipboard_test_at = Some(Instant::now() + Duration::from_secs(1 << 30));
            }
        }
        if channel_open && Instant::now() >= next_ping {
            let sent_us = started.elapsed().as_micros() as u64;
            peer.send_data(
                Message::Ping {
                    id: ping_id,
                    sent_us,
                }
                .encode(),
            );
            ping_id += 1;
            next_ping = Instant::now() + Duration::from_millis(500);
        }

        // Test: Enter, then a text and Enter, on a Linux PC's sign-in or lock screen.
        if let Some(text) = &options.type_test {
            if type_test.is_none() && stats.shown > 0 {
                type_test = Some((Instant::now(), 0));
            }
            if let Some((began, step)) = type_test {
                let press = |peer: &Peer, scancode: u16, shift: bool| {
                    let mut keys = Vec::new();
                    if shift {
                        keys.push((0x2A, true));
                    }
                    keys.extend([(scancode, true), (scancode, false)]);
                    if shift {
                        keys.push((0x2A, false));
                    }
                    for (scancode, down) in keys {
                        let key = InputEvent::Key {
                            scancode,
                            extended: false,
                            down,
                        };
                        peer.send_data(Message::Input(key).encode());
                        std::thread::sleep(Duration::from_millis(30));
                    }
                };
                if step == 0 && began.elapsed() >= Duration::from_secs(3) {
                    press(&peer, 0x1C, false);
                    lines.push("type test: sent Enter".into());
                    type_test = Some((began, 1));
                } else if step == 1 && began.elapsed() >= Duration::from_secs(5) {
                    let rows = ["1234567890-", "qwertyuiop", "asdfghjkl", "zxcvbnm"];
                    let starts = [0x02u16, 0x10, 0x1E, 0x2C];
                    for c in text.chars() {
                        let lower = c.to_ascii_lowercase();
                        let scancode = match lower {
                            ' ' => Some(0x39),
                            '.' => Some(0x34),
                            _ => rows.iter().zip(starts).find_map(|(row, start)| {
                                row.find(lower).map(|at| start + at as u16)
                            }),
                        };
                        if let Some(scancode) = scancode {
                            press(&peer, scancode, c.is_ascii_uppercase());
                        }
                    }
                    press(&peer, 0x1C, false);
                    lines.push(format!(
                        "type test: sent {} characters and Enter",
                        text.chars().count()
                    ));
                    type_test = Some((began, 2));
                }
            }
        }
        // Test: a text as a phone's keyboard sends it.
        if let Some(text) = options
            .text_test
            .as_ref()
            .filter(|_| stats.shown > 0 && !text_test.1)
            && text_test.0.get_or_insert_with(Instant::now).elapsed() >= Duration::from_secs(3)
        {
            peer.send_data(Message::TypeText(text.clone()).encode());
            lines.push(format!(
                "text test: sent {} characters as typed text",
                text.chars().count()
            ));
            text_test.1 = true;
        }
        // Test: Ctrl+Alt+Del, then Escape, then a look at what came back.
        if let Some((began, step, shown_before)) = secure_test {
            let at = began.elapsed();
            let shown_now = u64::from(stats.shown);
            if step == 0 && at >= Duration::from_secs(3) {
                peer.send_data(Message::Command(Command::CtrlAltDel).encode());
                lines.push("secure test: sent Ctrl+Alt+Del".into());
                secure_test = Some((began, 1, shown_now));
            } else if step == 1 && at >= Duration::from_secs(5) {
                lines.push(format!(
                    "secure test: {} pictures shown while the Ctrl+Alt+Del screen was up",
                    shown_now - shown_before
                ));
                for down in [true, false] {
                    let key = InputEvent::Key {
                        scancode: 0x01,
                        extended: false,
                        down,
                    };
                    peer.send_data(Message::Input(key).encode());
                }
                lines.push("secure test: sent Escape".into());
                secure_test = Some((began, 2, shown_now));
            } else if step == 2 && at >= Duration::from_secs(9) {
                lines.push(format!(
                    "secure test: {} pictures shown after Escape",
                    shown_now - shown_before
                ));
                secure_test = Some((began, 3, shown_now));
            }
        }
        // Test: a file this side sends is cancelled once its first piece went out.
        if options.cancel_test
            && !cancel_test_done
            && let Some(row) = transfers
                .rows()
                .into_iter()
                .find(|row| row.sending && row.done > 0)
        {
            transfers.cancel(true, row.id);
            lines.push(format!("cancelled {} after {} bytes", row.name, row.done));
            cancel_test_done = true;
        }
        // The password form: what the person typed goes to that PC (encrypted), Windows checks it there.
        if let Some(form) = &mut password_form {
            match form.next(0) {
                Some(queqiao_display::PasswordAction::Submit(password)) if !password.is_empty() => {
                    peer.send_data(Message::Password(password).encode());
                    form.set_status(tr("Checking..."));
                }
                Some(queqiao_display::PasswordAction::Cancel) => password_form = None,
                _ => {}
            }
        }
        // The file transfer window: listings that came, what the person did, the transfer list. Tests: its test
        // (--browse-test) once the session's data channel is open and the session window's own pictures are taken
        // (the file window would cover it), and its picture when that is over.
        if options.browse_test.is_some()
            && channel_open
            && first_picture_after.is_some()
            && overlay_picture.is_none()
            && panel_test.is_none()
            && tucked_picture.is_none()
            && !files_ui.is_open()
            && !files_ui.test_done()
        {
            files_ui.open(&mut transfers, lines);
        }
        files_ui.poll(&mut transfers, lines);
        // The picture a second after the test: the transfer list shows the jobs done by then.
        if files_picture_due && files_ui.test_done() && files_done_at.is_none() {
            files_done_at = Some(Instant::now());
        }
        if files_picture_due
            && files_done_at.is_some_and(|at| at.elapsed() > Duration::from_millis(1200))
            && let Some(folder) = &options.ui_pictures
        {
            let path = folder.join("viewer_files.bmp");
            match files_ui.save_picture(&path) {
                Ok(()) => lines.push(format!("file transfer picture: {}", path.display())),
                Err(error) => lines.push(format!("file transfer picture: {error}")),
            }
            files_picture_due = false;
        }
        for message in transfers.take(peer.room(Stream::Files)) {
            peer.send_stream(Stream::Files, message);
        }
        let outcomes = transfers.outcomes();
        for outcome in &outcomes {
            if let Outcome::Received { batch, top, .. } = outcome
                && *batch > 0
            {
                let files = clip_files.entry(*batch).or_default();
                if !files.contains(top) {
                    files.push(top.clone());
                }
                clip_files_set += 1;
                if let Some(clipboard) = &clipboard {
                    clipboard.set(ClipContent::Files(files.clone()));
                }
            }
        }
        if outcomes
            .iter()
            .any(|o| matches!(o, Outcome::Sent { .. } | Outcome::Received { .. }))
        {
            lines.extend(transfers.take_courses());
        }
        report_files(outcomes, agent, lines, started.elapsed());
        for message in images.take(peer.room(Stream::Clipboard)) {
            peer.send_stream(Stream::Clipboard, message);
        }
        terminals.poll(&peer, lines);
        // Files still on their way keep it until they are there.
        if side_only
            && !files_ui.is_open()
            && !terminals.lines.values().any(|line| line.window.is_some())
            && !transfers.busy()
        {
            closed = Some("the files and command line windows were closed".to_string());
            break 'session;
        }
        for message in tunnels.poll(peer.room(Stream::Terminal)) {
            peer.send_stream(Stream::Terminal, message);
        }
        lines.extend(tunnels.notes());
        if let Ok(result) = tunnel_result.try_recv() {
            lines.push(result);
        }
        // The Network group again once a second: the account may know more relay servers by now (from its sessions,
        // where its server does not list them), or a gathering gave the session a relay (or none).
        if relay_checked.elapsed() >= Duration::from_secs(1) {
            relay_checked = Instant::now();
            let now = relay_panel_now(&peer, signal, relay_panel.choice.clone());
            if now != relay_panel {
                relay_panel = now;
                build_panel(
                    &window,
                    &screen_list,
                    &keys,
                    volume,
                    that_resolution.as_ref(),
                    &super_state,
                    &relay_panel,
                );
            }
        }
        watchdog.step("the network's restarter", 0);
        restarter.step(&peer, signal, lines);

        watchdog.step("waiting for the network", 0);
        let mut event = peer.wait_event(Duration::from_millis(2));
        while let Some(current) = event.take() {
            watchdog.step(peer_step(&current), 0);
            match current {
                PeerEvent::Connected => connected_after = Some(started.elapsed()),
                PeerEvent::ChannelOpen => {
                    channel_open = true;
                    terminals.connected(&peer);
                    // This PC's Caps Lock, for that PC to follow (caps_lock.rs).
                    if tells_caps_lock {
                        let here = queqiao_input::caps_lock_state();
                        if let Some(message) = caps_told.again(here) {
                            peer.send_data(message.encode());
                        }
                        lines.push(format!(
                            "Caps Lock here: {}",
                            match here {
                                Some(true) => "on (told to that PC)",
                                Some(false) => "off (told to that PC)",
                                None => "not known on this system",
                            }
                        ));
                    }
                    if !sound_on {
                        peer.send_data(Message::Command(Command::SoundOff).encode());
                    }
                    // That PC's screen darkened (its own keyboard and mouse off): not for files or a command line
                    // only, unless asked for.
                    if privacy_on && (!side_only || options.privacy) {
                        peer.send_data(Message::Command(Command::PrivacyOn).encode());
                    }
                    // Before the microphone: that PC makes it its default microphone unless told otherwise.
                    if !microphone_as_default {
                        peer.send_data(
                            Message::Command(Command::MicrophoneAsDefault(false)).encode(),
                        );
                    }
                    // This PC's microphone, as last left with that PC.
                    if microphone_wanted && microphone.is_none() && !options.mic_test && !side_only
                    {
                        match peer.audio_sender() {
                            Ok(sender) => {
                                microphone = Some(queqiao_audio::Capture::from_source(
                                    queqiao_audio::Source::Microphone(None),
                                    Box::new(move |packet, time| sender.send(packet, time)),
                                ));
                                window.check_menu_item(MENU_MICROPHONE, true);
                                show_microphone!();
                                peer.send_data(
                                    Message::Command(Command::Microphone(true)).encode(),
                                );
                                lines.push(
                                    "microphone: sent, as last left with this PC".to_string(),
                                );
                            }
                            Err(error) => lines.push(format!("microphone: not sent ({error})")),
                        }
                    }
                    // Tests: a test tone as this PC's microphone.
                    if options.mic_test
                        && microphone.is_none()
                        && let Ok(sender) = peer.audio_sender()
                    {
                        microphone = Some(queqiao_audio::Capture::from_source(
                            queqiao_audio::Source::Tone,
                            Box::new(move |packet, time| sender.send(packet, time)),
                        ));
                        peer.send_data(Message::Command(Command::Microphone(true)).encode());
                    }
                    if speakers_muted {
                        peer.send_data(Message::Command(Command::MuteSpeakers(true)).encode());
                    }
                    // The agent puts them back unless told otherwise (also when they are muted later on).
                    if !restore_speakers {
                        peer.send_data(
                            Message::Command(Command::RestoreSpeakersAfter(false)).encode(),
                        );
                    }
                    if resolution != 0 {
                        peer.send_data(Message::Command(Command::Resolution(resolution)).encode());
                    }
                    if let Some(index) = options.screen {
                        peer.send_data(Message::Command(Command::Screen(index)).encode());
                    }
                    if custom_kbit > 0 {
                        peer.send_data(Message::Command(Command::MaxBitrate(custom_kbit)).encode());
                    }
                    if lock_after {
                        peer.send_data(Message::Command(Command::LockAfter(true)).encode());
                    }
                    if options.picture.is_some() || (fps_cap, quality) != (60, Quality::Balanced) {
                        peer.send_data(
                            Message::Command(Command::Picture {
                                fps: fps_to_ask(fps_cap, local_hz),
                                quality,
                            })
                            .encode(),
                        );
                    }
                    for command in &options.commands {
                        peer.send_data(Message::Command(*command).encode());
                        lines.push(format!("sent command: {command:?}"));
                    }
                    if options.secure_test && secure_test.is_none() {
                        secure_test = Some((Instant::now(), 0, u64::from(stats.shown)));
                    }
                }
                PeerEvent::StreamOpen(Stream::Files) => {
                    report_files(transfers.opened(), agent, lines, started.elapsed())
                }
                PeerEvent::StreamOpen(Stream::Clipboard) => {}
                PeerEvent::StreamData(Stream::Clipboard, bytes) => {
                    if let Some(result) = image_in.handle(&bytes) {
                        match result {
                            Ok(image) => {
                                images_received += 1;
                                image_test_received |= image == test_picture(2);
                                let print = image_fingerprint(&image);
                                if last_image_in != Some(print) {
                                    last_image_in = Some(print);
                                    if let Some(clipboard) = &clipboard {
                                        clipboard.set(ClipContent::Image(image));
                                    }
                                }
                            }
                            Err(error) => lines.push(format!("clipboard image dropped: {error}")),
                        }
                    }
                }
                PeerEvent::StreamOpen(Stream::Terminal) => {
                    if options.terminal_test {
                        terminals.open(&peer, agent, true, lines);
                    }
                    if let Some(port) = options.tunnel_test
                        && !tunnel_test_started
                    {
                        tunnel_test_started = true;
                        start_tunnel_test(&mut tunnels, port, tunnel_answer.clone(), lines);
                    }
                }
                PeerEvent::StreamData(Stream::Terminal, bytes) => {
                    if tunnels.handle(&bytes) {
                        // A port mapping's message: its replies go with its poll.
                    } else if let Some(message) = TerminalMessage::decode(&bytes) {
                        terminals.on_message(message, &peer, lines);
                    }
                }
                PeerEvent::StreamData(Stream::Files, bytes) => {
                    for reply in transfers.on_message(&bytes) {
                        peer.send_stream(Stream::Files, reply);
                    }
                }
                // A screen in a window of its own (Windows and Linux): its window decodes and shows it.
                PeerEvent::TrackVideo {
                    track,
                    data,
                    time_90khz,
                    contiguous,
                    codec,
                    ..
                } => {
                    #[cfg(any(windows, target_os = "linux"))]
                    if let Some(one) = detached.iter_mut().find(|one| one.track == track) {
                        one.frame(data, time_90khz, contiguous, codec);
                    }
                    #[cfg(not(any(windows, target_os = "linux")))]
                    let _ = (track, data, time_90khz, contiguous, codec);
                }
                PeerEvent::Video {
                    data,
                    time_90khz,
                    contiguous,
                    received,
                    codec,
                } => {
                    // Another codec (the agent switched): a decoder for it.
                    if codec != decoder_codec {
                        let ready = spare_decoders
                            .iter()
                            .position(|(spare, _)| *spare == codec)
                            .map(|at| spare_decoders.swap_remove(at));
                        let next = match ready {
                            Some((_, made)) => made,
                            None => {
                                #[cfg(windows)]
                                let (device, context) = own_gpu
                                    .as_ref()
                                    .map_or((device, context), |(device, context)| {
                                        (device, context)
                                    });
                                H264Decoder::with_codec(
                                    codec,
                                    device,
                                    context,
                                    DecoderChoice::from_env(),
                                )
                                .map_err(|e| {
                                    format!("decoder for {}: {}", codec.name(), describe(e))
                                })?
                            }
                        };
                        // The one in use stays ready, for a switch back.
                        let previous = std::mem::replace(&mut decoder, next);
                        spare_decoders.push((decoder_codec, previous));
                        decoder_codec = codec;
                        lines.push(format!(
                            "decoder: {} (the picture is {} now)",
                            decoder.name(),
                            codec.name()
                        ));
                        if let Some(tell) = recovery.decoder_takes(
                            codec,
                            !recovery_off
                                && queqiao_codec::takes_recovery_frames(decoder.name(), codec),
                        ) {
                            lines.push(format!(
                                "recovery frames: {} {} them, unlike what the agent was told",
                                decoder.name(),
                                if tell == Message::Recovery(true) {
                                    "takes"
                                } else {
                                    "does not take"
                                }
                            ));
                            peer.send_data(tell.encode());
                        }
                        peer.picture_recovers(recovery.on());
                    }
                    // A frame kept for a recovery and going through again was counted when it came.
                    let replayed = replaying > 0;
                    replaying = replaying.saturating_sub(1);
                    if !replayed {
                        frames_by_codec[match codec {
                            queqiao_core::protocol::VideoCodec::H264 => 0,
                            queqiao_core::protocol::VideoCodec::Av1 => 1,
                            queqiao_core::protocol::VideoCodec::H265 => 2,
                        }] += 1;
                        stats.pickup_ms.push(received.elapsed().as_secs_f64() * 1e3);
                        stats.received += 1;
                        stats.lost += u32::from(!contiguous);
                        stats.bytes += data.len();
                    }
                    // Until the first picture a frame that is not a keyframe shows nothing, and no loss tells the agent:
                    // over the internet it finished connecting seconds before this side, and its first keyframe was
                    // dropped here (2026-11-21: the first picture after 19 s). Ask for one (the transport spaces the
                    // requests 600 ms apart).
                    if stats.shown == 0 && !queqiao_codec::is_keyframe(codec, &data) {
                        stats.waiting_for_keyframe += 1;
                        peer.request_keyframe();
                    }
                    // Tests: a picture of the window just after the first two frames after a loss and the first
                    // two keyframes after the first picture (what the person saw then).
                    if options.ui_pictures.is_some() && stats.shown > 0 {
                        let soon = Instant::now() + Duration::from_millis(30);
                        if !contiguous && moment_pictures.0 < 2 {
                            moment_pictures.0 += 1;
                            due_pictures
                                .push((soon, format!("after_loss_{}.bmp", moment_pictures.0)));
                        }
                        if queqiao_codec::is_keyframe(codec, &data) && moment_pictures.1 < 2 {
                            moment_pictures.1 += 1;
                            due_pictures
                                .push((soon, format!("after_keyframe_{}.bmp", moment_pictures.1)));
                        }
                    }
                    // After a loss the frames that follow are made from a picture this side does not have:
                    // decoded, they showed blocks out of place and doubled text (measured over the PC -> the test
                    // laptop path, 2026-11-23: str0m gives up on missing packets after about three round trips, and
                    // that path stalls for up to a second). The last good picture stays until a keyframe comes, asked
                    // for again while waiting (the transport spaces the requests 600 ms apart).
                    // With recovery frames (recover.rs) the agent is told the last frame decoded intact instead,
                    // and the picture goes on from the frame it makes from that one.
                    if !contiguous && stats.shown > 0 && !held_after_loss {
                        held_after_loss = true;
                        stats.holds += 1;
                        if let Some(ask) = recovery.lost(Instant::now()) {
                            peer.send_data(ask.encode());
                        }
                    }
                    let keyframe = queqiao_codec::is_keyframe(codec, &data);
                    if keyframe {
                        recovery.keyframe();
                    }
                    if held_after_loss
                        && (keyframe || recovery.releases(Instant::now(), time_90khz))
                    {
                        held_after_loss = false;
                    }
                    'frame: {
                        if held_after_loss {
                            stats.held_back += 1;
                            let frame = crate::recover::Frame {
                                data: data.clone(),
                                time_90khz,
                                received,
                                codec,
                            };
                            match recovery.hold(Instant::now(), frame) {
                                crate::recover::Held::Kept | crate::recover::Held::Dropped => {}
                                crate::recover::Held::AskAgain(ask) => peer.send_data(ask.encode()),
                                crate::recover::Held::Keyframe => peer.request_keyframe(),
                            }
                            break 'frame;
                        }
                        // Drawn on another GPU now: its decoder starts from a keyframe.
                        #[cfg(windows)]
                        if gpu_waits_keyframe {
                            if !keyframe {
                                stats.held_back += 1;
                                peer.request_keyframe();
                                break 'frame;
                            }
                            gpu_waits_keyframe = false;
                        }
                        let decode_start = Instant::now();
                        watchdog.step("decode", data.len() as u32);
                        if let Err(error) = decoder.decode(&data, time_90khz as i64, &mut decoded) {
                            // Soon after a recovery frame (a decoder that took it badly), or in a stream with
                            // long-term references this decoder does not take: a keyframe, and keyframes only
                            // from then on.
                            let Some(tell) = recovery.forgives(Instant::now()) else {
                                return Err(format!("decode: {}", describe(error)));
                            };
                            if let Some(tell) = tell {
                                peer.send_data(tell.encode());
                                lines.push(format!(
                                    "{} ms: decoding failed with recovery frames ({}): keyframes from now on",
                                    started.elapsed().as_millis(),
                                    describe(error)
                                ));
                            }
                            peer.picture_recovers(false);
                            held_after_loss = true;
                            peer.request_keyframe();
                            decoded.clear();
                            break 'frame;
                        }
                        recovery.decoded(time_90khz);
                        stats
                            .decode_ms
                            .push(decode_start.elapsed().as_secs_f64() * 1e3);
                        for picture in decoded.drain(..) {
                            stats.decoded += 1;
                            if picture_size != (picture.width, picture.height) {
                                watchdog.note(&format!(
                                    "pictures at {}x{}",
                                    picture.width, picture.height
                                ));
                            }
                            picture_size = (picture.width, picture.height);
                            // Tests: pictures at the Super Screen's size, then off again.
                            if let Some((width, height)) = options.super_screen_test
                                && super_test.0 == 2
                            {
                                if picture_size == (u32::from(width), u32::from(height)) {
                                    lines.push(format!(
                                        "super screen test: pictures at {width}x{height}"
                                    ));
                                    // Tests: then only the scale changed (the virtual screen stays).
                                    if let Some(scale) = options.super_screen_rescale {
                                        lines.push(format!(
                                            "super screen test: scale {scale} % asked, the screen staying"
                                        ));
                                        peer.send_data(
                                            Message::Command(Command::SuperScreen {
                                                width,
                                                height,
                                                refresh: super_refresh(fps_cap, local_hz),
                                                scale,
                                            })
                                            .encode(),
                                        );
                                    }
                                    // Off at once, or after the hold (5: holding; asked off below).
                                    if options.super_screen_hold.is_some() {
                                        super_test = (5, Instant::now());
                                    } else {
                                        peer.send_data(
                                            Message::Command(Command::SuperScreen {
                                                width: 0,
                                                height: 0,
                                                refresh: 0,
                                                scale: 0,
                                            })
                                            .encode(),
                                        );
                                        super_test.0 = 3;
                                    }
                                } else if super_test.1.elapsed() > Duration::from_secs(15) {
                                    lines.push(format!(
                                        "super screen test: FAIL (pictures still {}x{} 15 s after it was on)",
                                        picture_size.0, picture_size.1
                                    ));
                                    super_test.0 = 4;
                                }
                            }
                            // Behind (newer frames came in already): decoded, as the next ones are made from it, but
                            // not shown; the newest is. A viewer that shows slower than the frames come stays a
                            // moment behind instead of falling further back (2026-12-03: 11 s behind after a minute of
                            // 240 frames a second it showed at 90). Still one shown every 100 ms, should frames
                            // never stop coming.
                            if peer.videos_waiting() > 0
                                && last_presented.elapsed() < Duration::from_millis(100)
                            {
                                stats.passed_over += 1;
                                continue;
                            }
                            last_presented = Instant::now();
                            let show_start = Instant::now();
                            watchdog.step("show the picture", 0);
                            presenter
                                .show(&picture.texture, picture_size, &window)
                                .map_err(|e| format!("show: {}", describe(e)))?;
                            shown_placement = Some(window.placement(picture_size));
                            stats.show_ms.push(show_start.elapsed().as_secs_f64() * 1e3);
                            stats.shown += 1;
                            first_picture_after.get_or_insert(started.elapsed());
                            if let Some(file) = frame_times.as_mut() {
                                use std::io::Write;
                                let _ = writeln!(
                                    file,
                                    "{} {}",
                                    picture.time,
                                    queqiao_core::unix_micros()
                                );
                            }
                            let viewer_ms = received.elapsed().as_secs_f64() * 1e3;
                            if stats.viewer_ms.len() < MAX_SAMPLES {
                                stats.viewer_ms.insert(picture.time as u64, viewer_ms);
                            }
                            last_shown = Some(picture);
                        }
                    }
                }
                PeerEvent::Data(bytes) => match Message::decode(&bytes) {
                    // Kept for the report, never more than MAX_SAMPLES: the other side sends these as often as it likes.
                    Some(Message::Pong { sent_us, .. }) if stats.rtt_ms.len() < MAX_SAMPLES => {
                        let now_us = started.elapsed().as_micros() as u64;
                        stats
                            .rtt_ms
                            .push(now_us.saturating_sub(sent_us) as f64 / 1e3);
                    }
                    Some(Message::FrameInfo {
                        time_90khz,
                        agent_ms,
                    }) if stats.agent_ms.len() < MAX_SAMPLES => {
                        stats.agent_ms.insert(time_90khz, f64::from(agent_ms));
                    }
                    Some(Message::Pong { .. } | Message::FrameInfo { .. }) => {}
                    Some(Message::Leave) => {
                        // Ended there with a word for this side (another device of the account took control, or ended
                        // it from its device list): the person is shown it, as the window closes.
                        match last_notice
                            .take()
                            .filter(|(_, at)| at.elapsed() < NOTICE_BEFORE_LEAVE)
                        {
                            Some((notice, _)) => {
                                closed = Some(format!("the agent ended the session: {notice}"));
                                if options.may_ask() {
                                    window.set_visible(false);
                                    queqiao_display::show_info(tr("Queqiao"), &notice);
                                }
                            }
                            None => closed = Some("the agent ended the session".to_string()),
                        }
                        break 'session;
                    }
                    // That PC's screens: when the session starts, and again when they change (a Queqiao that adds
                    // virtual screens tells them after each change, and the one shown; an older one only once).
                    Some(Message::Screens { current, mut sizes }) if !sizes.is_empty() => {
                        sizes.truncate(16);
                        let first = !screens_told;
                        screens_told = true;
                        let changed = sizes != screen_sizes;
                        screen_count = sizes.len() as u8;
                        screen_sizes = sizes;
                        // Until that PC tells which they are (it does next; an older Queqiao never), its own.
                        if changed {
                            screen_kinds.resize(screen_sizes.len(), SCREEN_OWN);
                        }
                        current_screen = current.min(screen_count - 1);
                        // The screen last chosen with this PC (unless a Super Screen is asked for again: it is the
                        // only screen then); its resolution after the DisplayModes of the one shown now.
                        if let Some(index) = screen_wanted.filter(|index| {
                            first
                                && *index != current
                                && *index < screen_count
                                && super_kept.size().is_none()
                                && !side_only
                        }) {
                            current_screen = index;
                            display_skip = 1;
                            peer.send_data(Message::Command(Command::Screen(index)).encode());
                            lines.push(format!(
                                "that PC's screen {} of {screen_count}, as last chosen with this PC",
                                index + 1
                            ));
                        }
                        show_screens!();
                        if changed {
                            let english: Vec<String> = screen_sizes
                                .iter()
                                .enumerate()
                                .map(|(index, (width, height))| {
                                    format!("Screen {} ({width}x{height})", index + 1)
                                })
                                .collect();
                            lines.push(format!("screens of that PC: {}", english.join(", ")));
                        }
                    }
                    // How many more of its screens it may show at once, each in a window of its own (Windows and Linux
                    // here).
                    Some(Message::ScreenStreams { tracks }) => {
                        stream_tracks = if cfg!(any(windows, target_os = "linux")) {
                            tracks
                                .min(queqiao_core::protocol::MAX_SCREEN_STREAMS)
                                .min(peer.extra_tracks())
                        } else {
                            0
                        };
                        lines.push(format!(
                            "that PC may show {tracks} more screens at once; {stream_tracks} here (a tab dragged off the title bar)"
                        ));
                        show_screens!();
                    }
                    // A screen's own window that ended there (its screen went, Super Screen came on, refused): back
                    // in this window as a tab.
                    Some(Message::StreamEnded { track, reason }) => {
                        lines.push(format!("that PC ended track {track}: {reason}"));
                        #[cfg(any(windows, target_os = "linux"))]
                        if let Some(at) = detached.iter().position(|one| one.track == track) {
                            // Its reason when it is one for people (refused, Super Screen), else that it went back.
                            if queqiao_core::text::is_known(&reason) {
                                status.notice(&queqiao_core::text::tr_known(&reason));
                            } else {
                                status.notice(tr(
                                    "That screen's window went back into the session window.",
                                ));
                            }
                            merge!(at, format!("ended there: {reason}"), false);
                        }
                    }
                    // The screen of a window of its own as that PC counts its screens now.
                    Some(Message::TrackScreen { track, screen }) => {
                        #[cfg(any(windows, target_os = "linux"))]
                        if let Some(one) = detached.iter_mut().find(|one| one.track == track)
                            && one.screen != screen
                        {
                            let labels =
                                screen_labels(&screen_sizes, &screen_kinds, super_state.on);
                            if let Some((label, kind)) = labels.into_iter().nth(usize::from(screen))
                            {
                                lines.push(format!(
                                    "track {track}: screen {} is screen {} now",
                                    one.screen + 1,
                                    screen + 1
                                ));
                                one.set_tab(ScreenTab {
                                    label,
                                    kind,
                                    screen,
                                });
                                show_screens!();
                            }
                        }
                        #[cfg(not(any(windows, target_os = "linux")))]
                        let _ = (track, screen);
                    }
                    // The resolutions of a screen in a window of its own: for that window's control center.
                    Some(Message::TrackDisplayModes {
                        track,
                        current,
                        own,
                        sizes,
                        note,
                    }) => {
                        lines.push(format!(
                            "track {track}: its screen at {}x{} (its own {}x{}), {} sizes offered{}",
                            current.0,
                            current.1,
                            own.0,
                            own.1,
                            sizes.len(),
                            if note.is_empty() { String::new() } else { format!(" ({note})") }
                        ));
                        #[cfg(any(windows, target_os = "linux"))]
                        if let Some(one) = detached.iter_mut().find(|one| one.track == track) {
                            one.set_display(crate::control::ThatResolution {
                                current,
                                own,
                                sizes,
                                note,
                            });
                        }
                    }
                    // Which of them are its own and which are virtual screens added beside them, and how many more
                    // it would add (none: it adds none, or not now).
                    Some(Message::ScreenKinds { mut kinds, more }) => {
                        kinds.resize(screen_sizes.len(), SCREEN_OWN);
                        if kinds != screen_kinds || more != screens_more {
                            lines.push(format!(
                                "that PC's screens: {}; {more} more may be added",
                                kinds
                                    .iter()
                                    .map(|kind| match *kind {
                                        SCREEN_ADDED => "added",
                                        SCREEN_VIRTUAL => "virtual",
                                        _ => "its own",
                                    })
                                    .collect::<Vec<_>>()
                                    .join(", ")
                            ));
                        }
                        (screen_kinds, screens_more) = (kinds, more);
                        show_screens!();
                    }
                    Some(Message::DisplayModes {
                        current,
                        own,
                        sizes,
                        note,
                    }) => {
                        lines.push(if note.is_empty() {
                            format!(
                                "that PC's resolution: {}x{} (its own {}x{}), {} sizes offered",
                                current.0,
                                current.1,
                                own.0,
                                own.1,
                                sizes.len()
                            )
                        } else {
                            format!("that PC's resolution cannot change: {note}")
                        });
                        // The Super Screen last left on with this PC, asked for again once it told its screens:
                        // "Fit this window" at the window's size now (the window came back as it was left).
                        if !super_kept_asked {
                            super_kept_asked = true;
                            let size = super_kept.size().map(|size| {
                                if super_kept.fit {
                                    super_fit(window.client_size())
                                } else {
                                    size
                                }
                            });
                            if let Some(size) = size.filter(|_| !side_only) {
                                let scale =
                                    super_state.scale_for(size, window.client_size(), window.dpi());
                                peer.send_data(
                                    Message::Command(Command::SuperScreen {
                                        width: size.0,
                                        height: size.1,
                                        refresh: super_refresh(fps_cap, local_hz),
                                        scale,
                                    })
                                    .encode(),
                                );
                                lines.push(format!(
                                    "super screen: {}x{} at {scale} %{}, as last left with this PC",
                                    size.0,
                                    size.1,
                                    if super_kept.fit {
                                        " (fitting this window)"
                                    } else {
                                        ""
                                    }
                                ));
                            }
                        }
                        // That PC's resolution as last chosen with it, once that screen's sizes came (not with a
                        // Super Screen asked for again: its own screens are dark then).
                        if display_skip > 0 {
                            display_skip -= 1;
                        } else if !display_kept_asked {
                            display_kept_asked = true;
                            let wanted = match display_wanted {
                                _ if side_only
                                    || super_kept.size().is_some()
                                    || !note.is_empty() =>
                                {
                                    None
                                }
                                Some(DisplayChoice::Size(width, height)) => {
                                    if !sizes.contains(&(width, height)) {
                                        lines.push(format!(
                                            "that PC's resolution {width}x{height} last chosen: not offered now"
                                        ));
                                    }
                                    sizes.contains(&(width, height)).then_some((width, height))
                                }
                                // "Fit this window" (kept by an earlier version): no longer offered, Super Screen's
                                // does it.
                                Some(DisplayChoice::Own | DisplayChoice::Fit) | None => None,
                            };
                            if let Some((width, height)) = wanted.filter(|size| *size != current) {
                                peer.send_data(
                                    Message::Command(Command::DisplayMode { width, height })
                                        .encode(),
                                );
                                lines.push(format!(
                                    "that PC's resolution: {width}x{height}, as last chosen with this PC"
                                ));
                            }
                        }
                        // Tests: Super Screen asked for once that PC told its screens.
                        if let Some((width, height)) = options.super_screen_test
                            && super_test.0 == 0
                        {
                            lines.push(format!(
                                "super screen test: {width}x{height} at {} Hz asked",
                                super_refresh(fps_cap, local_hz)
                            ));
                            peer.send_data(
                                Message::Command(Command::SuperScreen {
                                    width,
                                    height,
                                    refresh: super_refresh(fps_cap, local_hz),
                                    scale: options.super_screen_scale.unwrap_or_else(|| {
                                        crate::control::automatic_scale(
                                            (width, height),
                                            window.client_size(),
                                            window.dpi(),
                                        )
                                    }),
                                })
                                .encode(),
                            );
                            super_test = (1, Instant::now());
                        }
                        // Tests: the size asked for once offered; its own again once shown; done once that is back.
                        if let Some(wanted) = options.display_mode_test {
                            let ask = |size: (u16, u16)| {
                                let (width, height) = size;
                                peer.send_data(
                                    Message::Command(Command::DisplayMode { width, height })
                                        .encode(),
                                );
                            };
                            match display_mode_step {
                                0 if sizes.contains(&wanted) => {
                                    ask(wanted);
                                    display_mode_step = 1;
                                }
                                0 => {
                                    lines.push(format!(
                                        "display mode test: FAIL ({}x{} not offered)",
                                        wanted.0, wanted.1
                                    ));
                                    display_mode_step = 3;
                                }
                                1 if current == wanted && own != wanted => {
                                    lines.push(format!(
                                        "display mode test: that PC shows {}x{}",
                                        wanted.0, wanted.1
                                    ));
                                    ask((0, 0));
                                    display_mode_step = 2;
                                }
                                2 if current == own => {
                                    lines.push(format!(
                                        "display mode test: PASS (its own {}x{} back)",
                                        own.0, own.1
                                    ));
                                    display_mode_step = 3;
                                }
                                _ => {}
                            }
                        }
                        that_resolution = Some(crate::control::ThatResolution {
                            current,
                            own,
                            sizes,
                            note,
                        });
                        build_panel(
                            &window,
                            &screen_list,
                            &keys,
                            volume,
                            that_resolution.as_ref(),
                            &super_state,
                            &relay_panel,
                        );
                    }
                    // Whether that PC's encoder makes recovery frames (recover.rs).
                    Some(Message::Recovery(on)) => {
                        recovery.agent_makes(on);
                        peer.picture_recovers(recovery.on());
                        lines.push(format!(
                            "{} ms: that PC {} frames made from an older one after a loss",
                            started.elapsed().as_millis(),
                            if on { "makes" } else { "does not make" }
                        ));
                    }
                    // Its answer to a loss: decoding goes on from that frame, if it came already.
                    Some(Message::Recovered {
                        good_90khz,
                        at_90khz,
                    }) => {
                        let (frames, again) =
                            recovery.answered(Instant::now(), good_90khz, at_90khz);
                        if let Some(ask) = again {
                            peer.send_data(ask.encode());
                        }
                        replaying += frames.len();
                        replay.extend(frames.into_iter().map(|frame| PeerEvent::Video {
                            data: frame.data,
                            time_90khz: frame.time_90khz,
                            contiguous: true,
                            received: frame.received,
                            codec: frame.codec,
                        }));
                    }
                    Some(Message::Encoder { picture, gpu }) => {
                        lines.push(format!(
                            "encoder of that PC: {picture} on its {}",
                            if gpu { "GPU" } else { "CPU" }
                        ));
                        remote_encoder = Some((picture, gpu));
                    }
                    Some(Message::SuperScreenState { on, size, note }) => {
                        lines.push(if note.is_empty() {
                            format!(
                                "Super Screen on that PC: {}",
                                if on {
                                    format!("on, {}x{}", size.0, size.1)
                                } else {
                                    "off".into()
                                }
                            )
                        } else {
                            format!("Super Screen on that PC not changed: {note}")
                        });
                        if !note.is_empty() {
                            status.notice(&note);
                        }
                        if let Some(wanted) = options.super_screen_test {
                            match super_test.0 {
                                1 if on && size == wanted => super_test = (2, Instant::now()),
                                3 if !on => {
                                    lines.push("super screen test: PASS (on, its pictures at that size, off again)".into());
                                    super_test.0 = 4;
                                }
                                1 | 3 if !note.is_empty() => {
                                    lines.push(format!("super screen test: FAIL ({note})"));
                                    super_test.0 = 4;
                                }
                                _ => {}
                            }
                        }
                        super_state = crate::control::SuperScreen {
                            on,
                            size,
                            note,
                            scale: super_state.scale,
                        };
                        build_panel(
                            &window,
                            &screen_list,
                            &keys,
                            volume,
                            that_resolution.as_ref(),
                            &super_state,
                            &relay_panel,
                        );
                    }
                    Some(Message::MicrophoneUse {
                        listening,
                        elsewhere,
                    }) => {
                        lines.push(format!(
                            "microphone: that PC says {} hear it, {} record from another microphone",
                            listening.len(),
                            elsewhere.len()
                        ));
                        // Only while it is sent (a word after it stopped is no news).
                        if microphone.is_some() {
                            let (heard, restart) = microphone_news(
                                &microphone_listening,
                                &listening,
                                &elsewhere,
                                &microphone_told,
                                microphone_as_default,
                            );
                            if let Some(text) = restart.as_ref().or(heard.as_ref()) {
                                lines.push(format!("microphone: told: {text}"));
                                status.notice(text);
                            }
                            microphone_told.extend(elsewhere);
                            microphone_listening = listening;
                            show_microphone!();
                        }
                    }
                    Some(Message::Notice(text)) => {
                        lines.push(format!("notice from that PC: {text}"));
                        // Known ones (protocol.rs) in this person's language.
                        status.notice(&queqiao_core::text::tr_known(&text));
                        last_notice = Some((text, Instant::now()));
                    }
                    Some(Message::PasswordNeeded { reason, tries_left }) => {
                        use queqiao_core::protocol::PasswordReason;
                        lines.push(format!("password: asked ({reason:?}, {tries_left} tries)"));
                        let text = match reason {
                            PasswordReason::Locked => tr(
                                "That PC is locked. Type the password of its account to show that it is you (this does not unlock it: unlock it on its own screen then).",
                            ),
                            PasswordReason::SignedOut => tr(
                                "Nobody is signed in on that PC. Type the password of the account that set up Queqiao there to show that it is you.",
                            ),
                            PasswordReason::OnlyTheOwner => {
                                tr("That PC is locked: only the person there can unlock it.")
                            }
                        };
                        if let Some(next) = test_passwords.pop_front() {
                            peer.send_data(Message::Password(next).encode());
                        } else if tries_left > 0 {
                            let title = trf("Queqiao - {device} is locked", &[("device", agent)]);
                            password_form = queqiao_display::PasswordForm::new(&title, text).ok();
                        } else {
                            status.notice(text);
                        }
                    }
                    Some(Message::PasswordResult { ok, tries_left }) => {
                        lines.push(format!(
                            "password: {} ({tries_left} tries left)",
                            if ok { "right" } else { "wrong" }
                        ));
                        if ok {
                            password_form = None;
                        } else if let Some(next) = test_passwords.pop_front() {
                            peer.send_data(Message::Password(next).encode());
                        } else if let Some(form) = &password_form {
                            let tries = tries_left.to_string();
                            form.set_status(&trf(
                                "Wrong password: {tries} tries left.",
                                &[("tries", &tries)],
                            ));
                        }
                    }
                    // Drawing on that PC's screen: its answer to each step (annotate.rs).
                    Some(Message::AnnotateState {
                        shown,
                        strokes,
                        note,
                    }) => {
                        lines.push(format!(
                            "drawing on that PC's screen: {}{}",
                            if shown {
                                format!("shown with {strokes} strokes")
                            } else {
                                "not shown".to_string()
                            },
                            if note.is_empty() {
                                String::new()
                            } else {
                                format!(" ({note})")
                            }
                        ));
                        if let Some(test) = draw_test.as_mut() {
                            test.answers.push((shown, strokes));
                        }
                        if let Some(flood) = flood.as_mut() {
                            flood.answered(shown);
                        }
                        if drawing.answered(shown) {
                            status.notice(&note);
                            show_drawing!();
                        }
                    }
                    Some(Message::PointerShape(shape)) => {
                        pointer_shapes += 1;
                        if shapes_kept.len() < queqiao_core::protocol::POINTER_SHAPES_KEPT {
                            shapes_kept.push((shape.fingerprint(), shape.clone()));
                        }
                        if pointer_shape_on && !drawing.is_on() {
                            window.set_remote_cursor(queqiao_display::RemoteCursor::from_shape(
                                &shape,
                            ));
                        }
                        last_pointer = Some(shape);
                        #[cfg(any(windows, target_os = "linux"))]
                        pointer_to_windows!();
                    }
                    Some(Message::PointerShapeAgain(fingerprint)) => {
                        match shapes_kept.iter().find(|(kept, _)| *kept == fingerprint) {
                            Some((_, shape)) => {
                                pointer_again += 1;
                                if pointer_shape_on && !drawing.is_on() {
                                    window.set_remote_cursor(
                                        queqiao_display::RemoteCursor::from_shape(shape),
                                    );
                                }
                                last_pointer = Some(shape.clone());
                                #[cfg(any(windows, target_os = "linux"))]
                                pointer_to_windows!();
                            }
                            None => pointer_unknown += 1,
                        }
                    }
                    // What that PC takes besides a mouse and keys: this PC's game controllers go there (not for files
                    // or a command line only, nor with the scripted controller test).
                    Some(Message::InputKinds { gamepads, .. }) => {
                        if gamepads > 0 && pads.is_none() && !side_only && !options.gamepad_test {
                            pads = crate::pads::PadThread::start(peer.track_sender(), gamepads);
                            lines.push(format!(
                                "game controllers: that PC takes {gamepads}; this PC's {}",
                                if pads.is_some() {
                                    "go there while this viewer is in front"
                                } else {
                                    "cannot be read here (no XInput, or Linux)"
                                }
                            ));
                        }
                    }
                    Some(Message::PointerVisible(visible)) => {
                        pointer_hidden = !visible;
                        window.set_pointer_hidden(
                            pointer_shape_on && pointer_hidden && !drawing.is_on(),
                        );
                    }
                    Some(Message::ClipboardText(text)) => {
                        clipboard_in += 1;
                        clipboard_test_received |= text.starts_with(CLIPBOARD_TEST_TEXT);
                        if let Some(clipboard) = &clipboard
                            && clipboard_last_in.as_ref() != Some(&text)
                        {
                            clipboard.set_text(text.clone());
                            clipboard_last_in = Some(text);
                        }
                    }
                    _ => {}
                },
                PeerEvent::KeyframeRequested | PeerEvent::TrackKeyframeRequested(_) => {}
                PeerEvent::Path(path) => {
                    watchdog.note(&format!("path: {path}"));
                    status.relayed = path.starts_with("relayed");
                    status.relay = queqiao_transport::relay_name(&path)
                        .unwrap_or_default()
                        .to_string();
                    status.transport = queqiao_transport::path_transport(&path);
                    last_path = Some((path.clone(), Instant::now()));
                    lines.push(format!(
                        "path after {} ms: {path}",
                        started.elapsed().as_millis()
                    ))
                }
                PeerEvent::Note(note) => {
                    lines.push(format!("{} ms: {note}", started.elapsed().as_millis()))
                }
                PeerEvent::Bitrate(_) => {}
                PeerEvent::Audio { data, time_48khz } => player.push(data, time_48khz),
                PeerEvent::Closed(reason) => {
                    // The connection is gone (no way back to that PC in RESTART_LIMIT): the caller may connect again.
                    if connected_after.is_some() {
                        LOST.with_borrow_mut(|lost| *lost = Some(reason.clone()));
                    }
                    closed = Some(reason);
                    break 'session;
                }
                event @ (PeerEvent::NetworkChanged
                | PeerEvent::Disconnected
                | PeerEvent::Reconnected
                | PeerEvent::Stalled
                | PeerEvent::Regathered
                | PeerEvent::RestartSdp(_)) => {
                    restarter.on_event(&event, &peer, signal, lines);
                }
                PeerEvent::PathReport(report) => signal.report_path(&report),
            }
            event = replay.pop_front().or_else(|| peer.try_event());
        }
    }
    if remember {
        // Ended by the person here: a change that brought pictures is kept even before its time.
        let ended_here = matches!(
            closed.as_deref(),
            Some(
                "the window was closed"
                    | "ended here (control center)"
                    | "the files and command line windows were closed"
            )
        );
        keep_choices!(ended_here);
    }
    // Keys still held would stay down on the remote PC.
    for (scancode, extended) in held_keys.drain() {
        let up = InputEvent::Key {
            scancode,
            extended,
            down: false,
        };
        peer.send_data(Message::Input(up).encode());
    }
    // Tell the agent at once, unless it ended the session itself.
    if closed.as_deref() != Some("the agent ended the session") {
        peer.send_data(Message::Leave.encode());
    }
    std::thread::sleep(Duration::from_millis(100));
    drop(peer);

    let elapsed = started.elapsed().as_secs_f64();
    let after =
        |d: Option<Duration>| d.map_or("never".to_string(), |d| format!("{} ms", d.as_millis()));
    lines.push(format!("present: {}", presenter.description()));
    lines.push(format!(
        "connected after {}, first picture after {}",
        after(connected_after),
        after(first_picture_after)
    ));
    lines.push(format!(
        "{elapsed:.1} s: {} frames received ({} after a loss, {:.2} MB), {} decoded, {} shown",
        stats.received,
        stats.lost,
        stats.bytes as f64 / 1e6,
        stats.decoded,
        stats.shown
    ));
    if stats.waiting_for_keyframe > 0 {
        lines.push(format!(
            "before the first picture: {} frames without a keyframe (a keyframe asked for)",
            stats.waiting_for_keyframe
        ));
    }
    lines.push(format!(
        "arrival course, every second (Mbit/s@frames shown, L after a loss): {}",
        course.join(" ")
    ));
    lines.push(format!(
        "after a loss: the last good picture kept {} times, {} frames held back until a keyframe or a recovery frame; {} recovered from without a keyframe ({} asked for again, the recovery frame lost; {} given up for a keyframe)",
        stats.holds,
        stats.held_back,
        recovery.recovered,
        recovery.asked_again,
        recovery.gave_up
    ));
    lines.push(format!(
        "pictures decoded but not shown, newer frames waiting already: {}",
        stats.passed_over
    ));
    lines.push(format!("decode, ms: {}", summary(&mut stats.decode_ms)));
    // In order, one every half second: how the round trip went while files or clipboard images were moving.
    let course: Vec<String> = stats
        .rtt_ms
        .iter()
        .take(120)
        .map(|ms| format!("{ms:.0}"))
        .collect();
    lines.push(format!(
        "network round trips, first minute, ms: {}",
        course.join(" ")
    ));
    lines.push(format!(
        "network round trip, ms: {}",
        summary(&mut stats.rtt_ms.clone())
    ));
    let half_rtt = median(&mut stats.rtt_ms) / 2.0;
    let mut viewer: Vec<f64> = stats.viewer_ms.values().copied().collect();
    lines.push(format!("arrival -> shown, ms: {}", summary(&mut viewer)));
    let mut agent: Vec<f64> = stats.agent_ms.values().copied().collect();
    lines.push(format!(
        "agent: screen change -> sent, ms: {}",
        summary(&mut agent)
    ));
    let mut total: Vec<f64> = stats
        .viewer_ms
        .iter()
        .filter_map(|(time, viewer_ms)| {
            stats
                .agent_ms
                .get(time)
                .map(|agent_ms| agent_ms + half_rtt + viewer_ms)
        })
        .collect();
    lines.push(format!(
        "screen change -> shown (agent + half round trip + viewer), ms: {}",
        summary(&mut total)
    ));
    lines.push(format!(
        "input events sent: {} ({} pointer moves left out, a later one sent in their place)",
        stats.inputs_sent, move_gate.left_out
    ));
    if let Some(test) = &drag_test {
        lines.push(test.result());
    }
    lines.extend(drawing.report());
    if let Some(test) = &draw_test {
        lines.push(test.result(&drawing));
    }
    if let Some(flood) = &flood {
        lines.push(flood.result());
    }
    if let Some(microphone) = &microphone {
        let sent = microphone.stats();
        lines.push(format!(
            "microphone to that PC: {} packets from {}",
            sent.packets, sent.device
        ));
    }
    lines.push(format!(
        "frames by codec: H.264 {}, AV1 {}, H.265 {} (this PC decodes AV1: {can_decode_av1}, on its GPU: {av1_on_gpu})",
        frames_by_codec[0], frames_by_codec[1], frames_by_codec[2]
    ));
    lines.push(format!(
        "pointer: {pointer_shapes} shapes from that PC, {pointer_again} again by their fingerprint{}{}",
        if pointer_unknown > 0 {
            format!(" ({pointer_unknown} named one not kept)")
        } else {
            String::new()
        },
        last_pointer.as_ref().map_or(String::new(), |shape| format!(
            " (the last {}x{}, {:?})",
            shape.width, shape.height, shape.kind
        ))
    ));
    lines.push(format!("window title: {}", status.title));
    lines.push(format!(
        "last picture size: {}x{}",
        picture_size.0, picture_size.1
    ));
    if options.terminal_test {
        lines.push(terminals.test_result());
    }
    drop(terminals);
    if window.is_full_screen()
        && let Some(area) = window.monitor_rect()
    {
        let (width, height) = window.client_size();
        lines.push(format!(
            "window: full screen, drawing area {width}x{height}, monitor {}x{}",
            area.right - area.left,
            area.bottom - area.top
        ));
    }
    lines.extend(player.notes());
    let sound = player.stats();
    lines.push(format!(
        "sound: to {}: {} packets ({:.0} kB) received, {} frames played, {} concealed, {} dropped",
        if sound.device.is_empty() {
            "no device"
        } else {
            &sound.device
        },
        sound.received,
        sound.bytes as f64 / 1e3,
        sound.played,
        sound.concealed,
        sound.dropped
    ));
    if options.sound_test {
        // At least a second of sound, and nearly all of it the tone.
        let passed = sound.loud_frames >= 100 && sound.tone_frames * 10 >= sound.loud_frames * 9;
        lines.push(format!(
            "sound test: {} (the {TEST_TONE_HZ} Hz tone in {} of {} frames with sound)",
            if passed { "PASS" } else { "FAIL" },
            sound.tone_frames,
            sound.loud_frames
        ));
    }
    if transfers.busy() {
        lines.push("files: a transfer was cut off when the session ended".into());
    }
    lines.push(format!(
        "clipboard: {clipboard_in} received, {clipboard_out} sent; test text from the other side received: {}",
        if clipboard_test_received { "yes" } else { "no" }
    ));
    lines.push(format!(
        "clipboard images: {images_received} received, {images_sent} sent; test image from the other side received: {}",
        if image_test_received { "yes" } else { "no" }
    ));
    if clip_files_set > 0 {
        lines.push(format!(
            "clipboard files: {clip_files_set} put on the clipboard from the other side"
        ));
    }
    for (stage, values) in [
        ("window messages", &mut stats.pump_ms),
        ("frame arrival -> picked up", &mut stats.pickup_ms),
        ("present", &mut stats.show_ms),
    ] {
        let slow = values.iter().filter(|&&v| v > 50.0).count();
        lines.push(format!(
            "loop, {stage}, ms: {} ({slow} over 50 ms)",
            summary(values)
        ));
    }
    lines.push(format!(
        "ended: {}",
        closed.unwrap_or_else(|| "time is up".into())
    ));
    watchdog.step("the session's end", 0);
    watchdog.finish(lines);
    if let Some(pads) = pads.take() {
        lines.push(format!("game controllers: {} changes sent", pads.stop()));
    }
    let test_steps = input_test_steps(options).len();
    let test_done = !options.input_test || test_step == test_steps;
    if options.gamepad_test {
        lines.push(format!(
            "game controller test: {pad_step} of {GAMEPAD_TEST_STEPS} steps sent (the far side checks them)"
        ));
    }
    let pads_done = !options.gamepad_test || pad_step == GAMEPAD_TEST_STEPS;
    if relay_test.as_ref().is_some_and(|test| test.step < 4) {
        lines.push("relay test: FAIL (not finished)".into());
    }
    // Every picture decoded was shown, or passed over for a newer one that was waiting already (not a failure: the
    // viewer catching up; the report counts them).
    Ok(connected_after.is_some()
        && first_picture_after.is_some()
        && stats.shown + stats.passed_over == stats.decoded
        && test_done
        && pads_done
        && relay_test.is_none_or(|test| test.passed))
}

/// The session bar's buttons, on the session window and on each screen's own window (detached.rs): the other PC's name
/// with the delay's dot and the session's time, file transfer, Ctrl+Alt+Del, full screen, the control center
/// (everything else, grouped) and End.
pub(crate) fn bar_buttons() -> Vec<queqiao_display::BarButton> {
    use queqiao_display::{BAR_END, BAR_MORE, BarButton};
    vec![
        BarButton {
            glyph: "\u{E8B7}",
            label: tr("File transfer").to_string(),
            id: MENU_FILE_TRANSFER,
            ..Default::default()
        },
        BarButton {
            glyph: "\u{E765}",
            label: "Ctrl+Alt+Del".to_string(),
            id: MENU_CTRL_ALT_DEL,
            ..Default::default()
        },
        BarButton {
            glyph: "\u{E740}",
            label: tr("Full screen").to_string(),
            id: MENU_FULL_SCREEN,
            ..Default::default()
        },
        {
            let (label, look) = microphone_look(false, &[]);
            BarButton {
                glyph: "\u{E720}",
                label,
                id: MENU_MICROPHONE,
                look,
            }
        },
        BarButton {
            glyph: "\u{E713}",
            label: tr("Control center").to_string(),
            id: BAR_MORE,
            ..Default::default()
        },
        BarButton {
            glyph: "\u{E711}",
            label: tr("End").to_string(),
            id: BAR_END,
            ..Default::default()
        },
    ]
}

/// The bar's microphone button: off; on; or on and heard by a program there.
pub(crate) fn microphone_look(
    on: bool,
    listening: &[String],
) -> (String, queqiao_display::ButtonLook) {
    use queqiao_display::ButtonLook;
    match (on, listening.is_empty()) {
        (false, _) => (tr("Microphone off").to_string(), ButtonLook::Off),
        (true, true) => (tr("Microphone on").to_string(), ButtonLook::On),
        (true, false) => (tr("Microphone in use").to_string(), ButtonLook::InUse),
    }
}

/// What to tell the person when that PC says who records (`Message::MicrophoneUse`), from what it said before
/// (`listening_before`) and the programs already asked to restart (`told`): that a program there now hears the
/// microphone (when none did), and the programs newly found recording from another microphone, to restart (or, the
/// default not changed there, to set to the virtual one). Names that are empty are "a program".
fn microphone_news(
    listening_before: &[String],
    listening: &[String],
    elsewhere: &[(String, String)],
    told: &[(String, String)],
    as_default: bool,
) -> (Option<String>, Option<String>) {
    let named = |names: Vec<&str>| -> String {
        let mut names: Vec<&str> = names.into_iter().filter(|name| !name.is_empty()).collect();
        names.dedup();
        if names.is_empty() {
            tr("a program").to_string()
        } else {
            names.join(", ")
        }
    };
    let heard = (listening_before.is_empty() && !listening.is_empty()).then(|| {
        trf(
            "On that PC, {programs} can hear your microphone.",
            &[(
                "programs",
                &named(listening.iter().map(String::as_str).collect()),
            )],
        )
    });
    let new: Vec<&(String, String)> = elsewhere
        .iter()
        .filter(|entry| !told.contains(entry))
        .collect();
    let restart = new.first().map(|(_, microphone)| {
        let programs = named(new.iter().map(|(program, _)| program.as_str()).collect());
        trf(
            if as_default {
                "On that PC, {programs} still records from \"{microphone}\", not from your microphone: restart it there and it takes yours."
            } else {
                "On that PC, {programs} still records from \"{microphone}\", not from your microphone: choose the virtual microphone in it there."
            },
            &[("programs", &programs), ("microphone", microphone)],
        )
    });
    (heard, restart)
}

/// The control center's and the window menu's check mark on the way the picture fills the window.
pub(crate) fn show_picture_scale(window: &Window) {
    let actual = window.picture_scale() == PictureScale::Actual;
    window.check_menu_item(MENU_FIT_WINDOW, !actual);
    window.check_menu_item(MENU_ACTUAL_SIZE, actual);
}

/// Window input -> protocol messages. Pointer positions are mapped from the picture's place in the window
/// to the remote screen (0..=65535); keys are tracked so they can be released when focus is lost.
pub(crate) fn translate(
    event: WindowEvent,
    placement: &queqiao_display::Placement,
    held: &mut HashSet<(u16, bool)>,
) -> Vec<Message> {
    let input = match event {
        WindowEvent::MouseMove { x, y } => {
            if placement.picture.0 == 0 || placement.picture.1 == 0 {
                return Vec::new();
            }
            // Through the picture's place in the window (fitted, or a part at its own size: crate::view).
            let (x, y) = placement.to_screen(x, y);
            InputEvent::MouseMove { x, y }
        }
        WindowEvent::MouseButton { button, down } => {
            let button = match button {
                0 => MouseButton::Left,
                1 => MouseButton::Right,
                2 => MouseButton::Middle,
                3 => MouseButton::X1,
                _ => MouseButton::X2,
            };
            InputEvent::MouseButton { button, down }
        }
        WindowEvent::Wheel { delta, horizontal } => InputEvent::Wheel { delta, horizontal },
        WindowEvent::MouseDelta { dx, dy } => InputEvent::MouseDelta {
            dx: dx.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16,
            dy: dy.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16,
        },
        WindowEvent::Key {
            scancode,
            extended,
            down,
        } => {
            if down {
                held.insert((scancode, extended));
            } else {
                held.remove(&(scancode, extended));
            }
            InputEvent::Key {
                scancode,
                extended,
                down,
            }
        }
        WindowEvent::FilesDropped(_)
        | WindowEvent::Menu(_)
        | WindowEvent::Hotkey(_)
        | WindowEvent::Screen(_)
        | WindowEvent::Value { .. } => {
            return Vec::new();
        }
        WindowEvent::FocusLost => {
            return held
                .drain()
                .map(|(scancode, extended)| {
                    Message::Input(InputEvent::Key {
                        scancode,
                        extended,
                        down: false,
                    })
                })
                .collect();
        }
    };
    vec![Message::Input(input)]
}

/// The command lines open on that PC, each in a console window here, or detached: its window closed, the command
/// line still running there, its output kept (the newest [`BACKLOG`] bytes) until it is shown again. None outlives
/// the session.
#[derive(Default)]
pub(crate) struct TerminalWindows {
    pub(crate) lines: BTreeMap<u32, CommandLine>,
    pub(crate) next_id: u32,
    /// Test: (the shell, its output so far, the test text seen, the exit code, the window size).
    pub(crate) test: Option<TerminalTest>,
    /// Command lines whose window came before the session was connected (`open_early`): what was typed or resized in
    /// them meanwhile, sent after their Open (`connected`).
    held: BTreeMap<u32, Vec<Vec<u8>>>,
}

pub(crate) struct CommandLine {
    pub(crate) name: String,
    pub(crate) window: Option<TerminalWindow>,
    /// Output that came while detached.
    pub(crate) backlog: Vec<u8>,
    /// How it ended, while detached.
    pub(crate) ended: Option<String>,
}

/// The most output kept for a detached command line.
pub(crate) const BACKLOG: usize = 256 * 1024;

/// A command line's Open, at the size it starts with (the window tells its own next).
fn open_message(id: u32) -> Vec<u8> {
    let (cols, rows) = TERMINAL_SIZE;
    TerminalMessage::Open { id, cols, rows }.encode()
}

/// What can be done with a command line from the session menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LineAction {
    Show,
    Detach,
    Rename,
    End,
}

#[derive(Default)]
pub(crate) struct TerminalTest {
    pub(crate) shell: String,
    pub(crate) output: Vec<u8>,
    pub(crate) seen: bool,
    pub(crate) exit_code: Option<u32>,
    pub(crate) size: Option<(u16, u16)>,
    /// The test detaches the window right after the start and shows it again once the test output came.
    pub(crate) detached: bool,
    pub(crate) shown_again: bool,
}

/// What the terminal test types, by shell; its output differs from what is typed, so seeing it means the
/// command ran.
pub(crate) fn terminal_test_input(shell: &str) -> &'static str {
    match shell {
        "PowerShell" => "Write-Output ('queqiao' + '-terminal-ok')\r",
        "cmd" => "echo queqiao^-terminal-ok\r",
        // bash, zsh, sh (Linux): two quotes end the word and start it again, as the caret does for cmd.
        _ => "echo queqiao''-terminal-ok\r",
    }
}

impl TerminalWindows {
    fn open(&mut self, peer: &Peer, agent: &str, test: bool, lines: &mut Vec<String>) {
        if let Some(id) = self.open_window(agent, test, lines) {
            peer.send_stream(Stream::Terminal, open_message(id));
        }
    }

    /// A command line's window now, before the session is connected: opened there by `connected`.
    fn open_early(&mut self, agent: &str, lines: &mut Vec<String>) {
        if let Some(id) = self.open_window(agent, false, lines) {
            self.held.insert(id, Vec::new());
        }
    }

    /// The session is connected: the command lines whose windows came first are opened there, then what was typed or
    /// resized in them meanwhile goes.
    fn connected(&mut self, peer: &Peer) {
        for (id, waiting) in std::mem::take(&mut self.held) {
            peer.send_stream(Stream::Terminal, open_message(id));
            for message in waiting {
                peer.send_stream(Stream::Terminal, message);
            }
        }
    }

    fn open_window(&mut self, agent: &str, test: bool, lines: &mut Vec<String>) -> Option<u32> {
        self.next_id += 1;
        let id = self.next_id;
        let name = format!("{agent} #{id}");
        match open_terminal_window(&name, test) {
            Ok(window) => {
                self.lines.insert(
                    id,
                    CommandLine {
                        name,
                        window: Some(window),
                        backlog: Vec::new(),
                        ended: None,
                    },
                );
                if test {
                    self.test = Some(TerminalTest::default());
                }
                Some(id)
            }
            Err(error) => {
                lines.push(format!("command line: no window ({error})"));
                None
            }
        }
    }

    /// The command lines for the session menu: (id, name, shown).
    fn list(&self) -> Vec<(u32, String, bool)> {
        self.lines
            .iter()
            .map(|(&id, line)| (id, line.name.clone(), line.window.is_some()))
            .collect()
    }

    fn act(&mut self, id: u32, action: LineAction, peer: &Peer, lines: &mut Vec<String>) {
        let Some(line) = self.lines.get_mut(&id) else {
            return;
        };
        match action {
            LineAction::Detach => {
                if let Some(window) = line.window.take() {
                    window.detach();
                    lines.push(format!(
                        "command line {id}: detached (it keeps running there)"
                    ));
                }
            }
            LineAction::Show => {
                if line.window.is_some() {
                    return;
                }
                match open_terminal_window(&line.name, self.test.is_some()) {
                    Ok(mut window) => {
                        window.output(&line.backlog);
                        lines.push(format!(
                            "command line {id}: shown again ({} bytes kept meanwhile)",
                            line.backlog.len()
                        ));
                        line.backlog.clear();
                        if let Some(ended) = line.ended.take() {
                            window.end(&ended);
                        }
                        line.window = Some(window);
                    }
                    Err(error) => lines.push(format!("command line {id}: no window ({error})")),
                }
            }
            LineAction::Rename => {
                if let Some(name) = ask_text(
                    tr("Queqiao"),
                    tr("A name for this command line:"),
                    &line.name,
                )
                .map(|name| name.trim().to_string())
                .filter(|name| !name.is_empty())
                {
                    if let Some(window) = &line.window {
                        window.set_title(&name);
                    }
                    lines.push(format!("command line {id}: renamed"));
                    line.name = name;
                }
            }
            LineAction::End => {
                peer.send_stream(Stream::Terminal, TerminalMessage::Close { id }.encode());
                self.lines.remove(&id);
                lines.push(format!("command line {id}: ended from the session menu"));
            }
        }
    }

    fn on_message(&mut self, message: TerminalMessage, peer: &Peer, lines: &mut Vec<String>) {
        match message {
            TerminalMessage::Opened { id, shell } => {
                lines.push(format!("command line {id} opened ({shell})"));
                if let Some(test) = &mut self.test {
                    test.shell = shell.clone();
                    // Detached before anything is typed: the output must wait for the window.
                    test.detached = true;
                    self.act(id, LineAction::Detach, peer, lines);
                    let input = terminal_test_input(&shell).as_bytes().to_vec();
                    peer.send_stream(
                        Stream::Terminal,
                        TerminalMessage::Input { id, data: input }.encode(),
                    );
                }
            }
            TerminalMessage::Output { id, data } => {
                if let Some(line) = self.lines.get_mut(&id) {
                    match &line.window {
                        Some(window) => window.output(&data),
                        None => {
                            line.backlog.extend_from_slice(&data);
                            let over = line.backlog.len().saturating_sub(BACKLOG);
                            line.backlog.drain(..over);
                        }
                    }
                }
                let mut show_again = false;
                if let Some(test) = &mut self.test {
                    test.output.extend_from_slice(&data);
                    if !test.seen
                        && String::from_utf8_lossy(&test.output).contains("queqiao-terminal-ok")
                    {
                        test.seen = true;
                        show_again = test.detached;
                        let exit = TerminalMessage::Input {
                            id,
                            data: b"exit\r".to_vec(),
                        };
                        peer.send_stream(Stream::Terminal, exit.encode());
                    }
                }
                if show_again {
                    self.act(id, LineAction::Show, peer, lines);
                    if let Some(test) = &mut self.test {
                        test.shown_again = self
                            .lines
                            .get(&id)
                            .is_some_and(|line| line.window.is_some());
                    }
                }
            }
            TerminalMessage::Exited { id, code } => {
                lines.push(format!("command line {id} ended with exit code {code}"));
                let ended = trf(
                    "The command line ended (exit code {code}).",
                    &[("code", &code.to_string())],
                );
                self.ended(id, ended);
                if let Some(test) = &mut self.test {
                    test.exit_code = Some(code);
                }
            }
            TerminalMessage::Failed { id, reason } => {
                lines.push(format!("command line {id} failed: {reason}"));
                self.ended(id, reason);
            }
            _ => {}
        }
    }

    fn ended(&mut self, id: u32, text: String) {
        if let Some(line) = self.lines.get_mut(&id) {
            match line.window.as_mut() {
                Some(window) => window.end(&text),
                None => line.ended = Some(text),
            }
        }
    }

    /// Keys and size changes from the windows; a closed window ends its command line.
    fn poll(&mut self, peer: &Peer, lines: &mut Vec<String>) {
        let mut closed = Vec::new();
        for (&id, line) in &self.lines {
            let Some(window) = &line.window else {
                continue;
            };
            while let Some(event) = window.try_event() {
                let closing = matches!(event, TerminalEvent::Closed);
                let message = match event {
                    TerminalEvent::Input(data) => TerminalMessage::Input { id, data },
                    TerminalEvent::Resize(cols, rows) => {
                        if let Some(test) = &mut self.test {
                            test.size = Some((cols, rows));
                        }
                        TerminalMessage::Resize { id, cols, rows }
                    }
                    TerminalEvent::Closed => {
                        closed.push(id);
                        TerminalMessage::Close { id }
                    }
                };
                // Not opened there yet: kept for then (one closed before is never opened).
                match self.held.get_mut(&id) {
                    Some(waiting) if !closing => waiting.push(message.encode()),
                    Some(_) => {}
                    None => peer.send_stream(Stream::Terminal, message.encode()),
                }
            }
        }
        for id in closed {
            self.held.remove(&id);
            // In the test the window stays known, to read its helper's exit code at the end.
            if self.test.is_none() {
                self.lines.remove(&id);
                lines.push(format!("command line {id}: window closed"));
            }
        }
    }

    /// "terminal test: PASS (...)": the command ran while the window was detached, the window came back with the
    /// output kept meanwhile, the command line ended with 0, and the window process closed by itself with 0.
    fn test_result(&self) -> String {
        let Some(test) = &self.test else {
            return "terminal test: FAIL (no command line was opened)".into();
        };
        let helper = self
            .lines
            .values()
            .next()
            .and_then(|line| line.window.as_ref())
            .and_then(|window| {
                let until = Instant::now() + Duration::from_secs(5);
                loop {
                    if let Some(code) = window.helper_exit_code() {
                        return Some(code);
                    }
                    if Instant::now() > until {
                        return None;
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
            });
        let passed = test.seen
            && test.exit_code == Some(0)
            && test.size.is_some()
            && test.detached
            && test.shown_again
            && helper == Some(0);
        format!(
            "terminal test: {} (shell {}, test output seen: {}, detached and shown again: {}, exit code {:?}, window size {:?}, window process exit code {:?})",
            if passed { "PASS" } else { "FAIL" },
            test.shell,
            test.seen,
            test.detached && test.shown_again,
            test.exit_code,
            test.size,
            helper
        )
    }
}

pub(crate) fn open_terminal_window(title: &str, test: bool) -> Result<TerminalWindow, String> {
    let program = std::env::current_exe().map_err(|e| e.to_string())?;
    TerminalWindow::open(&program, title, test)
}

/// Files copied to the clipboard go over at once up to this many bytes in all.
pub(crate) const CLIPBOARD_FILES_LIMIT: u64 = 512 << 20;

/// The size of files and folders (folders counted with everything in them, links not followed).
pub(crate) fn clipboard_size(paths: &[PathBuf]) -> u64 {
    let mut total = 0u64;
    let mut pending: Vec<PathBuf> = paths.to_vec();
    while let Some(path) = pending.pop() {
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if meta.is_dir() {
            if let Ok(entries) = std::fs::read_dir(&path) {
                pending.extend(entries.flatten().map(|entry| entry.path()));
            }
        } else if meta.is_file() {
            total = total.saturating_add(meta.len());
        }
        if total > CLIPBOARD_FILES_LIMIT {
            break;
        }
    }
    total
}

/// One report line per finished or failed file; finished ones go into the list of transfers (main window).
/// `at`: how long the session has been on (the report says when each file was done).
pub(crate) fn report_files(
    outcomes: Vec<Outcome>,
    peer: &str,
    lines: &mut Vec<String>,
    at: Duration,
) {
    let at = at.as_secs_f64();
    for outcome in outcomes {
        queqiao_files::history::record(&outcome, peer);
        lines.push(match outcome {
            Outcome::Sent { name, size, .. } => {
                format!("file sent: {name} ({size} bytes, checked by the agent) after {at:.1} s")
            }
            Outcome::Received { path, size, .. } => {
                format!(
                    "file received: {} ({size} bytes, SHA-256 checked) after {at:.1} s",
                    path.display()
                )
            }
            Outcome::Failed { name, reason, .. } => format!("file failed: {name}: {reason}"),
        });
    }
}

pub(crate) fn median(values: &mut [f64]) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    values.sort_by(f64::total_cmp);
    values[values.len() / 2]
}

pub(crate) fn summary(values: &mut [f64]) -> String {
    values.sort_by(f64::total_cmp);
    let at = |q: f64| {
        values
            .get(((values.len().max(1) - 1) as f64 * q).round() as usize)
            .copied()
            .unwrap_or(f64::NAN)
    };
    format!(
        "median {:.2}, p95 {:.2}, max {:.2} (n={})",
        at(0.5),
        at(0.95),
        at(1.0),
        values.len()
    )
}

/// Super Screen's size to fit a window's drawing area of `window` pixels: even numbers (as encoders want), at least
/// 1024 x 600.
fn super_fit(window: (u32, u32)) -> (u16, u16) {
    (
        (window.0 & !1).clamp(1024, 7680) as u16,
        (window.1 & !1).clamp(600, 4320) as u16,
    )
}

/// `value` mouse counts at `percent` speed; what is left of a count is kept in `rest` (hundredths) for the next.
/// That PC's screens named for the menus and the title bar's tabs, as their kinds (ScreenKinds) say: its own "Screen
/// n", virtual ones added beside them "Virtual screen n", the virtual screen standing in for them "Super Screen" while
/// Super Screen is on (a PC without a screen of its own has one too: one of its screens then).
pub(crate) fn screen_labels(
    sizes: &[(u16, u16)],
    kinds: &[u8],
    super_screen: bool,
) -> Vec<(String, TabKind)> {
    let (mut own, mut added) = (0, 0);
    (0..sizes.len())
        .map(
            |index| match kinds.get(index).copied().unwrap_or(SCREEN_OWN) {
                SCREEN_ADDED => {
                    added += 1;
                    (
                        trf("Virtual screen {n}", &[("n", &added.to_string())]),
                        TabKind::Added,
                    )
                }
                SCREEN_VIRTUAL if super_screen => {
                    (tr("Super Screen").to_string(), TabKind::Virtual)
                }
                kind => {
                    own += 1;
                    (
                        trf("Screen {n}", &[("n", &own.to_string())]),
                        if kind == SCREEN_VIRTUAL {
                            TabKind::Virtual
                        } else {
                            TabKind::Own
                        },
                    )
                }
            },
        )
        .collect()
}

/// That PC's screen `step` (1: next, -1: previous) from `current` of `count`, round the end.
pub(crate) fn stepped_screen(current: u8, count: u8, step: i8) -> u8 {
    if count == 0 {
        return 0;
    }
    (i16::from(current) + i16::from(step)).rem_euclid(i16::from(count)) as u8
}

pub(crate) fn scaled_move(value: i32, percent: u32, rest: &mut i32) -> i32 {
    let total = value * percent as i32 + *rest;
    let out = total / 100;
    *rest = total - out * 100;
    out
}

/// Tests (--tunnel-test): a port mapping to `port` of that PC, then GET /down.txt through it on a thread of its own;
/// "tunnel test: PASS" when the page holds the browse test's text.
fn start_tunnel_test(
    tunnels: &mut queqiao_tunnel::Tunnels,
    port: u16,
    answer: std::sync::mpsc::Sender<String>,
    lines: &mut Vec<String>,
) {
    let rule = match tunnels.add_rule(0, "127.0.0.1", port) {
        Ok(rule) => rule,
        Err(error) => {
            lines.push(format!("tunnel test: FAIL (no mapping: {error})"));
            return;
        }
    };
    lines.push(format!("tunnel test: {} -> {port} there", rule.local));
    std::thread::spawn(move || {
        use std::io::{Read, Write};
        let started = Instant::now();
        let result = (|| -> Result<String, String> {
            let mut stream =
                std::net::TcpStream::connect_timeout(&rule.local, Duration::from_secs(5))
                    .map_err(|e| e.to_string())?;
            stream
                .set_read_timeout(Some(Duration::from_secs(15)))
                .map_err(|e| e.to_string())?;
            stream
                .write_all(b"GET /down.txt HTTP/1.0\r\nHost: localhost\r\n\r\n")
                .map_err(|e| e.to_string())?;
            let mut page = Vec::new();
            stream.read_to_end(&mut page).map_err(|e| e.to_string())?;
            Ok(String::from_utf8_lossy(&page).into_owned())
        })();
        let line = match result {
            Ok(page)
                if page.starts_with("HTTP/1.") && page.contains("queqiao browse test: down") =>
            {
                format!(
                    "tunnel test: PASS ({} bytes through the mapping in {} ms)",
                    page.len(),
                    started.elapsed().as_millis()
                )
            }
            Ok(page) => format!(
                "tunnel test: FAIL (the page: {:?})",
                page.chars().take(120).collect::<String>()
            ),
            Err(error) => format!("tunnel test: FAIL ({error})"),
        };
        let _ = answer.send(line);
    });
}

/// "Port mapping...": the mappings (each removed with a click) and "Add a port mapping...", which asks where it leads
/// and which port of this PC it takes.
fn port_mapping_menu(
    menu: impl FnOnce(&[(u16, &str, bool)]) -> Option<u16>,
    tunnels: &mut queqiao_tunnel::Tunnels,
    lines: &mut Vec<String>,
) {
    const ADD: u16 = 0x3FF0;
    let rules = tunnels.rules();
    let mut labels: Vec<(u16, String)> = rules
        .iter()
        .enumerate()
        .map(|(at, rule)| {
            (
                0x3000 + at as u16,
                trf(
                    "{local} → {target} on that PC ({count} open): remove",
                    &[
                        ("local", &rule.local.to_string()),
                        ("target", &format!("{}:{}", rule.host, rule.port)),
                        ("count", &rule.open.to_string()),
                    ],
                ),
            )
        })
        .collect();
    labels.push((ADD, tr("Add a port mapping...").to_string()));
    let items: Vec<(u16, &str, bool)> = labels
        .iter()
        .map(|(id, label)| (*id, label.as_str(), false))
        .collect();
    let tell = |text: String| {
        std::thread::spawn(move || queqiao_display::show_info(tr("Port mapping"), &text));
    };
    match menu(&items) {
        Some(ADD) => {
            let Some(typed) = ask_text(
                tr("Port mapping"),
                tr(
                    "Where it leads: a port of that PC (22), or an address and port that PC reaches (192.168.1.5:80):",
                ),
                "",
            ) else {
                return;
            };
            let (host, port) = match queqiao_tunnel::parse_target(&typed) {
                Ok(target) => target,
                Err(error) => return tell(error),
            };
            let Some(local) = ask_text(
                tr("Port mapping"),
                tr("The port on this PC programs connect to (0: any free one):"),
                &port.to_string(),
            ) else {
                return;
            };
            let Ok(local) = local.trim().parse::<u16>() else {
                return tell(trf(
                    "{port} is not a port (0 to 65535)",
                    &[("port", local.trim())],
                ));
            };
            match tunnels.add_rule(local, &host, port) {
                Ok(rule) => tell(trf(
                    "Programs on this PC connect to {local}: it leads to {target} on that PC.",
                    &[
                        ("local", &rule.local.to_string()),
                        ("target", &format!("{host}:{port}")),
                    ],
                )),
                Err(error) => tell(error),
            }
        }
        Some(id) if id >= 0x3000 => {
            if let Some(rule) = rules.get(usize::from(id - 0x3000)) {
                tunnels.remove_rule(rule.id);
            }
        }
        _ => {}
    }
    lines.extend(tunnels.notes());
}

/// The session menu's item for the system's shortcuts, as this system has them.
fn shortcuts_label() -> &'static str {
    if cfg!(target_os = "macos") {
        tr("Send the system's shortcuts to that PC (Cmd+Tab, Cmd+Space)")
    } else {
        tr("Send Windows shortcuts to that PC (Win, Alt+Tab)")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn super_screen_refreshes_at_the_frame_rate_chosen() {
        assert_eq!(super_refresh(144, Some(144)), 144);
        assert_eq!(super_refresh(240, None), 240);
        // The most both screens show: this monitor's rate, 60 when it is not known.
        assert_eq!(super_refresh(0, Some(165)), 165);
        assert_eq!(super_refresh(0, Some(360)), 240);
        assert_eq!(super_refresh(0, None), 60);
        // Below 60: the screen stays at 60 Hz, only fewer of its frames are sent.
        assert_eq!(super_refresh(30, Some(60)), 60);
    }

    #[test]
    fn screens_step_round_the_end() {
        assert_eq!(stepped_screen(0, 3, 1), 1);
        assert_eq!(stepped_screen(2, 3, 1), 0);
        assert_eq!(stepped_screen(0, 3, -1), 2);
        assert_eq!(stepped_screen(1, 2, -1), 0);
        assert_eq!(stepped_screen(0, 1, 1), 0);
        assert_eq!(stepped_screen(0, 0, -1), 0);
    }

    /// That PC's word on who records: a program hearing it when none did, and the programs newly found recording from
    /// another microphone, once each (restart them; or, the default left alone, choose the virtual one).
    #[test]
    fn microphone_news_says_who_hears_and_who_to_restart() {
        use queqiao_core::text::{tr, trf};
        // In this PC's language (a Chinese Windows says them in Chinese).
        let heard_by = |programs: &str| {
            trf(
                "On that PC, {programs} can hear your microphone.",
                &[("programs", programs)],
            )
        };
        let zoom = vec!["Zoom".to_string()];
        let wechat = vec![("WeChat".to_string(), "Microphone (Realtek)".to_string())];
        let (heard, restart) = super::microphone_news(&[], &zoom, &[], &[], true);
        assert_eq!(heard, Some(heard_by("Zoom")));
        assert_eq!(restart, None);
        // Heard already: nothing new.
        assert_eq!(
            super::microphone_news(&zoom, &zoom, &[], &[], true),
            (None, None)
        );
        let still = |template: &'static str| {
            trf(
                template,
                &[
                    ("programs", "WeChat"),
                    ("microphone", "Microphone (Realtek)"),
                ],
            )
        };
        let (_, restart) = super::microphone_news(&zoom, &zoom, &wechat, &[], true);
        assert_eq!(
            restart,
            Some(still(
                "On that PC, {programs} still records from \"{microphone}\", not from your microphone: restart it there and it takes yours."
            ))
        );
        // Told once.
        assert_eq!(
            super::microphone_news(&zoom, &zoom, &wechat, &wechat, true),
            (None, None)
        );
        let (_, restart) = super::microphone_news(&[], &[], &wechat, &[], false);
        assert_eq!(
            restart,
            Some(still(
                "On that PC, {programs} still records from \"{microphone}\", not from your microphone: choose the virtual microphone in it there."
            ))
        );
        // A system that does not say who: "a program".
        let (heard, _) = super::microphone_news(&[], &[String::new()], &[], &[], true);
        assert_eq!(heard, Some(heard_by(tr("a program"))));
    }

    #[test]
    fn the_bar_shows_the_microphone_off_on_and_in_use() {
        use queqiao_display::ButtonLook;
        assert_eq!(
            super::microphone_look(false, &["Zoom".into()]).1,
            ButtonLook::Off
        );
        assert_eq!(super::microphone_look(true, &[]).1, ButtonLook::On);
        assert_eq!(
            super::microphone_look(true, &["Zoom".into()]).1,
            ButtonLook::InUse
        );
        let buttons = super::bar_buttons();
        let microphone = buttons
            .iter()
            .position(|button| button.id == super::MENU_MICROPHONE)
            .expect("no microphone button");
        assert_eq!(buttons[microphone].look, ButtonLook::Off);
        // After full screen, before the control center.
        assert_eq!(buttons[microphone - 1].id, super::MENU_FULL_SCREEN);
        assert_eq!(buttons[microphone + 1].id, queqiao_display::BAR_MORE);
    }

    /// Windows reports system-menu commands masked with 0xFFF0: every id must be a multiple of 16, and all different
    /// (an id that is not came back as another item: the opacity items once all acted as "Opaque").
    #[test]
    fn system_menu_ids_survive_windows_masking() {
        let mut ids = vec![
            MENU_CTRL_ALT_DEL,
            MENU_LOCK,
            MENU_RESTART,
            MENU_SOUND,
            MENU_FULL_SCREEN,
            MENU_PRIVACY,
            MENU_TERMINAL,
            MENU_GAME_MOUSE,
            MENU_MUTE_SPEAKERS,
            MENU_RESTORE_SPEAKERS,
            MENU_SHORTCUTS,
            MENU_ON_TOP,
            MENU_CUSTOM_BITRATE,
            MENU_TRANSFERS,
            MENU_RESTART_QUEQIAO,
            MENU_COMMAND_LINES,
            MENU_PORT_MAPPING,
            MENU_ACTUAL_SIZE,
            MENU_FIT_WINDOW,
            MENU_HOTKEYS,
            MENU_POINTER_SHAPE,
            MENU_MICROPHONE,
            MENU_MICROPHONE_DEFAULT,
            MENU_FIGURES,
            MENU_FILE_TRANSFER,
            MENU_VOLUME,
            MENU_NEXT_SCREEN,
            MENU_PREVIOUS_SCREEN,
            MENU_ADD_SCREEN,
            MENU_REMOVE_SCREEN,
            MENU_BACK_TO_SESSION,
            MENU_END,
            MENU_LOCK_AFTER,
        ];
        ids.extend(MENU_MOUSE_SPEED.iter().map(|(id, _, _)| *id));
        ids.extend(MENU_CODEC.iter().map(|(id, _, _)| *id));
        ids.extend([MENU_CHROMA444, MENU_TEN_BIT]);
        ids.extend(MENU_FPS.iter().map(|(id, _, _)| *id));
        ids.extend(MENU_QUALITY.iter().map(|(id, _, _)| *id));
        ids.extend(MENU_RESOLUTION.iter().map(|(id, _, _)| *id));
        ids.extend(MENU_OPACITY.iter().map(|(id, _, _)| *id));
        // Up to 16 screens.
        ids.extend((0..16u16).map(|index| MENU_SCREENS + 16 * index));
        // Drawing's items.
        ids.extend(crate::annotate::menu_ids());
        // The control center's own (no system-menu item): that PC's resolutions, Super Screen, the Network group with
        // as many relay servers as there are ids for.
        ids.push(MENU_DISPLAY_OWN);
        ids.extend((0..MAX_DISPLAY_MODES).map(|index| MENU_DISPLAY_MODES + 16 * index));
        ids.extend([MENU_SUPER_OFF, MENU_SUPER_FIT, MENU_SUPER_SCALE_AUTO]);
        ids.extend(
            (0..crate::control::SUPER_SIZES.len() as u16).map(|i| MENU_SUPER_SIZES + 16 * i),
        );
        ids.extend(
            (0..crate::control::SUPER_SCALES.len() as u16).map(|i| MENU_SUPER_SCALES + 16 * i),
        );
        ids.extend([MENU_RELAY_ALWAYS, MENU_RELAY_AUTO]);
        ids.extend((0..MAX_RELAY_SERVERS).map(|index| MENU_RELAY_SERVERS + 16 * index));
        for id in &ids {
            assert_eq!(id & 0xF, 0, "menu id {id:#x} is not a multiple of 16");
            assert!(*id < 0xF000, "menu id {id:#x} is in Windows' own range");
        }
        let unique: HashSet<u16> = ids.iter().copied().collect();
        assert_eq!(unique.len(), ids.len(), "two menu items share an id");
    }

    #[test]
    fn slow_game_mouse_loses_no_counts() {
        let mut rest = 0;
        let moved: i32 = (0..10).map(|_| scaled_move(1, 50, &mut rest)).sum();
        assert_eq!(moved, 5);
        let mut rest = 0;
        let moved: i32 = (0..10).map(|_| scaled_move(-3, 50, &mut rest)).sum();
        assert_eq!(moved, -15);
        let mut rest = 0;
        assert_eq!(scaled_move(7, 200, &mut rest), 14);
        assert_eq!(rest, 0);
    }
}
