//! The core of Queqiao's phone and tablet apps (docs/MOBILE.md): the account (log in, sign up, the saved login, the
//! device list), one session at a time as a viewer through the server (signalling, the WebRTC transport, the data
//! channel), and input. The pictures and the sound go to the app as they come (H.264/H.265 in Annex B, Opus packets):
//! the phone decodes them with its own hardware (MediaCodec, VideoToolbox).
//!
//! An engine thread does the work; the app talks to it through `Core`: commands as JSON (`command`), events as JSON
//! (`next_event`), frames and sound packets from their own queues (`next_frame`, `next_audio`). `ffi` gives the same
//! to C (iOS), `android` to Java/Kotlin through JNI.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use queqiao_account::{
    Account, AccountEvent, ClientMessage, DeviceIdentity, SavedLogin, new_session_id,
};
use queqiao_core::account::Role as AccountRole;
use queqiao_core::protocol::{
    CodecPreference, Command as RemoteCommand, InputEvent, Message, MouseButton, Quality,
    VideoCodec, hevc,
};
use queqiao_transport::{Addresses, Peer, PeerEvent, Restarter, Role, Signaling, busy_controller};
use serde_json::{Value, json};

#[cfg(target_os = "android")]
mod android;
pub mod ffi;
#[cfg(not(target_os = "android"))]
pub mod pcm;

/// Why a session ended when the PC left it.
const PC_LEFT: &str = "the PC ended the session";

/// One frame of the picture, as it came.
pub struct Frame {
    pub data: Arc<[u8]>,
    pub codec: VideoCodec,
    /// The frame's time in 90 kHz units.
    pub time_90khz: u64,
    /// After a loss (frames missing before it): the app's decoder should wait for a keyframe.
    pub after_loss: bool,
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
    /// "Automatic" may send it; without this request H.264 only.
    Decoders {
        hevc: bool,
    },
    /// A device to control; `take_over`: from the device of the account controlling it now (the person confirmed).
    Connect {
        device: String,
        take_over: bool,
    },
    /// Ends another device's session with this device of the account (the being-controlled banner's Disconnect).
    EndControl(String),
    Disconnect,
    Input(InputEvent),
    Remote(RemoteCommand),
    Password(String),
    Clipboard(String),
    Text(String),
    RemoveDevice(String),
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
    Stop,
}

/// The core: an engine thread and the app's side of it.
pub struct Core {
    requests: Sender<Request>,
    events: Mutex<Receiver<String>>,
    frames: Arc<Queue<Frame>>,
    audio: Arc<Queue<AudioPacket>>,
    stopped: Arc<AtomicBool>,
    #[cfg(not(target_os = "android"))]
    opus: Mutex<Option<pcm::Decoder>>,
}

