//! Messages between viewer and agent on the WebRTC data channel (video itself travels as RTP).
//! A compact binary encoding: one tag byte, then little-endian fields. Unknown tags are ignored by the
//! receiver, so newer peers can add messages.

/// Optional first display in the signed account hello. The agent echoes it only
/// when it can handle startup selection. Older peers ignore the extra word.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StartupScreen {
    pub width: u16,
    pub height: u16,
    pub scale: u16,
}

impl StartupScreen {
    pub fn word(self) -> String {
        format!("super={}x{}x{}", self.width, self.height, self.scale)
    }

    pub fn parse(word: &str) -> Option<Self> {
        let mut parts = word.strip_prefix("super=")?.split('x');
        let width = parts.next()?.parse().ok()?;
        let height = parts.next()?.parse().ok()?;
        let scale = parts.next()?.parse().ok()?;
        (parts.next().is_none()
            && (640..=7680).contains(&width)
            && (480..=4320).contains(&height)
            && (100..=500).contains(&scale))
        .then_some(Self {
            width,
            height,
            scale,
        })
    }
}

/// A mouse button.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MouseButton {
    Left,
    Right,
    Middle,
    /// The "back" side button.
    X1,
    /// The "forward" side button.
    X2,
}

/// One input event from the viewer, for the agent to inject.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputEvent {
    /// Absolute pointer position on the remote screen: 0 = left/top edge, 65535 = right/bottom edge.
    MouseMove {
        x: u16,
        y: u16,
    },
    MouseButton {
        button: MouseButton,
        down: bool,
    },
    /// Wheel movement in Windows units (120 = one notch); positive = away from the user / to the right.
    Wheel {
        delta: i16,
        horizontal: bool,
    },
    /// A key by its hardware scancode (set 1), so the remote keyboard layout decides the character.
    Key {
        scancode: u16,
        extended: bool,
        down: bool,
    },
    /// Relative pointer movement in mouse counts (game mouse: games read movement, not positions).
    MouseDelta {
        dx: i16,
        dy: i16,
    },
}

/// Why the controlled PC asks for its Windows password before it shows its screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PasswordReason {
    /// The PC is locked.
    Locked,
    /// Nobody is signed in on it.
    SignedOut,
    /// Locked, and this viewer is not asked (someone helping from another account): the person there unlocks it.
    OnlyTheOwner,
}

/// Everything sent on the data channel.
#[derive(Clone, Debug, PartialEq)]
pub enum Message {
    Input(InputEvent),
    /// Legacy request to switch relays. Still decoded for compatibility, ignored by viewers.
    RecheckRelay(std::net::IpAddr),
    /// Round-trip measurement: the receiver answers with `Pong` carrying the same values.
    Ping {
        id: u32,
        sent_us: u64,
    },
    Pong {
        id: u32,
        sent_us: u64,
    },
    /// Agent -> viewer, one per video frame: how long the agent took from the screen change to sending.
    FrameInfo {
        time_90khz: u64,
        agent_ms: f32,
    },
    /// The sender ends the session (the other side stops at once instead of waiting for a timeout).
    Leave,
    /// The sender's clipboard now holds this text (both directions; at most [`MAX_CLIPBOARD_TEXT`] bytes).
    ClipboardText(String),
    /// Viewer -> agent: text typed on the viewer (a phone's keyboard, in any language), typed on the PC as characters,
    /// whatever its keyboard layout (at most [`MAX_TYPE_TEXT`] bytes).
    TypeText(String),
    /// Viewer -> agent: do something on the controlled PC.
    Command(Command),
    /// Agent -> viewer: something to show the person controlling (e.g. why a command cannot run).
    Notice(String),
    /// Agent -> viewer: the PC's screens (width, height) and which one is shown (at most 16).
    Screens {
        current: u8,
        sizes: Vec<(u16, u16)>,
    },
    /// Agent -> viewer: the pointer's shape on that PC (the session window's cursor takes it).
    PointerShape(PointerShape),
    /// Agent -> viewer: the pointer takes a shape sent before in full again, named by its
    /// [`PointerShape::fingerprint`] (2026-11-28: a drag in a file manager switched between a few shapes 55 times in
    /// 40 s, 9.2 kB each, half a megabyte on the reliable control channel of a mobile link). Only to a viewer whose
    /// hello says "shapes" (it keeps the first [`POINTER_SHAPES_KEPT`] shapes it was sent); earlier viewers drop it.
    PointerShapeAgain(u64),
    /// Agent -> viewer: that PC's pointer is hidden (false; games, videos) or shown again.
    PointerVisible(bool),
    /// Agent -> viewer: the picture and input wait for that PC's Windows password; `tries_left` more tries (0: this
    /// viewer is not asked, or has no tries left).
    PasswordNeeded {
        reason: PasswordReason,
        tries_left: u8,
    },
    /// Viewer -> agent: the password the person typed (only in the encrypted session; Windows checks it there).
    Password(String),
    /// Agent -> viewer: right (picture and input go on) or wrong, `tries_left` more.
    PasswordResult {
        ok: bool,
        tries_left: u8,
    },
    /// Agent -> viewer: the picture's encoder now, for the session card (the user, 2026-11-27: encoding and decoding
    /// on lines of their own): what it makes ("H.265 4:2:0") and whether that PC's GPU makes it. Sent when the encoder
    /// starts and whenever it changes; a viewer before it leaves it out.
    Encoder {
        picture: String,
        gpu: bool,
    },
    /// Agent -> viewer: the resolutions the shown screen offers (largest first, at most 24), the one it has, and the
    /// one it had before this session changed it (`own`; the same as `current` while unchanged). `note`: why its
    /// resolution cannot change (then `sizes` is empty). A viewer before it leaves it out.
    DisplayModes {
        current: (u16, u16),
        own: (u16, u16),
        sizes: Vec<(u16, u16)>,
        note: String,
    },
    /// Agent -> viewer: Super Screen is on (that PC shows a virtual screen of `size`) or off; `note`: why it did not
    /// change (empty when it did). A viewer before it leaves it out.
    SuperScreenState {
        on: bool,
        size: (u16, u16),
        note: String,
    },
    /// Lower bound of the next screen's RTP time, sent just before its SuperScreenState.
    SuperScreenVideoFrom(u64),
    // Drawing on that PC's screen (annotation, 2026-11-28).
    /// Viewer -> agent: drawing on the shown screen of that PC for the person there (help sessions): pen strokes on top
    /// of everything, which clicks and keys pass through. An agent before it drops these, and then never answers with
    /// `AnnotateState`.
    Annotate(Annotation),
    /// Agent -> viewer: the drawing on its screen now: shown with `strokes` strokes (the answer to `On`, to each stroke's
    /// `End` and to `Clear`), or not shown (the answer to `Off`; or it cannot be shown: `note` says why, e.g. Wayland).
    AnnotateState {
        shown: bool,
        strokes: u16,
        note: String,
    },
    /// Agent -> viewer, after each `Screens`: what each of those screens is ([`SCREEN_OWN`], [`SCREEN_ADDED`],
    /// [`SCREEN_VIRTUAL`]; as many as `Screens` has), and how many more virtual screens `Command::AddScreen` may add
    /// now (0: none; that PC cannot, or not now). A viewer before it leaves it out, and an agent before it never sends
    /// it: the viewer then offers no "+" and names every screen as that PC's own (2026-12-03, screen tabs).
    ScreenKinds {
        kinds: Vec<u8>,
        more: u8,
    },
    /// Agent -> viewer, once the channel is open: up to `tracks` more of its screens can be shown at once, each in a
    /// window of its own (`Command::StreamScreen`; 2026-12-03, a screen's tab dragged out of the session window). 0, or
    /// never sent (an agent before it, or a viewer that offered no more video tracks): only the screen shown.
    ScreenStreams {
        tracks: u8,
    },
    /// Viewer -> agent: input in the window showing the screen of video track `track` (`Command::StreamScreen`): a
    /// pointer position there is on that screen (0 to 65535 across it), not the one the session window shows.
    TrackInput {
        track: u8,
        event: InputEvent,
    },
    /// Agent -> viewer: track `track` shows no screen any more (it was taken away, Super Screen came on, its capture or
    /// encoder failed: `reason`); the viewer puts its window's screen back as a tab of the session window.
    StreamEnded {
        track: u8,
        reason: String,
    },
    /// Agent -> viewer, with `Message::Screens` after that PC's screens changed: track `track` shows screen `screen`
    /// as `Message::Screens` counts them now (a screen added or taken away moves the ones after it).
    TrackScreen {
        track: u8,
        screen: u8,
    },
    /// Agent -> viewer: the resolutions the screen of track `track` offers, as `DisplayModes` tells them for the shown
    /// screen (2026-12-04, a screen's own window's control center): when the track starts, and after
    /// `Command::TrackDisplayMode`. A viewer before it leaves it out.
    TrackDisplayModes {
        track: u8,
        current: (u16, u16),
        own: (u16, u16),
        sizes: Vec<(u16, u16)>,
        note: String,
    },
    /// Viewer -> agent: the fingers on the viewer's screen now (a phone's tablet touch mode, 2026-12-03), at most
    /// [`MAX_TOUCH_POINTS`], each at a position on the shown screen as `InputEvent::MouseMove`'s. A finger new in the
    /// list goes down, one still in it moves, one no longer in it goes up; an empty list lifts them all. `cancel`: the
    /// fingers are taken away without effect (the viewer's system took the gesture). While fingers rest the list comes
    /// again unchanged at least every [`TOUCH_AGAIN_MS`]. Sent only to an agent whose `InputKinds` says `touch`.
    Touch {
        points: Vec<TouchPoint>,
        cancel: bool,
    },
    /// Agent -> viewer, once the channel is open: the input this PC takes besides a mouse and keys: touch
    /// (`Message::Touch`) and up to `gamepads` game controllers (`Message::Gamepad`; 0: none). An agent before it never
    /// sends it, and the viewer then sends neither.
    InputKinds {
        touch: bool,
        gamepads: u8,
    },
    /// Viewer -> agent: the viewer's game controller `index` (below [`MAX_GAMEPADS`], as the viewer numbers them) is
    /// in this state now; the agent makes a virtual controller for it with the first.
    Gamepad {
        index: u8,
        state: GamepadState,
    },
    /// Viewer -> agent: the viewer's game controller `index` went (unplugged, switched off): its virtual one goes too.
    GamepadGone(u8),
    /// Viewer -> agent (after the agent's `Recovery(true)`): a frame of the picture after the one at `good_90khz` was
    /// lost, that one the last decoded intact. The viewer holds its picture until a frame made from what it has comes
    /// (`Recovered`) or a keyframe.
    Recover {
        good_90khz: u64,
    },
    /// Both ways, about recovery from a loss without a keyframe (2026-12-04). Viewer -> agent: whether its decoder takes
    /// frames made from a long-term reference after frames it never got (said once the decoder is made, and when that
    /// changes); the agent's encoder keeps such references only then. Agent -> viewer: whether its encoder makes them
    /// now, after a viewer said its decoder takes them (said whenever that changes); the viewer asks for keyframes
    /// otherwise. Programs before them ignore it.
    Recovery(bool),
    /// Agent -> viewer, before the frame itself: the frame at `at_90khz` is made from frames up to the one at
    /// `good_90khz` alone (the answer to `Recover`); the frames between them are not to be decoded.
    Recovered {
        good_90khz: u64,
        at_90khz: u64,
    },
    /// Viewer -> agent: the viewer's Caps Lock is on (true) or off, and that PC's is to be the same (the user,
    /// 2026-12-06: with Caps Lock on at a Windows PC, M typed on the Mac it controlled came as a lowercase m: only the
    /// Caps Lock key itself went, so one already on before the session, or turned over while no window of the viewer
    /// was in front, never reached that PC). Said once the channel is open, when a window of the viewer comes to the
    /// front, and before a key goes down whenever it differs from what was said last; the Caps Lock key still goes as
    /// a key and turns it over on both sides. The agent changes its own only where it differs (never turned over when
    /// it already is). An agent before it drops it (an unknown tag) and goes on as before; later viewers may say more
    /// after its byte.
    CapsLock(bool),
    /// Agent -> viewer, while the viewer's microphone comes (`Command::Microphone`): the programs there recording on
    /// the virtual microphone it plays into (`listening`), and those recording on another microphone (`elsewhere`:
    /// the program and that microphone's name), which do not hear it until they record on the virtual one (opened
    /// before it became the default, they keep theirs: restarted, they take it). A name is empty where that PC's
    /// system does not say who records. Said at once and on each change; both empty when the microphone stops. At most
    /// 8 of each, names cut to 64 bytes (a whole character). A viewer before it drops it (an unknown tag).
    MicrophoneUse {
        listening: Vec<String>,
        elsewhere: Vec<(String, String)>,
    },
}

