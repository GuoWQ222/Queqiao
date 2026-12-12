//! The core of Queqiao's phone and tablet apps (docs/MOBILE.md): the account (log in, sign up, the saved login, the
//! device list), one session at a time as a viewer through the server (signalling, the WebRTC transport, the data
//! channel), and input. The pictures and the sound go to the app as they come (H.264/H.265 in Annex B, Opus packets):
//! the phone decodes them with its own hardware (MediaCodec, VideoToolbox, HarmonyOS's AVCodec kit).
//!
//! An engine thread does the work; the app talks to it through `Core`: commands as JSON (`command`), events as JSON
//! (`next_event`), frames and sound packets from their own queues (`next_frame`, `next_audio`). `ffi` gives the same
//! to C (iOS, and HarmonyOS's NAPI module), `android` to Java/Kotlin through JNI.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use queqiao_account::{
    Account, AccountEvent, ClientMessage, DeviceIdentity, SavedLogin, new_session_id,
};
use queqiao_core::account::Role as AccountRole;
use queqiao_core::moves::MoveGate;
use queqiao_core::protocol::{
    CodecPreference, Command as RemoteCommand, GamepadState, InputEvent, MAX_GAMEPADS,
    MAX_TOUCH_POINTS, Message, MouseButton, POINTER_SHAPES_KEPT, PointerShape, Quality, TouchPoint,
    VideoCodec, hevc,
};
use queqiao_core::viewer_settings::RelayChoice;
use queqiao_transport::{
    Addresses, Peer, PeerEvent, Restarter, Role, Signaling, Stream, busy_controller,
};
use serde_json::{Value, json};

#[cfg(target_os = "android")]
mod android;
pub mod ffi;
pub mod files;
pub mod jitter;
pub mod microphone;
pub mod pcm;
pub mod update;

/// Both mobile bridges use the desktop parser. The two validated ASCII fields
/// cannot contain the separator. This does not read the clipboard or start a session.
fn parse_invitation(text: &str) -> Option<String> {
    let (id, code) = queqiao_core::invitation::parse(text)?;
    Some(format!("{id}/{code}"))
}

/// Why a session ended when the PC left it.
const PC_LEFT: &str = "the PC ended the session";

/// A notice the PC sent this long before it left is the reason, after [`PC_LEFT`] (as the desktop viewer's
/// NOTICE_BEFORE_LEAVE): an error that ended the session there ("the session ended on that PC: encode: ..."), another
/// device that took over.
const NOTICE_BEFORE_LEAVE: Duration = Duration::from_secs(3);

/// Why a session ended when the PC left it, `notice` the PC's last word and when it came.
fn pc_left(notice: Option<&(String, Instant)>) -> String {
    match notice.filter(|(_, at)| at.elapsed() < NOTICE_BEFORE_LEAVE) {
        // The agent's words for an error that ended it (its session.rs ended_reason) said once.
        Some((notice, _)) => format!(
            "{PC_LEFT}: {}",
            notice
                .strip_prefix("the session ended on that PC: ")
                .unwrap_or(notice)
        ),
        None => PC_LEFT.to_string(),
    }
}

use queqiao_core::video_backlog::{DECODER_FRAMES as FRAME_QUEUE, MAX_FRAME_AGE, TRANSPORT_FRAMES, VideoProtection};

/// One frame of the picture, as it came.
pub struct Frame {
    pub data: Arc<[u8]>,
    pub codec: VideoCodec,
    /// The frame's time in 90 kHz units.
    pub time_90khz: u64,
    /// After a loss (frames missing before it): the app's decoder should wait for a keyframe.
    pub after_loss: bool,
    received: Instant,
}

/// One Opus packet of the controlled PC's sound (48 kHz).
pub struct AudioPacket {
    pub data: Arc<[u8]>,
    pub time_48khz: u64,
}

/// A queue the engine fills and the app empties, waited on.
struct Queue<T> {
    items: Mutex<VecDeque<T>>,
    ready: Condvar,
}

impl<T> Queue<T> {
    fn new() -> Self {
        Queue {
            items: Mutex::new(VecDeque::new()),
            ready: Condvar::new(),
        }
    }

    /// Adds `item`; with more than `limit` waiting, the oldest go.
    fn push(&self, item: T, limit: usize) {
        if let Ok(mut items) = self.items.lock() {
            items.push_back(item);
            while items.len() > limit {
                items.pop_front();
            }
            self.ready.notify_one();
        }
    }

    fn pop(&self, timeout: Duration) -> Option<T> {
        let items = self.items.lock().ok()?;
        let (mut items, _) = self
            .ready
            .wait_timeout_while(items, timeout, |items| items.is_empty())
            .ok()?;
        items.pop_front()
    }

    fn clear(&self) {
        if let Ok(mut items) = self.items.lock() {
            items.clear();
        }
    }

    fn len(&self) -> usize {
        self.items.lock().map_or(0, |items| items.len())
    }
}

impl Queue<Frame> {
    fn pop_video(&self, timeout: Duration) -> (Option<Frame>, usize) {
        let items = self.items.lock().unwrap();
        let (mut items, _) = self.ready.wait_timeout_while(items, timeout, |items| items.is_empty()).unwrap();
        if items.front().is_some_and(|frame| frame.received.elapsed() > MAX_FRAME_AGE) {
            let dropped = items.len();
            items.clear();
            (None, dropped)
        } else {
            (items.pop_front(), 0)
        }
    }

    /// Dropping an encoded picture invalidates the dependency chain behind it.
    fn discard_backlog(&self, received: Instant) -> usize {
        let mut items = self.items.lock().unwrap();
        if items.len() < FRAME_QUEUE
            && items.front().is_none_or(|frame| received.saturating_duration_since(frame.received) <= MAX_FRAME_AGE)
        {
            return 0;
        }
        let count = items.len();
        items.clear();
        count
    }
}

/// The login form's fields, as the app sends them (the desktop's `LoginFields`).
struct LoginFields {
    server: String,
    pin: String,
    user: String,
    password: String,
}

/// Why the login or sign-up page cannot send its form yet (the desktop's `missing_login_field` and `sign_up_problem`,
/// crates/queqiao-display/src/model.rs). The app is told the `code` and says it in its own language; the server checks
/// a new account again (queqiao-server's check_new_account).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Problem {
    /// The server or its key not filled in (a build without a server built in).
    Server,
    /// The user name or the password not filled in.
    Missing,
    /// A new user name that breaks the server's rules.
    Name,
    /// A new password that breaks the server's rules.
    Password,
    /// The password typed again is not the same.
    Repeat,
}

impl Problem {
    fn code(self) -> &'static str {
        match self {
            Problem::Server => "server",
            Problem::Missing => "missing",
            Problem::Name => "name",
            Problem::Password => "password",
            Problem::Repeat => "repeat",
        }
    }

    /// The desktop's text (English; the apps have it in Chinese too).
    fn message(self) -> &'static str {
        match self {
            Problem::Server => "Please fill in the server and its key.",
            Problem::Missing => "Please enter a user name and a password.",
            Problem::Name => {
                "A user name has 3 to 32 letters, digits, dots, dashes or underscores, and starts with a letter or digit."
            }
            Problem::Password => "A password has 8 to 128 characters and is not the user name.",
            Problem::Repeat => "The two passwords are not the same.",
        }
    }
}

/// What the login page needs before it is sent: every field filled in.
fn login_problem(fields: &LoginFields) -> Option<Problem> {
    if fields.server.is_empty() || fields.pin.is_empty() {
        Some(Problem::Server)
    } else if fields.user.is_empty() || fields.password.is_empty() {
        Some(Problem::Missing)
    } else {
        None
    }
}

/// What the sign-up page needs before it is sent: every field, the server's rules for a new account, the password
/// typed twice the same.
fn sign_up_problem(fields: &LoginFields, repeat: &str) -> Option<Problem> {
    if let Some(missing) = login_problem(fields) {
        return Some(missing);
    }
    let user = &fields.user;
    let name_ok = (3..=32).contains(&user.len())
        && user
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphanumeric())
        && user
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'));
    if !name_ok {
        return Some(Problem::Name);
    }
    let length = fields.password.chars().count();
    if !(8..=128).contains(&length) || fields.password.eq_ignore_ascii_case(user) {
        return Some(Problem::Password);
    }
    if fields.password != repeat {
        return Some(Problem::Repeat);
    }
    None
}

/// How `Engine::log_in` logs in.
#[derive(Clone, Copy)]
enum LogIn<'a> {
    /// The saved login (its refresh token).
    Saved,
    /// The login page: an account that exists, with its password. A name the server does not know is refused, never
    /// made into an account (the desktop's "Log in", 2026-11-27).
    Password(&'a str, &'a str),
    /// The sign-up page: a new account with this name and password (`ClientMessage::Register`).
    SignUp(&'a str, &'a str),
}

/// What the phone's decoder of one codec takes (the app reads it from MediaCodec), each a size held landscape: its
/// largest, and the largest it decodes in real time at 60 and at 30 frames a second (0 x 0: not known).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DecodeLimit {
    pub max: (u32, u32),
    pub at60: (u32, u32),
    pub at30: (u32, u32),
}

impl DecodeLimit {
    /// How much a picture of `long` x `short` pixels must be scaled (at most 1) for this decoder at `fps` frames a
    /// second (0: as many as the screen shows, taken as 60): within its largest width and height, and within the
    /// pixels a second it decodes in real time (its real-time size at that rate, any shape: a phone-shaped Super
    /// Screen of 19.5:9 takes what a 16:9 size does).
    fn scale(&self, long: u32, short: u32, fps: u8) -> f64 {
        let known = |(width, height): (u32, u32)| width > 0 && height > 0;
        let mut scale = 1.0f64;
        if known(self.max) {
            let (max_long, max_short) = (self.max.0.max(self.max.1), self.max.0.min(self.max.1));
            scale = scale
                .min(f64::from(max_long) / f64::from(long))
                .min(f64::from(max_short) / f64::from(short));
        }
        let real_time = if fps == 0 || fps > 30 {
            self.at60
        } else {
            self.at30
        };
        // Above 60 (a 90 or 120 Hz phone): the same pixels a second, fewer per frame.
        let faster = if fps > 60 { 60.0 / f64::from(fps) } else { 1.0 };
        if known(real_time) {
            let area = f64::from(real_time.0) * f64::from(real_time.1) * faster;
            scale = scale.min((area / (f64::from(long) * f64::from(short))).sqrt());
        }
        scale
    }
}

/// The limits of the phone's decoders, sent to the PC as the phone connects (2026-11-29): the PC is never asked for a
/// picture the phone cannot decode as fast as it comes (a 4K screen, or a Super Screen at a QHD+ phone's size, on a
/// phone whose decoder does 1080p at 60).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DecodeLimits {
    pub h264: DecodeLimit,
    pub h265: DecodeLimit,
}

/// The short side to ask the PC for (`Command::Resolution`) so that its screen of `screen` pixels, scaled, fits what
/// the phone decodes at `fps` with the codecs it may get (H.264, and H.265 when `hevc`): 0 when it fits as it is.
/// An even number, at least 240.
pub fn decoder_short_side(screen: (u32, u32), limits: &DecodeLimits, hevc: bool, fps: u8) -> u16 {
    let scale = decoder_scale(screen, limits, hevc, fps);
    if scale >= 1.0 {
        return 0;
    }
    let short = screen.0.min(screen.1);
    (((f64::from(short) * scale) as u32 & !1).clamp(240, 8192)) as u16
}

/// How much a picture of `size` must be scaled (at most 1) for every decoder it may meet (H.264, and H.265 when
/// `hevc`) at `fps`; 1 when nothing is known.
fn decoder_scale(size: (u32, u32), limits: &DecodeLimits, hevc: bool, fps: u8) -> f64 {
    let (long, short) = (size.0.max(size.1), size.0.min(size.1));
    if long == 0 || short == 0 {
        return 1.0;
    }
    let codecs: &[DecodeLimit] = if hevc {
        &[limits.h264, limits.h265]
    } else {
        &[limits.h264]
    };
    codecs
        .iter()
        .map(|limit| limit.scale(long, short, fps))
        .fold(1.0, f64::min)
}

/// A Super Screen of `width` x `height` made no larger than the phone decodes at `fps` (both sides scaled alike,
/// even numbers): the PC's virtual screen is then the picture the phone gets, not a larger one shrunk on the way.
fn fit_super_screen(
    width: u16,
    height: u16,
    limits: &DecodeLimits,
    hevc: bool,
    fps: u8,
) -> (u16, u16) {
    if width == 0 || height == 0 {
        return (width, height);
    }
    let scale = decoder_scale((u32::from(width), u32::from(height)), limits, hevc, fps);
    if scale >= 1.0 {
        return (width, height);
    }
    let side = |n: u16| ((f64::from(n) * scale) as u16 & !1).max(2);
    (side(width), side(height))
}

/// The short side asked of the PC: the app's choice and the decoder's limit together (0: no limit).
fn wanted_short_side(app: u16, decoder: u16) -> u16 {
    match (app, decoder) {
        (0, limit) | (limit, 0) => limit,
        (app, limit) => app.min(limit),
    }
}

/// Bytes as standard base64 (the pointer's pixels in a JSON event).
fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = (u32::from(chunk[0]) << 16)
            | (u32::from(*chunk.get(1).unwrap_or(&0)) << 8)
            | u32::from(*chunk.get(2).unwrap_or(&0));
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(char::from(ALPHABET[(n >> (18 - 6 * i) & 63) as usize]));
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// A decoder's limit as the app sends it: {"max": [w, h], "at60": [w, h], "at30": [w, h]}.
fn decode_limit(value: Option<&Value>) -> DecodeLimit {
    let size = |key: &str| {
        value
            .and_then(|limit| limit.get(key))
            .and_then(Value::as_array)
            .and_then(|pair| {
                let side = |i: usize| {
                    pair.get(i)
                        .and_then(Value::as_u64)
                        .map(|n| n.min(16384) as u32)
                };
                Some((side(0)?, side(1)?))
            })
            .unwrap_or((0, 0))
    };
    DecodeLimit {
        max: size("max"),
        at60: size("at60"),
        at30: size("at30"),
    }
}