impl Core {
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
        let stopped = Arc::new(AtomicBool::new(false));
        let engine = Engine {
            requests: incoming,
            events: events_out,
            frames: frames.clone(),
            audio: audio.clone(),
            device_name: device_name.to_string(),
            account: None,
            session: None,
            hevc: false,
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
            stopped,
            #[cfg(not(target_os = "android"))]
            opus: Mutex::new(None),
        }
    }

    /// A command as JSON: {"login": {"server", "pin", "user", "password"}} (an account that exists),
    /// {"sign_up": {"server", "pin", "user", "password", "repeat"}} (a new account), {"resume": {}}, {"log_out": {}},
    /// {"decoders": {"hevc": bool}}, {"connect": {"device": id, "take_over": bool}}, {"end_control": id}, {"disconnect": {}}, {"move": {"x", "y"}} (0..1 of the picture),
    /// {"button": {"button": "left"|"right"|"middle", "down": bool}}, {"wheel": {"delta", "horizontal"}},
    /// {"key": {"scancode", "extended", "down"}}, {"command": "ctrl_alt_del"|"lock"|...}, {"password": text},
    /// {"clipboard": text}, {"text": typed text, as characters on the PC}, {"remove_device": id},
    /// {"help": {"id", "code"}}, {"wake": id}, {"picture": {"fps", "quality": "smooth"|"balanced"|"sharp"}},
    /// {"resolution": short side or 0}, {"super_screen": {"width", "height", "refresh", "scale"}} (0 x 0: off), {"screen":
    /// n}, {"max_bitrate": kbit/s or 0}, {"mute_speakers": bool},
    /// {"lock_after": bool}, {"keyframe": {}} (the app's decoder needs one). False for something it does not know.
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
        self.frames.pop(timeout)
    }

    pub fn next_audio(&self, timeout: Duration) -> Option<AudioPacket> {
        self.audio.pop(timeout)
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
        "decoders" => Request::Decoders { hevc: flag("hevc") },
        "connect" => Request::Connect {
            device: text("device"),
            take_over: flag("take_over"),
        },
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
                _ => MouseButton::Left,
            },
            down: flag("down"),
        }),
        "wheel" => Request::Input(InputEvent::Wheel {
            delta: number("delta").clamp(-32768.0, 32767.0) as i16,
            horizontal: flag("horizontal"),
        }),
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
        "resolution" => Request::Remote(RemoteCommand::Resolution(body.as_u64()?.min(8192) as u16)),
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
        "lock_after" => Request::Remote(RemoteCommand::LockAfter(body.as_bool()?)),
        "keyframe" => Request::Keyframe,
        _ => return None,
    })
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
    /// The session's id (its signaling goes on through the account during the session) and its ICE restarts after a
    /// network change (a phone moving between Wi-Fi and mobile data, most of all).
    id: String,
    restarter: Restarter,
}

struct Engine {
    requests: Receiver<Request>,
    events: Sender<String>,
    frames: Arc<Queue<Frame>>,
    audio: Arc<Queue<AudioPacket>>,
    device_name: String,
    account: Option<Account>,
    session: Option<Session>,
    /// The phone decodes H.265 in hardware (the app's "decoders" request).
    hevc: bool,
}