/// The most programs of each kind in `Message::MicrophoneUse`, and the longest name, in bytes.
pub const MICROPHONE_USE_MOST: usize = 8;
const MICROPHONE_USE_NAME: usize = 64;

/// A name for `Message::MicrophoneUse`: at most its bytes, cut where a character ends.
fn short_name(name: &str) -> &str {
    let mut end = name.len().min(MICROPHONE_USE_NAME);
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    &name[..end]
}

fn put_short_name(out: &mut Vec<u8>, name: &str) {
    let name = short_name(name);
    out.push(name.len() as u8);
    out.extend_from_slice(name.as_bytes());
}

/// A name put by `put_short_name`, from `at` in `bytes`; moves `at` past it.
fn take_short_name(bytes: &[u8], at: &mut usize) -> Option<String> {
    let length = usize::from(*bytes.get(*at)?);
    let name = bytes.get(*at + 1..*at + 1 + length)?;
    *at += 1 + length;
    String::from_utf8(name.to_vec()).ok()
}

/// One finger of `Message::Touch`: its number (the same while it stays down) and where it is on the shown screen
/// (0..=65535 across it, as `InputEvent::MouseMove`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TouchPoint {
    pub id: u8,
    pub x: u16,
    pub y: u16,
}

/// The most fingers in one `Message::Touch` (Windows takes ten at once from a program).
pub const MAX_TOUCH_POINTS: usize = 10;
/// Fingers resting on the viewer's screen are sent again this often (Windows cancels touch contacts left without an
/// update for a while).
pub const TOUCH_AGAIN_MS: u64 = 100;

/// A game controller's state as XInput has it: an Xbox controller's buttons ([`gamepad`] bits), its triggers (0 to
/// 255) and its sticks (-32768 to 32767, positive to the right and up).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GamepadState {
    pub buttons: u16,
    pub left_trigger: u8,
    pub right_trigger: u8,
    pub left_x: i16,
    pub left_y: i16,
    pub right_x: i16,
    pub right_y: i16,
}

/// The most game controllers a viewer plays on one PC (as XInput numbers them).
pub const MAX_GAMEPADS: u8 = 4;

/// `GamepadState::buttons`: XInput's bits.
pub mod gamepad {
    pub const DPAD_UP: u16 = 0x0001;
    pub const DPAD_DOWN: u16 = 0x0002;
    pub const DPAD_LEFT: u16 = 0x0004;
    pub const DPAD_RIGHT: u16 = 0x0008;
    pub const START: u16 = 0x0010;
    pub const BACK: u16 = 0x0020;
    pub const LEFT_THUMB: u16 = 0x0040;
    pub const RIGHT_THUMB: u16 = 0x0080;
    pub const LEFT_SHOULDER: u16 = 0x0100;
    pub const RIGHT_SHOULDER: u16 = 0x0200;
    /// The Xbox (guide) button.
    pub const GUIDE: u16 = 0x0400;
    pub const A: u16 = 0x1000;
    pub const B: u16 = 0x2000;
    pub const X: u16 = 0x4000;
    pub const Y: u16 = 0x8000;
}

/// `Message::ScreenKinds`: one of that PC's own screens (a monitor, a laptop's panel).
pub const SCREEN_OWN: u8 = 0;
/// `Message::ScreenKinds`: a virtual screen added by this session beside that PC's own (`Command::AddScreen`); the
/// viewer may take it away again (`Command::RemoveScreen`). It goes when the session ends.
pub const SCREEN_ADDED: u8 = 1;
/// `Message::ScreenKinds`: Queqiao's virtual screen standing in for that PC's own (Super Screen, or no screen on there).
pub const SCREEN_VIRTUAL: u8 = 2;
/// The most virtual screens a session adds beside that PC's own (Queqiao's display driver holds four monitors; one is
/// Super Screen's).
pub const MAX_ADDED_SCREENS: u8 = 3;
/// The most screens shown in windows of their own beside the session window's (`Command::StreamScreen`): the viewer
/// offers this many video tracks besides the picture's.
pub const MAX_SCREEN_STREAMS: u8 = 3;

/// One step of drawing on that PC's screen (`Message::Annotate`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Annotation {
    /// Drawing mode is on: the drawing's window goes up over that screen (empty).
    On,
    /// A new stroke in `colour` (0xRRGGBB), `width` thick in pixels of a 1080-line screen (the agent scales it to its
    /// screen's short side, so a stroke looks as thick on any screen; 1 to [`MAX_STROKE_WIDTH`]).
    Begin { colour: u32, width: u8 },
    /// The stroke goes on to here: 0..=65535 across the shown screen, as `InputEvent::MouseMove`.
    Point { x: u16, y: u16 },
    /// The stroke is finished.
    End,
    /// Every stroke taken away (drawing mode stays on).
    Clear,
    /// Drawing mode is off: the strokes and their window go.
    Off,
}

/// The thickest stroke, in pixels of a 1080-line screen.
pub const MAX_STROKE_WIDTH: u8 = 64;

/// The longest password sent (UTF-8 bytes).
pub const MAX_PASSWORD: usize = 256;

/// A pointer shape as Windows gives it, rows tightly packed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PointerShape {
    pub kind: PointerKind,
    /// The pointer's size in pixels (at most [`MAX_POINTER`] each way).
    pub width: u16,
    pub height: u16,
    /// Where the pointer points, inside it.
    pub hot_x: u16,
    pub hot_y: u16,
    /// Monochrome: the AND mask's rows, then the XOR mask's (1 bit per pixel, `(width + 7) / 8` bytes per row);
    /// colour and masked colour: `width * 4` bytes per row, B, G, R, A.
    pub data: Vec<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PointerKind {
    Monochrome,
    /// Alpha blended.
    Color,
    /// Alpha 0xFF: the pixel is XORed with the screen; 0: it replaces it.
    MaskedColor,
}

/// The largest pointer shape sent, each way.
pub const MAX_POINTER: u16 = 256;

/// How many different pointer shapes a session's viewer keeps for [`Message::PointerShapeAgain`]: the first this many
/// sent in full (both sides count the same way, so the agent knows which ones the viewer has; later ones always go in
/// full). At most 256 x 256 x 4 bytes each.
pub const POINTER_SHAPES_KEPT: usize = 64;

impl PointerShape {
    /// The shape's fingerprint (64-bit FNV-1a over its kind, size, hot spot and pixels): the name both sides give it
    /// for [`Message::PointerShapeAgain`].
    pub fn fingerprint(&self) -> u64 {
        let kind = match self.kind {
            PointerKind::Monochrome => 0u8,
            PointerKind::Color => 1,
            PointerKind::MaskedColor => 2,
        };
        let head = [self.width, self.height, self.hot_x, self.hot_y]
            .into_iter()
            .flat_map(u16::to_le_bytes);
        std::iter::once(kind)
            .chain(head)
            .chain(self.data.iter().copied())
            .fold(0xCBF2_9CE4_8422_2325u64, |hash, byte| {
                (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01B3)
            })
    }

    /// How many bytes `data` holds for this kind and size.
    pub fn expected_len(kind: PointerKind, width: u16, height: u16) -> usize {
        let (width, height) = (usize::from(width), usize::from(height));
        match kind {
            PointerKind::Monochrome => width.div_ceil(8) * height * 2,
            PointerKind::Color | PointerKind::MaskedColor => width * height * 4,
        }
    }

    /// Within the limits, the hot spot inside, `data` the right length.
    pub fn is_valid(&self) -> bool {
        (1..=MAX_POINTER).contains(&self.width)
            && (1..=MAX_POINTER).contains(&self.height)
            && self.hot_x < self.width
            && self.hot_y < self.height
            && self.data.len() == Self::expected_len(self.kind, self.width, self.height)
    }

    /// The shape as straight (not premultiplied) ARGB pixels, `0xAARRGGBB`, rows top-down: what Android's
    /// `Bitmap.createBitmap(int[], …, ARGB_8888)` and the like take (the phone apps draw that PC's pointer with it).
    /// Pixels that Windows inverts (monochrome AND 1 / XOR 1, masked colour with alpha 0xFF) cannot be inverted
    /// there: they are drawn black, as the Linux viewer's cursor does (an I-beam on a light page). None if the shape
    /// is not valid.
    pub fn argb(&self) -> Option<Vec<u32>> {
        if !self.is_valid() {
            return None;
        }
        let (width, height) = (usize::from(self.width), usize::from(self.height));
        Some(
            (0..width * height)
                .map(|at| {
                    let (x, y) = (at % width, at / width);
                    match self.kind {
                        PointerKind::Monochrome => {
                            let row = width.div_ceil(8);
                            let bit = |plane: usize| {
                                self.data[(plane * height + y) * row + x / 8] & (0x80 >> (x % 8))
                                    != 0
                            };
                            match (bit(0), bit(1)) {
                                (false, false) => 0xFF00_0000,
                                (false, true) => 0xFFFF_FFFF,
                                (true, false) => 0,
                                (true, true) => 0xFF00_0000,
                            }
                        }
                        PointerKind::Color | PointerKind::MaskedColor => {
                            let pixel = &self.data[at * 4..at * 4 + 4];
                            let (b, g, r, a) = (
                                u32::from(pixel[0]),
                                u32::from(pixel[1]),
                                u32::from(pixel[2]),
                                u32::from(pixel[3]),
                            );
                            let a = match self.kind {
                                // Alpha 0xFF: XOR with the screen (its colour shown; black XORs to nothing); 0: replaces.
                                PointerKind::MaskedColor if a == 0xFF && (r | g | b) == 0 => 0,
                                PointerKind::MaskedColor => 0xFF,
                                _ => a,
                            };
                            (a << 24) | (r << 16) | (g << 8) | b
                        }
                    }
                })
                .collect(),
        )
    }
}

/// The video codec of a stream.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum VideoCodec {
    #[default]
    H264,
    Av1,
    /// Through the GPU makers' encoders (NVENC, oneVPL, AMF), also 4:4:4 and 10-bit; or Windows' H.265 encoder.
    H265,
}

impl VideoCodec {
    pub fn name(self) -> &'static str {
        match self {
            VideoCodec::H264 => "H.264",
            VideoCodec::Av1 => "AV1",
            VideoCodec::H265 => "H.265",
        }
    }
}

/// The codec the viewer asks for: Automatic (the controlled PC picks), or one of them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CodecPreference {
    #[default]
    Automatic,
    H264,
    Av1,
    H265,
}

/// What H.265 a viewer decodes: the bits of `Command::VideoCodec`'s `can_decode_hevc`.
/// The codecs in which a viewer's decoder takes recovery frames (`Command::VideoCodec`): frames made from a long-term
/// reference after frames it never got (`Message::Recover`).
pub mod recovery {
    pub const H264: u8 = 1;
    pub const H265: u8 = 2;