/// What the app asks for (JSON, see `Core::command`).
enum Request {
    /// The login page.
    Login(LoginFields),
    /// The sign-up page: its fields and the password typed again.
    SignUp {
        fields: LoginFields,
        repeat: String,
    },
    Resume,
    LogOut,
    /// What the phone decodes in hardware, as the app asked its system (sent once after `start`): with H.265 the PC's
    /// "Automatic" may send it; without this request H.264 only. And the decoders' limits (`DecodeLimits`).
    Decoders {
        hevc: bool,
        limits: DecodeLimits,
    },
    /// A message for the PC as the app made it: the fingers of the tablet touch mode, a game controller's state.
    /// Behind any pointer move still waiting (the move gate), as input in order.
    Send(Message),
    /// The app left the phone's screen (true) or is shown again (false); `sound`: the PC's sound is wanted on the
    /// phone when shown (the app's own switch).
    Pause {
        paused: bool,
        sound: bool,
    },
    /// The phone's system says its network changed (Android's network callback): the transport looks at once.
    NetworkChanged,
    /// The phone's own networks as its system lists them (Android: Wi-Fi and Ethernet, mobile data when there is
    /// neither; never a VPN), the preferred first: the transport's uplinks, and its sockets bound to them, past a VPN
    /// or a proxy app (`queqiao_transport::set_networks`).
    Networks(Vec<queqiao_transport::GivenNetwork>),
    /// The picture's short side at most this (the app's choice; 0: the PC's own size). The core asks the PC for this
    /// or less: what the phone's decoder takes (`decoder_short_side`).
    Resolution(u16),
    /// A device to control; `take_over`: from the device of the account controlling it now (the person confirmed);
    /// `direct_once`: this once without "always through a relay server" (the person's click after a session that no
    /// relay could carry, as the desktop viewer offers it; never by itself).
    Connect {
        attempt: Option<u64>,
        device: String,
        take_over: bool,
        direct_once: bool,
    },
    /// How sessions reach the PC (the app's Network page, kept by the app and sent at its start): always through a
    /// relay server, and the relay server asked for first by name (empty: automatic). A session given a relay gathers
    /// again with it at once (an ICE restart); one without (a server without relays) from the next session.
    Relay(RelayChoice),
    /// The relay servers the account offers, to choose from: answered with a "relays" event.
    Relays,
    /// Ends another device's session with this device of the account (the being-controlled banner's Disconnect).
    EndControl(String),
    Disconnect,
    Input(InputEvent),
    Remote(RemoteCommand),
    Password(String),
    Clipboard(String),
    Text(String),
    RemoveDevice(String),
    /// A device of the account gets a name the server keeps (empty: its own back).
    RenameDevice {
        id: String,
        name: String,
    },
    /// Help the device with this help ID (another account's), with its code (empty: the person there decides).
    Help {
        id: String,
        code: String,
    },
    /// Wake the account's offline device up (Wake-on-LAN through another of its devices).
    Wake(String),
    /// A keyframe from the PC now: the app's decoder lost its pictures (a surface made again, the phone turned, a
    /// decoder that stalled). The transport spaces the requests 600 ms apart.
    Keyframe,
    VideoOverload(usize),
    VideoDecoded { at: Instant, elapsed: Duration, delayed: bool },
    /// Where files from the PC go (the app's choice: the phone's Download/Queqiao where it may write there).
    FilesFolder(PathBuf),
    /// The phone's files to the PC's folder `folder` ("" : its Queqiao downloads folder): opened by the app (picked
    /// documents) or by path.
    SendFiles {
        picks: Vec<files::Pick>,
        folder: String,
    },
    /// The PC's folder to list ("" : its places), files and folders to fetch from it; a job paused or resumed,
    /// cancelled; the finished ones off the list.
    ListFolder(String),
    Fetch(Vec<String>),
    PauseTransfer {
        id: u32,
        paused: bool,
    },
    CancelTransfer(u32),
    ClearTransfers,
    /// The phone's microphone to the PC (the person's switch, kept for each PC by the app and sent with the session's
    /// kept choices): the phone records only while a program there records from it (microphone.rs).
    Microphone(bool),
    /// While it is sent, that PC's default microphone is the one it comes out of (the desktop viewer's "Make it that
    /// PC's default microphone"; on until the app says otherwise).
    MicrophoneDefault(bool),
    Stop,
}

/// The core: an engine thread and the app's side of it.
pub struct Core {
    requests: Sender<Request>,
    events: Mutex<Receiver<String>>,
    frames: Arc<Queue<Frame>>,
    audio: Arc<Queue<AudioPacket>>,
    playout: Arc<jitter::Playout>,
    stopped: Arc<AtomicBool>,
    #[cfg(not(target_os = "android"))]
    opus: Mutex<Option<pcm::Decoder>>,
    /// While the phone records for the PC: where the app's recording goes (made and dropped by the engine).
    microphone: Arc<Mutex<Option<microphone::Sink>>>,
}

impl Core {
    /// Called from the native decoder's output thread. The session thread owns rate changes.
    pub fn video_decoded(&self, micros: u32, delayed: bool) {
        if micros > 0 {
            let _ = self.requests.send(Request::VideoDecoded {
                at: Instant::now(),
                elapsed: Duration::from_micros(u64::from(micros)),
                delayed,
            });
        }
    }

    /// Starts the engine. `folder`: where this device keeps its identity, key and saved login (the app's own files);
    /// `device_name`: as the device list shows this phone.
    pub fn start(folder: &str, device_name: &str) -> Core {
        // The account crate keeps its files in queqiao_core::config_folder(): on Android and iOS the app's folder.
        if !folder.is_empty() {
            // SAFETY: set once, before the engine thread and anything that reads the environment start.
            unsafe { std::env::set_var("XDG_CONFIG_HOME", folder) };
        }
        let (requests, incoming) = mpsc::channel();
        let (events_out, events) = mpsc::channel();
        let frames = Arc::new(Queue::new());
        let audio = Arc::new(Queue::new());
        let playout = Arc::new(jitter::Playout::new());
        let stopped = Arc::new(AtomicBool::new(false));
        let microphone = Arc::new(Mutex::new(None));
        let engine = Engine {
            requests: incoming,
            attempt: None,
            events: events_out,
            frames: frames.clone(),
            audio: audio.clone(),
            playout: playout.clone(),
            device_name: device_name.to_string(),
            account: None,
            session: None,
            hevc: false,
            limits: DecodeLimits::default(),
            files_folder: if folder.is_empty() {
                std::env::temp_dir().join("queqiao-received")
            } else {
                PathBuf::from(folder).join("received")
            },
            relay: RelayChoice::default(),
            reconnect: None,
            microphone: microphone.clone(),
            microphone_default: true,
        };
        let stop = stopped.clone();
        std::thread::Builder::new()
            .name("queqiao-mobile".into())
            .spawn(move || {
                engine.run();
                stop.store(true, Ordering::Relaxed);
            })
            .expect("the engine thread");
        Core {
            requests,
            events: Mutex::new(events),
            frames,
            audio,
            playout,
            stopped,
            #[cfg(not(target_os = "android"))]
            opus: Mutex::new(None),
            microphone,
        }
    }

    /// A command as JSON: {"login": {"server", "pin", "user", "password"}} (an account that exists),
    /// {"sign_up": {"server", "pin", "user", "password", "repeat"}} (a new account), {"resume": {}}, {"log_out": {}},
    /// {"decoders": {"hevc": bool, "h264"/"h265": {"max", "at60", "at30": [w, h]}}}, {"connect": {"device": id,
    /// "take_over": bool}}, {"end_control": id}, {"disconnect": {}}, {"move": {"x", "y"}} (0..1 of the picture),
    /// {"delta": {"dx", "dy"}} (relative, mouse counts: the PC's pointer hidden), {"pause": {"paused", "sound"}},
    /// {"network_changed": {}}, {"networks": [{"handle", "addresses": [text], "kind", "metered"}]},
    /// {"button": {"button": "left"|"right"|"middle"|"x1"|"x2", "down": bool}}, {"wheel": {"delta", "horizontal"}},
    /// {"key": {"scancode", "extended", "down"}}, {"command": "ctrl_alt_del"|"lock"|...}, {"password": text},
    /// {"clipboard": text}, {"text": typed text, as characters on the PC}, {"remove_device": id},
    /// {"rename_device": {"id", "name"}} (the server keeps it; "" gives the device its own name back),
    /// {"help": {"id", "code"}}, {"wake": id}, {"picture": {"fps", "quality": "smooth"|"balanced"|"sharp"}},
    /// {"resolution": short side or 0}, {"super_screen": {"width", "height", "refresh", "scale"}} (0 x 0: off), {"screen":
    /// n}, {"max_bitrate": kbit/s or 0}, {"mute_speakers": bool}, {"restore_speakers": bool} (false: speakers muted
    /// from here stay muted after the session), {"lock_after": bool}, {"keyframe": {}} (the app's decoder needs one).
    /// Files (files.rs): {"files_folder": path} (where they go), {"send_files": {"files": [{"fd", "name"} or {"path"}],
    /// "folder": the PC's folder or ""}} (an "fd" detached by the app: the core owns it from here), {"list_folder":
    /// the PC's path or ""}, {"fetch": {"paths": [...]}}, {"pause_transfer": {"id", "paused"}}, {"cancel_transfer":
    /// id}, {"clear_transfers": {}}. The phone's microphone (microphone.rs): {"microphone": bool}, {"microphone_default":
    /// bool}; the "microphone" event says when to record ([`Core::microphone_pcm`]). False for something it does not
    /// know.
    pub fn command(&self, json: &str) -> bool {
        match parse(json) {
            Some(request) => self.requests.send(request).is_ok(),
            None => false,
        }
    }

    /// The next event as JSON, waiting up to `timeout` (None: nothing came).
    pub fn next_event(&self, timeout: Duration) -> Option<String> {
        self.events.lock().ok()?.recv_timeout(timeout).ok()
    }

    pub fn next_frame(&self, timeout: Duration) -> Option<Frame> {
        let (frame, dropped) = self.frames.pop_video(timeout);
        if dropped != 0 {
            let _ = self.requests.send(Request::VideoOverload(dropped));
        }
        frame
    }

    pub fn next_audio(&self, timeout: Duration) -> Option<AudioPacket> {
        self.audio.pop(timeout)
    }

    /// The PC's sound as samples, through the jitter buffer (`jitter`): what the app's sound thread plays.
    pub fn playout(&self) -> &jitter::Playout {
        &self.playout
    }

    /// The next sound packet decoded into `pcm` (48 kHz stereo float, interleaved): the samples per channel (0 for a
    /// packet that would not decode) and its time in 48 kHz units; None when nothing came.
    #[cfg(not(target_os = "android"))]
    pub fn next_audio_pcm(&self, timeout: Duration, pcm: &mut [f32]) -> Option<(usize, u64)> {
        let packet = self.audio.pop(timeout)?;
        let mut decoder = self.opus.lock().ok()?;
        if decoder.is_none() {
            *decoder = pcm::Decoder::new().ok();
        }
        let samples = decoder
            .as_mut()
            .and_then(|d| d.decode(&packet.data, pcm).ok())
            .unwrap_or(0);
        Some((samples, packet.time_48khz))
    }

    /// What the app recorded of the phone's microphone: `pcm` mono samples (-1..1) at `rate` Hz, as they come. Sent to
    /// the PC while the phone records for it (the "microphone" event's "record"); false when it does not (the app
    /// stops recording).
    pub fn microphone_pcm(&self, pcm: &[f32], rate: u32) -> bool {
        let Ok(mut sink) = self.microphone.lock() else {
            return false;
        };
        match sink.as_mut() {
            Some(sink) => {
                sink.push(pcm, rate, Instant::now());
                true
            }
            None => false,
        }
    }

    /// Whether the engine has ended (after `stop`).
    pub fn stopped(&self) -> bool {
        self.stopped.load(Ordering::Relaxed)
    }
}

impl Drop for Core {
    fn drop(&mut self) {
        let _ = self.requests.send(Request::Stop);
    }
}

/// The codec as the apps number it: 0 H.264, 1 AV1, 2 H.265.
pub fn codec_number(codec: VideoCodec) -> u32 {
    match codec {
        VideoCodec::H264 => 0,
        VideoCodec::Av1 => 1,
        VideoCodec::H265 => 2,
    }
}

/// The networks of {"networks": [...]}: each with its handle and the addresses that read as addresses.
fn given_networks(list: &Value) -> Vec<queqiao_transport::GivenNetwork> {
    list.as_array()
        .into_iter()
        .flatten()
        .map(|network| queqiao_transport::GivenNetwork {
            handle: network.get("handle").and_then(Value::as_u64).unwrap_or(0),
            addresses: network
                .get("addresses")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|address| address.as_str()?.parse().ok())
                .collect(),
            kind: network
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            metered: network
                .get("metered")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        })
        .collect()
}