impl Engine {
    fn emit(&self, event: Value) {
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
            let mut busy = false;
            // The session's events.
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
            // Once a second in a session: a round trip measured (Ping), and the figures for the app (as the desktop's card).
            let mut figures = None;
            if let Some(session) = self.session.as_mut()
                && session.channel_open
                && session.second_started.elapsed() >= Duration::from_secs(1)
            {
                let seconds = session.second_started.elapsed().as_secs_f64();
                let fps = f64::from(session.second_frames) / seconds;
                let mbps = session.second_bytes as f64 * 8.0 / seconds / 1e6;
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
                }}));
            }
            if let Some(figures) = figures {
                self.emit(figures);
            }
            // The account's: waited on when nothing else is going on.
            let wait = if busy || self.session.is_some() {
                Duration::from_millis(2)
            } else {
                Duration::from_millis(50)
            };
            match self.account.as_mut() {
                Some(account) => {
                    match account.next_event(wait) {
                        // The running session's (an ICE restart's request or answer): left for its restarter.
                        Some(event @ AccountEvent::Signal { .. })
                            if self.session.as_ref().is_some_and(|session| {
                                matches!(&event, AccountEvent::Signal { session: id, kind, .. }
                                    if *id == session.id
                                        && (kind == "restart-request" || kind == "restart-answer"))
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
                let _ = SavedLogin::default().save(AccountRole::Viewer);
                self.emit(json!({"logged_out": {}}));
            }
            Request::Decoders { hevc } => self.hevc = hevc,
            Request::Connect { device, take_over } => self.connect(&device, take_over),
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
            Request::Input(event) => self.send(Message::Input(event)),
            Request::Keyframe => {
                if let Some(session) = &self.session {
                    session.peer.request_keyframe();
                }
            }
            Request::Remote(command) => self.send(Message::Command(command)),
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
            Request::Wake(device) => {
                if let Some(account) = &self.account {
                    account.send(ClientMessage::Wake { device_id: device });
                }
            }
            Request::Help { id, code } => self.help(&id, &code),
            Request::Stop => {}
        }
    }

    fn send(&self, message: Message) {
        if let Some(session) = &self.session
            && session.channel_open
        {
            session.peer.send_data(message.encode());
        }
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

    fn on_account(&mut self, event: AccountEvent) {
        match event {
            AccountEvent::Devices(devices) => {
                // Phones left out: nobody controls one, not even another phone (the user, 2026-11-29).
                let list: Vec<Value> = devices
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
                    .collect();
                self.emit(json!({"devices": list}));
            }
            AccountEvent::Notice(text) => self.emit(json!({"notice": text})),
            AccountEvent::Error(text) => {
                self.emit(json!({"error": {"what": "server", "message": text}}))
            }
            AccountEvent::Closed(reason) => {
                self.account = None;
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
        let Some(account) = self.account.as_mut() else {
            self.emit(json!({"error": {"what": "help", "message": "not logged in"}}));
            return;
        };
        match account.request_help(&help_id, code.trim()) {
            Ok(device) => {
                self.emit(json!({"help_granted": {"id": device.id, "name": device.name}}));
                self.connect(&device.id, false);
            }
            Err(error) => {
                self.emit(json!({"error": {"what": "help", "message": error.to_string()}}));
            }
        }
    }

    /// A session with `device`. One device controls a PC at a time (2026-11-26): when another device of
    /// the account has it, the session's "busy" event names that device ("controller"; empty for someone of another
    /// account helping, who cannot be taken over); the app asks the person and connects again with `take_over`.
    fn connect(&mut self, device: &str, take_over: bool) {
        self.end_session("another session");
        if self.account.is_none() {
            self.emit(json!({"error": {"what": "connect", "message": "not logged in"}}));
            return;
        }
        self.emit(json!({"session": {"state": "connecting", "device": device}}));
        let Some(account) = self.account.as_mut() else {
            return;
        };
        let id = new_session_id();
        let started = Instant::now();
        let peer = {
            let mut signal = account.session(device, AccountRole::Agent, &id);
            match signal.hello_with("viewer", take_over) {
                Ok(_) => Peer::start_with(Role::Viewer, &mut signal, Addresses::All)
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
                self.frames.clear();
                self.audio.clear();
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
                    id: id.clone(),
                    restarter: Restarter::new(Role::Viewer),
                });
            }
            Err(error) => {
                self.emit(
                    json!({"session": {"state": "failed", "device": device, "message": error}}),
                );
            }
        }
    }

    /// The session's ICE restarts after a network change on the phone or the PC (`Restarter::step`), signaled through
    /// the account (whose connection is made again meanwhile).
    fn restart_step(&mut self) {
        let (Some(session), Some(account)) = (self.session.as_mut(), self.account.as_mut()) else {
            return;
        };
        let mut signal = account.session(&session.device, AccountRole::Agent, &session.id);
        session
            .restarter
            .step(&session.peer, &mut signal, &mut Vec::new());
    }

    /// One event of the session; Some(why) when it ends.
    fn on_peer(&mut self, event: PeerEvent) -> Option<String> {
        let session = self.session.as_mut()?;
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
                    })
                    .encode(),
                );
            }
            PeerEvent::Video {
                data,
                time_90khz,
                contiguous,
                codec,
                ..
            } => {
                session.frames += 1;
                session.second_frames += 1;
                session.second_bytes += data.len();
                if !contiguous {
                    session.needs_keyframe = true;
                }
                if is_keyframe(codec, &data) {
                    session.needs_keyframe = false;
                } else if session.needs_keyframe {
                    session.peer.request_keyframe();
                }
                let first = session.frames == 1;
                self.frames.push(
                    Frame {
                        data,
                        codec,
                        time_90khz,
                        after_loss: !contiguous,
                    },
                    120,
                );
                if first {
                    let after = session.started.elapsed().as_millis() as u64;
                    self.emit(json!({"session": {"state": "picture", "after_ms": after}}));
                }
            }
            PeerEvent::Audio { data, time_48khz } => {
                self.audio.push(AudioPacket { data, time_48khz }, 100);
            }
            PeerEvent::Path(path) => {
                session.relayed = path.starts_with("relayed");
                // The relay's place in both languages (the app shows the one of the phone's language).
                let name = queqiao_transport::relay_name(&path).unwrap_or_default();
                let (relay, relay_zh) = (
                    queqiao_core::text::relay_place_for(name, false),
                    queqiao_core::text::relay_place_for(name, true),
                );
                self.emit(json!({"session": {"state": "path", "path": path, "relayed": path.starts_with("relayed"), "relay": relay, "relay_zh": relay_zh}}));
            }
            PeerEvent::Data(bytes) => match Message::decode(&bytes) {
                Some(Message::Pong { id, sent_us }) if id == session.ping_id => {
                    let now = session.started.elapsed().as_micros() as u64;
                    session.rtt_ms = Some(now.saturating_sub(sent_us) as f64 / 1000.0);
                }
                Some(Message::ClipboardText(text)) => self.emit(json!({"clipboard": text})),
                Some(Message::Notice(text)) => self.emit(json!({"notice": text})),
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
                    let sizes: Vec<Value> = sizes.iter().map(|(w, h)| json!([w, h])).collect();
                    self.emit(json!({"screens": {"current": current, "sizes": sizes}}));
                }
                Some(Message::Leave) => return Some(PC_LEFT.to_string()),
                _ => {}
            },
            PeerEvent::Closed(reason) => return Some(reason),
            PeerEvent::PathReport(report) => {
                if let Some(account) = self.account.as_mut() {
                    account
                        .session(&session.device, AccountRole::Agent, &session.id)
                        .report_path(&report);
                }
            }
            event @ (PeerEvent::NetworkChanged
            | PeerEvent::Disconnected
            | PeerEvent::Reconnected
            | PeerEvent::Stalled
            | PeerEvent::Regathered
            | PeerEvent::RestartSdp(_)) => {
                if let Some(account) = self.account.as_mut() {
                    let mut signal =
                        account.session(&session.device, AccountRole::Agent, &session.id);
                    session
                        .restarter
                        .on_event(&event, &session.peer, &mut signal, &mut Vec::new());
                }
            }
            _ => {}
        }
        None
    }

    fn end_session(&mut self, why: &str) {
        if let Some(session) = self.session.take() {
            let seconds = session.started.elapsed().as_secs();
            // Tell the PC at once (as the desktop viewer does), unless it ended the session itself.
            if why != PC_LEFT {
                session.peer.send_data(Message::Leave.encode());
                std::thread::sleep(Duration::from_millis(100));
            }
            drop(session.peer);
            self.frames.clear();
            self.emit(json!({"session": {"state": "ended", "device": session.device, "why": why, "seconds": seconds, "frames": session.frames}}));
        }
    }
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

    #[test]
    fn take_over_and_end_control_are_read_and_earlier_apps_still_connect() {
        assert!(matches!(
            parse(r#"{"connect": {"device": "pc-1", "take_over": true}}"#),
            Some(Request::Connect { device, take_over: true }) if device == "pc-1"
        ));
        // An app of before 2026-11-26 sends no take_over: a plain connect.
        assert!(matches!(
            parse(r#"{"connect": {"device": "pc-1"}}"#),
            Some(Request::Connect { device, take_over: false }) if device == "pc-1"
        ));
        // What the phone decodes in hardware; nothing said, H.264 only.
        assert!(matches!(
            parse(r#"{"decoders": {"hevc": true}}"#),
            Some(Request::Decoders { hevc: true })
        ));
        assert!(matches!(
            parse(r#"{"decoders": {}}"#),
            Some(Request::Decoders { hevc: false })
        ));
        assert!(matches!(
            parse(r#"{"end_control": "pc-1"}"#),
            Some(Request::EndControl(device)) if device == "pc-1"
        ));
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
}