    /// The bit for a codec (none for AV1).
    pub fn bit(codec: super::VideoCodec) -> u8 {
        match codec {
            super::VideoCodec::H264 => H264,
            super::VideoCodec::H265 => H265,
            super::VideoCodec::Av1 => 0,
        }
    }
}

pub mod hevc {
    /// Main (4:2:0, 8 bits).
    pub const MAIN: u8 = 1;
    /// Main 10 (4:2:0, 10 bits).
    pub const MAIN10: u8 = 2;
    /// 4:4:4, 8 bits (range extensions).
    pub const CHROMA444: u8 = 4;
    /// 4:4:4, 10 bits.
    pub const CHROMA444_10: u8 = 8;
    /// Request native HDR on this output when both ends can deliver HEVC Main 10.
    pub const HDR_PQ: u8 = 16;

    /// The bit for a format.
    pub fn bit(chroma444: bool, ten_bit: bool) -> u8 {
        match (chroma444, ten_bit) {
            (false, false) => MAIN,
            (false, true) => MAIN10,
            (true, false) => CHROMA444,
            (true, true) => CHROMA444_10,
        }
    }

    /// "Main, Main 10, 4:4:4, 4:4:4 10-bit" (or "none").
    pub fn describe(caps: u8) -> String {
        let names: Vec<&str> = [
            (MAIN, "Main"),
            (MAIN10, "Main 10"),
            (CHROMA444, "4:4:4"),
            (CHROMA444_10, "4:4:4 10-bit"),
        ]
        .iter()
        .filter(|(bit, _)| caps & bit != 0)
        .map(|(_, name)| *name)
        .collect();
        if names.is_empty() {
            "none".into()
        } else {
            names.join(", ")
        }
    }
}

/// What the viewer can ask the controlled PC to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    /// Ctrl+Alt+Del (the secure attention sequence: needs the Queqiao service).
    CtrlAltDel,
    /// Lock the PC (Windows' lock screen).
    Lock,
    /// Restart the PC.
    Restart,
    ShutDown,
    /// Send this PC's sound (the default) or stop sending it.
    SoundOn,
    SoundOff,
    /// Darken that PC's monitors while controlled (the person there sees a dark screen; capture does not).
    PrivacyOn,
    PrivacyOff,
    /// Picture settings: frames per second at most (0: as many as the screen shows) and quality.
    Picture {
        fps: u8,
        quality: Quality,
    },
    /// Mute that PC's speakers for the session (its sound still comes to the viewer), or not.
    MuteSpeakers(bool),
    /// When this session ends, put that PC's speakers back as they were before this session muted them (true, also
    /// what an agent does without this command), or leave them muted (false). Only a mute from this session; an agent
    /// before 2026-12-07 does not know it and always puts them back.
    RestoreSpeakersAfter(bool),
    /// The picture's size: its short side at most this many pixels (e.g. 720, 1080), or 0 for the screen's own.
    Resolution(u16),
    /// The shown screen of that PC to this resolution for the session (one of `Message::DisplayModes`' sizes);
    /// 0 x 0: back to its own. Put back when the session ends.
    DisplayMode {
        width: u16,
        height: u16,
    },
    /// Super Screen (Windows): a virtual screen on that PC of this size and refresh rate (0: 60 Hz) and Windows'
    /// scale in percent (0: as Windows recommends), shown instead of that PC's own screens (they go dark); 0 x 0:
    /// back to its own screens. Undone when the session ends.
    SuperScreen {
        width: u16,
        height: u16,
        refresh: u8,
        scale: u16,
    },
    /// Show screen `n` (counted as in `Message::Screens`).
    Screen(u8),
    /// The highest bitrate, kbit/s (instead of a quality preset); 0 goes back to the preset.
    MaxBitrate(u32),
    /// End Queqiao on that PC and start it again (through its service).
    RestartQueqiao,
    /// The viewer's microphone comes (true) or stops: the controlled PC plays it into a virtual microphone.
    Microphone(bool),
    /// While the viewer's microphone comes, the virtual microphone is that PC's default microphone (true, also what an
    /// agent does without this command), so that programs recording on the default hear it, or not (false: only
    /// programs set to the virtual microphone hear it). Said before `Microphone(true)` when false, and when changed;
    /// the default goes back when the microphone stops or the session ends. An agent before 2026-12-07 does not know
    /// it and never changes the default.
    MicrophoneAsDefault(bool),
    /// Lock that PC when this session ends (true), as its own setting may also say.
    LockAfter(bool),
    /// The viewer's app has left the screen (true: a phone's app in the background) or is shown again (false). While
    /// paused that PC makes no pictures (its screen is not encoded or sent); shown again, it sends a keyframe of the
    /// screen at once. Its sound goes on or stops by `SoundOn`/`SoundOff`, as before. Agents before this ignore it
    /// (the picture goes on).
    Pause(bool),
    /// The picture's codec as the viewer wants it, and whether it can decode AV1 (H.264 it always can), what H.265 it
    /// decodes (`hevc` bits; 0 from viewers before H.265), whether it wants 4:4:4 colour and 10 bits (H.265), and in
    /// which codecs its decoder takes recovery frames (`recovery` bits; 0 from viewers before them).
    VideoCodec {
        prefer: CodecPreference,
        can_decode_av1: bool,
        can_decode_hevc: u8,
        chroma444: bool,
        ten_bit: bool,
        recovery: u8,
    },
    /// A virtual screen on that PC beside its own (they stay on, the desktop extends to the right onto it), of this
    /// size (0 x 0: 1920 x 1080) and Windows' scale in percent (0: as Windows recommends); it is shown at once. Taken
    /// away when the session ends. Answered by `Screens` and `ScreenKinds` (or a `Notice` saying why not).
    AddScreen {
        width: u16,
        height: u16,
        scale: u16,
    },
    /// Takes the virtual screen `n` (counted as in `Message::Screens`) away again, if this session added it; the
    /// windows on it go to that PC's other screens. Answered by `Screens` and `ScreenKinds`.
    RemoveScreen(u8),
    /// Shows screen `screen` (counted as in `Message::Screens`) on video track `track` (1 to the agent's
    /// `Message::ScreenStreams`), in a window of its own beside the session window's picture, until `StopStream` or
    /// the session's end. A track showing a screen already shows this one instead. Refused with `StreamEnded`.
    StreamScreen {
        track: u8,
        screen: u8,
    },
    /// Track `track` shows no screen any more (its window went back into the session window).
    StopStream(u8),
    /// The screen of track `track` to this resolution (one of `Message::TrackDisplayModes`' sizes) while it is shown
    /// there; 0 x 0: back to its own. Put back when the track stops or the session ends. An agent before it leaves it
    /// out.
    TrackDisplayMode {
        track: u8,
        width: u16,
        height: u16,
    },
}

/// How the bitrate is spent: fewer bits (slow networks), the size-based amount, or twice that (sharp text).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Quality {
    Smooth,
    Balanced,
    Sharp,
}

impl Quality {
    /// The share of the size-based bitrate the encoder may use at most.
    pub fn bitrate_factor(self) -> f64 {
        match self {
            Quality::Smooth => 0.5,
            Quality::Balanced => 1.0,
            Quality::Sharp => 2.0,
        }
    }
}

/// Super Screen's notes about Queqiao's display driver on Windows (the user, 2026-12-02: a phone was told "Queqiao's
/// display driver is not installed or not running (找不到元素。 (0x80070490))", and nobody knew what to do): what to do,
/// in the person's language (text.rs; the Android app has them too). The Queqiao service sets the driver up again from
/// the package the install kept before it says one of them; Windows' own error goes to its log.
pub const SUPER_DRIVER_MISSING: &str = "Super Screen needs Queqiao's display driver, which is not on that PC: install Queqiao on it again, with the Queqiao service (Windows asks for an administrator's approval).";
pub const SUPER_DRIVER_NOT_STARTED: &str = "Queqiao's display driver did not start on that PC: restart that PC and try again; if it still fails, install Queqiao on it again.";
pub const SUPER_DRIVER_RESTART: &str =
    "Queqiao's display driver was set up again on that PC: restart that PC once, then try again.";

/// The notice a viewer gets when the PC it controls has no screen on (a laptop's lid closed with no monitor plugged
/// in, or a PC with none): the agent shows a virtual screen of Queqiao's display driver instead for the session.
pub const NO_SCREEN_STAND_IN: &str = "That PC has no screen on (a laptop with its lid closed, or no monitor plugged in): Queqiao shows a virtual screen instead during this session.";

/// Clipboard text larger than this (UTF-8 bytes) is not sent in one message.
pub const MAX_CLIPBOARD_TEXT: usize = 256 * 1024;
/// Typed text longer than this (UTF-8 bytes) is not sent in one message.
pub const MAX_TYPE_TEXT: usize = 4096;

const INPUT_MOVE: u8 = 1;
const INPUT_BUTTON: u8 = 2;
const INPUT_WHEEL: u8 = 3;
const INPUT_KEY: u8 = 4;
const INPUT_DELTA: u8 = 5;
const PING: u8 = 20;
const PONG: u8 = 21;
const FRAME_INFO: u8 = 30;
const LEAVE: u8 = 40;
const CLIPBOARD_TEXT: u8 = 50;
const TYPE_TEXT: u8 = 51;
const COMMAND: u8 = 60;
const NOTICE: u8 = 61;
const SCREENS: u8 = 62;
const POINTER_SHAPE: u8 = 63;
const POINTER_VISIBLE: u8 = 64;
const PASSWORD_NEEDED: u8 = 65;
const PASSWORD: u8 = 66;
const PASSWORD_RESULT: u8 = 67;
const ENCODER: u8 = 68;
const DISPLAY_MODES: u8 = 69;
const ANNOTATE: u8 = 70;
const ANNOTATE_STATE: u8 = 71;
const SUPER_SCREEN_STATE: u8 = 72;
const POINTER_SHAPE_AGAIN: u8 = 73;
const SCREEN_KINDS: u8 = 74;
const SCREEN_STREAMS: u8 = 75;
const TRACK_INPUT: u8 = 76;
const STREAM_ENDED: u8 = 77;
const TRACK_SCREEN: u8 = 78;
const TOUCH: u8 = 79;
const INPUT_KINDS: u8 = 80;
const GAMEPAD: u8 = 81;
const GAMEPAD_GONE: u8 = 82;
const TRACK_DISPLAY_MODES: u8 = 83;
const RECOVER: u8 = 84;
const RECOVERY: u8 = 85;
const RECOVERED: u8 = 86;
const CAPS_LOCK: u8 = 87;
const MICROPHONE_USE: u8 = 88;
const RECHECK_RELAY: u8 = 89;
const SUPER_SCREEN_VIDEO_FROM: u8 = 90;

pub const SUPER_ENCODER_FAILED: &str = "The remote PC could not start the video encoder.";
pub const SUPER_CAPTURE_FAILED: &str = "The remote PC could not capture the new screen.";
pub const SUPER_RESTORE_FAILED: &str =
    "The remote PC could not restore the ordinary screen. Reconnect to try again.";