/// A JSON command as a request.
fn parse(json: &str) -> Option<Request> {
    let value: Value = serde_json::from_str(json).ok()?;
    let (name, body) = value.as_object()?.iter().next()?;
    let text = |key: &str| {
        body.get(key)
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string()
    };
    let number = |key: &str| body.get(key).and_then(Value::as_f64).unwrap_or(0.0);
    let flag = |key: &str| body.get(key).and_then(Value::as_bool).unwrap_or(false);
    let fields = || LoginFields {
        server: text("server"),
        pin: text("pin"),
        user: text("user"),
        password: text("password"),
    };
    Some(match name.as_str() {
        "login" => Request::Login(fields()),
        "sign_up" => Request::SignUp {
            fields: fields(),
            repeat: text("repeat"),
        },
        "resume" => Request::Resume,
        "log_out" => Request::LogOut,
        "decoders" => Request::Decoders {
            hevc: flag("hevc"),
            limits: DecodeLimits {
                h264: decode_limit(body.get("h264")),
                h265: decode_limit(body.get("h265")),
            },
        },
        "pause" => Request::Pause {
            paused: flag("paused"),
            sound: flag("sound"),
        },
        "network_changed" => Request::NetworkChanged,
        "networks" => Request::Networks(given_networks(body)),
        "delta" => Request::Input(InputEvent::MouseDelta {
            dx: number("dx").clamp(-32768.0, 32767.0) as i16,
            dy: number("dy").clamp(-32768.0, 32767.0) as i16,
        }),
        "connect" => Request::Connect {
            attempt: body.get("attempt").and_then(Value::as_u64),
            device: text("device"),
            take_over: flag("take_over"),
            direct_once: flag("direct_once"),
        },
        "relay" => Request::Relay(RelayChoice {
            always: flag("always"),
            server: text("server"),
        }),
        "relays" => Request::Relays,
        "end_control" => Request::EndControl(body.as_str().unwrap_or("").to_string()),
        "disconnect" => Request::Disconnect,
        "move" => Request::Input(InputEvent::MouseMove {
            x: (number("x").clamp(0.0, 1.0) * 65535.0) as u16,
            y: (number("y").clamp(0.0, 1.0) * 65535.0) as u16,
        }),
        "button" => Request::Input(InputEvent::MouseButton {
            button: match text("button").as_str() {
                "right" => MouseButton::Right,
                "middle" => MouseButton::Middle,
                // A mouse's side buttons (back, forward), from a mouse attached to the phone.
                "x1" => MouseButton::X1,
                "x2" => MouseButton::X2,
                _ => MouseButton::Left,
            },
            down: flag("down"),
        }),
        "wheel" => Request::Input(InputEvent::Wheel {
            delta: number("delta").clamp(-32768.0, 32767.0) as i16,
            horizontal: flag("horizontal"),
        }),
        // Tablet touch mode: the fingers now, each [id, x, y] with x and y 0..1 on the PC's screen.
        "touch" => Request::Send(Message::Touch {
            points: body
                .get("points")
                .and_then(Value::as_array)
                .map(|points| {
                    points
                        .iter()
                        .filter_map(|point| {
                            let at = |i: usize| point.get(i).and_then(Value::as_f64);
                            Some(TouchPoint {
                                id: at(0)?.clamp(0.0, 255.0) as u8,
                                x: (at(1)?.clamp(0.0, 1.0) * 65535.0) as u16,
                                y: (at(2)?.clamp(0.0, 1.0) * 65535.0) as u16,
                            })
                        })
                        .take(MAX_TOUCH_POINTS)
                        .collect()
                })
                .unwrap_or_default(),
            cancel: flag("cancel"),
        }),
        // A game controller of the phone's: buttons as XInput's bits, triggers 0..1, sticks -1..1 (up positive).
        "gamepad" => {
            let stick = |key: &str| (number(key).clamp(-1.0, 1.0) * 32767.0).round() as i16;
            let trigger = |key: &str| (number(key).clamp(0.0, 1.0) * 255.0).round() as u8;
            Request::Send(Message::Gamepad {
                index: number("index").clamp(0.0, f64::from(MAX_GAMEPADS - 1)) as u8,
                state: GamepadState {
                    buttons: number("buttons").clamp(0.0, 65535.0) as u16,
                    left_trigger: trigger("lt"),
                    right_trigger: trigger("rt"),
                    left_x: stick("lx"),
                    left_y: stick("ly"),
                    right_x: stick("rx"),
                    right_y: stick("ry"),
                },
            })
        }
        "gamepad_gone" => Request::Send(Message::GamepadGone(
            body.as_u64()?.min(u64::from(MAX_GAMEPADS - 1)) as u8,
        )),
        "key" => Request::Input(InputEvent::Key {
            scancode: number("scancode") as u16,
            extended: flag("extended"),
            down: flag("down"),
        }),
        "command" => Request::Remote(match body.as_str()? {
            "ctrl_alt_del" => RemoteCommand::CtrlAltDel,
            "lock" => RemoteCommand::Lock,
            "restart" => RemoteCommand::Restart,
            "privacy_on" => RemoteCommand::PrivacyOn,
            "privacy_off" => RemoteCommand::PrivacyOff,
            "sound_on" => RemoteCommand::SoundOn,
            "sound_off" => RemoteCommand::SoundOff,
            _ => return None,
        }),
        "password" => Request::Password(body.as_str()?.to_string()),
        "clipboard" => Request::Clipboard(body.as_str()?.to_string()),
        "text" => Request::Text(body.as_str()?.to_string()),
        "remove_device" => Request::RemoveDevice(body.as_str()?.to_string()),
        "rename_device" => Request::RenameDevice {
            id: text("id"),
            name: text("name").trim().to_string(),
        },
        "help" => Request::Help {
            id: text("id"),
            code: text("code"),
        },
        "wake" => Request::Wake(body.as_str()?.to_string()),
        "picture" => Request::Remote(RemoteCommand::Picture {
            fps: number("fps").clamp(0.0, 240.0) as u8,
            quality: match text("quality").as_str() {
                "smooth" => Quality::Smooth,
                "sharp" => Quality::Sharp,
                _ => Quality::Balanced,
            },
        }),
        "resolution" => Request::Resolution(body.as_u64()?.min(8192) as u16),
        // A virtual screen on the PC of this size (even numbers; 0 x 0: back to its own screens), refresh rate (0: 60
        // Hz) and Windows' scale in percent (0: as Windows recommends). The PC checks the size itself.
        "super_screen" => {
            let side = |key: &str, max: f64| (number(key).clamp(0.0, max) as u16) & !1;
            Request::Remote(RemoteCommand::SuperScreen {
                width: side("width", 7680.0),
                height: side("height", 4320.0),
                refresh: number("refresh").clamp(0.0, 240.0) as u8,
                scale: number("scale").clamp(0.0, 500.0) as u16,
            })
        }
        "screen" => Request::Remote(RemoteCommand::Screen(body.as_u64()?.min(255) as u8)),
        "max_bitrate" => Request::Remote(RemoteCommand::MaxBitrate(
            body.as_u64()?.min(1_000_000) as u32
        )),
        "mute_speakers" => Request::Remote(RemoteCommand::MuteSpeakers(body.as_bool()?)),
        "restore_speakers" => Request::Remote(RemoteCommand::RestoreSpeakersAfter(body.as_bool()?)),
        "lock_after" => Request::Remote(RemoteCommand::LockAfter(body.as_bool()?)),
        "keyframe" => Request::Keyframe,
        "video_overload" => Request::VideoOverload(0),
        "files_folder" => Request::FilesFolder(
            Some(PathBuf::from(body.as_str()?)).filter(|path| path.is_absolute())?,
        ),
        "send_files" => Request::SendFiles {
            picks: body
                .get("files")?
                .as_array()?
                .iter()
                .filter_map(pick)
                .collect(),
            folder: text("folder"),
        },
        "list_folder" => Request::ListFolder(body.as_str()?.to_string()),
        "fetch" => Request::Fetch(
            body.get("paths")?
                .as_array()?
                .iter()
                .filter_map(Value::as_str)
                .filter(|path| !path.is_empty())
                .map(str::to_string)
                .collect(),
        ),
        "pause_transfer" => Request::PauseTransfer {
            id: u32::try_from(body.get("id")?.as_u64()?).ok()?,
            paused: flag("paused"),
        },
        "cancel_transfer" => Request::CancelTransfer(u32::try_from(body.as_u64()?).ok()?),
        "clear_transfers" => Request::ClearTransfers,
        "microphone" => Request::Microphone(body.as_bool()?),
        "microphone_default" => Request::MicrophoneDefault(body.as_bool()?),
        _ => return None,
    })
}

/// One file of "send_files": a descriptor the app detached (taken here, so closed if the request goes no further), sent
/// under its name (one part: a picked document's display name), or a path.
fn pick(file: &Value) -> Option<files::Pick> {
    if let Some(path) = file.get("path").and_then(Value::as_str) {
        return Some(files::Pick::Path(PathBuf::from(path)));
    }
    let fd = file.get("fd")?.as_i64()?;
    let name = file
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .replace(['/', '\\'], "_");
    let opened = files::open_descriptor(fd)?;
    Some(files::Pick::Open(
        opened,
        if name.is_empty() { "file".into() } else { name },
    ))
}

/// The account's devices as the app lists them ({"devices": [...]}). Phones and tablets left out (Android, iOS,
/// HarmonyOS: `Device::is_phone`): nobody controls one, not even another phone (the user, 2026-11-29; HarmonyOS
/// devices of any kind only control, 2026-11-30).
fn device_rows(devices: &[queqiao_core::account::Device]) -> Vec<Value> {
    devices
        .iter()
        .filter(|device| !device.is_phone())
        .map(|device| {
            json!({
                "id": device.id,
                "name": device.name,
                "online": device.online,
                "controllable": device.controllable,
                // Another device of the account controlling it (the being-controlled banner).
                "controlled_by": device.controlled_by,
            })
        })
        .collect()
}

/// The session in progress.
struct Session {
    peer: Peer,
    device: String,
    started: Instant,
    frames: u64,
    channel_open: bool,
    /// The figures of the second going on (frames, bytes), and when it began.
    second_frames: u32,
    second_bytes: usize,
    second_started: Instant,
    /// The last round trip (Ping to Pong), ms.
    rtt_ms: Option<f64>,
    ping_id: u32,
    relayed: bool,
    /// The phone decodes H.265 in hardware (the app's word in "connect").
    hevc: bool,
    /// No keyframe since the session began or since a loss: the frames until one comes show nothing (the app's
    /// decoder waits), so one is asked for with each of them, as the desktop viewer does (the transport spaces the
    /// requests 600 ms apart). The PCs send keyframes only when asked since 2026-11-29.
    needs_keyframe: bool,
    video_cutoff: Option<Instant>,
    first_picture_queued: bool,
    video_protection: VideoProtection,
    quality: Quality,
    /// The session's id (its signaling goes on through the account during the session) and its ICE restarts after a
    /// network change (a phone moving between Wi-Fi and mobile data, most of all).
    id: String,
    restarter: Restarter,
    /// Pointer moves at most one each 4 ms (a phone's touch screen reports 120-240 times a second).
    move_gate: MoveGate,
    /// The PC's pointer shapes sent in full, the first `POINTER_SHAPES_KEPT` (one shown again comes by fingerprint).
    shapes: Vec<(u64, PointerShape)>,
    /// The app is not on the phone's screen: the PC was told to make no pictures (`Command::Pause`).
    paused: bool,
    /// The short side the app chose (0: the PC's own size), the one last asked of the PC, the shown screen's size
    /// (from `Message::Screens`), the frame rate asked for, the decoders' limits.
    app_short_side: u16,
    sent_short_side: Option<u16>,
    screen: (u32, u32),
    /// That PC's screens (from `Message::Screens`), the one shown, and the one shown before the app's last switch.
    /// The app's choice is shown at once (as the desktop viewer marks the tab it clicked): a Queqiao on that PC from
    /// before 2026-12-03 tells its screens once, as the session begins, and after a switch only says so in a notice
    /// ([`screen_notice`]), so the phone's list kept screen 1 marked whatever was shown.
    screens: Vec<(u16, u16)>,
    shown_screen: u8,
    screen_before: u8,
    /// The PC's last notice and when it came ([`pc_left`]).
    last_notice: Option<(String, Instant)>,
    fps: u8,
    limits: DecodeLimits,
    /// The figures: the agent's time per frame over the second going on (sum, count), bytes since the start.
    second_agent_ms: (f64, u32),
    bytes_total: u64,
    /// Frames dropped because the app's decoder was a whole queue behind (the session's end says how many).
    frames_dropped: u64,
    /// Files both ways (files.rs).
    files: files::PhoneFiles,
    /// The phone's microphone to that PC: on, and recording or not (microphone.rs).
    microphone: microphone::Gate,
}

impl Session {
    fn overrun(&mut self, dropped: usize) {
        let now = Instant::now();
        self.frames_dropped += dropped as u64;
        if self.video_cutoff.is_none() {
            self.video_cutoff = Some(now);
            self.needs_keyframe = true;
            self.peer.request_keyframe();
        }
        let cap = if self.fps == 0 { 60 } else { self.fps };
        if let Some(fps) = self.video_protection.overrun(now, cap) {
            trace(&format!("decoder behind: limiting the stream to {fps} fps"));
            self.peer.send_data(Message::Command(RemoteCommand::Picture { fps, quality: self.quality }).encode());
        }
    }
}

struct Engine {
    requests: Receiver<Request>,
    // Local UI request number only. A late end of one attempt must not close the next one.
    attempt: Option<u64>,
    events: Sender<String>,
    frames: Arc<Queue<Frame>>,
    audio: Arc<Queue<AudioPacket>>,
    playout: Arc<jitter::Playout>,
    device_name: String,
    account: Option<Account>,
    session: Option<Session>,
    /// The phone decodes H.265 in hardware (the app's "decoders" request), and its decoders' limits.
    hevc: bool,
    limits: DecodeLimits,
    /// Where files from the PC go (the app's "files_folder"; until it says, a folder of the app's own).
    files_folder: PathBuf,
    /// How sessions reach the PC (the app's "relay"; automatic until it says).
    relay: RelayChoice,
    /// The account's connection lost (Android ends an app's connections after a while in the background: "Software
    /// caused connection abort", os error 103, 2026-12-02): when to log in again with the saved login, and how often
    /// that failed. Before, the app said "not logged in" until it was started again.
    reconnect: Option<(Instant, u32)>,
    /// The app's recording goes here while the phone records for the PC (shared with `Core`).
    microphone: Arc<Mutex<Option<microphone::Sink>>>,
    /// The app's "microphone_default" (on until it says otherwise).
    microphone_default: bool,
}

/// The first try to log in again after the connection was lost, and the longest wait between tries (1, 2, 4... s).
const RECONNECT_FIRST: Duration = Duration::from_secs(1);
const RECONNECT_MOST: Duration = Duration::from_secs(60);

/// The wait before the try after `failed` failed ones: RECONNECT_FIRST doubled each time, at most RECONNECT_MOST.
fn reconnect_wait(failed: u32) -> Duration {
    RECONNECT_FIRST
        .saturating_mul(1u32 << failed.min(6))
        .min(RECONNECT_MOST)
}

impl Engine {
    fn emit(&self, mut event: Value) {
        if let Some(attempt) = self.attempt
            && let Some(session) = event.get_mut("session")
        {
            session["attempt"] = Value::from(attempt);
        }
        let _ = self.events.send(event.to_string());
    }

    fn run(mut self) {
        loop {
            // The app's requests first.
            loop {
                match self.requests.try_recv() {
                    Ok(Request::Stop) | Err(mpsc::TryRecvError::Disconnected) => {
                        self.end_session("the app stopped");
                        return;
                    }
                    Ok(request) => self.handle(request),
                    Err(mpsc::TryRecvError::Empty) => break,
                }
            }
            // The account's connection lost: logged in again with the saved login when the next try is due.
            if self.account.is_none()
                && self.reconnect.is_some_and(|(due, _)| Instant::now() >= due)
            {
                self.log_in_again();
            }
            let mut busy = false;
            // The session's events.
            if let Some(session) = self.session.as_mut() {
                let dropped = session.peer.take_video_overflow();
                if dropped != 0 && !session.paused {
                    let pending = self.frames.len();
                    self.frames.clear();
                    session.overrun(dropped + pending);
                }
            }
            let events: Vec<PeerEvent> = match &self.session {
                Some(session) => std::iter::from_fn(|| session.peer.try_event())
                    .take(256)
                    .collect(),
                None => Vec::new(),
            };
            for event in events {
                busy = true;
                if let Some(ended) = self.on_peer(event) {
                    self.end_session(&ended);
                    break;
                }
            }
            self.restart_step();
            // A PC that had its time to say who records and did not: the phone records the whole time it is on.
            if self
                .session
                .as_mut()
                .is_some_and(|session| session.microphone.tick(Instant::now()))
            {
                trace("microphone: that PC does not say who records; recording while it is on");
                self.microphone_changed(&microphone::News::default());
            }
            // A pointer move waiting its turn (the move gate) goes once it is due.
            let due = match self.session.as_mut() {
                Some(session) => session.move_gate.due(Instant::now()),
                None => Vec::new(),
            };
            for message in due {
                self.send(message);
            }
            // Files: what may go now (as much as their stream has room for), then the jobs and listings for the app.
            let file_events = match self.session.as_mut() {
                Some(session) => {
                    for message in session.files.take(session.peer.room(Stream::Files)) {
                        session.peer.send_stream(Stream::Files, message);
                    }
                    session.files.events(Instant::now())
                }
                None => Vec::new(),
            };
            for event in file_events {
                self.emit(event);
            }
            // Once a second in a session: a round trip measured (Ping), and the figures for the app (as the desktop's card).
            let mut figures = None;
            if let Some(session) = self.session.as_mut()
                && session.channel_open
                && session.second_started.elapsed() >= Duration::from_secs(1)
            {
                let seconds = session.second_started.elapsed().as_secs_f64();
                let fps = f64::from(session.second_frames) / seconds;
                let mbps = session.second_bytes as f64 * 8.0 / seconds / 1e6;
                let agent_ms = (session.second_agent_ms.1 > 0)
                    .then(|| session.second_agent_ms.0 / f64::from(session.second_agent_ms.1));
                session.second_agent_ms = (0.0, 0);
                session.second_frames = 0;
                session.second_bytes = 0;
                session.second_started = Instant::now();
                session.ping_id = session.ping_id.wrapping_add(1);
                let sent_us = session.started.elapsed().as_micros() as u64;
                session.peer.send_data(
                    Message::Ping {
                        id: session.ping_id,
                        sent_us,
                    }
                    .encode(),
                );
                figures = Some(json!({"stats": {
                    "fps": (fps * 10.0).round() / 10.0,
                    "mbps": (mbps * 100.0).round() / 100.0,
                    "rtt_ms": session.rtt_ms.map(|ms| (ms * 10.0).round() / 10.0),
                    "relayed": session.relayed,
                    // The incoming video's packet loss (percent), the PC's time per frame (capture to sent, ms), the
                    // data received since the start (MB).
                    "loss": session.peer.video_loss().map(|loss| (f64::from(loss) * 1000.0).round() / 10.0),
                    "agent_ms": agent_ms.map(|ms| (ms * 10.0).round() / 10.0),
                    "mb_total": (session.bytes_total as f64 / 1e5).round() / 10.0,
                }}));
            }
            if let Some(figures) = figures {
                self.emit(figures);
            }
            // Between sessions wait on the app, so a tap wakes us immediately. Drain
            // pending device updates first, retaining the 50 ms idle polling budget.
            if !busy && self.session.is_none() {
                if let Some(event) = self
                    .account
                    .as_mut()
                    .and_then(|a| a.next_event(Duration::ZERO))
                {
                    self.on_account(event);
                } else {
                    match self.requests.recv_timeout(Duration::from_millis(50)) {
                        Ok(Request::Stop) | Err(mpsc::RecvTimeoutError::Disconnected) => return,
                        Ok(request) => self.handle(request),
                        Err(mpsc::RecvTimeoutError::Timeout) => {}
                    }
                }
                continue;
            }
            let wait = Duration::from_millis(2);
            match self.account.as_mut() {
                Some(account) => {
                    match account.next_event(wait) {
                        // The running session's (an ICE restart's request or answer): left for its restarter.
                        Some(event @ AccountEvent::Signal { .. })
                            if self.session.as_ref().is_some_and(|session| {
                                matches!(&event, AccountEvent::Signal { session: id, kind, .. }
                                    if *id == session.id
                                        && matches!(
                                            kind.as_str(),
                                            "restart-request" | "restart-answer" | "relay-candidate" | "direct-candidate"
                                        ))
                            }) =>
                        {
                            account.put_back(event);
                            self.restart_step();
                        }
                        Some(event) => self.on_account(event),
                        None => {}
                    }
                }
                None => std::thread::sleep(wait),
            }
        }
    }

    fn handle(&mut self, request: Request) {
        match request {
            Request::Login(fields) => {
                if let Some(problem) = login_problem(&fields) {
                    self.emit_problem("login", problem);
                    return;
                }
                let mut login = SavedLogin {
                    server: fields.server,
                    pin: fields.pin,
                    refresh_token: None,
                };
                self.log_in(&mut login, LogIn::Password(&fields.user, &fields.password));
            }
            Request::SignUp { fields, repeat } => {
                if let Some(problem) = sign_up_problem(&fields, &repeat) {
                    self.emit_problem("sign_up", problem);
                    return;
                }
                let mut login = SavedLogin {
                    server: fields.server,
                    pin: fields.pin,
                    refresh_token: None,
                };
                self.log_in(&mut login, LogIn::SignUp(&fields.user, &fields.password));
            }
            Request::Resume => match SavedLogin::load(AccountRole::Viewer) {
                Some(mut login) if login.refresh_token.is_some() => {
                    self.log_in(&mut login, LogIn::Saved)
                }
                _ => self.emit(json!({"logged_out": {}})),
            },
            Request::LogOut => {
                self.end_session("logged out");
                self.account = None;
                self.reconnect = None;
                let _ = SavedLogin::default().save(AccountRole::Viewer);
                self.emit(json!({"logged_out": {}}));
            }
            Request::Decoders { hevc, limits } => {
                self.hevc = hevc;
                self.limits = limits;
                if let Some(session) = self.session.as_mut() {
                    session.limits = limits;
                }
                self.apply_short_side();
            }
            Request::Pause { paused, sound } => self.pause(paused, sound),
            Request::NetworkChanged => {
                if let Some(session) = &self.session {
                    session.peer.check_network_now();
                }
            }
            Request::Networks(networks) => {
                queqiao_transport::set_networks(networks);
                if let Some(session) = &self.session {
                    session.peer.check_network_now();
                }
            }
            Request::Resolution(short) => {
                if let Some(session) = self.session.as_mut() {
                    session.app_short_side = short;
                }
                self.apply_short_side();
            }
            Request::Connect {
                attempt,
                device,
                take_over,
                direct_once,
            } => self.connect(&device, take_over, direct_once, false, attempt),
            Request::Relay(choice) => self.choose_relay(choice),
            Request::Relays => {
                let relays: Vec<Value> = self
                    .account
                    .as_ref()
                    .map(|account| account.relays())
                    .unwrap_or_default()
                    .into_iter()
                    .map(|relay| {
                        json!({
                            "name": relay.name,
                            "place": queqiao_core::text::relay_place_for(&relay.name, false),
                            "place_zh": queqiao_core::text::relay_place_for(&relay.name, true),
                        })
                    })
                    .collect();
                self.emit(json!({ "relays": relays }));
            }
            Request::EndControl(device) => {
                if let Some(account) = &self.account
                    && let Err(error) = account.end_control(&device)
                {
                    self.emit(
                        json!({"error": {"what": "end_control", "message": error.to_string()}}),
                    );
                }
            }
            Request::Disconnect => self.end_session("ended by the person"),
            Request::Input(event) => {
                let messages = match self.session.as_mut() {
                    Some(session) => session
                        .move_gate
                        .send(Message::Input(event), Instant::now()),
                    None => Vec::new(),
                };
                for message in messages {
                    self.send(message);
                }
            }
            Request::Send(message) => {
                let messages = match self.session.as_mut() {
                    Some(session) => session.move_gate.send(message, Instant::now()),
                    None => Vec::new(),
                };
                for message in messages {
                    self.send(message);
                }
            }
            Request::Keyframe => {
                if let Some(session) = &self.session {
                    session.peer.request_keyframe();
                }
            }
            Request::VideoOverload(dropped) => {
                if let Some(session) = self.session.as_mut().filter(|session| !session.paused) {
                    let pending = self.frames.len();
                    self.frames.clear();
                    session.overrun(pending + dropped);
                }
            }
            Request::VideoDecoded { at, elapsed, delayed } => {
                if let Some(session) = self.session.as_mut()
                    && !session.paused && !session.needs_keyframe
                    && at.saturating_duration_since(session.started) >= elapsed
                    && at.elapsed() < Duration::from_millis(150)
                {
                    let queue = self.frames.items.lock().unwrap();
                    let waiting = queue.len() > 1 && queue.front().is_some_and(|frame|
                        at.saturating_duration_since(frame.received) >= Duration::from_millis(25));
                    drop(queue);
                    if let Some(fps) = session.video_protection.decoded(at, session.fps, elapsed, !waiting && !delayed) {
                        session.peer.send_data(Message::Command(RemoteCommand::Picture { fps, quality: session.quality }).encode());
                    }
                }
            }
            Request::Remote(command) => {
                // A Super Screen no larger than the phone decodes as fast as the PC shows it.
                let command = match (command, self.session.as_ref()) {
                    (
                        RemoteCommand::SuperScreen {
                            width,
                            height,
                            refresh,
                            scale,
                        },
                        Some(session),
                    ) => {
                        let fps = if cfg!(any(target_os = "android", target_os = "ios")) {
                            60
                        } else if session.fps == 0 {
                            refresh
                        } else {
                            session.fps.min(refresh.max(1))
                        };
                        let (width, height) =
                            fit_super_screen(width, height, &session.limits, session.hevc, fps);
                        RemoteCommand::SuperScreen {
                            width,
                            height,
                            refresh,
                            scale,
                        }
                    }
                    (command, _) => command,
                };
                if let RemoteCommand::Picture { fps, quality } = command
                    && let Some(session) = self.session.as_mut()
                    && cfg!(any(target_os = "android", target_os = "ios"))
                {
                    let previous = session.fps;
                    session.fps = fps;
                    session.quality = quality;
                    let effective = if fps == previous {
                        session.video_protection.cap().unwrap_or(fps)
                    } else {
                        session.video_protection.select(Instant::now(), previous, fps)
                    };
                    self.send(Message::Command(RemoteCommand::Picture { fps: effective, quality }));
                    return;
                }
                self.send(Message::Command(command));
                // Another screen asked for: marked shown at once (the PC's answer, or its notice, corrects it).
                if let RemoteCommand::Screen(index) = command
                    && let Some(session) = self.session.as_mut()
                    && usize::from(index) < session.screens.len()
                    && session.channel_open
                {
                    session.screen_before = session.shown_screen;
                    session.shown_screen = index;
                    self.screens_changed();
                }
                // A new frame rate: the decoder's limit is for it.
                if let RemoteCommand::Picture { fps, quality } = command
                    && let Some(session) = self.session.as_mut()
                {
                    session.fps = fps;
                    session.quality = quality;
                    session.video_protection = VideoProtection::default();
                    self.apply_short_side();
                }
            }
            Request::Password(password) => self.send(Message::Password(password)),
            Request::Clipboard(text) => self.send(Message::ClipboardText(text)),
            // Long text in pieces of at most MAX_TYPE_TEXT bytes (on character boundaries).
            Request::Text(text) => {
                let mut piece = String::new();
                for c in text.chars() {
                    if piece.len() + c.len_utf8() > queqiao_core::protocol::MAX_TYPE_TEXT {
                        self.send(Message::TypeText(std::mem::take(&mut piece)));
                    }
                    piece.push(c);
                }
                if !piece.is_empty() {
                    self.send(Message::TypeText(piece));
                }
            }
            Request::RemoveDevice(device) => {
                if let Some(account) = &self.account {
                    account.remove_device(&device);
                }
            }
            // The device list the server sends next shows it; an error comes back as a notice.
            Request::RenameDevice { id, name } => {
                if let Some(account) = &self.account {
                    account.rename_device(&id, &name);
                }
            }
            Request::Wake(device) => {
                if let Some(account) = &self.account {
                    account.send(ClientMessage::Wake { device_id: device });
                }
            }
            Request::Help { id, code } => self.help(&id, &code),
            Request::FilesFolder(folder) => self.files_folder = folder,
            Request::SendFiles { picks, folder } => {
                let problems = match self.session.as_mut() {
                    Some(session) => session.files.send(picks, &folder),
                    // The picked files are closed (dropped with the request).
                    None => vec!["no session".to_string()],
                };
                for problem in problems {
                    self.emit(json!({"files_problem": problem}));
                }
            }
            Request::ListFolder(path) => {
                if let Some(session) = self.session.as_mut() {
                    session.files.list(&path);
                }
            }
            Request::Fetch(paths) => {
                if let Some(session) = self.session.as_mut() {
                    session.files.fetch(&paths);
                }
            }
            Request::PauseTransfer { id, paused } => {
                if let Some(session) = self.session.as_mut() {
                    session.files.pause(id, paused);
                }
            }
            Request::CancelTransfer(id) => {
                if let Some(session) = self.session.as_mut() {
                    session.files.cancel(id);
                }
            }
            Request::ClearTransfers => {
                if let Some(session) = self.session.as_mut() {
                    session.files.clear_finished();
                }
            }
            // The phone's microphone, asked of the PC (or stopped): recorded once a program there records from it.
            Request::Microphone(on) => {
                let Some(session) = self.session.as_mut().filter(|session| session.channel_open)
                else {
                    return;
                };
                // That PC's default microphone left alone, as chosen: said first (as the desktop viewer does).
                if on && !self.microphone_default {
                    session.peer.send_data(
                        Message::Command(RemoteCommand::MicrophoneAsDefault(false)).encode(),
                    );
                }
                session.microphone.turn(on, Instant::now());
                session
                    .peer
                    .send_data(Message::Command(RemoteCommand::Microphone(on)).encode());
                trace(&format!(
                    "microphone: {}",
                    if on { "asked of that PC" } else { "stopped" }
                ));
                self.microphone_changed(&microphone::News::default());
            }
            Request::MicrophoneDefault(on) => {
                self.microphone_default = on;
                self.send(Message::Command(RemoteCommand::MicrophoneAsDefault(on)));
                if self.session.is_some() {
                    self.microphone_changed(&microphone::News::default());
                }
            }
            Request::Stop => {}
        }
    }