/// Whether an encoded message is an absolute pointer move (`InputEvent::MouseMove`): the agent injects only the last
/// of moves waiting behind each other, without decoding the ones it skips.
/// A screen's resolutions (`Message::DisplayModes`, `Message::TrackDisplayModes`): the one it has, its own, at most
/// 24 sizes, and a note of at most 200 bytes, cut between characters.
fn encode_display_modes(
    out: &mut Vec<u8>,
    current: (u16, u16),
    own: (u16, u16),
    sizes: &[(u16, u16)],
    note: &str,
) {
    for value in [current.0, current.1, own.0, own.1] {
        out.extend_from_slice(&value.to_le_bytes());
    }
    out.push(sizes.len().min(24) as u8);
    for (width, height) in sizes.iter().take(24) {
        out.extend_from_slice(&width.to_le_bytes());
        out.extend_from_slice(&height.to_le_bytes());
    }
    let mut end = note.len().min(200);
    while !note.is_char_boundary(end) {
        end -= 1;
    }
    out.extend_from_slice(&note.as_bytes()[..end]);
}

/// The other way: (current, own, sizes, note).
type DisplayModesParts = ((u16, u16), (u16, u16), Vec<(u16, u16)>, String);

fn decode_display_modes(rest: &[u8]) -> Option<DisplayModesParts> {
    let u16_at = |i: usize| Some(u16::from_le_bytes(rest.get(i..i + 2)?.try_into().ok()?));
    let current = (u16_at(0)?, u16_at(2)?);
    let own = (u16_at(4)?, u16_at(6)?);
    let count = usize::from(*rest.get(8)?);
    let sizes_end = 9 + count * 4;
    if count > 24 || rest.len() < sizes_end || rest.len() - sizes_end > 200 {
        return None;
    }
    let sizes = rest[9..sizes_end]
        .as_chunks::<4>()
        .0
        .iter()
        .map(|pair| {
            (
                u16::from_le_bytes([pair[0], pair[1]]),
                u16::from_le_bytes([pair[2], pair[3]]),
            )
        })
        .collect();
    let note = String::from_utf8(rest[sizes_end..].to_vec()).ok()?;
    Some((current, own, sizes, note))
}

pub fn is_pointer_move(bytes: &[u8]) -> bool {
    bytes.len() == 5 && bytes[0] == INPUT_MOVE
}

/// Whether an encoded message is a relative pointer move (`InputEvent::MouseDelta`, the game mouse).
pub fn is_pointer_delta(bytes: &[u8]) -> bool {
    bytes.len() == 5 && bytes[0] == INPUT_DELTA
}