    /// The phone records for the PC, or not, as the session's microphone says now (where the app's recording goes made
    /// or dropped), and the app told ("microphone": `Gate::event`, or off without a session).
    fn microphone_changed(&mut self, news: &microphone::News) {
        let (record, event) = match self.session.as_ref() {
            Some(session) => (
                session.microphone.record(),
                session.microphone.event(self.microphone_default, news),
            ),
            None => (false, json!({"microphone": {"on": false, "record": false}})),
        };
        let mut line = None;
        if let Ok(mut sink) = self.microphone.lock() {
            if record && sink.is_none() {
                if let Some(sender) = self
                    .session
                    .as_ref()
                    .and_then(|session| session.peer.audio_sender().ok())
                {
                    *sink = Some(microphone::Sink::new(sender));
                    line = Some("microphone: recording for that PC".to_string());
                }
            } else if !record && let Some(old) = sink.take() {
                line = Some(format!(
                    "microphone: not recording; {} packets sent{}",
                    old.packets,
                    old.failed
                        .map(|error| format!(" ({error})"))
                        .unwrap_or_default()
                ));
            }
        }
        if let Some(line) = line {
            trace(&line);
        }
        self.emit(event);
    }

    fn send(&self, message: Message) {
        if let Some(session) = &self.session
            && session.channel_open
        {
            session.peer.send_data(message.encode());
        }
    }

    /// The app left the phone's screen, or came back: the PC makes no pictures and sends no sound meanwhile (no data,
    /// battery or PC encoder spent on a picture nobody sees); back, it sends a keyframe at once, and the sound if the
    /// app wants it. Before the channel opens it is told when it does.
    fn pause(&mut self, paused: bool, sound: bool) {
        let Some(session) = self.session.as_mut() else {
            return;
        };
        if session.paused == paused {
            return;
        }
        session.paused = paused;
        if paused {
            self.frames.clear();
            self.audio.clear();
            self.playout.clear();
        } else {
            session.needs_keyframe = true;
        }
        let mut messages = vec![Message::Command(RemoteCommand::Pause(paused))];
        if paused {
            messages.push(Message::Command(RemoteCommand::SoundOff));
        } else if sound {
            messages.push(Message::Command(RemoteCommand::SoundOn));
        }
        for message in messages {
            self.send(message);
        }
    }

    /// That PC's screens told to the app ({"screens": {"current", "sizes": [[w, h], ...]}}), and the picture's size
    /// asked for again for the screen shown now (its size decides what the phone's decoder takes).
    fn screens_changed(&mut self) {
        let Some(session) = self.session.as_mut() else {
            return;
        };
        if let Some(&(width, height)) = session.screens.get(usize::from(session.shown_screen)) {
            session.screen = (u32::from(width), u32::from(height));
        }
        let current = session.shown_screen;
        let sizes: Vec<Value> = session.screens.iter().map(|(w, h)| json!([w, h])).collect();
        self.emit(json!({"screens": {"current": current, "sizes": sizes}}));
        self.apply_short_side();
    }

    /// Asks the PC for the picture size the app chose and the phone's decoder takes, when that changed (the shown
    /// screen, the frame rate, the app's choice, the decoders' limits). The app hears the decoder's part
    /// ({"decoder_limit": short side, 0: none}).
    fn apply_short_side(&mut self) {
        let Some(session) = self.session.as_mut() else {
            return;
        };
        if !session.channel_open {
            return;
        }
        // On the adaptive clients FPS changes affect pacing. Size remains stable
        // until the screen, codec limits or the person's resolution choice changes.
        let size_rate = if cfg!(any(target_os = "android", target_os = "ios")) { 60 } else { session.fps };
        let decoder = decoder_short_side(session.screen, &session.limits, session.hevc, size_rate);
        let wanted = wanted_short_side(session.app_short_side, decoder);
        if session.sent_short_side == Some(wanted)
            || (session.sent_short_side.is_none() && wanted == 0)
        {
            return;
        }
        session.sent_short_side = Some(wanted);
        self.send(Message::Command(RemoteCommand::Resolution(wanted)));
        self.emit(json!({"decoder_limit": decoder}));
    }

    /// That PC's pointer for the app to draw: its pixels (straight ARGB, little-endian, base64), size and hot spot.
    fn emit_pointer(&self, shape: &PointerShape) {
        let Some(argb) = shape.argb() else {
            return;
        };
        let bytes: Vec<u8> = argb.iter().flat_map(|pixel| pixel.to_le_bytes()).collect();
        self.emit(json!({"pointer": {
            "width": shape.width,
            "height": shape.height,
            "hot_x": shape.hot_x,
            "hot_y": shape.hot_y,
            "argb": base64(&bytes),
        }}));
    }

    /// A form the core would not send (`login_problem`, `sign_up_problem`): the app says why, by the code.
    fn emit_problem(&self, what: &str, problem: Problem) {
        self.emit(json!({"error": {
            "what": what,
            "problem": problem.code(),
            "message": problem.message(),
        }}));
    }

    fn log_in(&mut self, login: &mut SavedLogin, how: LogIn<'_>) {
        let mut device = match DeviceIdentity::load_or_create() {
            Ok(mut device) => {
                if !self.device_name.is_empty() {
                    device.name = self.device_name.clone();
                }
                device
            }
            Err(error) => {
                self.emit(json!({"error": {"what": "device", "message": error.to_string()}}));
                return;
            }
        };
        // Logging in and signing up are pages of their own, as on the desktop (the user, 2026-11-27: a name typed
        // wrong in the one form of 11-26 made an account): "Log in" only logs in, "Create account" only makes one.
        let attempt = |login: &mut SavedLogin, device: &DeviceIdentity| match how {
            LogIn::Saved => Account::connect(login, device, AccountRole::Viewer, None),
            LogIn::Password(user, password) => {
                Account::connect(login, device, AccountRole::Viewer, Some((user, password)))
            }
            LogIn::SignUp(user, password) => {
                Account::register(login, device, AccountRole::Viewer, user, password)
            }
        };
        let mut result = attempt(login, &device);
        // This phone's device is another account's (logging out leaves it on that account, offline): a new device
        // for this one (DeviceIdentity::renew), as the desktop does.
        if !matches!(how, LogIn::Saved)
            && let Err(error) = &result
            && queqiao_account::belongs_elsewhere(&error.0)
            && let Ok(renewed) = device.renew()
        {
            device = renewed;
            result = attempt(login, &device);
        }
        let what = match how {
            LogIn::SignUp(..) => "sign_up",
            _ => "login",
        };
        match result {
            Ok(account) => {
                let _ = login.save(AccountRole::Viewer);
                self.emit(json!({"logged_in": {
                    "device": device.id,
                    "route": account.route(),
                    "user": account.user,
                    "created": account.created,
                }}));
                self.account = Some(account);
            }
            Err(error) => {
                self.emit(json!({"error": {"what": what, "message": error.to_string()}}));
            }
        }
    }

    /// Logs in again with the saved login after the account's connection was lost (`reconnect`). A login the server
    /// refuses (its token revoked, this device removed) is final: the app shows its login page. Otherwise the next try
    /// waits longer (reconnect_wait). True when logged in.
    fn log_in_again(&mut self) -> bool {
        let failed = self.reconnect.map_or(0, |(_, failed)| failed);
        let Some(mut login) =
            SavedLogin::load(AccountRole::Viewer).filter(|login| login.refresh_token.is_some())
        else {
            self.reconnect = None;
            self.emit(json!({"logged_out": {}}));
            return false;
        };
        let mut device = match DeviceIdentity::load_or_create() {
            Ok(device) => device,
            Err(error) => {
                self.reconnect = Some((Instant::now() + reconnect_wait(failed), failed + 1));
                self.emit(json!({"error": {"what": "server", "message": error.to_string()}}));
                return false;
            }
        };
        if !self.device_name.is_empty() {
            device.name = self.device_name.clone();
        }
        match Account::reconnect(&mut login, &device, AccountRole::Viewer) {
            Ok(account) => {
                let _ = login.save(AccountRole::Viewer);
                self.reconnect = None;
                self.emit(json!({"logged_in": {
                    "device": device.id,
                    "route": account.route(),
                    "user": account.user,
                    "created": false,
                }}));
                self.account = Some(account);
                true
            }
            Err((error, true)) => {
                self.reconnect = None;
                self.emit(json!({"error": {"what": "login", "message": error.to_string()}}));
                self.emit(json!({"logged_out": {}}));
                false
            }
            Err((error, false)) => {
                let wait = reconnect_wait(failed);
                self.reconnect = Some((Instant::now() + wait, failed + 1));
                self.emit(json!({"error": {"what": "server", "message": format!(
                    "no connection to the server, trying again in {} s: {error}",
                    wait.as_secs()
                )}}));
                false
            }
        }
    }

    /// Logged in, or logged in again at once when the connection was lost (a tap on Connect after the app was in the
    /// background); `what`: the request's name for the error when there is no login to use.
    fn logged_in_for(&mut self, what: &str) -> bool {
        if self.account.is_some() {
            return true;
        }
        if self.reconnect.is_some() {
            return self.log_in_again();
        }
        self.emit(json!({"error": {"what": what, "message": "not logged in"}}));
        false
    }

    fn on_account(&mut self, event: AccountEvent) {
        match event {
            AccountEvent::Devices(devices) => {
                let list = device_rows(&devices);
                self.emit(json!({"devices": list}));
            }
            AccountEvent::Notice(text) => self.emit(json!({"notice": text})),
            // A device joined the account, or one came back with a new key, or the password was changed on another
            // device (this one is logged out next): the app shows the phone's notification, as the desktop does.
            AccountEvent::DeviceJoined(name) => {
                self.emit(json!({"security": {"kind": "device_joined", "name": name}}))
            }
            AccountEvent::DeviceKeyChanged(name) => {
                self.emit(json!({"security": {"kind": "device_key_changed", "name": name}}))
            }
            AccountEvent::Error(text) => {
                if text.contains("password was changed") {
                    self.emit(json!({"security": {"kind": "password_changed"}}));
                }
                self.emit(json!({"error": {"what": "server", "message": text}}))
            }
            AccountEvent::Closed(reason) => {
                self.account = None;
                self.reconnect = Some((Instant::now() + RECONNECT_FIRST, 0));
                self.emit(json!({"error": {"what": "server", "message": reason}}));
            }
            _ => {}
        }
    }

    /// Helping someone (as the desktop's Help someone): their help ID and code; when the code is right, a session with
    /// that PC. Without a code the person there is asked (the server waits for their answer).
    fn help(&mut self, help_id: &str, code: &str) {
        let help_id: String = help_id
            .chars()
            .filter(char::is_ascii_alphanumeric)
            .collect();
        if !self.logged_in_for("help") {
            return;
        }
        let Some(account) = self.account.as_mut() else {
            return;
        };
        // Match the desktop form when the code was typed with its display hyphen.
        let code = code.trim().replace('-', "").to_ascii_uppercase();
        match account.request_help(&help_id, &code) {
            Ok(device) => {
                self.emit(json!({"help_granted": {"id": device.id, "name": device.name}}));
                self.connect(&device.id, false, false, true, None);
            }
            Err(error) => {
                self.emit(json!({"error": {"what": "help", "message": error.to_string()}}));
            }
        }
    }

    /// A session with `device`. One device controls a PC at a time (the user, 2026-11-26): when another device of
    /// the account has it, the session's "busy" event names that device ("controller"; empty for someone of another
    /// account helping, who cannot be taken over); the app asks the person and connects again with `take_over`.
    /// It reaches the PC as the relay choice says (`direct_once`: without "always through a relay server" this once);
    /// a session no relay can carry with that switch on fails with "no_relay", and the app offers the direct way once.
    fn connect(
        &mut self,
        device: &str,
        take_over: bool,
        direct_once: bool,
        helping: bool,
        attempt: Option<u64>,
    ) {
        self.end_session("another session");
        self.attempt = attempt;
        if !self.logged_in_for("connect") {
            // Said as the session's failure, or the app waits for a session that never comes (the user, 2026-12-02:
            // after the phone was idle, Connect "has no effect and gets stuck": the server's connection was lost
            // meanwhile, logging in again failed while the network came back, and nothing told the session screen).
            self.emit(json!({"session": {
                "state": "failed",
                "device": device,
                "message": "no connection to the server yet (it is tried again by itself): connect again in a moment",
            }}));
            return;
        }
        self.emit(json!({"session": {"state": "connecting", "device": device}}));
        let Some(account) = self.account.as_mut() else {
            return;
        };
        let id = new_session_id();
        let started = Instant::now();
        let mut relay = self.relay.clone();
        if direct_once {
            relay.always = false;
        }
        let always = relay.always;
        let peer = {
            let mut signal = account.session(device, AccountRole::Agent, &id);
            let response = if helping {
                signal.hello_for_help()
            } else {
                signal.hello_with("viewer", take_over)
            };
            match response {
                Ok(_) => Peer::start_with_relay(Role::Viewer, &mut signal, Addresses::All, relay)
                    .map_err(|e| e.to_string()),
                Err(error) => Err(error.0),
            }
        };
        if let Err(error) = &peer
            && let Some(controller) = busy_controller(error)
        {
            self.emit(json!({"session": {
                "state": "busy",
                "device": device,
                "controller": controller,
                "may_take_over": !take_over && !controller.is_empty(),
            }}));
            return;
        }
        match peer {
            Ok(peer) => {
                peer.limit_video_backlog(TRANSPORT_FRAMES);
                self.frames.clear();
                self.audio.clear();
                self.playout.clear();
                self.session = Some(Session {
                    peer,
                    device: device.to_string(),
                    started,
                    frames: 0,
                    channel_open: false,
                    second_frames: 0,
                    second_bytes: 0,
                    second_started: Instant::now(),
                    rtt_ms: None,
                    ping_id: 0,
                    relayed: false,
                    hevc: self.hevc,
                    needs_keyframe: true,
                    video_cutoff: None,
                    first_picture_queued: false,
                    video_protection: VideoProtection::default(),
                    quality: Quality::Balanced,
                    id: id.clone(),
                    restarter: Restarter::new(Role::Viewer),
                    move_gate: MoveGate::new(),
                    shapes: Vec::new(),
                    paused: false,
                    app_short_side: 0,
                    sent_short_side: None,
                    screen: (0, 0),
                    screens: Vec::new(),
                    shown_screen: 0,
                    screen_before: 0,
                    last_notice: None,
                    fps: 60,
                    limits: self.limits,
                    second_agent_ms: (0.0, 0),
                    bytes_total: 0,
                    frames_dropped: 0,
                    files: files::PhoneFiles::new(self.files_folder.clone()),
                    microphone: microphone::Gate::default(),
                });
            }
            Err(error) => {
                let no_relay = always && error.starts_with(queqiao_transport::NO_RELAY);
                self.emit(json!({"session": {
                    "state": "failed",
                    "device": device,
                    "message": error,
                    "no_relay": no_relay,
                }}));
            }
        }
    }

    /// The app's relay choice: kept for the next sessions; a session given a relay gathers again with it now (an ICE
    /// restart, `Restarter::gather_again`), one without takes it from the next session. Said back to the app in a
    /// "relay_choice" event ("now": it reaches this session).
    fn choose_relay(&mut self, choice: RelayChoice) {
        self.relay = choice.clone();
        let Some(session) = self.session.as_mut() else {
            return;
        };
        session.peer.set_relay_choice(choice);
        let now = session.peer.relay_given();
        if now {
            let mut lines = Vec::new();
            session.restarter.gather_again(&mut lines);
            lines.iter().for_each(|line| trace(line));
        }
        self.emit(json!({"relay_choice": {"now": now}}));
    }

    /// The session's ICE restarts after a network change on the phone or the PC (`Restarter::step`), signaled through
    /// the account (whose connection is made again meanwhile).
    fn restart_step(&mut self) {
        let (Some(session), Some(account)) = (self.session.as_mut(), self.account.as_mut()) else {
            return;
        };
        let mut signal = account.session(&session.device, AccountRole::Agent, &session.id);
        let mut lines = Vec::new();
        session
            .restarter
            .step(&session.peer, &mut signal, &mut lines);
        lines.iter().for_each(|line| trace(line));
    }

    /// One event of the session; Some(why) when it ends.
    fn on_peer(&mut self, event: PeerEvent) -> Option<String> {
        let session = self.session.as_mut()?;
        let media_transport = match &event {
            PeerEvent::PathTransport(_, transport) => Some(*transport),
            _ => None,
        };
        match event {
            PeerEvent::Connected => {
                let device = session.device.clone();
                let after = session.started.elapsed().as_millis() as u64;
                self.emit(
                    json!({"session": {"state": "connected", "device": device, "after_ms": after}}),
                );
            }
            PeerEvent::ChannelOpen => {
                session.channel_open = true;
                // The phone decodes H.264, and H.265 Main where its hardware does (the app asked its system): the PC's
                // "Automatic" sends H.265 then when its GPU makes it.
                session.peer.send_data(
                    Message::Command(RemoteCommand::VideoCodec {
                        prefer: CodecPreference::Automatic,
                        can_decode_av1: false,
                        can_decode_hevc: if session.hevc { hevc::MAIN } else { 0 },
                        chroma444: false,
                        ten_bit: false,
                        // The phone's decoders are not tested with recovery frames.
                        recovery: 0,
                    })
                    .encode(),
                );
                // Left the screen while connecting: told now.
                if session.paused {
                    session
                        .peer
                        .send_data(Message::Command(RemoteCommand::Pause(true)).encode());
                    session
                        .peer
                        .send_data(Message::Command(RemoteCommand::SoundOff).encode());
                }
                self.apply_short_side();
            }
            PeerEvent::Video { data, time_90khz, contiguous, codec, received } => {
                session.bytes_total += data.len() as u64;
                if session.paused {
                    session.needs_keyframe = true;
                    return None;
                }
                session.frames += 1;
                session.second_frames += 1;
                session.second_bytes += data.len();
                let dropped = self.frames.discard_backlog(Instant::now());
                if dropped != 0 || received.elapsed() > MAX_FRAME_AGE {
                    session.overrun(dropped + 1);
                    return None;
                }
                if session.video_cutoff.is_some_and(|cutoff| received < cutoff) {
                    session.frames_dropped += 1;
                    return None;
                }
                let after_loss = !contiguous || session.needs_keyframe;
                if is_keyframe(codec, &data) {
                    session.needs_keyframe = false;
                    session.video_cutoff = None;
                } else if after_loss {
                    session.needs_keyframe = true;
                    session.peer.request_keyframe();
                    return None;
                }
                self.frames.push(Frame { data, codec, time_90khz, after_loss, received }, FRAME_QUEUE);
                if !session.first_picture_queued {
                    session.first_picture_queued = true;
                    let after = session.started.elapsed().as_millis() as u64;
                    self.emit(json!({"session": {"state": "picture", "after_ms": after}}));
                }
            }
            PeerEvent::Audio { data, time_48khz } => {
                session.bytes_total += data.len() as u64;
                if !session.paused {
                    self.playout.push(data.clone(), time_48khz);
                    self.audio.push(AudioPacket { data, time_48khz }, 100);
                }
            }
            PeerEvent::PictureStalled => {
                if !session.paused && !session.restarter.busy() {
                    if !session.needs_keyframe {
                        trace("video packets and NACKs without a frame: requesting a keyframe");
                    }
                    session.needs_keyframe = true;
                    session.peer.request_keyframe();
                }
            }
            PeerEvent::Path(path) | PeerEvent::PathTransport(path, _) => {
                session.restarter.media_path_changed();
                session.relayed = path.starts_with("relayed");
                // The relay's place in both languages (the app shows the one of the phone's language).
                let name = queqiao_transport::relay_name(&path).unwrap_or_default();
                let (relay, relay_zh) = (
                    queqiao_core::text::relay_place_for(name, false),
                    queqiao_core::text::relay_place_for(name, true),
                );
                // How the packets travel: "UDP", or "TCP" through a relay reached over TCP.
                let transport = media_transport.unwrap_or_else(|| queqiao_transport::path_transport(&path));
                // Which of the phone's networks the session is on ("wifi", "ethernet", "mobile"; "" unknown), and
                // whether it is paid by the byte (null: unknown): the app's mobile-data notice follows it, not only
                // the phone's default network (with Wi-Fi and mobile data both up, the session may move to the
                // mobile network while Wi-Fi is still the default).
                let network =
                    queqiao_transport::path_source(&path).and_then(queqiao_transport::network_of);
                let kind = network.as_ref().map_or("", |network| network.kind.as_str());
                let metered = network.as_ref().map(|network| network.metered);
                self.emit(json!({"session": {"state": "path", "path": path, "relayed": path.starts_with("relayed"), "relay": relay, "relay_zh": relay_zh, "transport": transport, "network": kind, "metered": metered}}));
            }
            PeerEvent::Data(bytes) => match Message::decode(&bytes) {
                Some(Message::RecheckRelay(_)) => {} // Legacy hint, never move a working session.
                Some(Message::Pong { id, sent_us }) if id == session.ping_id => {
                    let now = session.started.elapsed().as_micros() as u64;
                    session.rtt_ms = Some(now.saturating_sub(sent_us) as f64 / 1000.0);
                }
                Some(Message::ClipboardText(text)) => self.emit(json!({"clipboard": text})),
                // What that PC takes besides a mouse and keys (a PC's Queqiao before 2026-12-03 never says: neither).
                Some(Message::InputKinds { touch, gamepads }) => {
                    self.emit(json!({"input_kinds": {"touch": touch, "gamepads": gamepads}}))
                }
                // A switch of screens as that PC tells it in words: which one it shows now (from an older Queqiao
                // there, the only word of it). "Screen 2 (...) shown" says what the list says, so it is not shown
                // over the picture; a refusal or a failure is.
                Some(Message::Notice(text)) => {
                    session.last_notice = Some((text.clone(), Instant::now()));
                    // A PC that cannot take the microphone: the phone does not record for it.
                    let microphone_refused = session.microphone.notice(&text);
                    let shown = match screen_notice(&text) {
                        Some(ScreenNotice::Shown(index)) => Some(index),
                        Some(ScreenNotice::Failed { back }) => Some(back),
                        Some(ScreenNotice::NotNow) => Some(session.screen_before),
                        None => None,
                    };
                    if let Some(index) =
                        shown.filter(|index| usize::from(*index) < session.screens.len())
                    {
                        session.shown_screen = index;
                        session.screen_before = index;
                        self.screens_changed();
                    }
                    if !matches!(screen_notice(&text), Some(ScreenNotice::Shown(_))) {
                        self.emit(json!({"notice": text}));
                    }
                    if microphone_refused {
                        self.microphone_changed(&microphone::News::default());
                    }
                }
                Some(Message::PasswordNeeded { reason, tries_left }) => {
                    self.emit(json!({"password_needed": {"reason": format!("{reason:?}"), "tries_left": tries_left}}));
                }
                Some(Message::PasswordResult { ok, tries_left }) => {
                    self.emit(json!({"password_result": {"ok": ok, "tries_left": tries_left}}));
                }
                // Super Screen as the PC tells it: on (and its size) or off; the note says why it did not change.
                Some(Message::SuperScreenState { on, size, note }) => {
                    self.emit(json!({"super_screen": {"on": on, "width": size.0, "height": size.1, "note": note}}));
                }
                Some(Message::Screens { current, sizes }) => {
                    session.shown_screen = current.min(sizes.len().saturating_sub(1) as u8);
                    session.screen_before = session.shown_screen;
                    session.screens = sizes;
                    self.screens_changed();
                }
                Some(Message::FrameInfo { agent_ms, .. }) => {
                    session.second_agent_ms.0 += f64::from(agent_ms);
                    session.second_agent_ms.1 += 1;
                }
                // That PC's pointer (the app draws it where the phone's pointer is): a shape in full, one kept before
                // by its fingerprint, hidden (a game, a video) or shown again.
                Some(Message::PointerShape(shape)) => {
                    if session.shapes.len() < POINTER_SHAPES_KEPT {
                        session.shapes.push((shape.fingerprint(), shape.clone()));
                    }
                    self.emit_pointer(&shape);
                }
                Some(Message::PointerShapeAgain(fingerprint)) => {
                    let kept = session
                        .shapes
                        .iter()
                        .find(|(kept, _)| *kept == fingerprint)
                        .map(|(_, shape)| shape.clone());
                    if let Some(shape) = kept {
                        self.emit_pointer(&shape);
                    }
                }
                Some(Message::PointerVisible(visible)) => {
                    self.emit(json!({"pointer_visible": visible}));
                }
                Some(Message::Leave) => return Some(pc_left(session.last_notice.as_ref())),
                // Who records there, from the virtual microphone and from others: the phone records while one does.
                Some(Message::MicrophoneUse {
                    listening,
                    elsewhere,
                }) => {
                    let news = session.microphone.said(listening, elsewhere);
                    self.microphone_changed(&news);
                }
                _ => {}
            },
            // Files (files.rs): the PC's messages answered on their stream.
            PeerEvent::StreamOpen(Stream::Files) => session.files.opened(),
            PeerEvent::StreamData(Stream::Files, bytes) => {
                for reply in session.files.on_message(&bytes) {
                    session.peer.send_stream(Stream::Files, reply);
                }
            }
            PeerEvent::Closed(reason) => return Some(reason),
            PeerEvent::PathReport(report) => {
                if let Some(account) = self.account.as_mut() {
                    account
                        .session(&session.device, AccountRole::Agent, &session.id)
                        .report_path(&report);
                }
            }
            PeerEvent::Note(line) => trace(&line),
            event @ (PeerEvent::RelayPicture { .. }
                | PeerEvent::NetworkChanged
            | PeerEvent::Disconnected
            | PeerEvent::Reconnected
            | PeerEvent::Stalled
            | PeerEvent::Regathered
            | PeerEvent::DirectCandidate(_)
            | PeerEvent::RelayCandidate(_)
            | PeerEvent::RestartSdp(_)) => {
                if let Some(account) = self.account.as_mut() {
                    let mut signal =
                        account.session(&session.device, AccountRole::Agent, &session.id);
                    let mut lines = Vec::new();
                    session
                        .restarter
                        .on_event(&event, &session.peer, &mut signal, &mut lines);
                    lines.iter().for_each(|line| trace(line));
                }
            }
            _ => {}
        }
        None
    }