impl Message {
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(16);
        match *self {
            Message::Input(InputEvent::MouseMove { x, y }) => {
                out.push(INPUT_MOVE);
                out.extend_from_slice(&x.to_le_bytes());
                out.extend_from_slice(&y.to_le_bytes());
            }
            Message::Input(InputEvent::MouseButton { button, down }) => {
                out.extend([INPUT_BUTTON, button as u8, u8::from(down)]);
            }
            Message::Input(InputEvent::MouseDelta { dx, dy }) => {
                out.push(INPUT_DELTA);
                out.extend_from_slice(&dx.to_le_bytes());
                out.extend_from_slice(&dy.to_le_bytes());
            }
            Message::Input(InputEvent::Wheel { delta, horizontal }) => {
                out.push(INPUT_WHEEL);
                out.extend_from_slice(&delta.to_le_bytes());
                out.push(u8::from(horizontal));
            }
            Message::Input(InputEvent::Key {
                scancode,
                extended,
                down,
            }) => {
                out.push(INPUT_KEY);
                out.extend_from_slice(&scancode.to_le_bytes());
                out.extend([u8::from(extended), u8::from(down)]);
            }
            Message::Ping { id, sent_us } | Message::Pong { id, sent_us } => {
                out.push(if matches!(self, Message::Ping { .. }) {
                    PING
                } else {
                    PONG
                });
                out.extend_from_slice(&id.to_le_bytes());
                out.extend_from_slice(&sent_us.to_le_bytes());
            }
            Message::FrameInfo {
                time_90khz,
                agent_ms,
            } => {
                out.push(FRAME_INFO);
                out.extend_from_slice(&time_90khz.to_le_bytes());
                out.extend_from_slice(&agent_ms.to_le_bytes());
            }
            Message::SuperScreenVideoFrom(time) => {
                out.push(SUPER_SCREEN_VIDEO_FROM);
                out.extend(time.to_le_bytes());
            }
            Message::RecheckRelay(ip) => {
                out.push(RECHECK_RELAY);
                out.extend_from_slice(ip.to_string().as_bytes());
            }
            Message::Leave => out.push(LEAVE),
            Message::ClipboardText(ref text) => {
                out.push(CLIPBOARD_TEXT);
                out.extend_from_slice(text.as_bytes());
            }
            Message::TypeText(ref text) => {
                out.push(TYPE_TEXT);
                out.extend_from_slice(text.as_bytes());
            }
            Message::Command(command) => {
                out.push(COMMAND);
                match command {
                    Command::CtrlAltDel => out.push(1),
                    Command::Lock => out.push(2),
                    Command::RestartQueqiao => out.push(13),
                    Command::Microphone(on) => out.extend([15, u8::from(on)]),
                    Command::LockAfter(on) => out.extend([16, u8::from(on)]),
                    Command::Pause(on) => out.extend([19, u8::from(on)]),
                    Command::VideoCodec {
                        prefer,
                        can_decode_av1,
                        can_decode_hevc,
                        chroma444,
                        ten_bit,
                        recovery,
                    } => out.extend([
                        14,
                        match prefer {
                            CodecPreference::Automatic => 0,
                            CodecPreference::H264 => 1,
                            CodecPreference::Av1 => 2,
                            CodecPreference::H265 => 3,
                        },
                        u8::from(can_decode_av1),
                        // Earlier programs read the first three bytes only.
                        can_decode_hevc & 0x1F,
                        // Earlier programs read the first two bits only.
                        u8::from(chroma444) | (u8::from(ten_bit) << 1) | ((recovery & 3) << 2),
                    ]),
                    Command::Restart => out.push(3),
                    Command::ShutDown => out.push(32),
                    Command::SoundOn => out.push(4),
                    Command::SoundOff => out.push(5),
                    Command::PrivacyOn => out.push(6),
                    Command::PrivacyOff => out.push(7),
                    Command::MuteSpeakers(on) => out.extend([9, u8::from(on)]),
                    Command::RestoreSpeakersAfter(on) => out.extend([25, u8::from(on)]),
                    Command::MicrophoneAsDefault(on) => out.extend([26, u8::from(on)]),
                    Command::Resolution(short) => {
                        out.push(10);
                        out.extend_from_slice(&short.to_le_bytes());
                    }
                    Command::Screen(index) => out.extend([11, index]),
                    Command::AddScreen {
                        width,
                        height,
                        scale,
                    } => {
                        out.push(20);
                        out.extend_from_slice(&width.to_le_bytes());
                        out.extend_from_slice(&height.to_le_bytes());
                        out.extend_from_slice(&scale.to_le_bytes());
                    }
                    Command::RemoveScreen(index) => out.extend([21, index]),
                    Command::StreamScreen { track, screen } => out.extend([22, track, screen]),
                    Command::StopStream(track) => out.extend([23, track]),
                    Command::TrackDisplayMode {
                        track,
                        width,
                        height,
                    } => {
                        out.extend([24, track]);
                        out.extend_from_slice(&width.to_le_bytes());
                        out.extend_from_slice(&height.to_le_bytes());
                    }
                    Command::DisplayMode { width, height } => {
                        out.push(17);
                        out.extend_from_slice(&width.to_le_bytes());
                        out.extend_from_slice(&height.to_le_bytes());
                    }
                    Command::SuperScreen {
                        width,
                        height,
                        refresh,
                        scale,
                    } => {
                        out.push(18);
                        out.extend_from_slice(&width.to_le_bytes());
                        out.extend_from_slice(&height.to_le_bytes());
                        out.push(refresh);
                        out.extend_from_slice(&scale.to_le_bytes());
                    }
                    Command::MaxBitrate(kbit) => {
                        out.push(12);
                        out.extend_from_slice(&kbit.to_le_bytes());
                    }
                    Command::Picture { fps, quality } => out.extend([
                        8,
                        fps,
                        match quality {
                            Quality::Smooth => 0,
                            Quality::Balanced => 1,
                            Quality::Sharp => 2,
                        },
                    ]),
                }
            }
            Message::Notice(ref text) => {
                out.push(NOTICE);
                out.extend_from_slice(text.as_bytes());
            }
            Message::Screens { current, ref sizes } => {
                out.extend([SCREENS, current, sizes.len().min(16) as u8]);
                for (width, height) in sizes.iter().take(16) {
                    out.extend_from_slice(&width.to_le_bytes());
                    out.extend_from_slice(&height.to_le_bytes());
                }
            }
            Message::ScreenKinds { ref kinds, more } => {
                out.extend([SCREEN_KINDS, more]);
                out.extend(kinds.iter().take(16));
            }
            Message::ScreenStreams { tracks } => out.extend([SCREEN_STREAMS, tracks]),
            Message::TrackInput { track, event } => {
                out.extend([TRACK_INPUT, track]);
                out.extend(Message::Input(event).encode());
            }
            Message::StreamEnded { track, ref reason } => {
                out.extend([STREAM_ENDED, track]);
                out.extend_from_slice(reason.as_bytes());
            }
            Message::TrackScreen { track, screen } => out.extend([TRACK_SCREEN, track, screen]),
            Message::TrackDisplayModes {
                track,
                current,
                own,
                ref sizes,
                ref note,
            } => {
                out.extend([TRACK_DISPLAY_MODES, track]);
                encode_display_modes(&mut out, current, own, sizes, note);
            }
            Message::Touch { ref points, cancel } => {
                let points = &points[..points.len().min(MAX_TOUCH_POINTS)];
                out.extend([TOUCH, u8::from(cancel), points.len() as u8]);
                for point in points {
                    out.push(point.id);
                    out.extend_from_slice(&point.x.to_le_bytes());
                    out.extend_from_slice(&point.y.to_le_bytes());
                }
            }
            Message::InputKinds { touch, gamepads } => {
                out.extend([INPUT_KINDS, u8::from(touch), gamepads]);
            }
            Message::Gamepad { index, state } => {
                out.extend([GAMEPAD, index]);
                out.extend_from_slice(&state.buttons.to_le_bytes());
                out.extend([state.left_trigger, state.right_trigger]);
                for axis in [state.left_x, state.left_y, state.right_x, state.right_y] {
                    out.extend_from_slice(&axis.to_le_bytes());
                }
            }
            Message::GamepadGone(index) => out.extend([GAMEPAD_GONE, index]),
            Message::Recover { good_90khz } => {
                out.push(RECOVER);
                out.extend_from_slice(&good_90khz.to_le_bytes());
            }
            Message::Recovery(on) => out.extend([RECOVERY, u8::from(on)]),
            Message::CapsLock(on) => out.extend([CAPS_LOCK, u8::from(on)]),
            Message::MicrophoneUse {
                ref listening,
                ref elsewhere,
            } => {
                out.push(MICROPHONE_USE);
                let listening = &listening[..listening.len().min(MICROPHONE_USE_MOST)];
                out.push(listening.len() as u8);
                for program in listening {
                    put_short_name(&mut out, program);
                }
                let elsewhere = &elsewhere[..elsewhere.len().min(MICROPHONE_USE_MOST)];
                out.push(elsewhere.len() as u8);
                for (program, microphone) in elsewhere {
                    put_short_name(&mut out, program);
                    put_short_name(&mut out, microphone);
                }
            }
            Message::Recovered {
                good_90khz,
                at_90khz,
            } => {
                out.push(RECOVERED);
                out.extend_from_slice(&good_90khz.to_le_bytes());
                out.extend_from_slice(&at_90khz.to_le_bytes());
            }
            Message::PointerShape(ref shape) => {
                out.push(POINTER_SHAPE);
                out.push(match shape.kind {
                    PointerKind::Monochrome => 1,
                    PointerKind::Color => 2,
                    PointerKind::MaskedColor => 4,
                });
                for value in [shape.width, shape.height, shape.hot_x, shape.hot_y] {
                    out.extend_from_slice(&value.to_le_bytes());
                }
                out.extend_from_slice(&shape.data);
            }
            Message::PointerVisible(visible) => out.extend([POINTER_VISIBLE, u8::from(visible)]),
            Message::PointerShapeAgain(fingerprint) => {
                out.push(POINTER_SHAPE_AGAIN);
                out.extend_from_slice(&fingerprint.to_le_bytes());
            }
            Message::PasswordNeeded { reason, tries_left } => out.extend([
                PASSWORD_NEEDED,
                match reason {
                    PasswordReason::Locked => 1,
                    PasswordReason::SignedOut => 2,
                    PasswordReason::OnlyTheOwner => 3,
                },
                tries_left,
            ]),
            Message::Password(ref password) => {
                out.push(PASSWORD);
                out.extend_from_slice(password.as_bytes());
            }
            Message::PasswordResult { ok, tries_left } => {
                out.extend([PASSWORD_RESULT, u8::from(ok), tries_left])
            }
            Message::Encoder { ref picture, gpu } => {
                out.extend([ENCODER, u8::from(gpu)]);
                // At most 64 bytes, cut between characters.
                let mut end = picture.len().min(64);
                while !picture.is_char_boundary(end) {
                    end -= 1;
                }
                out.extend_from_slice(&picture.as_bytes()[..end]);
            }
            Message::SuperScreenState { on, size, ref note } => {
                out.extend([SUPER_SCREEN_STATE, u8::from(on)]);
                out.extend_from_slice(&size.0.to_le_bytes());
                out.extend_from_slice(&size.1.to_le_bytes());
                let mut end = note.len().min(200);
                while !note.is_char_boundary(end) {
                    end -= 1;
                }
                out.extend_from_slice(&note.as_bytes()[..end]);
            }
            Message::DisplayModes {
                current,
                own,
                ref sizes,
                ref note,
            } => {
                out.push(DISPLAY_MODES);
                encode_display_modes(&mut out, current, own, sizes, note);
            }
            Message::Annotate(annotation) => {
                out.push(ANNOTATE);
                match annotation {
                    Annotation::On => out.push(1),
                    Annotation::Begin { colour, width } => {
                        let [blue, green, red, _] = colour.to_le_bytes();
                        out.extend([2, red, green, blue, width.clamp(1, MAX_STROKE_WIDTH)]);
                    }
                    Annotation::Point { x, y } => {
                        out.push(3);
                        out.extend_from_slice(&x.to_le_bytes());
                        out.extend_from_slice(&y.to_le_bytes());
                    }
                    Annotation::End => out.push(4),
                    Annotation::Clear => out.push(5),
                    Annotation::Off => out.push(6),
                }
            }
            Message::AnnotateState {
                shown,
                strokes,
                ref note,
            } => {
                out.extend([ANNOTATE_STATE, u8::from(shown)]);
                out.extend_from_slice(&strokes.to_le_bytes());
                // At most 200 bytes, cut between characters.
                let mut end = note.len().min(200);
                while !note.is_char_boundary(end) {
                    end -= 1;
                }
                out.extend_from_slice(&note.as_bytes()[..end]);
            }
        }
        out
    }

    /// `None` for unknown or truncated messages.
    pub fn decode(bytes: &[u8]) -> Option<Message> {
        let (&tag, rest) = bytes.split_first()?;
        let u16_at = |i: usize| Some(u16::from_le_bytes(rest.get(i..i + 2)?.try_into().ok()?));
        let u32_at = |i: usize| Some(u32::from_le_bytes(rest.get(i..i + 4)?.try_into().ok()?));
        let u64_at = |i: usize| Some(u64::from_le_bytes(rest.get(i..i + 8)?.try_into().ok()?));
        let flag = |i: usize| rest.get(i).map(|&b| b != 0);
        Some(match tag {
            INPUT_MOVE => Message::Input(InputEvent::MouseMove {
                x: u16_at(0)?,
                y: u16_at(2)?,
            }),
            INPUT_DELTA => Message::Input(InputEvent::MouseDelta {
                dx: u16_at(0)? as i16,
                dy: u16_at(2)? as i16,
            }),
            INPUT_BUTTON => {
                let button = match rest.first()? {
                    0 => MouseButton::Left,
                    1 => MouseButton::Right,
                    2 => MouseButton::Middle,
                    3 => MouseButton::X1,
                    4 => MouseButton::X2,
                    _ => return None,
                };
                Message::Input(InputEvent::MouseButton {
                    button,
                    down: flag(1)?,
                })
            }
            INPUT_WHEEL => Message::Input(InputEvent::Wheel {
                delta: u16_at(0)? as i16,
                horizontal: flag(2)?,
            }),
            INPUT_KEY => Message::Input(InputEvent::Key {
                scancode: u16_at(0)?,
                extended: flag(2)?,
                down: flag(3)?,
            }),
            SUPER_SCREEN_VIDEO_FROM if rest.len() == 8 => Message::SuperScreenVideoFrom(u64_at(0)?),
            RECHECK_RELAY if rest.len() <= 45 => {
                Message::RecheckRelay(std::str::from_utf8(rest).ok()?.parse().ok()?)
            }
            PING => Message::Ping {
                id: u32_at(0)?,
                sent_us: u64_at(4)?,
            },
            PONG => Message::Pong {
                id: u32_at(0)?,
                sent_us: u64_at(4)?,
            },
            FRAME_INFO => {
                let agent_ms = f32::from_bits(u32_at(8)?);
                // A delay is a finite, non-negative number of milliseconds; anything else (NaN, infinity) would
                // spoil the delay statistics.
                if !agent_ms.is_finite() || agent_ms < 0.0 {
                    return None;
                }
                Message::FrameInfo {
                    time_90khz: u64_at(0)?,
                    agent_ms,
                }
            }
            LEAVE => Message::Leave,
            CLIPBOARD_TEXT => Message::ClipboardText(String::from_utf8(rest.to_vec()).ok()?),
            TYPE_TEXT if rest.len() <= MAX_TYPE_TEXT => {
                Message::TypeText(String::from_utf8(rest.to_vec()).ok()?)
            }
            COMMAND => Message::Command(match rest.first()? {
                1 => Command::CtrlAltDel,
                2 => Command::Lock,
                13 => Command::RestartQueqiao,
                15 => Command::Microphone(match rest.get(1)? {
                    0 => false,
                    1 => true,
                    _ => return None,
                }),
                16 => Command::LockAfter(match rest.get(1)? {
                    0 => false,
                    1 => true,
                    _ => return None,
                }),
                19 => Command::Pause(match rest.get(1)? {
                    0 => false,
                    1 => true,
                    _ => return None,
                }),
                25 => Command::RestoreSpeakersAfter(match rest.get(1)? {
                    0 => false,
                    1 => true,
                    _ => return None,
                }),
                26 => Command::MicrophoneAsDefault(match rest.get(1)? {
                    0 => false,
                    1 => true,
                    _ => return None,
                }),
                14 => Command::VideoCodec {
                    prefer: match rest.get(1)? {
                        0 => CodecPreference::Automatic,
                        1 => CodecPreference::H264,
                        2 => CodecPreference::Av1,
                        3 => CodecPreference::H265,
                        _ => return None,
                    },
                    can_decode_av1: match rest.get(2)? {
                        0 => false,
                        1 => true,
                        _ => return None,
                    },
                    // Not there from viewers before H.265.
                    can_decode_hevc: rest.get(3).copied().unwrap_or(0) & 0x1F,
                    chroma444: rest.get(4).is_some_and(|flags| flags & 1 != 0),
                    ten_bit: rest.get(4).is_some_and(|flags| flags & 2 != 0),
                    recovery: rest.get(4).map_or(0, |flags| (flags >> 2) & 3),
                },
                3 => Command::Restart,
                32 => Command::ShutDown,
                4 => Command::SoundOn,
                5 => Command::SoundOff,
                6 => Command::PrivacyOn,
                7 => Command::PrivacyOff,
                10 => Command::Resolution(u16::from_le_bytes(rest.get(1..3)?.try_into().ok()?)),
                11 => Command::Screen(*rest.get(1)?),
                20 => Command::AddScreen {
                    width: u16::from_le_bytes(rest.get(1..3)?.try_into().ok()?),
                    height: u16::from_le_bytes(rest.get(3..5)?.try_into().ok()?),
                    scale: u16::from_le_bytes(rest.get(5..7)?.try_into().ok()?),
                },
                21 => Command::RemoveScreen(*rest.get(1)?),
                22 => Command::StreamScreen {
                    track: *rest.get(1)?,
                    screen: *rest.get(2)?,
                },
                23 => Command::StopStream(*rest.get(1)?),
                24 => Command::TrackDisplayMode {
                    track: *rest.get(1)?,
                    width: u16::from_le_bytes(rest.get(2..4)?.try_into().ok()?),
                    height: u16::from_le_bytes(rest.get(4..6)?.try_into().ok()?),
                },
                17 => Command::DisplayMode {
                    width: u16::from_le_bytes(rest.get(1..3)?.try_into().ok()?),
                    height: u16::from_le_bytes(rest.get(3..5)?.try_into().ok()?),
                },
                18 => Command::SuperScreen {
                    width: u16::from_le_bytes(rest.get(1..3)?.try_into().ok()?),
                    height: u16::from_le_bytes(rest.get(3..5)?.try_into().ok()?),
                    refresh: *rest.get(5)?,
                    scale: u16::from_le_bytes(rest.get(6..8)?.try_into().ok()?),
                },
                12 => Command::MaxBitrate(u32::from_le_bytes(rest.get(1..5)?.try_into().ok()?)),
                9 => Command::MuteSpeakers(match rest.get(1)? {
                    0 => false,
                    1 => true,
                    _ => return None,
                }),
                8 => Command::Picture {
                    fps: *rest.get(1)?,
                    quality: match rest.get(2)? {
                        0 => Quality::Smooth,
                        1 => Quality::Balanced,
                        2 => Quality::Sharp,
                        _ => return None,
                    },
                },
                _ => return None,
            }),
            NOTICE => Message::Notice(String::from_utf8(rest.to_vec()).ok()?),
            SCREENS => {
                let (&current, rest) = rest.split_first()?;
                let (&count, sizes) = rest.split_first()?;
                if count > 16 || sizes.len() != usize::from(count) * 4 {
                    return None;
                }
                let sizes = sizes
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|pair| {
                        (
                            u16::from_le_bytes([pair[0], pair[1]]),
                            u16::from_le_bytes([pair[2], pair[3]]),
                        )
                    })
                    .collect();
                Message::Screens { current, sizes }
            }
            POINTER_SHAPE => {
                let kind = match rest.first()? {
                    1 => PointerKind::Monochrome,
                    2 => PointerKind::Color,
                    4 => PointerKind::MaskedColor,
                    _ => return None,
                };
                let at =
                    |i: usize| Some(u16::from_le_bytes(rest.get(1 + i..3 + i)?.try_into().ok()?));
                let shape = PointerShape {
                    kind,
                    width: at(0)?,
                    height: at(2)?,
                    hot_x: at(4)?,
                    hot_y: at(6)?,
                    data: rest.get(9..)?.to_vec(),
                };
                if !shape.is_valid() {
                    return None;
                }
                Message::PointerShape(shape)
            }
            POINTER_VISIBLE => Message::PointerVisible(match rest {
                [0] => false,
                [1] => true,
                _ => return None,
            }),
            POINTER_SHAPE_AGAIN => {
                Message::PointerShapeAgain(u64::from_le_bytes(rest.try_into().ok()?))
            }
            SCREEN_STREAMS => Message::ScreenStreams {
                tracks: *rest.first()?,
            },
            TRACK_INPUT => {
                let (&track, event) = rest.split_first()?;
                // Only an input event inside (never decoded further: one nested in another and so on would recurse
                // as deep as the message is long).
                if !matches!(
                    event.first(),
                    Some(&(INPUT_MOVE | INPUT_BUTTON | INPUT_WHEEL | INPUT_KEY | INPUT_DELTA))
                ) {
                    return None;
                }
                match Message::decode(event)? {
                    Message::Input(event) => Message::TrackInput { track, event },
                    _ => return None,
                }
            }
            TRACK_SCREEN => Message::TrackScreen {
                track: *rest.first()?,
                screen: *rest.get(1)?,
            },
            TOUCH => {
                let [cancel @ (0 | 1), count, points @ ..] = rest else {
                    return None;
                };
                let count = usize::from(*count);
                if count > MAX_TOUCH_POINTS || points.len() != count * 5 {
                    return None;
                }
                Message::Touch {
                    points: points
                        .as_chunks::<5>()
                        .0
                        .iter()
                        .map(|point| TouchPoint {
                            id: point[0],
                            x: u16::from_le_bytes([point[1], point[2]]),
                            y: u16::from_le_bytes([point[3], point[4]]),
                        })
                        .collect(),
                    cancel: *cancel == 1,
                }
            }
            // Later agents may set more bits, and say more after these two bytes.
            INPUT_KINDS => match rest {
                [kinds, gamepads, ..] => Message::InputKinds {
                    touch: kinds & 1 != 0,
                    gamepads: *gamepads,
                },
                _ => return None,
            },
            GAMEPAD if rest.len() == 13 && rest[0] < MAX_GAMEPADS => {
                let i16_at = |i: usize| u16_at(i).map(|v| v as i16);
                Message::Gamepad {
                    index: rest[0],
                    state: GamepadState {
                        buttons: u16_at(1)?,
                        left_trigger: rest[3],
                        right_trigger: rest[4],
                        left_x: i16_at(5)?,
                        left_y: i16_at(7)?,
                        right_x: i16_at(9)?,
                        right_y: i16_at(11)?,
                    },
                }
            }
            GAMEPAD_GONE => match rest {
                [index] if *index < MAX_GAMEPADS => Message::GamepadGone(*index),
                _ => return None,
            },
            RECOVER if rest.len() == 8 => Message::Recover {
                good_90khz: u64_at(0)?,
            },
            RECOVERY => match rest {
                [on @ (0 | 1)] => Message::Recovery(*on == 1),
                _ => return None,
            },
            // Later agents may say more after it.
            MICROPHONE_USE => {
                let count = |at: &mut usize| -> Option<usize> {
                    let n = usize::from(*rest.get(*at)?);
                    *at += 1;
                    (n <= MICROPHONE_USE_MOST).then_some(n)
                };
                let mut at = 0;
                let mut listening = Vec::new();
                for _ in 0..count(&mut at)? {
                    listening.push(take_short_name(rest, &mut at)?);
                }
                let mut elsewhere = Vec::new();
                for _ in 0..count(&mut at)? {
                    let program = take_short_name(rest, &mut at)?;
                    elsewhere.push((program, take_short_name(rest, &mut at)?));
                }
                Message::MicrophoneUse {
                    listening,
                    elsewhere,
                }
            }
            // Later viewers may say more after this byte (another lock key, say).
            CAPS_LOCK => match rest {
                [on @ (0 | 1), ..] => Message::CapsLock(*on == 1),
                _ => return None,
            },
            RECOVERED if rest.len() == 16 => {
                let (good_90khz, at_90khz) = (u64_at(0)?, u64_at(8)?);
                if at_90khz <= good_90khz {
                    return None;
                }
                Message::Recovered {
                    good_90khz,
                    at_90khz,
                }
            }
            STREAM_ENDED => {
                let (&track, reason) = rest.split_first()?;
                Message::StreamEnded {
                    track,
                    reason: String::from_utf8(reason.to_vec()).ok()?,
                }
            }
            SCREEN_KINDS => {
                let (&more, kinds) = rest.split_first()?;
                if kinds.len() > 16 {
                    return None;
                }
                Message::ScreenKinds {
                    kinds: kinds.to_vec(),
                    more,
                }
            }
            PASSWORD_NEEDED => match rest {
                [reason, tries_left] => Message::PasswordNeeded {
                    reason: match reason {
                        1 => PasswordReason::Locked,
                        2 => PasswordReason::SignedOut,
                        3 => PasswordReason::OnlyTheOwner,
                        _ => return None,
                    },
                    tries_left: *tries_left,
                },
                _ => return None,
            },
            PASSWORD if rest.len() <= MAX_PASSWORD => {
                Message::Password(String::from_utf8(rest.to_vec()).ok()?)
            }
            PASSWORD_RESULT => match rest {
                [ok @ (0 | 1), tries_left] => Message::PasswordResult {
                    ok: *ok == 1,
                    tries_left: *tries_left,
                },
                _ => return None,
            },
            ENCODER => match rest {
                [gpu @ (0 | 1), picture @ ..] if picture.len() <= 64 => Message::Encoder {
                    picture: String::from_utf8(picture.to_vec()).ok()?,
                    gpu: *gpu == 1,
                },
                _ => return None,
            },
            SUPER_SCREEN_STATE => {
                let on = match rest.first()? {
                    0 => false,
                    1 => true,
                    _ => return None,
                };
                let size = (u16_at(1)?, u16_at(3)?);
                let note = rest.get(5..)?;
                if note.len() > 200 {
                    return None;
                }
                Message::SuperScreenState {
                    on,
                    size,
                    note: String::from_utf8(note.to_vec()).ok()?,
                }
            }
            DISPLAY_MODES => {
                let (current, own, sizes, note) = decode_display_modes(rest)?;
                Message::DisplayModes {
                    current,
                    own,
                    sizes,
                    note,
                }
            }
            TRACK_DISPLAY_MODES => {
                let (&track, rest) = rest.split_first()?;
                let (current, own, sizes, note) = decode_display_modes(rest)?;
                Message::TrackDisplayModes {
                    track,
                    current,
                    own,
                    sizes,
                    note,
                }
            }
            ANNOTATE => Message::Annotate(match rest {
                [1] => Annotation::On,
                [2, red, green, blue, width @ 1..=MAX_STROKE_WIDTH] => Annotation::Begin {
                    colour: u32::from_le_bytes([*blue, *green, *red, 0]),
                    width: *width,
                },
                [3, x0, x1, y0, y1] => Annotation::Point {
                    x: u16::from_le_bytes([*x0, *x1]),
                    y: u16::from_le_bytes([*y0, *y1]),
                },
                [4] => Annotation::End,
                [5] => Annotation::Clear,
                [6] => Annotation::Off,
                _ => return None,
            }),
            ANNOTATE_STATE => match rest {
                [shown @ (0 | 1), low, high, note @ ..] if note.len() <= 200 => {
                    Message::AnnotateState {
                        shown: *shown == 1,
                        strokes: u16::from_le_bytes([*low, *high]),
                        note: String::from_utf8(note.to_vec()).ok()?,
                    }
                }
                _ => return None,
            },
            _ => return None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pointer_moves_are_told_by_their_bytes() {
        let at = Message::Input(InputEvent::MouseMove { x: 1, y: 65535 }).encode();
        let by = Message::Input(InputEvent::MouseDelta { dx: -3, dy: 4 }).encode();
        let click = Message::Input(InputEvent::MouseButton {
            button: MouseButton::Left,
            down: true,
        })
        .encode();
        assert!(is_pointer_move(&at) && !is_pointer_delta(&at));
        assert!(is_pointer_delta(&by) && !is_pointer_move(&by));
        assert!(!is_pointer_move(&click) && !is_pointer_delta(&click));
        assert!(!is_pointer_move(&[]) && !is_pointer_move(&at[..4]));
    }

    #[test]
    fn touch_and_controllers_round_trip_and_bad_ones_are_refused() {
        let fingers = |n: u8| {
            (0..n)
                .map(|id| TouchPoint {
                    id,
                    x: 1000 * u16::from(id),
                    y: 65535 - u16::from(id),
                })
                .collect::<Vec<_>>()
        };
        for message in [
            Message::Touch {
                points: fingers(2),
                cancel: false,
            },
            Message::Touch {
                points: Vec::new(),
                cancel: true,
            },
            Message::Touch {
                points: fingers(MAX_TOUCH_POINTS as u8),
                cancel: false,
            },
            Message::InputKinds {
                touch: true,
                gamepads: MAX_GAMEPADS,
            },
            Message::Gamepad {
                index: 3,
                state: GamepadState {
                    buttons: gamepad::A | gamepad::DPAD_LEFT | gamepad::Y,
                    left_trigger: 255,
                    right_trigger: 1,
                    left_x: -32768,
                    left_y: 32767,
                    right_x: -1,
                    right_y: 0,
                },
            },
            Message::GamepadGone(0),
            Message::Recover {
                good_90khz: 1 << 33,
            },
            Message::Recovery(true),
            Message::Recovery(false),
            Message::Recovered {
                good_90khz: 3_000,
                at_90khz: 4_500,
            },
        ] {
            assert_eq!(Message::decode(&message.encode()), Some(message));
        }
        // A recovery frame before the frame it is made from, a cut message, a flag that is not one.
        assert_eq!(
            Message::decode(
                &Message::Recovered {
                    good_90khz: 4_500,
                    at_90khz: 4_500
                }
                .encode()
            ),
            None
        );
        assert_eq!(Message::decode(&[RECOVER, 1, 2, 3]), None);
        assert_eq!(Message::decode(&[RECOVERY, 2]), None);
        // More fingers than that are not sent.
        let many = Message::Touch {
            points: fingers(12),
            cancel: false,
        };
        assert_eq!(
            Message::decode(&many.encode()),
            Some(Message::Touch {
                points: fingers(MAX_TOUCH_POINTS as u8),
                cancel: false
            })
        );
        // A count that does not match the fingers, too many, a controller past the fourth.
        assert_eq!(Message::decode(&[TOUCH, 0, 2, 1, 0, 0, 0, 0]), None);
        assert_eq!(Message::decode(&[TOUCH, 2, 0]), None);
        let mut eleven = vec![TOUCH, 0, 11];
        eleven.extend([0; 55]);
        assert_eq!(Message::decode(&eleven), None);
        assert_eq!(Message::decode(&[GAMEPAD_GONE, MAX_GAMEPADS]), None);
        let mut fifth = Message::Gamepad {
            index: 0,
            state: GamepadState::default(),
        }
        .encode();
        fifth[1] = MAX_GAMEPADS;
        assert_eq!(Message::decode(&fifth), None);
        // A later agent's longer InputKinds is read for what this one knows.
        assert_eq!(
            Message::decode(&[INPUT_KINDS, 3, 2, 9, 9]),
            Some(Message::InputKinds {
                touch: true,
                gamepads: 2
            })
        );
    }

    #[test]
    fn password_messages_round_trip_and_long_ones_are_refused() {
        for message in [
            Message::PasswordNeeded {
                reason: PasswordReason::Locked,
                tries_left: 5,
            },
            Message::PasswordNeeded {
                reason: PasswordReason::OnlyTheOwner,
                tries_left: 0,
            },
            Message::Password("pässwörd 1".into()),
            Message::PasswordResult {
                ok: false,
                tries_left: 3,
            },
            Message::Encoder {
                picture: "H.265 4:2:0".into(),
                gpu: true,
            },
        ] {
            assert_eq!(Message::decode(&message.encode()), Some(message));
        }
        let long = Message::Password("x".repeat(MAX_PASSWORD + 1)).encode();
        assert_eq!(Message::decode(&long), None);
        assert_eq!(Message::decode(&[PASSWORD_NEEDED, 9, 1]), None);
        assert_eq!(Message::decode(&[PASSWORD_RESULT, 2, 1]), None);
    }

    #[test]
    fn pointer_shapes_round_trip_and_bad_ones_are_refused() {
        let shapes = [
            PointerShape {
                kind: PointerKind::Monochrome,
                width: 32,
                height: 32,
                hot_x: 0,
                hot_y: 0,
                data: vec![0xAA; 4 * 32 * 2],
            },
            PointerShape {
                kind: PointerKind::Color,
                width: 48,
                height: 48,
                hot_x: 10,
                hot_y: 20,
                data: vec![7; 48 * 48 * 4],
            },
            PointerShape {
                kind: PointerKind::MaskedColor,
                width: 17,
                height: 5,
                hot_x: 16,
                hot_y: 4,
                data: vec![1; 17 * 5 * 4],
            },
        ];
        for shape in shapes {
            let message = Message::PointerShape(shape.clone());
            assert_eq!(Message::decode(&message.encode()), Some(message.clone()));
            // One byte short or long, the hot spot outside, too large: refused.
            let bytes = message.encode();
            assert_eq!(Message::decode(&bytes[..bytes.len() - 1]), None);
            let mut longer = bytes.clone();
            longer.push(0);
            assert_eq!(Message::decode(&longer), None);
            let outside = PointerShape {
                hot_x: shape.width,
                ..shape.clone()
            };
            assert_eq!(
                Message::decode(&Message::PointerShape(outside).encode()),
                None
            );
        }
        let huge = PointerShape {
            kind: PointerKind::Color,
            width: MAX_POINTER + 1,
            height: 1,
            hot_x: 0,
            hot_y: 0,
            data: vec![0; (usize::from(MAX_POINTER) + 1) * 4],
        };
        assert_eq!(Message::decode(&Message::PointerShape(huge).encode()), None);
        for visible in [false, true] {
            let message = Message::PointerVisible(visible);
            assert_eq!(Message::decode(&message.encode()), Some(message));
        }
        assert_eq!(Message::decode(&[POINTER_VISIBLE, 2]), None);
        // A shape named again by its fingerprint: 8 bytes, no more, no less.
        let again = Message::PointerShapeAgain(0x0123_4567_89AB_CDEF);
        assert_eq!(again.encode().len(), 9);
        assert_eq!(Message::decode(&again.encode()), Some(again));
        assert_eq!(Message::decode(&[POINTER_SHAPE_AGAIN, 1, 2, 3]), None);
    }

    #[test]
    fn a_pointer_shape_becomes_straight_argb_pixels() {
        // Colour: B, G, R, A in, 0xAARRGGBB out, not premultiplied.
        let colour = PointerShape {
            kind: PointerKind::Color,
            width: 2,
            height: 1,
            hot_x: 0,
            hot_y: 0,
            data: vec![0x30, 0x20, 0x10, 0x80, 0, 0, 0, 0],
        };
        assert_eq!(colour.argb(), Some(vec![0x8010_2030, 0]));
        // Monochrome 2 x 2 (AND rows, then XOR rows, one byte each): black, white, see-through, inverted (black).
        let mono = PointerShape {
            kind: PointerKind::Monochrome,
            width: 2,
            height: 2,
            hot_x: 1,
            hot_y: 1,
            data: vec![0b0000_0000, 0b1100_0000, 0b0100_0000, 0b0100_0000],
        };
        assert_eq!(
            mono.argb(),
            Some(vec![0xFF00_0000, 0xFFFF_FFFF, 0, 0xFF00_0000])
        );
        // Masked colour: alpha 0 replaces (opaque), alpha 0xFF black XORs to nothing (see-through).
        let masked = PointerShape {
            kind: PointerKind::MaskedColor,
            width: 2,
            height: 1,
            hot_x: 0,
            hot_y: 0,
            data: vec![0xFF, 0xFF, 0xFF, 0, 0, 0, 0, 0xFF],
        };
        assert_eq!(masked.argb(), Some(vec![0xFFFF_FFFF, 0]));
        // Not valid: nothing.
        let wrong = PointerShape {
            data: vec![0; 3],
            ..colour
        };
        assert_eq!(wrong.argb(), None);
    }

    #[test]
    fn a_pointer_shape_fingerprint_names_its_kind_size_hot_spot_and_pixels() {
        let shape = PointerShape {
            kind: PointerKind::Color,
            width: 2,
            height: 1,
            hot_x: 0,
            hot_y: 0,
            data: vec![1, 2, 3, 4, 5, 6, 7, 8],
        };
        let same = shape.clone();
        assert_eq!(shape.fingerprint(), same.fingerprint());
        // Any difference gives another name.
        let mut pixel = shape.clone();
        pixel.data[7] = 9;
        let mut hot = shape.clone();
        hot.hot_x = 1;
        let mut kind = shape.clone();
        kind.kind = PointerKind::MaskedColor;
        for other in [pixel, hot, kind] {
            assert_ne!(other.fingerprint(), shape.fingerprint());
        }
    }

    #[test]
    fn track_input_holds_only_an_input_event() {
        // Nested as deep as a message may be long: refused at once, never decoded down.
        let wheel = Message::Input(InputEvent::Wheel {
            delta: 120,
            horizontal: false,
        })
        .encode();
        let nested: Vec<u8> = std::iter::repeat_n([TRACK_INPUT, 1], 100_000)
            .flatten()
            .chain(wheel.iter().copied())
            .collect();
        assert_eq!(Message::decode(&nested), None);
        let ping = Message::Ping { id: 1, sent_us: 2 }.encode();
        assert_eq!(
            Message::decode(&[&[TRACK_INPUT, 1][..], &ping].concat()),
            None
        );
        assert_eq!(
            Message::decode(&[&[TRACK_INPUT, 1][..], &wheel].concat()),
            Some(Message::TrackInput {
                track: 1,
                event: InputEvent::Wheel {
                    delta: 120,
                    horizontal: false,
                },
            })
        );
    }

    #[test]
    fn every_message_round_trips() {
        let messages = [
            Message::Input(InputEvent::MouseMove { x: 0, y: 65535 }),
            Message::Input(InputEvent::MouseDelta { dx: -40, dy: 32767 }),
            Message::Input(InputEvent::MouseButton {
                button: MouseButton::X2,
                down: true,
            }),
            Message::Input(InputEvent::Wheel {
                delta: -240,
                horizontal: true,
            }),
            Message::Input(InputEvent::Key {
                scancode: 0x1D,
                extended: true,
                down: false,
            }),
            Message::Ping {
                id: 7,
                sent_us: u64::MAX,
            },
            Message::Pong { id: 7, sent_us: 1 },
            Message::FrameInfo {
                time_90khz: 1 << 40,
                agent_ms: 3.25,
            },
            Message::Leave,
            Message::ClipboardText("copied text, ä 中文".into()),
            Message::TypeText("typed 中文, émoji 🙂\n".into()),
            Message::Command(Command::Lock),
            Message::Command(Command::RestartQueqiao),
            Message::Command(Command::Microphone(true)),
            Message::Command(Command::Microphone(false)),
            Message::Command(Command::LockAfter(true)),
            Message::Command(Command::RestoreSpeakersAfter(true)),
            Message::Command(Command::RestoreSpeakersAfter(false)),
            Message::Command(Command::MicrophoneAsDefault(true)),
            Message::Command(Command::MicrophoneAsDefault(false)),
            Message::Command(Command::Pause(true)),
            Message::Command(Command::Pause(false)),
            Message::Command(Command::DisplayMode {
                width: 2560,
                height: 1440,
            }),
            Message::Command(Command::DisplayMode {
                width: 0,
                height: 0,
            }),
            Message::Command(Command::SuperScreen {
                width: 3840,
                height: 2160,
                refresh: 60,
                scale: 200,
            }),
            Message::Command(Command::SuperScreen {
                width: 0,
                height: 0,
                refresh: 0,
                scale: 0,
            }),
            Message::SuperScreenVideoFrom(4_294_967_299),
            Message::SuperScreenState {
                on: true,
                size: (3840, 2160),
                note: String::new(),
            },
            Message::SuperScreenState {
                on: false,
                size: (0, 0),
                note: "Queqiao's display driver is not installed".into(),
            },
            Message::DisplayModes {
                current: (1920, 1080),
                own: (2560, 1440),
                sizes: vec![(2560, 1440), (1920, 1080), (1280, 720)],
                note: String::new(),
            },
            Message::DisplayModes {
                current: (1920, 1080),
                own: (1920, 1080),
                sizes: Vec::new(),
                note: "not on Wayland yet".into(),
            },
            Message::Command(Command::LockAfter(false)),
            Message::Command(Command::VideoCodec {
                prefer: CodecPreference::Av1,
                can_decode_av1: true,
                can_decode_hevc: 0,
                chroma444: false,
                ten_bit: false,
                recovery: 0,
            }),
            Message::Command(Command::VideoCodec {
                prefer: CodecPreference::Automatic,
                can_decode_av1: false,
                can_decode_hevc: hevc::MAIN | hevc::MAIN10 | hevc::HDR_PQ,
                chroma444: false,
                ten_bit: true,
                recovery: recovery::H264,
            }),
            Message::Command(Command::VideoCodec {
                prefer: CodecPreference::H265,
                can_decode_av1: false,
                can_decode_hevc: hevc::MAIN | hevc::CHROMA444 | hevc::CHROMA444_10,
                chroma444: true,
                ten_bit: true,
                recovery: recovery::H264 | recovery::H265,
            }),
            Message::Command(Command::Restart),
            Message::Command(Command::ShutDown),
            Message::Command(Command::CtrlAltDel),
            Message::Command(Command::SoundOn),
            Message::Command(Command::SoundOff),
            Message::Command(Command::PrivacyOn),
            Message::Command(Command::PrivacyOff),
            Message::Command(Command::MuteSpeakers(true)),
            Message::Command(Command::MuteSpeakers(false)),
            Message::Command(Command::Resolution(720)),
            Message::Command(Command::Resolution(0)),
            Message::Command(Command::Screen(1)),
            Message::Command(Command::AddScreen {
                width: 2560,
                height: 1440,
                scale: 150,
            }),
            Message::Command(Command::AddScreen {
                width: 0,
                height: 0,
                scale: 0,
            }),
            Message::Command(Command::RemoveScreen(2)),
            Message::Command(Command::StreamScreen {
                track: 1,
                screen: 2,
            }),
            Message::Command(Command::StopStream(3)),
            Message::Command(Command::TrackDisplayMode {
                track: 2,
                width: 1920,
                height: 1080,
            }),
            Message::Command(Command::TrackDisplayMode {
                track: 1,
                width: 0,
                height: 0,
            }),
            Message::TrackDisplayModes {
                track: 1,
                current: (1920, 1080),
                own: (2560, 1440),
                sizes: vec![(2560, 1440), (1920, 1080)],
                note: String::new(),
            },
            Message::TrackDisplayModes {
                track: 3,
                current: (0, 0),
                own: (0, 0),
                sizes: Vec::new(),
                note: "cannot be changed".into(),
            },
            Message::ScreenStreams { tracks: 3 },
            Message::TrackInput {
                track: 2,
                event: InputEvent::MouseMove { x: 1, y: 65535 },
            },
            Message::TrackInput {
                track: 1,
                event: InputEvent::Wheel {
                    delta: -120,
                    horizontal: false,
                },
            },
            Message::StreamEnded {
                track: 1,
                reason: "Super Screen came on".into(),
            },
            Message::TrackScreen {
                track: 2,
                screen: 4,
            },
            Message::ScreenKinds {
                kinds: vec![SCREEN_OWN, SCREEN_OWN, SCREEN_ADDED],
                more: 2,
            },
            Message::ScreenKinds {
                kinds: vec![SCREEN_VIRTUAL],
                more: 0,
            },
            Message::Command(Command::MaxBitrate(50_000)),
            Message::Screens {
                current: 1,
                sizes: vec![(2560, 1440), (1920, 1080)],
            },
            Message::Command(Command::Picture {
                fps: 30,
                quality: Quality::Sharp,
            }),
            Message::Command(Command::Picture {
                fps: 0,
                quality: Quality::Smooth,
            }),
            Message::Notice("the PC is locked".into()),
        ];
        for message in messages {
            assert_eq!(Message::decode(&message.encode()), Some(message));
        }
    }

    #[test]
    fn unknown_and_truncated_messages_are_ignored() {
        assert_eq!(Message::decode(&[]), None);
        assert_eq!(Message::decode(&[200, 1, 2]), None);
        assert_eq!(Message::decode(&[INPUT_MOVE, 1, 2, 3]), None);
        assert_eq!(Message::decode(&[INPUT_BUTTON, 9, 1]), None);
    }

    #[test]
    fn microphone_use_round_trips_and_is_kept_short() {
        let use_now = Message::MicrophoneUse {
            listening: vec!["Zoom".into(), String::new()],
            elsewhere: vec![("微信".into(), "Microphone (Realtek(R) Audio)".into())],
        };
        assert_eq!(Message::decode(&use_now.encode()), Some(use_now));
        let nobody = Message::MicrophoneUse {
            listening: Vec::new(),
            elsewhere: Vec::new(),
        };
        assert_eq!(nobody.encode(), [88, 0, 0]);
        assert_eq!(Message::decode(&nobody.encode()), Some(nobody));
        // At most 8 of each; a name cut to 64 bytes where a character ends (3-byte characters: 21 of them, 63 bytes).
        let many = Message::MicrophoneUse {
            listening: (0..12).map(|n| format!("program {n}")).collect(),
            elsewhere: vec![("录".repeat(40), "m".repeat(100))],
        };
        let Some(Message::MicrophoneUse {
            listening,
            elsewhere,
        }) = Message::decode(&many.encode())
        else {
            panic!("not decoded");
        };
        assert_eq!(listening.len(), 8);
        assert_eq!(elsewhere[0].0, "录".repeat(21));
        assert_eq!(elsewhere[0].1.len(), 64);
        // Later agents may say more after it; a list cut short, a count over 8 or a name that is no UTF-8 is none.
        assert!(Message::decode(&[88, 0, 0, 7]).is_some());
        for bad in [
            &[88][..],
            &[88, 0],
            &[88, 1, 5, b'Z'],
            &[88, 9, 0],
            &[88, 1, 1, 0xFF, 0],
            &[88, 0, 1, 1, b'a'],
        ] {
            assert_eq!(Message::decode(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn caps_lock_round_trips_and_agents_before_it_drop_it() {
        for on in [true, false] {
            assert_eq!(
                Message::decode(&Message::CapsLock(on).encode()),
                Some(Message::CapsLock(on))
            );
        }
        assert_eq!(Message::CapsLock(true).encode(), [87, 1]);
        assert_eq!(Message::CapsLock(false).encode(), [87, 0]);
        // No message before it had its tag: an agent before it decodes nothing there (as for any unknown tag) and its
        // session drops what it cannot decode.
        let earlier = [
            INPUT_MOVE,
            INPUT_BUTTON,
            INPUT_WHEEL,
            INPUT_KEY,
            INPUT_DELTA,
            PING,
            PONG,
            FRAME_INFO,
            LEAVE,
            CLIPBOARD_TEXT,
            TYPE_TEXT,
            COMMAND,
            NOTICE,
            SCREENS,
            POINTER_SHAPE,
            POINTER_VISIBLE,
            PASSWORD_NEEDED,
            PASSWORD,
            PASSWORD_RESULT,
            ENCODER,
            DISPLAY_MODES,
            ANNOTATE,
            ANNOTATE_STATE,
            SUPER_SCREEN_STATE,
            POINTER_SHAPE_AGAIN,
            SCREEN_KINDS,
            SCREEN_STREAMS,
            TRACK_INPUT,
            STREAM_ENDED,
            TRACK_SCREEN,
            TOUCH,
            INPUT_KINDS,
            GAMEPAD,
            GAMEPAD_GONE,
            TRACK_DISPLAY_MODES,
            RECOVER,
            RECOVERY,
            RECOVERED,
        ];
        assert!(!earlier.contains(&CAPS_LOCK));
        // A later viewer's longer one is read for what this one knows; a cut one, or a flag that is not one, is not.
        assert_eq!(
            Message::decode(&[CAPS_LOCK, 1, 1]),
            Some(Message::CapsLock(true))
        );
        assert_eq!(Message::decode(&[CAPS_LOCK]), None);
        assert_eq!(Message::decode(&[CAPS_LOCK, 2]), None);
    }

    #[test]
    fn relay_recheck_round_trips_both_address_families() {
        for address in ["192.0.2.1", "2001:db8::1"] {
            let msg = Message::RecheckRelay(address.parse().unwrap());
            assert_eq!(Message::decode(&msg.encode()), Some(msg));
        }
        assert!(Message::decode(&[RECHECK_RELAY, 0xff]).is_none());
    }

    #[test]
    fn frame_delays_must_be_numbers() {
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -1.0] {
            let mut bytes = vec![FRAME_INFO];
            bytes.extend_from_slice(&7u64.to_le_bytes());
            bytes.extend_from_slice(&bad.to_bits().to_le_bytes());
            assert_eq!(Message::decode(&bytes), None, "{bad}");
        }
    }

    #[test]
    fn annotations_round_trip_and_bad_ones_are_refused() {
        for message in [
            Message::Annotate(Annotation::On),
            Message::Annotate(Annotation::Begin {
                colour: 0xE5_3935,
                width: 5,
            }),
            Message::Annotate(Annotation::Begin {
                colour: 0xFF_FFFF,
                width: MAX_STROKE_WIDTH,
            }),
            Message::Annotate(Annotation::Point { x: 0, y: 65535 }),
            Message::Annotate(Annotation::Point { x: 12345, y: 1 }),
            Message::Annotate(Annotation::End),
            Message::Annotate(Annotation::Clear),
            Message::Annotate(Annotation::Off),
            Message::AnnotateState {
                shown: true,
                strokes: 3,
                note: String::new(),
            },
            Message::AnnotateState {
                shown: false,
                strokes: 0,
                note: "not on Wayland yet".into(),
            },
        ] {
            assert_eq!(Message::decode(&message.encode()), Some(message));
        }
        // The tags others use stay theirs: drawing is 70 and 71.
        assert_eq!(Message::Annotate(Annotation::On).encode(), [70, 1]);
        assert_eq!(
            Message::AnnotateState {
                shown: true,
                strokes: 2,
                note: String::new()
            }
            .encode(),
            [71, 1, 2, 0]
        );
        // The colour goes as red, green, blue.
        assert_eq!(
            Message::Annotate(Annotation::Begin {
                colour: 0x11_2233,
                width: 7
            })
            .encode(),
            [70, 2, 0x11, 0x22, 0x33, 7]
        );
        // A width of 0 or above the most, an unknown step, a byte short or long, a long note: refused.
        assert_eq!(Message::decode(&[ANNOTATE, 2, 1, 2, 3, 0]), None);
        assert_eq!(
            Message::decode(&[ANNOTATE, 2, 1, 2, 3, MAX_STROKE_WIDTH + 1]),
            None
        );
        assert_eq!(Message::decode(&[ANNOTATE, 7]), None);
        assert_eq!(Message::decode(&[ANNOTATE]), None);
        assert_eq!(Message::decode(&[ANNOTATE, 3, 1, 2, 3]), None);
        assert_eq!(Message::decode(&[ANNOTATE, 4, 0]), None);
        assert_eq!(Message::decode(&[ANNOTATE_STATE, 2, 0, 0]), None);
        assert_eq!(Message::decode(&[ANNOTATE_STATE, 1, 0]), None);
        let mut long = vec![ANNOTATE_STATE, 0, 0, 0];
        long.extend([b'x'; 201]);
        assert_eq!(Message::decode(&long), None);
        // A width above the most is sent as the most, not dropped on the way.
        let wide = Message::Annotate(Annotation::Begin {
            colour: 0,
            width: 200,
        });
        assert_eq!(
            Message::decode(&wide.encode()),
            Some(Message::Annotate(Annotation::Begin {
                colour: 0,
                width: MAX_STROKE_WIDTH
            }))
        );
    }
}

/// Robustness: the other side's bytes are not trusted. Random and mutated inputs must never panic, and whatever
/// is accepted must encode back to the same message.
#[cfg(test)]
mod robustness {
    use super::*;

    /// xorshift64: a fixed seed, so a failure repeats.
    struct Random(u64);

    impl Random {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }
        fn below(&mut self, n: usize) -> usize {
            (self.next() % n.max(1) as u64) as usize
        }
        fn bytes(&mut self, n: usize) -> Vec<u8> {
            (0..n).map(|_| self.next() as u8).collect()
        }
        fn mutate(&mut self, valid: &[u8]) -> Vec<u8> {
            let mut out = valid.to_vec();
            match self.below(4) {
                0 if !out.is_empty() => {
                    let at = self.below(out.len());
                    out[at] ^= 1 << self.below(8);
                }
                1 => out.truncate(self.below(out.len() + 1)),
                2 => {
                    let extra = self.below(16);
                    out.extend(self.bytes(extra));
                }
                _ if !out.is_empty() => {
                    let at = self.below(out.len());
                    out[at] = self.next() as u8;
                }
                _ => {}
            }
            out
        }
    }

    #[test]
    fn random_and_mutated_messages_never_panic() {
        let samples: Vec<Vec<u8>> = [
            Message::Input(InputEvent::MouseMove { x: 10, y: 20 }),
            Message::Input(InputEvent::Key {
                scancode: 0x1C,
                extended: false,
                down: true,
            }),
            Message::Ping { id: 1, sent_us: 2 },
            Message::FrameInfo {
                time_90khz: 3,
                agent_ms: 4.0,
            },
            Message::ClipboardText("text".into()),
            Message::Command(Command::Picture {
                fps: 60,
                quality: Quality::Balanced,
            }),
            Message::Notice("notice".into()),
            Message::CapsLock(true),
            Message::MicrophoneUse {
                listening: vec!["Zoom".into()],
                elsewhere: vec![("Teams".into(), "Microphone".into())],
            },
            Message::Annotate(Annotation::Begin {
                colour: 0xFF_00FF,
                width: 5,
            }),
            Message::Annotate(Annotation::Point { x: 300, y: 400 }),
            Message::Touch {
                points: vec![TouchPoint { id: 1, x: 2, y: 3 }],
                cancel: false,
            },
            Message::Gamepad {
                index: 1,
                state: GamepadState {
                    buttons: 0x1001,
                    left_x: -5,
                    ..GamepadState::default()
                },
            },
            Message::AnnotateState {
                shown: true,
                strokes: 1,
                note: "note".into(),
            },
        ]
        .iter()
        .map(Message::encode)
        .collect();
        let mut random = Random(0x9E37_79B9_7F4A_7C15);
        for round in 0..200_000 {
            let bytes = if round % 2 == 0 {
                let length = random.below(48);
                random.bytes(length)
            } else {
                let sample = &samples[random.below(samples.len())];
                random.mutate(sample)
            };
            if let Some(message) = Message::decode(&bytes) {
                assert_eq!(
                    Message::decode(&message.encode()),
                    Some(message),
                    "{bytes:?}"
                );
            }
        }
    }
}