    fn end_session(&mut self, why: &str) {
        if let Some(session) = self.session.take() {
            let seconds = session.started.elapsed().as_secs();
            // Tell the PC at once (as the desktop viewer does), unless it ended the session itself. The network closes
            // on a thread of its own: the app's next request (a Connect) does not wait for it, however long its
            // sockets take after the phone was asleep (2026-12-02).
            let peer = session.peer;
            let leave = !why.starts_with(PC_LEFT);
            let _ = std::thread::Builder::new()
                .name("queqiao-session-end".into())
                .spawn(move || {
                    if leave {
                        peer.send_data(Message::Leave.encode());
                        std::thread::sleep(Duration::from_millis(100));
                    }
                    drop(peer);
                });
            self.frames.clear();
            // The phone's microphone stops with it.
            if session.microphone.on() {
                if let Ok(mut sink) = self.microphone.lock()
                    && let Some(sink) = sink.take()
                {
                    trace(&format!("microphone: {} packets sent", sink.packets));
                }
                self.emit(json!({"microphone": {"on": false, "record": false}}));
            }
            // Files still on their way are cut off (what arrived of them is removed); the app's list empties.
            let files_cut_off = session.files.busy();
            drop(session.files);
            self.emit(json!({"transfers": []}));
            self.emit(json!({"session": {"state": "ended", "device": session.device, "why": why, "seconds": seconds, "frames": session.frames, "frames_dropped": session.frames_dropped, "files_cut_off": files_cut_off}}));
        }
    }
}

/// A line of the session's way through the network (the transport's notes: candidates, the path, TURN; and its ICE
/// restarts): to logcat on Android (tag QueqiaoNet, which Firebase Test Lab keeps), to standard error elsewhere (the
/// probes' output). The phone kept none before: a relay switch that froze phone sessions (2026-12-02) could be read
/// only from the PC's side.
/// What a PC's notice says about a switch of screens (`Command::Screen`), counted from 0 as `Message::Screens`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ScreenNotice {
    /// "screen 2 (2560x1440), picture 1920x1080": that screen is shown now.
    Shown(u8),
    /// "screen 2 cannot be shown; screen 1 again": the one asked for failed, the one before (`back`) is shown.
    Failed { back: u8 },
    /// Not now (another desktop takes input there: sign-in, lock, UAC); the screen shown stays.
    NotNow,
}

/// The agent's words for a switch of screens (its session.rs, the same since 2026-11-28), read back: an agent from
/// before 2026-12-03 sends no `Message::Screens` after a switch, only these.
fn screen_notice(text: &str) -> Option<ScreenNotice> {
    if text == "the screen can be changed once this PC's own desktop takes input again" {
        return Some(ScreenNotice::NotNow);
    }
    let rest = text.strip_prefix("screen ")?;
    let number = |digits: &str| -> Option<u8> {
        let n: u16 = digits.parse().ok()?;
        u8::try_from(n.checked_sub(1)?).ok()
    };
    if let Some((asked, back)) = rest.split_once(" cannot be shown; screen ") {
        number(asked)?;
        let back = number(back.strip_suffix(" again")?)?;
        return Some(ScreenNotice::Failed { back });
    }
    let (shown, size) = rest.split_once(" (")?;
    let (screen, picture) = size.split_once("), picture ")?;
    let is_size = |text: &str| {
        text.split_once('x').is_some_and(|(w, h)| {
            !w.is_empty()
                && !h.is_empty()
                && (w.bytes().chain(h.bytes())).all(|b| b.is_ascii_digit())
        })
    };
    (is_size(screen) && is_size(picture)).then_some(())?;
    Some(ScreenNotice::Shown(number(shown)?))
}

fn trace(line: &str) {
    #[cfg(target_os = "android")]
    android::log(line);
    #[cfg(not(target_os = "android"))]
    eprintln!("net: {line}");
}

/// Whether an encoded frame (Annex B for H.264 and H.265, OBUs for AV1) holds a keyframe: an IDR slice (H.264 type 5,
/// H.265 types 16-21) or an AV1 sequence header (the PCs send one with each keyframe).
fn is_keyframe(codec: queqiao_core::protocol::VideoCodec, data: &[u8]) -> bool {
    use queqiao_core::protocol::VideoCodec;
    if codec == VideoCodec::Av1 {
        // OBU header: type in bits 3-6 of the first byte; a sequence header (1) comes first in a keyframe.
        return data.first().is_some_and(|byte| (byte >> 3) & 0x0F == 1);
    }
    let mut at = 0;
    while at + 3 < data.len() {
        if data[at] == 0 && data[at + 1] == 0 && data[at + 2] == 1 {
            let header = data[at + 3];
            let keyframe = match codec {
                VideoCodec::H264 => header & 0x1F == 5,
                _ => (16..=21).contains(&((header >> 1) & 0x3F)),
            };
            if keyframe {
                return true;
            }
            at += 3;
        } else {
            at += 1;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    #[test]
    fn rapid_retries_keep_their_own_session_events() {
        let core = super::Core::start("", "mobile test");
        for n in [1, 2] {
            assert!(core.command(&format!(r#"{{"connect":{{"device":"pc","attempt":{n}}}}}"#)));
            assert!(core.command(r#"{"disconnect":{}}"#));
        }
        // No account in this test: each attempt ends with its own failure.
        for n in [1, 2] {
            loop {
                let raw = core.next_event(std::time::Duration::from_secs(2)).unwrap();
                let event: serde_json::Value = serde_json::from_str(&raw).unwrap();
                if let Some(session) = event.get("session") {
                    assert_eq!(session["state"], "failed");
                    assert_eq!(session["attempt"], n);
                    break;
                }
            }
        }
    }

    #[test]
    fn the_pcs_last_word_is_why_it_left() {
        use std::time::{Duration, Instant};
        assert_eq!(super::pc_left(None), "the PC ended the session");
        let error = "the session ended on that PC: encode: 0x80070057".to_string();
        assert_eq!(
            super::pc_left(Some(&(error.clone(), Instant::now()))),
            "the PC ended the session: encode: 0x80070057"
        );
        // An older notice is no reason.
        if let Some(earlier) = Instant::now().checked_sub(Duration::from_secs(4)) {
            assert_eq!(
                super::pc_left(Some(&(error, earlier))),
                "the PC ended the session"
            );
        }
    }

    /// The app's device list: PCs only, never a phone or tablet (Android, iOS, HarmonyOS), whatever its state.
    #[test]
    fn the_device_list_leaves_phones_out() {
        let device = |id: &str, platform: &str| queqiao_core::account::Device {
            id: id.into(),
            name: id.into(),
            controllable: true,
            online: true,
            public_key: "00".into(),
            controlled_by: String::new(),
            platform: platform.into(),
        };
        let devices = [
            device("pc-1", "windows"),
            device("phone-1", "android"),
            device("phone-2", "ios"),
            device("phone-3", "harmonyos"),
            device("pc-2", "linux"),
            device("pc-3", ""),
        ];
        let ids: Vec<String> = super::device_rows(&devices)
            .iter()
            .map(|row| row["id"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(ids, ["pc-1", "pc-2", "pc-3"]);
    }

    /// Keyframes as the PCs send them: H.264 IDR (5), H.265 IDR/CRA (16-21) after parameter sets, an AV1 sequence
    /// header; other frames not.
    #[test]
    fn keyframes_are_told_from_other_frames() {
        use queqiao_core::protocol::VideoCodec;
        let h264_idr = [0, 0, 0, 1, 0x67, 1, 2, 0, 0, 1, 0x68, 3, 0, 0, 1, 0x65, 9];
        let h264_p = [0, 0, 0, 1, 0x41, 9, 9];
        assert!(super::is_keyframe(VideoCodec::H264, &h264_idr));
        assert!(!super::is_keyframe(VideoCodec::H264, &h264_p));
        // H.265: VPS (32), SPS (33), PPS (34), then IDR_W_RADL (19); a TRAIL_R (1) is not one.
        let (vps, sps, pps, idr) = (32 << 1, 33 << 1, 34 << 1, 19 << 1);
        let h265_idr = [
            0, 0, 0, 1, vps, 1, 0, 0, 1, sps, 1, 0, 0, 1, pps, 1, 0, 0, 1, idr, 1, 7,
        ];
        let h265_p = [0, 0, 0, 1, 1 << 1, 1, 7];
        assert!(super::is_keyframe(VideoCodec::H265, &h265_idr));
        assert!(!super::is_keyframe(VideoCodec::H265, &h265_p));
        assert!(super::is_keyframe(VideoCodec::Av1, &[1 << 3, 0]));
        assert!(!super::is_keyframe(VideoCodec::Av1, &[6 << 3, 0]));
        assert!(!super::is_keyframe(VideoCodec::H265, &[]));
    }

    use super::*;

    /// After the account's connection is lost: 1, 2, 4 ... s between the tries to log in again, at most a minute.
    #[test]
    fn logging_in_again_waits_longer_after_each_failure() {
        let waits: Vec<u64> = (0..9)
            .map(|failed| reconnect_wait(failed).as_secs())
            .collect();
        assert_eq!(waits, [1, 2, 4, 8, 16, 32, 60, 60, 60]);
    }

    #[test]
    fn take_over_and_end_control_are_read_and_earlier_apps_still_connect() {
        assert!(matches!(
            parse(r#"{"connect": {"device": "pc-1", "take_over": true}}"#),
            Some(Request::Connect { device, take_over: true, .. }) if device == "pc-1"
        ));
        // An app of before 2026-11-26 sends no take_over: a plain connect.
        assert!(matches!(
            parse(r#"{"connect": {"device": "pc-1"}}"#),
            Some(Request::Connect { device, take_over: false, .. }) if device == "pc-1"
        ));
        // What the phone decodes in hardware; nothing said, H.264 only.
        assert!(matches!(
            parse(r#"{"decoders": {"hevc": true}}"#),
            Some(Request::Decoders { hevc: true, limits }) if limits == DecodeLimits::default()
        ));
        assert!(matches!(
            parse(r#"{"decoders": {}}"#),
            Some(Request::Decoders { hevc: false, .. })
        ));
        assert!(matches!(
            parse(r#"{"end_control": "pc-1"}"#),
            Some(Request::EndControl(device)) if device == "pc-1"
        ));
    }

    #[test]
    fn the_decoders_limits_are_read_and_cap_the_picture_asked_for() {
        let Some(Request::Decoders { hevc, limits }) = parse(
            r#"{"decoders": {"hevc": true, "h264": {"max": [4096, 2304], "at60": [1920, 1080], "at30": [3840, 2160]},
                "h265": {"max": [3840, 2160], "at60": [3840, 2160], "at30": [3840, 2160]}}}"#,
        ) else {
            panic!("decoders not read");
        };
        assert!(hevc);
        assert_eq!(limits.h264.at60, (1920, 1080));
        assert_eq!(limits.h265.max, (3840, 2160));
        // A 4K screen at 60: H.264 does 1080p at 60, so 1080 lines (H.265 alone would take it whole).
        assert_eq!(decoder_short_side((3840, 2160), &limits, true, 60), 1080);
        assert_eq!(decoder_short_side((3840, 2160), &limits, false, 60), 1080);
        // At 30 it decodes 4K: no limit. Held portrait the same.
        assert_eq!(decoder_short_side((3840, 2160), &limits, true, 30), 0);
        assert_eq!(decoder_short_side((2160, 3840), &limits, true, 30), 0);
        // A screen that fits: no limit. An ultrawide: the pixels a second decide (1920 x 1080 worth, even).
        assert_eq!(decoder_short_side((1920, 1080), &limits, true, 60), 0);
        assert_eq!(decoder_short_side((3440, 1440), &limits, false, 60), 930);
        // Nothing known about the decoder, or about the screen: no limit.
        assert_eq!(
            decoder_short_side((3840, 2160), &DecodeLimits::default(), true, 60),
            0
        );
        assert_eq!(decoder_short_side((0, 0), &limits, true, 60), 0);
        // Only the largest size known: it is used at any rate.
        let only_max = DecodeLimits {
            h264: DecodeLimit {
                max: (1920, 1088),
                ..DecodeLimit::default()
            },
            ..DecodeLimits::default()
        };
        assert_eq!(decoder_short_side((2560, 1440), &only_max, false, 60), 1080);
        // The app's choice and the decoder's limit together.
        assert_eq!(wanted_short_side(0, 0), 0);
        assert_eq!(wanted_short_side(720, 0), 720);
        assert_eq!(wanted_short_side(0, 1080), 1080);
        assert_eq!(wanted_short_side(1440, 1080), 1080);
        assert_eq!(wanted_short_side(720, 1080), 720);
        assert!(matches!(
            parse(r#"{"resolution": 720}"#),
            Some(Request::Resolution(720))
        ));
        // A QHD+ phone's Super Screen at 60 on a phone whose decoders do 1080p at 60: as many pixels, its shape.
        let fhd = DecodeLimit {
            max: (4096, 2160),
            at60: (1920, 1080),
            at30: (3840, 2160),
        };
        let phone = DecodeLimits {
            h264: fhd,
            h265: fhd,
        };
        let (width, height) = fit_super_screen(3120, 1440, &phone, true, 60);
        assert!(
            (2110..=2124).contains(&width) && (972..=982).contains(&height),
            "{width} x {height}"
        );
        assert!(width % 2 == 0 && height % 2 == 0);
        // At 30, or a size of no more pixels than 1080p, or off: as asked. (A 2340 x 1080 phone at 60 is 22 % more
        // pixels a second than such a decoder takes: made smaller too.)
        assert_eq!(fit_super_screen(3120, 1440, &phone, true, 30), (3120, 1440));
        assert_eq!(fit_super_screen(2160, 960, &phone, true, 60), (2160, 960));
        assert!(fit_super_screen(2340, 1080, &phone, true, 60).0 < 2340);
        assert_eq!(fit_super_screen(0, 0, &phone, true, 60), (0, 0));
        // At 120 a decoder doing 1080p at 60 takes half the pixels a frame: 2560 x 1440 becomes about 762 lines.
        assert_eq!(decoder_short_side((2560, 1440), &limits, false, 120), 762);
    }

    #[test]
    fn pause_network_and_relative_moves_are_read() {
        assert!(matches!(
            parse(r#"{"pause": {"paused": true, "sound": true}}"#),
            Some(Request::Pause {
                paused: true,
                sound: true
            })
        ));
        assert!(matches!(
            parse(r#"{"pause": {"paused": false}}"#),
            Some(Request::Pause {
                paused: false,
                sound: false
            })
        ));
        assert!(matches!(
            parse(r#"{"network_changed": {}}"#),
            Some(Request::NetworkChanged)
        ));
        // A tablet's Wi-Fi as the app names it; what does not read as an address (a link-local one with its
        // interface) is left out.
        let Some(Request::Networks(networks)) = parse(
            r#"{"networks": [{"handle": 432902426637, "addresses": ["fe80::1%wlan0", "2408:8207::5", "192.168.1.7"], "kind": "wifi", "metered": false}]}"#,
        ) else {
            panic!("networks");
        };
        assert_eq!(
            networks,
            [queqiao_transport::GivenNetwork {
                handle: 432_902_426_637,
                addresses: vec![
                    "2408:8207::5".parse().unwrap(),
                    "192.168.1.7".parse().unwrap()
                ],
                kind: "wifi".into(),
                metered: false,
            }]
        );
        assert!(matches!(
            parse(r#"{"networks": []}"#),
            Some(Request::Networks(networks)) if networks.is_empty()
        ));
        assert!(matches!(
            parse(r#"{"delta": {"dx": -12.6, "dy": 99999}}"#),
            Some(Request::Input(InputEvent::MouseDelta {
                dx: -12,
                dy: 32767
            }))
        ));
    }

    /// The relay choice (each field may be left out: automatic, the switch off), the relay list asked for, and a
    /// connection the direct way once.
    #[test]
    fn the_relay_requests_are_read() {
        assert!(matches!(
            parse(r#"{"relay": {"always": true, "server": "shanghai-1"}}"#),
            Some(Request::Relay(choice)) if choice.always && choice.server == "shanghai-1"
        ));
        assert!(matches!(
            parse(r#"{"relay": {}}"#),
            Some(Request::Relay(choice)) if choice == RelayChoice::default()
        ));
        assert!(matches!(parse(r#"{"relays": {}}"#), Some(Request::Relays)));
        assert!(matches!(
            parse(r#"{"connect": {"device": "d1", "direct_once": true}}"#),
            Some(Request::Connect { device, take_over: false, direct_once: true, attempt: None }) if device == "d1"
        ));
        assert!(matches!(
            parse(r#"{"connect": {"device": "d1"}}"#),
            Some(Request::Connect {
                direct_once: false,
                ..
            })
        ));
    }

    /// The microphone's switch and its "that PC's default" choice; anything but a boolean is not understood.
    #[test]
    fn the_microphone_requests_are_read() {
        assert!(matches!(
            parse(r#"{"microphone": true}"#),
            Some(Request::Microphone(true))
        ));
        assert!(matches!(
            parse(r#"{"microphone": false}"#),
            Some(Request::Microphone(false))
        ));
        assert!(matches!(
            parse(r#"{"microphone_default": false}"#),
            Some(Request::MicrophoneDefault(false))
        ));
        assert!(parse(r#"{"microphone": "on"}"#).is_none());
        assert!(parse(r#"{"microphone_default": {}}"#).is_none());
    }

    #[test]
    fn the_file_requests_are_read() {
        // A full path on the machine running the test (the phone's is /storage/emulated/0/Download/Queqiao).
        let folder = std::env::temp_dir().join("Download").join("Queqiao");
        assert!(matches!(
            parse(&json!({ "files_folder": folder }).to_string()),
            Some(Request::FilesFolder(f)) if f == folder
        ));
        assert!(parse(r#"{"files_folder": "Download"}"#).is_none());
        // By path (the probes); a descriptor that cannot be the app's is left out, the others go.
        let Some(Request::SendFiles { picks, folder }) = parse(
            r#"{"send_files": {"files": [{"path": "/tmp/a.txt"}, {"fd": 1, "name": "x"}, {"name": "no fd"}],
                "folder": "C:\\Users\\me\\Desktop"}}"#,
        ) else {
            panic!("send_files not read");
        };
        assert_eq!(folder, r"C:\Users\me\Desktop");
        assert_eq!(picks.len(), 1);
        assert!(
            matches!(&picks[0], files::Pick::Path(path) if path == std::path::Path::new("/tmp/a.txt"))
        );
        assert!(matches!(
            parse(r#"{"list_folder": ""}"#),
            Some(Request::ListFolder(path)) if path.is_empty()
        ));
        assert!(matches!(
            parse(r#"{"fetch": {"paths": ["C:\\a.txt", "", "/home/me/b"]}}"#),
            Some(Request::Fetch(paths)) if paths == [r"C:\a.txt", "/home/me/b"]
        ));
        assert!(matches!(
            parse(r#"{"pause_transfer": {"id": 3, "paused": true}}"#),
            Some(Request::PauseTransfer {
                id: 3,
                paused: true
            })
        ));
        assert!(parse(r#"{"pause_transfer": {"id": -1}}"#).is_none());
        assert!(matches!(
            parse(r#"{"cancel_transfer": 7}"#),
            Some(Request::CancelTransfer(7))
        ));
        assert!(matches!(
            parse(r#"{"clear_transfers": {}}"#),
            Some(Request::ClearTransfers)
        ));
    }

    #[test]
    fn pixels_go_as_standard_base64() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
        assert_eq!(base64(&[0xFF, 0x00, 0x80]), "/wCA");
    }

    fn fields(user: &str, password: &str) -> LoginFields {
        LoginFields {
            server: "example.org:47100".into(),
            pin: "ab".repeat(32),
            user: user.into(),
            password: password.into(),
        }
    }

    #[test]
    fn the_login_and_sign_up_pages_are_two_requests() {
        let login = r#"{"login": {"server": "example.org:47100", "pin": "ab", "user": "alice", "password": "pw"}}"#;
        assert!(matches!(
            parse(login),
            Some(Request::Login(LoginFields { server, pin, user, password }))
                if server == "example.org:47100" && pin == "ab" && user == "alice" && password == "pw"
        ));
        let sign_up = r#"{"sign_up": {"server": "s:1", "user": "alice", "password": "pw1", "repeat": "pw2"}}"#;
        assert!(matches!(
            parse(sign_up),
            Some(Request::SignUp { fields, repeat })
                if fields.user == "alice" && fields.password == "pw1" && repeat == "pw2"
        ));
        // No "repeat": empty, so the sign-up page's check stops it.
        let Some(Request::SignUp { fields, repeat }) = parse(
            r#"{"sign_up": {"server": "s:1", "pin": "ab", "user": "alice", "password": "a-long-password"}}"#,
        ) else {
            panic!("sign_up not read");
        };
        assert_eq!(sign_up_problem(&fields, &repeat), Some(Problem::Repeat));
    }

    #[test]
    fn super_screen_asks_for_an_even_size_within_bounds() {
        let Some(Request::Remote(RemoteCommand::SuperScreen {
            width,
            height,
            refresh,
            scale,
        })) = parse(
            r#"{"super_screen": {"width": 2341, "height": 1081, "refresh": 60, "scale": 150}}"#,
        )
        else {
            panic!("super_screen not read");
        };
        assert_eq!((width, height, refresh, scale), (2340, 1080, 60, 150));
        let Some(Request::Remote(RemoteCommand::SuperScreen { width, height, .. })) =
            parse(r#"{"super_screen": {"width": 99999, "height": -5}}"#)
        else {
            panic!("super_screen not read");
        };
        assert_eq!((width, height), (7680, 0));
        // Off: 0 x 0.
        assert!(matches!(
            parse(r#"{"super_screen": {"width": 0, "height": 0}}"#),
            Some(Request::Remote(RemoteCommand::SuperScreen {
                width: 0,
                height: 0,
                ..
            }))
        ));
    }

    #[test]
    fn the_login_page_needs_every_field() {
        assert_eq!(login_problem(&fields("alice", "pw")), None);
        // An existing account's name and password are not held to the rules for new ones (older accounts).
        assert_eq!(login_problem(&fields("w", "short")), None);
        assert_eq!(login_problem(&fields("", "pw")), Some(Problem::Missing));
        assert_eq!(login_problem(&fields("alice", "")), Some(Problem::Missing));
        let mut no_server = fields("alice", "pw");
        no_server.server.clear();
        assert_eq!(login_problem(&no_server), Some(Problem::Server));
        let mut no_key = fields("alice", "pw");
        no_key.pin.clear();
        assert_eq!(login_problem(&no_key), Some(Problem::Server));
    }

    #[test]
    fn the_sign_up_page_checks_what_the_server_would_refuse() {
        // As the desktop's sign_up_problem (crates/queqiao-display/src/model.rs).
        let good = "a-long-password";
        assert_eq!(sign_up_problem(&fields("alice", good), good), None);
        assert_eq!(
            sign_up_problem(&fields("wen.2-2_x", good), good),
            None,
            "dots, dashes and underscores after the first"
        );
        // Typed twice, differently.
        assert_eq!(
            sign_up_problem(&fields("alice", good), "a-long-passwrod"),
            Some(Problem::Repeat)
        );
        // The server's rules: the name, the password's length, not the name.
        let long_name = "w".repeat(33);
        for name in ["w", "-wen", "wen 22", "wén22", long_name.as_str()] {
            assert_eq!(
                sign_up_problem(&fields(name, good), good),
                Some(Problem::Name),
                "{name}"
            );
        }
        assert_eq!(
            sign_up_problem(&fields("alice", "short"), "short"),
            Some(Problem::Password)
        );
        let long = "p".repeat(129);
        assert_eq!(
            sign_up_problem(&fields("alice", &long), &long),
            Some(Problem::Password)
        );
        assert_eq!(
            sign_up_problem(&fields("Password1", "password1"), "password1"),
            Some(Problem::Password)
        );
        // Nothing typed; no server.
        assert_eq!(sign_up_problem(&fields("", ""), ""), Some(Problem::Missing));
        let mut no_server = fields("alice", good);
        no_server.server.clear();
        assert_eq!(sign_up_problem(&no_server, good), Some(Problem::Server));
    }

    #[test]
    fn each_problem_has_the_code_the_apps_know() {
        // MainActivity.kt / Engine.kt and Engine.swift say these in the phone's language.
        let all = [
            (Problem::Server, "server"),
            (Problem::Missing, "missing"),
            (Problem::Name, "name"),
            (Problem::Password, "password"),
            (Problem::Repeat, "repeat"),
        ];
        for (problem, code) in all {
            assert_eq!(problem.code(), code);
            assert!(problem.message().ends_with('.'));
        }
    }

    /// A switch of screens read back from the agent's words (an agent before 2026-12-03 says nothing else of it).
    #[test]
    fn screen_switches_are_read_from_the_pcs_words() {
        use super::{ScreenNotice, screen_notice};
        assert_eq!(
            screen_notice("screen 2 (2560x1440), picture 1920x1080"),
            Some(ScreenNotice::Shown(1))
        );
        assert_eq!(
            screen_notice("screen 3 cannot be shown; screen 1 again"),
            Some(ScreenNotice::Failed { back: 0 })
        );
        assert_eq!(
            screen_notice("the screen can be changed once this PC's own desktop takes input again"),
            Some(ScreenNotice::NotNow)
        );
        // Other notices, and nonsense, are not switches.
        for other in [
            "screen 0 (1x1), picture 1x1",
            "screen 2 (wide), picture 1920x1080",
            "screen 2 (2560x1440)",
            "screen 300 (2560x1440), picture 1920x1080",
            "screens of that PC: Screen 1 (1920x1080)",
            "that PC's speakers are muted for this session",
            "",
        ] {
            assert_eq!(screen_notice(other), None, "{other}");
        }
    }

    /// The app's fingers and controllers, as the PC is sent them.
    #[test]
    fn touches_and_controllers_from_the_app() {
        use super::{Request, parse};
        use queqiao_core::protocol::{GamepadState, Message, TouchPoint, gamepad};
        let Some(Request::Send(touch)) =
            parse(r#"{"touch":{"points":[[3,0.5,1.0],[7,-1,2]],"cancel":false}}"#)
        else {
            panic!("no touch");
        };
        assert_eq!(
            touch,
            Message::Touch {
                points: vec![
                    TouchPoint {
                        id: 3,
                        x: 32767,
                        y: 65535
                    },
                    TouchPoint {
                        id: 7,
                        x: 0,
                        y: 65535
                    }
                ],
                cancel: false
            }
        );
        let Some(Request::Send(pad)) = parse(
            r#"{"gamepad":{"index":9,"buttons":4097,"lt":1,"rt":0.5,"lx":-1,"ly":1,"rx":0,"ry":-0.5}}"#,
        ) else {
            panic!("no controller");
        };
        assert_eq!(
            pad,
            Message::Gamepad {
                index: 3,
                state: GamepadState {
                    buttons: gamepad::A | gamepad::DPAD_UP,
                    left_trigger: 255,
                    right_trigger: 128,
                    left_x: -32767,
                    left_y: 32767,
                    right_x: 0,
                    right_y: -16384,
                },
            }
        );
        assert!(matches!(
            parse(r#"{"gamepad_gone":1}"#),
            Some(Request::Send(Message::GamepadGone(1)))
        ));
    }
}
