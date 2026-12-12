//! The agent's session with one viewer, on every system (docs/LINUX.md step 3): the screen captured, encoded and
//! sent, the viewer's input injected, the clipboard, files, sound, command lines and the viewer's commands. What
//! differs per system comes through `crate::platform` (Windows: win.rs; Linux: linux.rs) and the platform layers
//! of the crates; moved from win.rs.

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use queqiao_audio::{Capture, TEST_TONE_HZ, Tone};
use queqiao_capture::{
    BgraImage, Context, Device, Duplicator, OutputInfo, needs_restart, qpc_frequency, qpc_now,
};
use queqiao_codec::{EncodeFormat, ScreenEncoder};
use queqiao_core::protocol::MAX_CLIPBOARD_TEXT;
use queqiao_core::protocol::{Command, InputEvent, Message};
use queqiao_core::text::{tr, trf};
use queqiao_display::{Notice, PresenceEvent};
use queqiao_files::{ImageReceiver, ImageSender, image_fingerprint, test_picture};
use queqiao_files::{Outcome, Transfers, downloads_folder};
use queqiao_input::{
    ClipContent, Clipboard, Injector, ScreenRect, cursor_position, key_is_down, set_cursor_position,
};
use queqiao_local::FromHelper;
use queqiao_terminal::{TerminalMessage, Terminals};
use queqiao_transport::{
    Addresses, BUSY, Interruption, Peer, PeerEvent, Role, Signaling, Stream, TrackSender,
    check_hello, start_bitrate,
};

use crate::fallback::Setup;
use crate::options::Options;
use crate::platform::{
    Latest, PRIVACY_TEST_COLOR, describe, keep_frame, privacy_check, privacy_test_area, upload,
};
use crate::service_link::{self, Links};
use crate::{lock_gate, power, security_software, ui};

/// The test key: F24 exists on no normal keyboard and no program reacts to it.
pub(crate) const TEST_SCANCODE: u16 = 0x76;

pub(crate) const VK_F24: u16 = 0x87;

/// Adaptive bitrate: the encoder never goes below this, changes at most this often, and runs at this share of
/// the estimated bandwidth (the rest is headroom for retransmissions and the pacer).
pub(crate) const MIN_BITRATE: u32 = 500_000;

pub(crate) const BITRATE_CHANGE_GAP: Duration = Duration::from_millis(250);

/// The viewer's messages taken in for one pass of the session at most, and the time a pass spends on them at most; the
/// rest wait, in order, for the next pass. So a flood of them never keeps the screen from being taken, and messages
/// that cost (a drawing window made, another screen) never keep the session from reading the banner's End, the lock
/// and the account's checks (the security check of 2026-11-29, M-B).
const MESSAGES_A_PASS: usize = 512;
const MESSAGES_TIME: Duration = Duration::from_millis(20);

pub(crate) const BANDWIDTH_SHARE: f64 = 0.85;

/// The encoder bitrate for a bandwidth estimate.
pub(crate) fn adapted_bitrate(estimate: u64, max: u32) -> u32 {
    ((estimate as f64 * BANDWIDTH_SHARE) as u64)
        .clamp(u64::from(MIN_BITRATE), u64::from(max.max(MIN_BITRATE))) as u32
}

/// Total estimated capacity needed to give the picture its requested rate after reserving
/// bandwidth for other traffic. The transport accounts for parity separately.
pub(crate) fn capacity_for_picture(picture: u32) -> u64 {
    (f64::from(picture) / BANDWIDTH_SHARE).ceil() as u64
}

fn picture_ceiling(
    size: u32,
    format: queqiao_codec::EncodeFormat,
    quality: f64,
    custom: Option<u32>,
) -> u32 {
    // Full chroma preserves twice as many samples as 4:2:0 at the same dimensions.
    // Give balanced and sharp room for moving coloured detail. Smooth keeps its low-data budget.
    let chroma = if format.chroma444 && quality >= 1.0 {
        2.0
    } else {
        1.0
    };
    custom.unwrap_or(((f64::from(size) * chroma * quality) as u32).max(MIN_BITRATE))
}

/// The encoders give each frame its share of their bitrate at the frame rate they were made for (oneVPL's
/// FrameRateExtN, NVENC's frameRateNum): a screen changes fewer times a second (30 to 40 while a window is dragged,
/// measured 2026-11-27 on the test laptop), so they sent about 60 % of their target, and the bandwidth estimate, which
/// stays near what is sent, followed it down to 0.5 Mbit/s: a picture too blurred to read over a link that carried 4
/// and more (0 lost, round trip steady; with the encoder made for 40 fps the same drag kept 2 to 5 Mbit/s). The target
/// given to the encoder is raised by the rate it was made for over the frames it really encoded in the last second (at
/// most RATE_FIT_MOST times), so what it sends is what the estimate allows. More frames than it was made for (a 144 Hz
/// screen sending all it shows, the encoder made for 60) lower it as well (at least RATE_FIT_LEAST): each frame got its
/// 60-fps share, 2.4 times the estimate's allowance in all (2026-12-02).
pub(crate) struct RateFit {
    frames: VecDeque<Instant>,
    factor: f64,
    delivery: crate::delivery::Delivery,
    /// The picture's share of the estimate: 1, or less while more screens are shown in windows of their own
    /// (streams.rs: each has as much).
    pub(crate) share: f64,
    /// The highest factor used (the report).
    pub(crate) highest: f64,
}

const RATE_FIT_MOST: f64 = 3.0;
/// 240 frames a second from an encoder made for 60.
const RATE_FIT_LEAST: f64 = 0.25;
const RATE_FIT_WINDOW: Duration = Duration::from_secs(1);

impl RateFit {
    pub(crate) fn new() -> RateFit {
        RateFit {
            frames: VecDeque::new(),
            factor: 1.0,
            delivery: Default::default(),
            share: 1.0,
            highest: 1.0,
        }
    }

    /// A frame the encoder made.
    pub(crate) fn frame(&mut self, now: Instant) {
        self.frames.push_back(now);
        if self.frames.len() > 1000 {
            self.frames.pop_front();
        }
    }

    /// The factor now, for an encoder made for `fps`: from the frames of the last second (a still screen, two frames
    /// or fewer: 1).
    pub(crate) fn update(&mut self, now: Instant, fps: u32) -> f64 {
        while self
            .frames
            .front()
            .is_some_and(|at| now.saturating_duration_since(*at) > RATE_FIT_WINDOW)
        {
            self.frames.pop_front();
        }
        let count = self.frames.len() as f64;
        self.factor = if count <= 2.0 {
            1.0
        } else {
            (f64::from(fps.max(1)) / count).clamp(RATE_FIT_LEAST, RATE_FIT_MOST)
        };
        self.highest = self.highest.max(self.factor);
        self.factor
    }

    /// The encoder's bitrate for `estimate`: the share of it the picture may use, raised by the factor.
    pub(crate) fn target(&self, estimate: u64, max: u32) -> u32 {
        let estimate = (self.limited(estimate) as f64 * self.share) as u64;
        (f64::from(adapted_bitrate(estimate, max)) * self.factor).min(f64::from(u32::MAX)) as u32
    }

    fn limited(&self, estimate: u64) -> u64 {
        self.delivery
            .limit
            .map_or(estimate, |limit| estimate.min(limit))
    }

    /// Probes measure the whole path. Splitting the budget across screens or changing
    /// the bits per frame for a 60 fps encoder must not change the requested capacity.
    fn probe_target(&self, estimate: u64, max: u32) -> u64 {
        let budget = adapted_bitrate(self.limited(estimate), max);
        self.limited(crate::estimate::desired(
            budget,
            queqiao_transport::start_bitrate(),
            max,
        ))
    }

    /// What an encoder set to `bitrate` really sends now.
    pub(crate) fn effective(&self, bitrate: u32) -> u32 {
        (f64::from(bitrate) / self.factor) as u32
    }
}

/// A session that is not connected after this long is given up.
pub(crate) const CONNECT_LIMIT: Duration = Duration::from_secs(30);

/// The viewer's Caps Lock followed here (`Message::CapsLock`; queqiao_input's caps_lock.rs): what it told while input
/// waited for the password (made so before the first key after), and the last failure, told once in the report. A
/// failure is not one of the input's (Wayland cannot follow at all, and the session still passes).
#[derive(Default)]
struct CapsLockFollow {
    later: Option<bool>,
    failed: Option<String>,
}

impl CapsLockFollow {
    /// This PC's Caps Lock made `on`, turned over only where it differs (the viewer's Caps Lock key comes as a key
    /// too): through the desktop helper while another desktop takes input (`desktop`; Windows' sign-in, lock and UAC
    /// screens, where passwords are typed; not for someone helping from another account, who cannot operate those),
    /// else the injector. A line when it changed.
    fn follow(
        &mut self,
        on: bool,
        injector: &Injector,
        desktop: Option<&mut service_link::DesktopLink>,
        helper: bool,
        lines: &mut Vec<String>,
    ) {
        let followed = match desktop {
            Some(_) if helper => Ok(false),
            // The helper presses the key there; Windows' state is the whole session's, which this thread reads too.
            #[cfg(windows)]
            Some(link) => {
                let now = queqiao_input::caps_lock_state().unwrap_or(on);
                let keys = queqiao_input::caps_lock_keys(now, on);
                for key in &keys {
                    link.input(*key, injector.screen());
                }
                Ok(!keys.is_empty())
            }
            // Linux: the helper's keyboard is the kernel's (uinput), whose Caps Lock is not read here.
            #[cfg(target_os = "linux")]
            Some(_) => Err(
                "Caps Lock does not follow the viewer's on the sign-in or lock screen here"
                    .to_string(),
            ),
            // macOS: the HID system's state is the whole Mac's, whichever screen takes input.
            _ => injector.set_caps_lock(on),
        };
        match followed {
            Ok(true) => lines.push(format!(
                "Caps Lock turned {} as the viewer has it",
                if on { "on" } else { "off" }
            )),
            Ok(false) => {}
            Err(error) if self.failed.as_ref() != Some(&error) => {
                lines.push(format!("Caps Lock does not follow the viewer's: {error}"));
                self.failed = Some(error);
            }
            Err(_) => {}
        }
    }
}

#[derive(Default)]
pub(crate) struct Stats {
    pub(crate) captured: u32,
    pub(crate) sent: u32,
    pub(crate) keyframes: u32,
    pub(crate) bytes: usize,
    pub(crate) keyframe_requests: u32,
    pub(crate) inputs: u32,
    pub(crate) inject_failures: u32,
    pub(crate) last_inject_error: String,
    pub(crate) moves_checked: u32,
    pub(crate) moves_ok: u32,
    /// Game mouse: relative moves checked, and those that moved the pointer the right way.
    pub(crate) deltas_checked: u32,
    pub(crate) deltas_ok: u32,
    pub(crate) keys_checked: u32,
    pub(crate) keys_ok: u32,
    /// Each test key check: down or up, how long the state took (or that it never came).
    pub(crate) key_notes: Vec<String>,
    pub(crate) agent_ms: Vec<f64>,
    /// Where a frame's time goes, for the session's summary: how long `acquire` waited for the change it returned,
    /// how long the encoder took (conversion, encoding, the output), the time between two frames encoded, and how many
    /// of the screen's changes each captured frame took in at once (1, 2, 3 or more: more than 1 while the screen
    /// changes at each refresh says the capture missed some).
    pub(crate) acquire_ms: Vec<f64>,
    pub(crate) encode_ms: Vec<f64>,
    pub(crate) between_ms: Vec<f64>,
    pub(crate) merged: [u32; 3],
}

/// The most samples of each of the timings above that a session keeps (about 14 minutes at 240 frames a second).
const TIMING_SAMPLES: usize = 200_000;

/// The most game controller errors a session writes in its lines: a bus gone during the session refuses every state
/// after, and the summary counts them all with the other input failures.
const GAMEPAD_ERROR_LINES: u32 = 8;

/// What this PC's GPU (its primary screen's) encodes besides H.264, as "Automatic" needs to know it.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct GpuEncoders {
    pub(crate) av1: bool,
    /// AV1 on the CPU (SVT-AV1: Linux with enough cores; `queqiao_codec::can_encode_av1_software`), for a PC whose GPU
    /// encodes nothing: after every GPU encoder (automatic_codec).
    pub(crate) av1_software: bool,
    /// H.265 4:2:0 at 8 bits (the GPU makers' encoders or Windows' hardware one; 4:4:4 and 10-bit are tried when asked).
    pub(crate) hevc: bool,
    /// H.265 4:4:4 at 8 bits (NVIDIA's and Intel's encoders; not AMD's).
    pub(crate) hevc444: bool,
}

/// The screen's GPU device on each system.
#[cfg(windows)]
type GpuDevice = windows::Win32::Graphics::Direct3D11::ID3D11Device;
#[cfg(any(target_os = "linux", target_os = "macos"))]
type GpuDevice = queqiao_capture::Device;

impl GpuEncoders {
    /// Each encoder opened (1280x720) and closed again: a registered encoder is not enough (`queqiao_codec::can_encode`).
    pub(crate) fn of(device: &GpuDevice) -> Self {
        use queqiao_core::protocol::VideoCodec;
        let hevc = queqiao_codec::can_encode(VideoCodec::H265, device);
        Self {
            av1: queqiao_codec::can_encode(VideoCodec::Av1, device),
            av1_software: queqiao_codec::can_encode_av1_software(),
            hevc,
            hevc444: hevc && queqiao_codec::can_encode_hevc444(device),
        }
    }
}

/// [`GpuEncoders`] of this PC: asked once per process.
pub(crate) static GPU_ENCODERS: std::sync::OnceLock<GpuEncoders> = std::sync::OnceLock::new();

/// Asks for [`GPU_ENCODERS`] in the background (a device of its own, each encoder opened and closed).
/// During a display switch only probe the requested output. If DXGI has
/// not caught up, the ordinary probe after capture opens gets another try.
fn start_encoder_probe(expected_output: Option<String>) {
    if GPU_ENCODERS.get().is_some() {
        return;
    }
    let _ = std::thread::Builder::new()
        .name("queqiao-encoder-probe".into())
        .spawn(move || {
            if let Ok(screen) = queqiao_capture::screen_device(None)
                && expected_output
                    .as_ref()
                    .is_none_or(|name| screen.info.output.eq_ignore_ascii_case(name))
            {
                GPU_ENCODERS.get_or_init(|| GpuEncoders::of(&screen.device));
            }
        });
}

/// How long one pass of the session loop spent in each stage, and its slowest peer event: a pass over a limit is
/// named in the report (a stall of the loop holds input, pings and the picture alike).
pub(crate) struct Stages {
    pub(crate) started: Instant,
    pub(crate) last: Instant,
    pub(crate) slowest: (&'static str, Duration),
    pub(crate) event: (&'static str, Duration),
    pub(crate) current_event: &'static str,
    pub(crate) current_kind: (Option<u8>, Option<u8>),
    pub(crate) event_kind: (Option<u8>, Option<u8>),
}

impl Stages {
    fn new() -> Stages {
        let now = Instant::now();
        Stages {
            started: now,
            last: now,
            slowest: ("", Duration::ZERO),
            event: ("", Duration::ZERO),
            current_event: "",
            current_kind: (None, None),
            event_kind: (None, None),
        }
    }

    fn mark(&mut self, stage: &'static str) {
        let now = Instant::now();
        if now - self.last > self.slowest.1 {
            self.slowest = (stage, now - self.last);
        }
        self.last = now;
    }

    /// The event being handled: its kind, and for a message the protocol's first two bytes (the message kind; a
    /// command's own kind).
    fn event(&mut self, name: &'static str, kind: (Option<u8>, Option<u8>)) {
        self.current_event = name;
        self.current_kind = kind;
    }

    fn event_done(&mut self, started: Instant) {
        let took = started.elapsed();
        if took > self.event.1 {
            self.event = (self.current_event, took);
            self.event_kind = self.current_kind;
        }
    }

    /// "the session loop stopped 5503 ms, 5490 ms of it in the viewer's messages (slowest: data, 5488 ms)".
    fn slow(&self, limit: Duration) -> Option<String> {
        let total = self.started.elapsed();
        (total > limit).then(|| {
            format!(
                "the session loop stopped {} ms, {} ms of it in {}{}",
                total.as_millis(),
                self.slowest.1.as_millis(),
                self.slowest.0,
                if self.event.1 > Duration::from_millis(50) {
                    let kind = match self.event_kind {
                        (Some(first), Some(second)) => format!(" of kind {first}/{second}"),
                        (Some(first), None) => format!(" of kind {first}"),
                        _ => String::new(),
                    };
                    format!(
                        " (slowest event: {}{kind}, {} ms)",
                        self.event.0,
                        self.event.1.as_millis()
                    )
                } else {
                    String::new()
                }
            )
        })
    }
}

/// A peer event's kind, for the report.
pub(crate) fn peer_event_name(event: &PeerEvent) -> &'static str {
    match event {
        PeerEvent::Connected => "connected",
        PeerEvent::ChannelOpen => "channel open",
        PeerEvent::RelayPicture { .. } | PeerEvent::PictureStalled | PeerEvent::Video { .. } => "video",
        PeerEvent::Data(_) => "a message",
        PeerEvent::StreamOpen(_) => "stream open",
        PeerEvent::StreamData(..) => "stream data",
        PeerEvent::KeyframeRequested => "keyframe request",
        PeerEvent::TrackKeyframeRequested(_) => "keyframe request (another screen's track)",
        PeerEvent::TrackVideo { .. } => "video (another screen's track)",
        PeerEvent::Path(_) => "path",
        PeerEvent::PathTransport(_, _) => "relay transport",
        PeerEvent::Note(_) => "note",
        PeerEvent::Bitrate(_) => "bitrate",
        PeerEvent::Delivery(_) => "receiver feedback",
        PeerEvent::Audio { .. } => "audio",
        PeerEvent::Closed(_) => "closed",
        PeerEvent::NetworkChanged => "network changed",
        PeerEvent::Disconnected => "disconnected",
        PeerEvent::Reconnected => "reconnected",
        PeerEvent::Stalled => "path stalled",
        PeerEvent::Regathered => "gathered again",
        PeerEvent::RestartSdp(_) => "restart description",
        PeerEvent::DirectCandidate(_) => "direct candidate",
        PeerEvent::RelayCandidate(_) => "relay candidate",
        PeerEvent::PathReport(_) => "path report",
    }
}

/// The codec "Automatic" picks, the best that both ends do on their GPUs (`av1`, `hevc`: this PC encodes it and the
/// viewer decodes it there): AV1 (as fast as H.264 and the fewest bits for the same picture: measured 2026-11-22,
/// 13.8 ms median screen change -> shown against 14.9 ms), else H.265 (fewer bits than H.264 for the same picture),
/// else H.264. But H.265 before AV1 when the viewer wants 4:4:4 colour and both ends do H.265 4:4:4 (`hevc444`): our
/// AV1 is 4:2:0, one colour for each 2x2 pixels, and text drawn with ClearType (coloured edge pixels made for the
/// panel's red, green and blue stripes) then came out yellow (2026-11-28, the user's laptop; in 4:4:4 it stays black).
/// Without any of them, AV1 on this PC's CPU (`av1_software`: SVT-AV1 at the screen's own size, the viewer decoding it
/// on its GPU) before H.264 from OpenH264 (scaled to 1080p, 30 frames: blurry text on a PC whose GPUs refuse NVENC,
/// 2026-12-02); never before a GPU encoder.
pub(crate) fn automatic_codec(
    av1: bool,
    hevc: bool,
    hevc444: bool,
    av1_software: bool,
) -> queqiao_core::protocol::VideoCodec {
    use queqiao_core::protocol::VideoCodec;
    if hevc444 {
        VideoCodec::H265
    } else if av1 {
        VideoCodec::Av1
    } else if hevc {
        VideoCodec::H265
    } else if av1_software {
        VideoCodec::Av1
    } else {
        VideoCodec::H264
    }
}

/// The H.265 to send for the viewer's wishes, without what it cannot decode (`can_decode`: `protocol::hevc` bits).
pub(crate) fn hevc_format(can_decode: u8, chroma444: bool, ten_bit: bool) -> EncodeFormat {
    use queqiao_core::protocol::hevc;
    let (chroma444, ten_bit) = if can_decode & hevc::bit(chroma444, ten_bit) != 0 {
        (chroma444, ten_bit)
    } else if chroma444 && can_decode & hevc::CHROMA444 != 0 {
        (true, false)
    } else if ten_bit && can_decode & hevc::MAIN10 != 0 {
        (false, true)
    } else {
        (false, false)
    };
    EncodeFormat {
        codec: queqiao_codec::Codec::H265,
        chroma444,
        ten_bit,
        hdr: false,
    }
}

/// What to try for `format`, best first: as it is; 4:4:4 at 8 bits (Linux's NVENC path makes no 10-bit; 4:4:4 before
/// 10 bits, as `hevc_format` prefers for a screen's text); 4:2:0 (AMD's encoders make no 4:4:4); then 8 bits. Only
/// what the viewer decodes (`can_decode`: `protocol::hevc` bits).
pub(crate) fn fallbacks(
    codec: queqiao_core::protocol::VideoCodec,
    format: EncodeFormat,
    can_decode: u8,
) -> Vec<EncodeFormat> {
    if codec != queqiao_core::protocol::VideoCodec::H265 {
        return vec![format];
    }
    let mut list = vec![format];
    let format = EncodeFormat {
        hdr: false,
        ..format
    };
    if list[0].hdr {
        list.push(format);
    }
    for next in [
        EncodeFormat {
            ten_bit: false,
            ..format
        },
        EncodeFormat {
            chroma444: false,
            ..format
        },
        EncodeFormat {
            chroma444: false,
            ten_bit: false,
            ..format
        },
    ] {
        let decodable =
            can_decode & queqiao_core::protocol::hevc::bit(next.chroma444, next.ten_bit) != 0;
        if decodable && !list.contains(&next) {
            list.push(next);
        }
    }
    list
}

/// "H.264", "AV1", or for H.265 its kind ("H.265 4:4:4 10-bit").
pub(crate) fn picture_name(
    codec: queqiao_core::protocol::VideoCodec,
    format: EncodeFormat,
) -> String {
    match codec {
        queqiao_core::protocol::VideoCodec::H265 => format.name(),
        _ => codec.name().to_string(),
    }
}

/// The largest pointer shape sent each way (a 128 x 128 colour shape is 64 KB: one data channel message).
pub(crate) const POINTER_LIMIT: u32 = 128;

/// How many times the pointer hiding or showing, or a shape with nothing to see, go into a session's report.
const POINTER_EVENTS_REPORTED: u32 = 12;

/// What the system says of its pointer now, after "; " (Windows; nothing elsewhere), for those report lines.
fn cursor_note() -> String {
    #[cfg(windows)]
    {
        format!("; {}", queqiao_capture::Duplicator::cursor_note())
    }
    #[cfg(not(windows))]
    {
        String::new()
    }
}

/// Windows' pointer shape in the protocol's form (rows tightly packed); None if too large or of an unknown kind.
pub(crate) fn pointer_shape(
    raw: &queqiao_capture::PointerShapeRaw,
) -> Option<queqiao_core::protocol::PointerShape> {
    use queqiao_core::protocol::{PointerKind, PointerShape};
    let (kind, height, row) = match raw.kind {
        1 => (
            PointerKind::Monochrome,
            raw.height / 2,
            raw.width.div_ceil(8),
        ),
        2 => (PointerKind::Color, raw.height, raw.width * 4),
        4 => (PointerKind::MaskedColor, raw.height, raw.width * 4),
        _ => return None,
    };
    if raw.width == 0
        || height == 0
        || raw.width > POINTER_LIMIT
        || height > POINTER_LIMIT
        || raw.pitch < row
    {
        return None;
    }
    let rows = if kind == PointerKind::Monochrome {
        height * 2
    } else {
        height
    };
    let mut data = Vec::with_capacity((row * rows) as usize);
    for y in 0..rows as usize {
        let start = y * raw.pitch as usize;
        data.extend_from_slice(raw.data.get(start..start + row as usize)?);
    }
    let shape = PointerShape {
        kind,
        width: raw.width as u16,
        height: height as u16,
        hot_x: raw.hot_x.clamp(0, raw.width as i32 - 1) as u16,
        hot_y: raw.hot_y.clamp(0, height as i32 - 1) as u16,
        data,
    };
    shape.is_valid().then_some(shape)
}

/// The local keyboard and mouse back (the privacy screen went, or Windows' own screen came up).
pub(crate) fn end_local_block(
    block: &mut Option<queqiao_input::LocalInputBlock>,
    lines: &mut Vec<String>,
) {
    if let Some(block) = block.take() {
        lines.push(format!(
            "privacy: the local keyboard and mouse work again ({} local events were held back)",
            block.swallowed()
        ));
    }
}

/// Starts capturing this PC's sound for the session (None, with a report line, when it cannot).
/// This PC's sound, sent from its own thread; nothing goes while `held` (this PC locked, its password not yet given).
pub(crate) fn start_sound(
    peer: &Peer,
    options: &Options,
    held: &Arc<AtomicBool>,
    lines: &mut Vec<String>,
) -> Option<Capture> {
    if options.logon {
        lines.push("sound: none at the sign-in screen".into());
        return None;
    }
    let held = held.clone();
    match peer.audio_sender() {
        Ok(sender) => Some(Capture::start(
            options.sound_device.clone(),
            Box::new(move |packet, time| {
                if !held.load(Ordering::Relaxed) {
                    sender.send(packet, time)
                }
            }),
        )),
        Err(error) => {
            lines.push(format!("sound: not sent ({error})"));
            None
        }
    }
}

/// What the viewer is told when this PC's sound cannot be recorded because the system refuses Queqiao the recording:
/// security software that lets only the programs it trusts record (named when it is one of the known ones), and what
/// to do there.
fn sound_refused_notice(products: &[&str]) -> String {
    if products.is_empty() {
        tr("Security software on that PC does not let Queqiao record its sound (Windows refused it). Add Queqiao (queqiao-agent.exe) to its trusted applications there, and the sound comes by itself.").to_string()
    } else {
        trf(
            "That PC's security software ({products}) does not let Queqiao record its sound. Add Queqiao (queqiao-agent.exe) to its trusted applications there, and the sound comes by itself.",
            &[("products", &products.join(", "))],
        )
    }
}

/// Why something waits while the lock gate is closed, as the viewer is told.
fn locked_reason(gate: &lock_gate::LockGate) -> &'static str {
    if gate.signed_out_mode() {
        "nobody is signed in on that PC: give the password of the account that set up Queqiao there first"
    } else {
        "that PC is locked: give the password of its account first"
    }
}

/// Commands that act on this PC and wait while it is locked and its password not yet given (the security check of
/// 2026-11-28, H-2): Super Screen and its resolution (they can turn its screens dark), the privacy screen, a restart of
/// the PC or of Queqiao (a new agent once started with new password tries: the check of 2026-11-29, M-A), the viewer's
/// microphone, muting the speakers, Ctrl+Alt+Del. Turning them off stays allowed.
fn waits_for_gate(command: &Command) -> bool {
    match *command {
        Command::SuperScreen { width, height, .. }
        | Command::DisplayMode { width, height }
        | Command::TrackDisplayMode { width, height, .. } => width > 0 && height > 0,
        Command::PrivacyOn
        | Command::Restart
        | Command::ShutDown
        | Command::RestartQueqiao
        | Command::CtrlAltDel
        | Command::AddScreen { .. }
        | Command::StreamScreen { .. } => true,
        // Turning them off stays allowed: the microphone's capture stops, and the speakers get back only a mute this
        // session made.
        Command::Microphone(on) | Command::MuteSpeakers(on) => on,
        _ => false,
    }
}

pub(crate) fn sound_line(capture: &Capture) -> String {
    let stats = capture.stats();
    format!(
        "sound: from {}: {} packets ({:.0} kB) sent, {} silent frames left out",
        if stats.device.is_empty() {
            "no device"
        } else {
            &stats.device
        },
        stats.packets,
        stats.bytes as f64 / 1e3,
        stats.silent
    )
}

/// What the viewer's microphone did on this PC, for the log: what its player played into the virtual microphone.
pub(crate) fn microphone_line(player: &queqiao_audio::Player) -> String {
    let stats = player.stats();
    format!(
        "microphone: into {}: {} packets, {} frames played, {} made up for packets that did not come in time, {} left out late, played again from an earlier time {} times",
        if stats.device.is_empty() {
            "no device"
        } else {
            &stats.device
        },
        stats.received,
        stats.played,
        stats.concealed,
        stats.dropped,
        stats.started_again
    )
}

/// Carries out a command from the viewer; returns what to tell the person controlling.
pub(crate) fn run_command(command: Command, dry_run: bool) -> String {
    match command {
        // SendSAS works only for a service running as SYSTEM (M5).
        Command::CtrlAltDel => {
            "Ctrl+Alt+Del needs the Queqiao service on that PC, which is not running".into()
        }
        Command::Lock if dry_run => "the PC would be locked now (test run)".into(),
        Command::Lock => match power::lock() {
            Ok(()) => "the PC is locked".into(),
            Err(error) => format!("locking failed: {error}"),
        },
        Command::ShutDown if dry_run => format!("the PC would shut down in {} s (test run)",power::RESTART_DELAY),
        Command::ShutDown => match power::shut_down() {
            Ok(()) => format!("the PC shuts down in {} s", power::RESTART_DELAY),
            Err(error) => format!("shutdown failed: {error}"),
        },
        Command::Restart if dry_run => format!(
            "the PC would restart in {} s (test run)",
            power::RESTART_DELAY
        ),
        Command::Restart => match power::restart() {
            Ok(()) => format!("the PC restarts in {} s", power::RESTART_DELAY),
            Err(error) => format!("restarting failed: {error}"),
        },
        // Handled by the session (they change its state).
        Command::SoundOn
        | Command::SoundOff
        | Command::PrivacyOn
        | Command::PrivacyOff
        | Command::MuteSpeakers(_)
        | Command::RestoreSpeakersAfter(_)
        | Command::MicrophoneAsDefault(_)
        | Command::Resolution(_)
        | Command::DisplayMode { .. }
        | Command::SuperScreen { .. }
        | Command::Screen(_)
        | Command::MaxBitrate(_)
        | Command::RestartQueqiao
        | Command::Microphone(_)
        | Command::LockAfter(_)
        | Command::Pause(_)
        | Command::VideoCodec { .. }
        | Command::AddScreen { .. }
        | Command::RemoveScreen(_)
        | Command::StreamScreen { .. }
        | Command::StopStream(_)
        | Command::TrackDisplayMode { .. }
        | Command::Picture { .. } => "changed".into(),
    }
}

/// Encoders restart their local time at zero. Keep RTP times ordered across screen changes.
#[derive(Default)]
struct VideoClock {
    offset: u64,
    last: Option<u64>,
}

impl VideoClock {
    fn next(&self) -> u64 {
        self.last.map_or(0, |last| last + 1)
    }
    fn stamp(&mut self, raw: u64) -> u64 {
        let time = (raw + self.offset).max(self.next());
        self.offset = time - raw;
        self.last = Some(time);
        time
    }
}

/// Everything that belongs to the screen being shown.
pub(crate) struct OpenedScreen {
    pub(crate) duplicator: Duplicator,
    pub(crate) info: OutputInfo,
    pub(crate) device: Device,
    pub(crate) context: Context,
    pub(crate) latest: Latest,
    pub(crate) screen: (u32, u32),
    pub(crate) encoder: ScreenEncoder,
    pub(crate) injector: Injector,
}

/// Select the matching capture surface whenever an encoder is used, including recovery attempts.
fn encode_screen(
    encoder: &mut ScreenEncoder,
    _duplicator: Option<&Duplicator>,
    latest: &Latest,
    keyframe: bool,
) -> Result<Vec<queqiao_codec::EncodedFrame>, String> {
    #[cfg(windows)]
    if encoder.format().hdr {
        let linear = _duplicator
            .and_then(Duplicator::hdr_picture)
            .ok_or_else(|| "HDR capture is unavailable".to_owned())?;
        return encoder.encode(&linear, keyframe).map_err(describe);
    }
    encoder.encode(latest, keyframe).map_err(describe)
}

/// Opens screen `index`: capture (on the GPU that drives it), a first picture, an encoder for its size (within
/// `limit`) and input mapped to it. The encoder makes `codec` in `format` as the picture had it (4:4:4, 10-bit:
/// what the viewer asked for), else the codec's plain format where this encoder cannot make it at the new size.
/// Before 2026-11-28 only the codec was kept: Super Screen, a lock or UAC screen, another screen or another
/// resolution quietly brought 4:2:0 back (text drawn with ClearType turned yellow again, the user's report) while the
/// viewer's 4:4:4 switch still said on.
pub(crate) fn open_screen(
    index: usize,
    fps: u32,
    fixed_fps: bool,
    limit: Option<(u32, u32)>,
    codec: queqiao_core::protocol::VideoCodec,
    format: queqiao_codec::EncodeFormat,
) -> Result<OpenedScreen, String> {
    let mut duplicator = Duplicator::new(index).map_err(describe)?;
    let info = duplicator.info().clone();
    let (device, context) = (duplicator.device().clone(), duplicator.context().clone());
    let snapshot = duplicator.snapshot_image().map_err(describe)?;
    let latest = upload(&device, &snapshot)?;
    let screen = (snapshot.width, snapshot.height);
    #[cfg(windows)]
    let format = EncodeFormat {
        hdr: format.hdr && duplicator.hdr_picture().is_some(),
        ..format
    };
    let encoder = encoder_for(
        &device, &context, screen, fps, fixed_fps, limit, codec, format,
    )?;
    let injector = Injector::new(ScreenRect {
        left: info.left,
        top: info.top,
        width: info.width,
        height: info.height,
    });
    Ok(OpenedScreen {
        duplicator,
        info,
        device,
        context,
        latest,
        screen,
        encoder,
        injector,
    })
}

/// An encoder for a screen of `screen`'s size (within `limit`): `codec` in `format`, else the codec's plain format where
/// this encoder cannot make that format at this size.
#[allow(clippy::too_many_arguments)]
fn encoder_for(
    device: &Device,
    context: &Context,
    screen: (u32, u32),
    fps: u32,
    fixed_fps: bool,
    limit: Option<(u32, u32)>,
    codec: queqiao_core::protocol::VideoCodec,
    format: queqiao_codec::EncodeFormat,
) -> Result<ScreenEncoder, String> {
    match ScreenEncoder::with_format(
        device, context, screen, fps, fixed_fps, limit, codec, format,
    ) {
        Ok(encoder) => Ok(encoder),
        Err(_) if format.chroma444 || format.ten_bit => {
            ScreenEncoder::with_codec(device, context, screen, fps, fixed_fps, limit, codec)
                .map_err(|e| format!("encoder: {}", describe(e)))
        }
        Err(e) => Err(format!("encoder: {}", describe(e))),
    }
}

/// A still-screen refresh keyframe goes only when the link carries the last keyframe within this long.
const REFRESH_KEYFRAME_TIME: Duration = Duration::from_millis(250);

pub(crate) fn refresh_affordable(last_keyframe_bytes: usize, estimate: u64) -> bool {
    (last_keyframe_bytes as u64 * 8 * 1000) / estimate.max(1)
        <= REFRESH_KEYFRAME_TIME.as_millis() as u64
}

/// How long a change the viewer asked for (a picture size, a codec, a format) is on trial: an encode error in that time
/// goes back to the setup before.
const CHANGE_TRIAL: Duration = Duration::from_secs(10);

/// A change the viewer asked for (a picture size, a codec, a format), on trial for CHANGE_TRIAL after its encoder was
/// made: the setup it replaced (the last one that encoded) and when. An encode error meanwhile goes back to that setup
/// first (fallback.rs) instead of ending the session (a user's report, 2026-12-05: 1080p chosen on a tablet, the
/// session ended at once and at every connect after it; 2026-12-07, H.265 10-bit on an AMD laptop).
struct ChangeTrial<T: Copy>(Option<(T, Instant)>);

impl<T: Copy> Default for ChangeTrial<T> {
    fn default() -> Self {
        ChangeTrial(None)
    }
}

impl<T: Copy> ChangeTrial<T> {
    /// A change's encoder made at `now`, replacing `before` (kept instead if that one is itself still on trial).
    fn start(&mut self, before: T, now: Instant) {
        let proven = self.0.map_or(before, |(back, _)| back);
        self.0 = Some((proven, now));
    }

    /// A frame encoded at `now`: the trial is over once it has lasted CHANGE_TRIAL.
    fn encoded(&mut self, now: Instant) {
        if self
            .0
            .is_some_and(|(_, at)| now.saturating_duration_since(at) >= CHANGE_TRIAL)
        {
            self.0 = None;
        }
    }

    /// An encode error: the setup to go back to (once), or None when no change is on trial.
    fn failed(&mut self) -> Option<T> {
        self.0.take().map(|(back, _)| back)
    }
}

/// What the viewer is told when a picture size it chose failed to encode here and `width` x `height` is shown again
/// (the Android app reads these words to say it in the phone's language).
fn size_failed_notice(width: u32, height: u32) -> String {
    format!("that picture size failed on this PC: {width}x{height} again")
}

/// A screen whose resolution this session changed (its index, and its own size): put back when dropped, however the
/// session ends.
struct ChangedMode(Option<(usize, (u32, u32))>);

impl ChangedMode {
    /// Puts the screen back now; a line for the report.
    fn restore(&mut self) -> Option<String> {
        let (index, own) = self.0.take()?;
        Some(
            match queqiao_capture::display_mode::restore_display_mode(index, own) {
                Ok(()) => format!(
                    "screen {}: its own resolution {}x{} back",
                    index + 1,
                    own.0,
                    own.1
                ),
                Err(error) => format!("screen {}: its resolution not put back: {error}", index + 1),
            },
        )
    }
}

impl Drop for ChangedMode {
    fn drop(&mut self) {
        let _ = self.restore();
    }
}

/// The shown screen's resolutions for the viewer's menu; `changed`: its own size when this session changed it.
fn display_modes_message(index: usize, changed: &ChangedMode, helper: bool) -> Message {
    let clamp = |(w, h): (u32, u32)| (w.min(65535) as u16, h.min(65535) as u16);
    let own = changed.0.filter(|(at, _)| *at == index).map(|(_, own)| own);
    match queqiao_capture::display_mode::display_modes(index) {
        Ok(modes) if !helper => Message::DisplayModes {
            current: clamp(modes.current),
            own: clamp(own.unwrap_or(modes.current)),
            sizes: modes.sizes.into_iter().map(clamp).collect(),
            note: String::new(),
        },
        Ok(modes) => Message::DisplayModes {
            current: clamp(modes.current),
            own: clamp(modes.current),
            sizes: Vec::new(),
            note: "someone helping from another account cannot change this PC's resolution".into(),
        },
        Err(note) => Message::DisplayModes {
            current: (0, 0),
            own: (0, 0),
            sizes: Vec::new(),
            note,
        },
    }
}

/// The resolutions of screen `index`, shown on track `track` (a window of its own on the viewer's side); `changed`: its
/// own size when this session changed it there.
fn track_display_modes_message(
    track: u8,
    index: usize,
    changed: Option<&ChangedMode>,
    helper: bool,
) -> Message {
    match display_modes_message(index, changed.unwrap_or(&ChangedMode(None)), helper) {
        Message::DisplayModes {
            current,
            own,
            sizes,
            note,
        } => Message::TrackDisplayModes {
            track,
            current,
            own,
            sizes,
            note,
        },
        other => other,
    }
}

/// What a session may do: the person's settings, and less for someone helping from another account.
pub(crate) struct Permissions<'a> {
    pub(crate) clipboard: bool,
    pub(crate) files: bool,
    pub(crate) terminal: bool,
    /// Another account's device, joined by a help code: no privacy screen, no restart.
    pub(crate) helper: bool,
    /// The viewer rebuilds lost video packets from parity (its hello said "fec"): it is sent parity.
    pub(crate) fec: bool,
    /// The viewer sends its codec choice first thing on the control channel (its hello said "codec"): the first
    /// picture waits for it (crate::narrow::start_waits).
    pub(crate) codec_first: bool,
    /// The viewer keeps the pointer shapes it was sent (its hello said "shapes"): one shown again goes as its
    /// fingerprint only (Message::PointerShapeAgain).
    pub(crate) shapes_again: bool,
    #[cfg(windows)]
    pub(crate) startup_screen: Option<queqiao_core::protocol::StartupScreen>,
    /// The controlling device's name as the account's other devices see it (one controller at a time: they are shown
    /// it, and a device asking for a session meanwhile is told it is busy with it).
    pub(crate) controller: String,
    pub(crate) help: Option<&'a mut crate::account::HelpOffer>,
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
                format!("file sent: {name} ({size} bytes, checked by the viewer) after {at:.1} s")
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

/// How a session went.
/// The start of the clipboard text the tests send (each side checks it got the other's).
pub(crate) const CLIPBOARD_TEST_TEXT: &str = "Queqiao clipboard test";

/// Clipboard texts in a session.
#[derive(Default)]
pub(crate) struct ClipboardStats {
    pub(crate) received: u32,
    pub(crate) sent: u32,
    pub(crate) test_received: bool,
    pub(crate) test_sent: bool,
}

impl ClipboardStats {
    fn received(&mut self, text: &str) {
        self.received += 1;
        self.test_received |= text.starts_with(CLIPBOARD_TEST_TEXT);
    }

    fn line(&self) -> String {
        format!(
            "clipboard: {} received, {} sent; test text from the other side received: {}",
            self.received,
            self.sent,
            if self.test_received { "yes" } else { "no" }
        )
    }
}

pub(crate) struct SessionOutcome {
    pub(crate) passed: bool,
    /// How it ended, for the session history (Windows' account mode keeps one).
    #[cfg_attr(not(windows), allow(dead_code))]
    pub(crate) ended: String,
    /// The viewer asked for this PC to be locked when the session ends (its control center's Security).
    #[cfg_attr(not(windows), allow(dead_code))]
    pub(crate) lock_after: bool,
    /// A viewer was connected (and so had this PC's screen and input) at some time in the session.
    pub(crate) connected: bool,
}

/// A session that an error ended: the error, and whether a viewer was connected before it.
pub(crate) struct SessionFailed {
    pub(crate) error: String,
    /// A viewer was connected (and so had this PC's screen and input) before the error.
    pub(crate) connected: bool,
}

impl std::fmt::Display for SessionFailed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.error)
    }
}

impl From<SessionFailed> for String {
    fn from(failed: SessionFailed) -> String {
        failed.error
    }
}

/// Tells the viewer the session ended here (its Leave) when dropped, unless the session ended there. Every way out
/// of the session goes by it: an error that ended it (the capture, at Ctrl+Alt+Del, 2026-12-05) said nothing, and the
/// viewer took the silence for a network change and offered ICE restarts for minutes, its window black.
struct LeaveOnDrop {
    sender: TrackSender,
    armed: bool,
}

impl Drop for LeaveOnDrop {
    fn drop(&mut self) {
        if self.armed {
            self.sender.send_data(Message::Leave.encode());
            // Out before the peer closes the connection.
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

/// A session's connection once it is being made: whether it is, and the peer with the guard that tells the viewer of
/// the end. `session` holds them, so the reason of an error that ends the session reaches the viewer right before its
/// Leave, however `session_with` returned (2026-12-07: an AMD laptop's "encode: 0x80070057" said nothing, and the
/// viewer showed the notice before it, "picture: H.265 4:2:0 10-bit (AMD AMF ...)", as the reason).
#[derive(Default)]
struct Connection {
    /// The viewer was connected at some time (its first `Connected`).
    connected: bool,
    // Dropped in this order: the Leave goes out before the peer closes.
    leave: Option<LeaveOnDrop>,
    peer: Option<Peer>,
}

impl Connection {
    // Arm Leave immediately, including when capture fails after early negotiation.
    fn install(&mut self, peer: Peer) {
        self.leave = Some(LeaveOnDrop {
            sender: peer.track_sender(),
            armed: true,
        });
        self.peer = Some(peer);
    }
}

fn negotiate(
    signal: &mut dyn AgentSignal,
    addresses: Addresses,
) -> Result<(Peer, Duration), String> {
    let start = Instant::now();
    let peer = Peer::start_with(Role::Agent, signal, addresses).map_err(|e| {
        format!(
            "connection negotiation after {} ms: {e}",
            start.elapsed().as_millis()
        )
    })?;
    Ok((peer, start.elapsed()))
}

// Keep the display on its owning thread. Only signaling and transport run
// ahead. Capture and input handling still wait for the screen to settle.
#[cfg(windows)]
fn alongside_display<N: Send, D>(
    network: impl FnOnce() -> N + Send,
    display: impl FnOnce() -> D,
) -> Result<(N, D), String> {
    std::thread::scope(|scope| {
        let worker = std::thread::Builder::new()
            .name("queqiao-start-network".into())
            .spawn_scoped(scope, network)
            .map_err(|e| format!("starting connection setup: {e}"))?;
        let screen = display();
        let peer = worker
            .join()
            .map_err(|_| "connection setup stopped".to_string())?;
        Ok((peer, screen))
    })
}

/// Takes the banner down however the session ends.
pub(crate) struct BannerGuard<'a>(&'a ui::Ui);

impl Drop for BannerGuard<'_> {
    fn drop(&mut self) {
        self.0.session_ended();
    }
}

pub(crate) trait AgentSignal: Signaling + Send {
    fn account(&mut self) -> Option<&mut queqiao_account::Account>;
}

impl AgentSignal for queqiao_transport::Signal {
    fn account(&mut self) -> Option<&mut queqiao_account::Account> {
        None
    }
}

impl AgentSignal for queqiao_account::SessionSignal<'_> {
    fn account(&mut self) -> Option<&mut queqiao_account::Account> {
        Some(self.account_mut())
    }
}

/// One session with one viewer: capture, encode and send the screen, inject the viewer's input. The banner
/// shows it on this PC the whole time; tray and banner actions that are not about the session are put in
/// `deferred`. What the session's lines said is kept afterwards (ui::record_session_details).
#[allow(clippy::too_many_arguments)]
pub(crate) fn session(
    options: &Options,
    signal: &mut dyn AgentSignal,
    viewer: &str,
    viewer_id: &str,
    end: Option<Instant>,
    ui: &ui::Ui,
    permissions: Permissions<'_>,
    links: &mut Links,
    deferred: &mut Vec<PresenceEvent>,
    lines: &mut Vec<String>,
) -> Result<SessionOutcome, SessionFailed> {
    let first = lines.len();
    let local_time = queqiao_core::local_time_minutes();
    let mut connection = Connection::default();
    let outcome = session_with(
        options,
        signal,
        viewer,
        viewer_id,
        end,
        ui,
        permissions,
        links,
        deferred,
        lines,
        &mut connection,
    );
    // First-frame and negotiation failures also end the helper's capture and banner.
    if let Some(link) = links.desktop.as_mut() {
        link.banner(None);
        link.session(false);
    }
    if let Err(error) = &outcome {
        lines.push(format!("the session ended: {error}"));
        // Capture, encoding and negotiation can all fail before a peer exists. The viewer is still
        // waiting on signaling in that case and cannot receive a notice over the data channel.
        if connection.peer.is_none() {
            let _ = signal.send("error", &viewer_reason(error));
        } else if let Some(leave) = connection.leave.as_ref().filter(|leave| leave.armed) {
            // Connected: the viewer shows the notice that comes right before the Leave as the reason (its
            // NOTICE_BEFORE_LEAVE), viewers before this one too.
            leave
                .sender
                .send_data(Message::Notice(ended_reason(error)).encode());
        }
    }
    let connected = connection.connected;
    // The viewer hears of the end now (the Leave), then the connection closes.
    drop(connection);
    // Remove the virtual monitor so Windows shows the PC's own screens again.
    #[cfg(windows)]
    leave_super_screen(links);
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    crate::super_screen::leave(lines);
    ui::record_session_details(viewer, &local_time, &lines[first.min(lines.len())..]);
    outcome.map_err(|error| SessionFailed { error, connected })
}

/// What a viewer reads when the session failed here before the connection was being made: this PC's reason.
fn viewer_reason(error: &str) -> String {
    format!("that PC could not start the session: {error}")
}

/// What a viewer reads when an error here ended the session (nothing else could take the place of what failed).
fn ended_reason(error: &str) -> String {
    format!("the session ended on that PC: {error}")
}

/// The display driver opened by this agent itself (started without the service): its monitors go when it is dropped.
#[cfg(windows)]
static OWN_DRIVER: std::sync::Mutex<Option<queqiao_vdisplay::VirtualDisplay>> =
    std::sync::Mutex::new(None);

/// The Super Screen monitor that is on (its scale changes without it going).
#[cfg(windows)]
static SUPER_MONITOR: std::sync::Mutex<Option<queqiao_vdisplay::MonitorInfo>> =
    std::sync::Mutex::new(None);

/// Super Screen's scale as the desktop helper set it on the sign-in, lock or UAC screen: Windows keeps a scale per
/// user, and the helper's is SYSTEM's (the one those screens use), so the person's own is set to it once their desktop
/// takes input again.
#[cfg(windows)]
static SCALE_OWED: std::sync::Mutex<Option<u16>> = std::sync::Mutex::new(None);

/// The refresh rates a Super Screen is made at (the user, 2026-12-04: "implement higher fps for superscreen, up to
/// 240Hz"; Queqiao's display driver, GNOME's virtual monitors and macOS' all take 24 to 240 Hz).
const SUPER_REFRESH_LEAST: u32 = 24;
const SUPER_REFRESH_MOST: u32 = 240;

/// The most frames a second a screen refreshing at `hz` gives (a 143.9 Hz screen: 144).
pub(crate) fn screen_rate(hz: f64) -> u32 {
    // Variable refresh sources can omit the rate. The capture still produces
    // only actual pictures, paced by the viewer's request (60 at startup).
    if cfg!(unix) && (!hz.is_finite() || hz <= 0.0) {
        return 240;
    }
    (hz.round() as u32).clamp(1, 240)
}

/// The picture's frame rate: what the viewer asked for (0: all the screen shows), at most what the screen gives.
fn picture_rate(asked: u32, screen: u32) -> u32 {
    if asked == 0 {
        screen
    } else {
        asked.min(screen)
    }
}

/// Super Screen's scale (%) when the viewer leaves it to this side (one before 2026-11-28 sends 0): the lowest of
/// Windows' steps that leaves at most 1600 points of height, as desktop monitors are set (1920x1080 and 2560x1440:
/// 100 %, 3840x2160: 150 %, 5120x2880: 200 %, 7680x4320: 300 %).
fn default_super_scale(height: u32) -> u16 {
    [100u16, 125, 150, 175, 200, 225, 250, 300]
        .into_iter()
        .find(|scale| height * 100 <= 1600 * u32::from(*scale))
        .unwrap_or(300)
}

/// The physical size (mm) a virtual screen of `size` pixels reports, for a density matching `scale` (96 DPI at
/// 100 %). Windows derives its own choice of scale from it: at 96 DPI whatever the size, a 3840x2160 screen measured
/// 1016 mm across (46 in), a television to Windows, which then chose 300 % (2026-11-28).
#[cfg_attr(not(windows), allow(dead_code))]
fn super_size_mm(size: (u32, u32), scale: u16) -> (u32, u32) {
    let dpi = 96.0 * f64::from(scale.max(100)) / 100.0;
    let mm = |pixels: u32| (f64::from(pixels) * 25.4 / dpi).round() as u32;
    (mm(size.0), mm(size.1))
}

/// Super Screen's scale set (and read back, as Windows takes a moment with a new monitor): a line for the report.
#[cfg(windows)]
fn set_super_scale(info: &queqiao_vdisplay::MonitorInfo, scale: u16) -> Result<String, String> {
    set_monitor_scale(info, scale, "Super Screen")
}

/// A virtual monitor's scale set and read back (`what`: the report's name for it).
#[cfg(windows)]
fn set_monitor_scale(
    info: &queqiao_vdisplay::MonitorInfo,
    scale: u16,
    what: &str,
) -> Result<String, String> {
    queqiao_vdisplay::topology::set_scale_settled(info, u32::from(scale), what)
}

/// Only the scale of the Super Screen that is on changes (by the desktop helper while another desktop takes input).
#[cfg(windows)]
fn rescale_super_screen(
    scale: u16,
    desktop: Option<&mut service_link::DesktopLink>,
) -> Result<String, String> {
    let info = SUPER_MONITOR
        .lock()
        .ok()
        .and_then(|monitor| *monitor)
        .ok_or("Super Screen is not on")?;
    match off_own_desktop(desktop) {
        Some(link) => {
            let mut lines = Vec::new();
            super_screen_by_helper(link, &info, scale, false, &mut lines)?;
            Ok(lines.join("; "))
        }
        None => set_super_scale(&info, scale),
    }
}

/// The desktop helper's link while it says another desktop than the person's own takes input (the sign-in, lock or
/// UAC screen).
#[cfg(windows)]
fn off_own_desktop(
    desktop: Option<&mut service_link::DesktopLink>,
) -> Option<&mut service_link::DesktopLink> {
    desktop.filter(|link| !link.closed && !link.on_own_desktop())
}

/// Super Screen's change of the screens made by the desktop helper (`only`: the monitor made the only screen, else
/// only its scale set): Windows changes the screens only for a thread on the desktop that takes input, and this agent's
/// is the person's own (access denied on the sign-in, lock and UAC screens). The virtual screen's index among the
/// screens the capture counts; the helper's pictures meanwhile are left out (the screens change under them).
#[cfg(windows)]
fn super_screen_by_helper(
    link: &mut service_link::DesktopLink,
    info: &queqiao_vdisplay::MonitorInfo,
    scale: u16,
    only: bool,
    lines: &mut Vec<String>,
) -> Result<usize, String> {
    let monitor = queqiao_local::VirtualMonitor {
        id: info.monitor_id,
        adapter_low: info.adapter_luid_low,
        adapter_high: info.adapter_luid_high,
        target: info.target_id,
        width: info.preferred.width,
        height: info.preferred.height,
        refresh: info.preferred.refresh_hz,
    };
    if !monitor.takes(scale) {
        return Err(format!(
            "the desktop helper makes no Super Screen of {}x{} at {} Hz and {scale} %",
            monitor.width, monitor.height, monitor.refresh
        ));
    }
    link.change_screens(monitor, scale, only);
    // The helper tries each step for a while as Windows sets the monitor up (at most about 33 s).
    let until = Instant::now() + Duration::from_secs(40);
    while let Some(left) = until.checked_duration_since(Instant::now()) {
        match link.next(left) {
            Some(FromHelper::SuperScreen(outcome)) => {
                let (index, report) = outcome?;
                lines.extend(report.lines().map(str::to_string));
                if let Ok(mut owed) = SCALE_OWED.lock() {
                    *owed = Some(scale);
                }
                return Ok(usize::from(index));
            }
            None if link.closed => break,
            _ => {}
        }
    }
    Err(if link.closed {
        "the desktop helper is gone".into()
    } else {
        "the desktop helper did not answer within 40 s".into()
    })
}

/// Super Screen's scale for the person once their desktop takes input again, when the desktop helper set it meanwhile
/// (SYSTEM's, see [`SCALE_OWED`]): a line for the report.
#[cfg(windows)]
fn owed_super_scale() -> Option<String> {
    let scale = SCALE_OWED.lock().ok()?.take()?;
    let info = (*SUPER_MONITOR.lock().ok()?)?;
    Some(match set_super_scale(&info, scale) {
        Ok(line) => format!("{line} (for the person, as the desktop helper had set it)"),
        Err(error) => format!("Super Screen, for the person: {error}"),
    })
}

/// Super Screen's monitors go: through the service, or this agent's own driver handle.
#[cfg(windows)]
fn leave_super_screen(links: &mut Links) {
    if let Some(service) = links.service.as_mut() {
        let _ = service.remove_monitors();
    }
    if let Ok(mut own) = OWN_DRIVER.lock() {
        own.take();
    }
    if let Ok(mut monitor) = SUPER_MONITOR.lock() {
        monitor.take();
    }
    if let Ok(mut owed) = SCALE_OWED.lock() {
        owed.take();
    }
}

/// Windows may briefly enumerate the removed virtual output with the same index and size
/// as the ordinary monitor. Wait for the display path to disappear before reopening capture.
#[cfg(windows)]
fn restore_ordinary_screen(
    links: &mut Links,
    before: usize,
    stand_in: bool,
    lines: &mut Vec<String>,
) -> Result<usize, String> {
    let virtual_monitor = SUPER_MONITOR.lock().ok().and_then(|monitor| *monitor);
    leave_super_screen(links);
    let deadline = Instant::now() + Duration::from_secs(4);
    loop {
        let gone = virtual_monitor.is_none_or(|monitor| {
            matches!(queqiao_vdisplay::topology::gdi_name(&monitor), Ok(None))
        });
        if gone && let Ok(screens) = queqiao_capture::screens() {
            if !screens.is_empty() {
                return Ok(if before < screens.len() { before } else { 0 });
            }
            if stand_in {
                return stand_in_screen(links, None, lines);
            }
            if links.desktop.as_ref().is_some_and(|link| !link.closed) && virtual_monitor.is_none()
            {
                return Ok(before);
            }
        }
        if Instant::now() >= deadline {
            return Err("ordinary screen topology did not return".into());
        }
        std::thread::sleep(Duration::from_millis(150));
    }
}

/// Super Screen on: the service adds the virtual monitor (only it may open the display driver), this session makes it
/// the only screen (the PC's own go dark) with the scale asked for; its index among the screens the capture counts.
#[cfg(windows)]
fn enter_super_screen(
    links: &mut Links,
    mode: (u32, u32, u32),
    scale: u16,
    lines: &mut Vec<String>,
) -> Result<usize, String> {
    use queqiao_vdisplay::{Mode, MonitorConfig, MonitorInfo, VirtualDisplay};
    let size_mm = super_size_mm((mode.0, mode.1), scale);
    let info = match links.service.as_mut() {
        Some(service) => {
            let (low, high, target) = service.add_monitor(1, mode, size_mm)?;
            MonitorInfo::located(1, low, high, target, Mode::new(mode.0, mode.1, mode.2))
        }
        // Started without the service (tests, an agent run by hand as an administrator): the driver opened here, where
        // Windows lets this process (only SYSTEM and administrators may); the monitor goes with this process's handle.
        None => {
            let mut own = OWN_DRIVER
                .lock()
                .map_err(|_| "the display driver's lock broke".to_string())?;
            if own.is_none() {
                *own = Some(VirtualDisplay::open().map_err(|e| {
                    format!("Super Screen needs the Queqiao service, or Queqiao run as an administrator ({})", e.message())
                })?);
            }
            let driver = own.as_ref().ok_or("no display driver")?;
            let _ = driver.remove_monitor(1);
            driver
                .add_monitor(
                    &MonitorConfig::new(1, Mode::new(mode.0, mode.1, mode.2))
                        .physical_size_mm(size_mm.0, size_mm.1),
                )
                .map_err(|e| e.message())?
        }
    };
    // Not left on beside the PC's own screens when it cannot be the only one: the viewer would see an empty second
    // screen while every window stays on the PC's.
    let on = only_screen(&info, scale, links.desktop.as_mut(), lines);
    if on.is_err() {
        leave_super_screen(links);
    }
    on
}

/// The virtual screen that stands in when this PC has no screen on (the user, 2026-12-02: a laptop with its lid closed
/// could not be controlled; with "keep working with the lid closed" it runs on, its screen off): this size, at 100%.
#[cfg(windows)]
const STAND_IN_MODE: (u32, u32, u32) = (1920, 1080, 60);

/// Whether Windows shows the desktop on no screen at all (none attached to it).
#[cfg(windows)]
fn no_screen_on() -> bool {
    queqiao_capture::screens().is_ok_and(|screens| screens.is_empty())
}

/// No screen on (the lid closed and no monitor plugged in, or a PC with none): a virtual screen of Queqiao's display
/// driver stands in, as Super Screen's (the same monitor: Super Screen at the viewer's size replaces it, and it comes
/// back when Super Screen goes off), until the session ends; the viewer is told. Its index among the screens.
#[cfg(windows)]
fn stand_in_screen(
    links: &mut Links,
    peer: Option<&queqiao_transport::Peer>,
    lines: &mut Vec<String>,
) -> Result<usize, String> {
    let index = enter_super_screen(links, STAND_IN_MODE, 100, lines).map_err(|error| {
        lines.push(format!(
            "no screen is on here, and no virtual one stands in: {error}"
        ));
        error
    })?;
    lines.push(format!(
        "no screen is on here: a virtual one stands in ({}x{} at {} Hz)",
        STAND_IN_MODE.0, STAND_IN_MODE.1, STAND_IN_MODE.2
    ));
    if let Some(peer) = peer {
        peer.send_data(Message::Notice(queqiao_core::protocol::NO_SCREEN_STAND_IN.into()).encode());
    }
    Ok(index)
}

/// A screen added beside this PC's own (`Command::AddScreen`; the user, 2026-12-03, for a user's request: a "+" beside
/// the screens' tabs): monitor `id` of Queqiao's display driver (2 to 4; 1 is Super Screen's),
/// added by the service (or this agent's own driver handle, without the service), turned on to the right of the
/// screens that are on, which stay as they are, at the scale asked for. The monitor and its index among the screens
/// the capture counts; taken away again if it does not come up.
#[cfg(windows)]
fn add_screen(
    links: &mut Links,
    id: u32,
    mode: (u32, u32, u32),
    scale: u16,
    lines: &mut Vec<String>,
) -> Result<(queqiao_vdisplay::MonitorInfo, usize), String> {
    use queqiao_vdisplay::{Mode, MonitorConfig, MonitorInfo, VirtualDisplay, topology};
    let size_mm = super_size_mm((mode.0, mode.1), scale);
    let info = match links.service.as_mut() {
        Some(service) => {
            let (low, high, target) = service.add_monitor(id, mode, size_mm)?;
            MonitorInfo::located(id, low, high, target, Mode::new(mode.0, mode.1, mode.2))
        }
        None => {
            let mut own = OWN_DRIVER
                .lock()
                .map_err(|_| "the display driver's lock broke".to_string())?;
            if own.is_none() {
                *own = Some(VirtualDisplay::open().map_err(|e| {
                    format!(
                        "adding a screen needs the Queqiao service, or Queqiao run as an administrator ({})",
                        e.message()
                    )
                })?);
            }
            let driver = own.as_ref().ok_or("no display driver")?;
            let _ = driver.remove_monitor(id);
            driver
                .add_monitor(
                    &MonitorConfig::new(id, Mode::new(mode.0, mode.1, mode.2))
                        .physical_size_mm(size_mm.0, size_mm.1),
                )
                .map_err(|e| e.message())?
        }
    };
    // Windows sets a new monitor up in a moment: each step is tried for up to 8 s.
    let mut placed = || -> Result<(String, usize), String> {
        let waited = Instant::now();
        let too_long = || waited.elapsed() > Duration::from_secs(8);
        loop {
            match topology::beside(&info) {
                Ok(()) => break,
                Err(_) if !too_long() => std::thread::sleep(Duration::from_millis(200)),
                Err(error) => {
                    return Err(format!(
                        "the screen could not be put beside this PC's own: {}",
                        error.message()
                    ));
                }
            }
        }
        let name = loop {
            if let Ok(Some(name)) = topology::gdi_name(&info) {
                break name;
            }
            if too_long() {
                return Err("Windows did not set the added screen up (it has no name)".into());
            }
            std::thread::sleep(Duration::from_millis(200));
        };
        lines.push(match set_monitor_scale(&info, scale, "added screen") {
            Ok(line) => line,
            Err(error) => format!("added screen: {error}"),
        });
        loop {
            if let Some(index) = queqiao_capture::screen_index_named(&name) {
                return Ok((name, index));
            }
            if too_long() {
                return Err("the added screen is not among the screens".into());
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    };
    match placed() {
        Ok((name, index)) => {
            lines.push(format!(
                "a screen added beside this PC's own: {}x{} at {} Hz, {name} (monitor {id}), screen {}",
                mode.0,
                mode.1,
                mode.2,
                index + 1
            ));
            Ok((info, index))
        }
        Err(error) => {
            remove_added_screen(links, id);
            Err(error)
        }
    }
}

/// An added screen taken away (its monitor goes; Windows puts its windows on the screens left).
#[cfg(windows)]
fn remove_added_screen(links: &mut Links, id: u32) {
    if let Some(service) = links.service.as_mut() {
        let _ = service.remove_monitor(id);
    } else if let Ok(own) = OWN_DRIVER.lock()
        && let Some(driver) = own.as_ref()
    {
        let _ = driver.remove_monitor(id);
    }
}

/// What each screen the capture counts is (`Message::ScreenKinds`): added by this session, Queqiao's virtual screen
/// standing in (Super Screen, or no screen on), or this PC's own.
#[cfg(windows)]
fn screen_kinds(added: &[(u32, queqiao_vdisplay::MonitorInfo)]) -> Vec<u8> {
    use queqiao_core::protocol::{SCREEN_ADDED, SCREEN_OWN, SCREEN_VIRTUAL};
    use queqiao_vdisplay::topology;
    let added: Vec<String> = added
        .iter()
        .filter_map(|(_, info)| topology::gdi_name(info).ok().flatten())
        .collect();
    let standing_in = SUPER_MONITOR
        .lock()
        .ok()
        .and_then(|monitor| *monitor)
        .and_then(|monitor| topology::gdi_name(&monitor).ok().flatten());
    queqiao_capture::screen_names()
        .unwrap_or_default()
        .iter()
        .map(|name| {
            if added.iter().any(|one| one.eq_ignore_ascii_case(name)) {
                SCREEN_ADDED
            } else if standing_in
                .as_ref()
                .is_some_and(|one| one.eq_ignore_ascii_case(name))
            {
                SCREEN_VIRTUAL
            } else {
                SCREEN_OWN
            }
        })
        .collect()
}

/// The virtual monitor (just added) made the only screen and kept so, at the scale asked for: by this agent, or by
/// the desktop helper while another desktop takes input (the user, 2026-12-05: Super Screen at the lock screen). Its
/// index among the screens the capture counts.
#[cfg(windows)]
fn only_screen(
    info: &queqiao_vdisplay::MonitorInfo,
    scale: u16,
    desktop: Option<&mut service_link::DesktopLink>,
    lines: &mut Vec<String>,
) -> Result<usize, String> {
    let index = match off_own_desktop(desktop) {
        Some(link) => super_screen_by_helper(link, info, scale, true, lines)?,
        None => {
            let name = queqiao_vdisplay::topology::make_only_with(
                info,
                u32::from(scale),
                lines,
                |name| start_encoder_probe(Some(name)),
            )?;
            // Windows lists it among the screens to capture a moment after it has its name.
            let named = Instant::now();
            loop {
                if let Some(index) = queqiao_capture::screen_index_named(&name) {
                    break index;
                }
                if named.elapsed() > Duration::from_secs(8) {
                    return Err(
                        "Windows did not set the virtual screen up (not among the screens)".into(),
                    );
                }
                std::thread::sleep(Duration::from_millis(200));
            }
        }
    };
    if let Ok(mut monitor) = SUPER_MONITOR.lock() {
        *monitor = Some(*info);
    }
    Ok(index)
}

/// During Super Screen, the display having changed: when Windows turned the PC's own screens on again (one woke, or
/// Windows applied a stored layout anew), the virtual screen made the only one again, so that the viewer does not get
/// an empty second screen while the windows are on the PC's.
#[cfg(windows)]
fn super_screen_kept_only() -> Option<String> {
    use queqiao_vdisplay::topology;
    let info = (*SUPER_MONITOR.lock().ok()?)?;
    if !topology::others_active(&info).ok()? {
        return None;
    }
    Some(match topology::only(&info) {
        Ok(()) => {
            // Windows applies the change in a moment; the capture opens on it after.
            std::thread::sleep(Duration::from_millis(300));
            "Super Screen: Windows turned this PC's own screens on again; the virtual screen made the only one again"
                .to_string()
        }
        Err(e) => format!(
            "Super Screen: Windows turned this PC's own screens on again, and the virtual screen could not be made the only one: {}",
            e.message()
        ),
    })
}

#[allow(clippy::too_many_arguments)]
fn session_with(
    options: &Options,
    signal: &mut dyn AgentSignal,
    viewer: &str,
    viewer_id: &str,
    end: Option<Instant>,
    ui: &ui::Ui,
    permissions: Permissions<'_>,
    links: &mut Links,
    deferred: &mut Vec<PresenceEvent>,
    lines: &mut Vec<String>,
    connection: &mut Connection,
) -> Result<SessionOutcome, String> {
    let Permissions {
        clipboard: share_clipboard,
        files: receive_files,
        terminal: allow_terminal,
        helper,
        fec,
        codec_first,
        shapes_again,
        #[cfg(windows)]
        startup_screen,
        controller,
        mut help,
    } = permissions;
    // Told once per secure desktop that someone helping cannot operate it.
    let mut secure_refused_told = false;
    let startup = Instant::now();
    #[cfg(windows)]
    let _awake = power::SessionAwake::start(lines);
    ui.session_started(viewer)
        .map_err(|e| format!("the banner could not be shown, so the session is refused: {e}"))?;
    let _banner = BannerGuard(ui);
    // macOS: the display wakes and the Mac stays awake while the session lasts.
    #[cfg(target_os = "macos")]
    let _awake = crate::mac::keep_awake::SessionAwake::start(lines);
    let frequency = qpc_frequency() as f64;
    let ms = |ticks: i64| ticks as f64 * 1000.0 / frequency;

    // This PC's own capture; none while another desktop takes input (the sign-in, lock, Ctrl+Alt+Del or UAC
    // screen), whose pictures come from the service's desktop helper.
    let (mut secure_switches, mut secure_frames, mut secure_inputs) = (0u32, 0u32, 0u32);
    // Windows: pieces of text typed on a phone that went to the helper as keys.
    #[cfg(windows)]
    let mut typed_as_keys = 0u32;
    // Linux: since when, and on which screen, the helper showed a viewer a screen off the person's own desktop (the
    // sign-in or lock screen, where GNOME shows no notice): told to the person afterwards.
    let mut unseen: Option<(String, String)> = None;
    // The agent for the sign-in screen tells at once (the service ends it as soon as someone signs in there).
    let mut sign_in_told = false;
    // macOS: the login window shows no other program's window (no banner there), so the next person to sign in is
    // told, as on Linux.
    #[cfg(target_os = "macos")]
    if options.logon {
        unseen = Some((queqiao_core::local_time_minutes(), "Greeter".into()));
    }
    if let Some(link) = links.desktop.as_mut() {
        for name in link.poll_desktop() {
            lines.push(format!("input desktop: {name}"));
        }
        link.end_pressed = false;
        link.no_banner = None;
        link.session(true);
        link.banner(Some(viewer));
    }
    // Linux: a session that starts on the lock or sign-in screen goes to the helper at once (this PC's own capture
    // would work there too, and on GNOME would ask the person through the portal, on a screen nobody can answer).
    #[cfg(not(windows))]
    let off_own_desktop = cfg!(target_os = "linux")
        && links
            .desktop
            .as_ref()
            .is_some_and(|link| !link.closed && !link.on_own_desktop());
    // No screen on here (a laptop's lid closed with no monitor plugged in, or a PC with none): a virtual one stands
    // in for this account's devices (not for someone helping from another account; not at the sign-in screen, whose
    // agent runs in session 0 and sees no screens anyway). When it was last tried, so a failure is not tried again at
    // every turn of the loop.
    #[cfg(windows)]
    let may_stand_in = !options.logon && !helper && links.service.is_some();
    #[cfg(windows)]
    let mut stand_in_tried: Option<Instant> = None;
    #[cfg(windows)]
    let mut stand_in = false;
    // Startup selection happens after approval and the visible session banner, before
    // any ordinary desktop is captured or an encoder is created. The normal path and
    // fallback use exactly the same capture, helper and encoder initialization.
    let mut super_screen: Option<usize> = None;
    let mut super_refresh = 0u32;
    #[cfg(windows)]
    let mut startup_note = None;
    #[cfg(windows)]
    if let Some(request) = startup_screen.filter(|_| !helper && !options.logon) {
        let before = queqiao_capture::screens()
            .ok()
            .and_then(|list| list.iter().position(|s| s.primary))
            .unwrap_or(0);
        let mode = (
            u32::from(request.width),
            u32::from(request.height),
            SUPER_REFRESH_MOST,
        );
        let (network, display) = alongside_display(
            || negotiate(signal, Addresses::All),
            || enter_super_screen(links, mode, request.scale, lines),
        )?;
        let (peer, elapsed) = network?;
        connection.install(peer);
        lines.push(format!(
            "session startup: connection negotiated in {} ms alongside Super Screen ({} ms since startup)",
            elapsed.as_millis(),
            startup.elapsed().as_millis()
        ));
        match display {
            Ok(_) => {
                super_screen = Some(before);
                super_refresh = mode.2;
                startup_note = Some(String::new());
                lines.push(format!(
                    "session startup: Super Screen first, {}x{} at {}%",
                    mode.0, mode.1, request.scale
                ));
            }
            Err(error) => {
                lines.push(format!(
                    "session startup: Super Screen unavailable: {error}"
                ));
                startup_note = Some(queqiao_core::text::tr_known(&error));
            }
        }
    }
    // NVIDIA's encoder: its preset from this PC's measured encode times (preset.rs), said before any encoder opens. A
    // step waits in `preset_step` for the next frame, made with a new encoder as a keyframe.
    let mut preset_watch = crate::preset::PresetWatch::start(Instant::now());
    let mut preset_step: Option<crate::preset::Step> = None;
    let mut preset_encoder = String::new();
    let mut preset_steps: Vec<String> = Vec::new();
    let mut prepare = |links: &mut Links,
                       lines: &mut Vec<String>,
                       _super: bool|
     -> Result<_, String> {
        #[cfg(windows)]
        let starting_super = _super;
        #[cfg(windows)]
        let own = {
            let retry = !options.logon && self::off_own_desktop(links.desktop.as_mut()).is_none();
            let mut picture = crate::win::first_desktop_picture(retry, lines);
            if picture.is_err() && !starting_super && may_stand_in && no_screen_on() {
                stand_in_tried = Some(Instant::now());
                stand_in = stand_in_screen(links, None, lines).is_ok();
                if stand_in {
                    picture = crate::win::first_desktop_picture(retry, lines);
                }
            }
            picture
        };
        #[cfg(not(windows))]
        let own = if off_own_desktop {
            Err("another screen takes input".to_string())
        } else {
            match Duplicator::primary() {
                Ok(mut own) => {
                    let snapshot = own.snapshot_image().map_err(describe)?;
                    Ok((own, snapshot))
                }
                Err(error) => Err(describe(error)),
            }
        };
        let (duplicator, info, device, context, snapshot) = match own {
            Ok((own, snapshot)) => {
                let (info, device, context) = (
                    own.info().clone(),
                    own.device().clone(),
                    own.context().clone(),
                );
                (Some(own), info, device, context, snapshot)
            }
            #[cfg(windows)]
            Err(error) if starting_super => return Err(error),
            Err(error) => {
                let Some(link) = links.desktop.as_mut() else {
                    return Err(error);
                };
                lines.push(format!(
                    "session startup: trying the desktop helper after {error}"
                ));
                // No screens to see from here (the agent at the sign-in screen runs in session 0): a device on the first
                // GPU, and the screen's place as the helper says.
                let opened = queqiao_capture::screen_device(None)
                    .or_else(|_| queqiao_capture::first_device())
                    .map_err(|e| format!("desktop helper video device: {}", describe(e)))?;
                link.capture(opened.index);
                let snapshot = first_helper_picture(link)?;
                let mut info = opened.info;
                match link.screen {
                    Some(screen) => {
                        (info.left, info.top) = (screen.left, screen.top);
                        (info.width, info.height) = (screen.width, screen.height);
                    }
                    None => (info.width, info.height) = (snapshot.width, snapshot.height),
                }
                secure_switches += 1;
                lines.push(format!(
                    "this PC's own desktop does not take input now ({}): pictures and input through the desktop helper",
                    error
                ));
                (None, info, opened.device, opened.context, snapshot)
            }
        };
        #[cfg(windows)]
        if starting_super
            && startup_screen.is_some_and(|s| {
                (snapshot.width, snapshot.height) != (u32::from(s.width), u32::from(s.height))
            })
        {
            return Err("Super Screen is not yet the active desktop".into());
        }
        #[cfg(windows)]
        lines.push(format!(
            "desktop capture: {} on {} ({})",
            info.method, info.adapter, info.output
        ));
        let latest = upload(&device, &snapshot)
            .map_err(|error| format!("upload first desktop picture: {error}"))?;
        lines.push(format!(
            "session startup: first desktop picture ready after {} ms",
            startup.elapsed().as_millis()
        ));
        let fps = options.fps.unwrap_or(screen_rate(info.refresh_hz).min(60));
        let screen = (snapshot.width, snapshot.height);
        // Encoders keep long-term references only for a viewer whose decoder takes recovery frames (it says so: recover.rs).
        queqiao_codec::want_recovery(false);
        // The GPU's encoders, unless its H.264 failed at once here since Queqiao started (fallback.rs): then the CPU's.
        queqiao_codec::want_software(
            crate::fallback::failed_before(Setup::h264(None, false)).is_some(),
        );
        let encoder_start = Instant::now();
        let encoder = ScreenEncoder::new(&device, &context, screen, fps, options.fps.is_some())
            .map_err(|e| format!("encoder: {}", describe(e)))?;
        lines.push(format!(
            "session startup: encoder opened in {} ms",
            encoder_start.elapsed().as_millis()
        ));
        Ok((
            duplicator, info, device, context, latest, screen, fps, encoder,
        ))
    };
    let prepared = prepare(links, lines, super_screen.is_some());
    #[cfg(windows)]
    let prepared = match (prepared, super_screen) {
        (Err(error), Some(before)) => {
            lines.push(format!(
                "session startup: Super Screen failed, restoring desktop: {error}"
            ));
            startup_note = Some(
                if error.starts_with("encoder:") {
                    queqiao_core::protocol::SUPER_ENCODER_FAILED
                } else {
                    queqiao_core::protocol::SUPER_CAPTURE_FAILED
                }
                .to_owned(),
            );
            super_screen = None;
            super_refresh = 0;
            restore_ordinary_screen(links, before, false, lines)?;
            prepare(links, lines, false)
        }
        (result, _) => result,
    };
    let (
        mut duplicator,
        mut info,
        mut device,
        mut context,
        mut latest,
        mut screen,
        fps,
        mut encoder,
    ) = prepared?;
    #[cfg(windows)]
    let mut stand_in_untold = stand_in;
    let config = encoder.config().clone();
    lines.push(format!(
        "screen {}x{} at {:.0} Hz on {}",
        info.width, info.height, info.refresh_hz, info.adapter
    ));
    // Wayland: which portal session (and whether the person's earlier answer was kept).
    if info.adapter == "Wayland" {
        lines.push(format!("captured through the {}", info.output));
    }
    // macOS: ScreenCaptureKit, or CGDisplayStream (and why, where ScreenCaptureKit gave no picture).
    if info.adapter == "macOS" {
        lines.push(format!("captured through {}", info.method));
    }
    // Discrete before integrated: the screen's GPU captures, and encodes too (moving each picture to another GPU is
    // not built), so a screen on the integrated GPU is said.
    if let Some(first) = queqiao_capture::preferred_gpu_besides(&info.adapter) {
        lines.push(format!(
            "the screen is on {}; {first} comes first (discrete before integrated), but encoding stays on the screen's GPU",
            info.adapter
        ));
    }
    lines.push(format!(
        "encoder: {} ({}) at {}x{}, {} fps, {:.1} Mbit/s; convert: {}",
        encoder.encoder().name(),
        if encoder.encoder().is_hardware() {
            "hardware"
        } else {
            "software"
        },
        config.width,
        config.height,
        config.fps,
        f64::from(config.bitrate) / 1e6,
        encoder.converter_description()
    ));
    let mut injector = Injector::new(ScreenRect {
        left: info.left,
        top: info.top,
        width: info.width,
        height: info.height,
    });
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    lines.push(format!("input through {}", injector.describe()));
    // A viewer's fingers (a phone's tablet touch mode) and game controllers, where this PC takes them: the viewer
    // learns which once the channel is open (Message::InputKinds).
    let mut touch = queqiao_input::Touch::new();
    // On another desktop (sign-in, lock, UAC), where the desktop helper takes a mouse and keys only, the first finger
    // is the mouse (queqiao_input::TouchAsMouse); the touches that came there, for the report.
    let mut touch_mouse = queqiao_input::TouchAsMouse::new();
    let mut secure_touches = 0u32;
    let mut gamepads = queqiao_input::Gamepads::new();
    let gamepads_here = queqiao_input::Gamepads::available();
    // The viewer's Caps Lock, followed here (Message::CapsLock).
    let mut caps_lock = CapsLockFollow::default();
    // The screen shown (counted as queqiao_capture::screens does) and the picture size the viewer chose.
    // A resolution this session changes: put back when it ends (see ChangedMode).
    let mut changed_mode = ChangedMode(None);
    let mut screen_index = queqiao_capture::screens()
        .ok()
        .and_then(|list| list.iter().position(|s| s.primary))
        .unwrap_or(0);
    let mut resolution_limit: Option<(u32, u32)> = None;
    // A change the viewer asked for, on trial; the last setup that encoded a frame; the viewer's H.265 (`protocol::hevc`
    // bits, with its codec choice): what an encode error steps down to (fallback.rs).
    let mut trial = ChangeTrial::<Setup>::default();
    let mut last_good: Option<Setup> = None;
    let mut viewer_hevc = 0u8;
    #[cfg(windows)]
    let mut hdr_offer: Option<(bool, Command)> = None;
    let mut automatic_video = true;
    let mut video_clock = VideoClock::default();
    macro_rules! setup_now {
        () => {
            Setup {
                codec: encoder.codec(),
                format: encoder.format(),
                limit: resolution_limit,
                software: !encoder.encoder().is_hardware(),
            }
        };
    }

    lines.push(format!("viewer: {viewer}"));
    let started = Instant::now();
    // The media loop has its own clock. Count the time already spent connected
    // during display setup against the first codec and bandwidth wait budgets.
    let network_start = if connection.peer.is_some() {
        startup
    } else {
        started
    };
    if connection.peer.is_none() {
        // Someone helping from another account learns only the address the server connection uses.
        let addresses = if helper {
            Addresses::RouteOnly
        } else {
            Addresses::All
        };
        let (peer, elapsed) = negotiate(signal, addresses)?;
        connection.install(peer);
        lines.push(format!(
            "session startup: connection negotiated in {} ms ({} ms since startup)",
            elapsed.as_millis(),
            startup.elapsed().as_millis()
        ));
    }
    let peer = connection.peer.as_ref().expect("installed connection");
    let leave = connection.leave.as_mut().expect("installed leave guard");
    let mut gamepad_errors = 0u32;
    let mut gamepad_error = |index: u8,
                             error: String,
                             stats: &mut Stats,
                             lines: &mut Vec<String>| {
        stats.inject_failures += 1;
        gamepad_errors = gamepad_errors.saturating_add(1);
        #[cfg(target_os = "macos")]
        if gamepad_errors == 1 {
            let notice = queqiao_core::text::tr(
                "OpenJoystickDriver could not deliver gamepad input. Open it on the Mac, check virtual gamepad output and reconnect.",
            );
            peer.send_data(Message::Notice(notice.to_owned()).encode());
        }
        if gamepad_errors <= GAMEPAD_ERROR_LINES {
            lines.push(format!("game controller {}: {error}", index + 1));
        }
        stats.last_inject_error = error;
    };
    lines.extend(peer.candidates().iter().cloned());
    // macOS: the viewer learns at once why its mouse and keyboard would do nothing (Accessibility not allowed).
    #[cfg(target_os = "macos")]
    if let Some(reason) = crate::mac::permissions::input_refusal() {
        lines.push(format!("input: {reason}"));
        peer.send_data(Message::Notice(reason).encode());
    }
    // Parity for the video: lost packets are rebuilt at once instead of after a round trip.
    peer.send_fec(fec);
    lines.push(if fec {
        "video parity (FEC): on, the viewer rebuilds lost packets from it".to_string()
    } else {
        "video parity (FEC): off, the viewer does not use it".to_string()
    });
    // This PC's sound, captured and sent from its own thread (the viewer can turn it off).
    // Held (nothing sent) while this PC is locked and its password not yet given: set with the lock gate below each
    // pass, and from the start when it is locked now (the gate first looks later: the check of 2026-11-29, L-2).
    let sound_held = Arc::new(AtomicBool::new(
        options.logon || options.test_locked || lock_gate::locked_now(),
    ));
    let mut sound = start_sound(peer, options, &sound_held, lines);
    // The system refuses Queqiao the recording of this PC's sound (security software that lets only the programs it
    // trusts record): the viewer is told once, and again when the sound comes after all.
    let mut sound_refused = false;
    let _tone = if options.sound_test {
        Tone::start(options.sound_device.clone(), TEST_TONE_HZ)
            .map_err(|error| lines.push(format!("sound test: no tone ({error})")))
            .ok()
    } else {
        None
    };
    let mut sound_report = Vec::new();
    let mut privacy_check_due = false;
    // The viewer's microphone: played into a virtual microphone while it comes; the test listens to that.
    let mut microphone: Option<(queqiao_audio::Player, queqiao_audio::VirtualMicrophone)> = None;
    let mut microphone_packets = 0u64;
    type ToneCheck = std::thread::JoinHandle<Result<(u32, u32), String>>;
    let mut microphone_check: Option<ToneCheck> = None;
    // The viewer's "make it that PC's default microphone" (on unless it says otherwise); while the microphone comes,
    // what making it the default changed (put back when it stops or the session ends), and who records.
    let mut microphone_as_default = true;
    // (Put back however the session ends: an error that leaves it early drops it.)
    let mut microphone_default: Option<crate::microphone::MadeDefault> = None;
    let mut microphone_watch: Option<queqiao_audio::MicrophoneWatch> = None;
    let mut microphone_changes = 0u32;
    // Whether this PC has an AV1 encoder: asked in the background from now, ready before the viewer says which codec
    // it wants (asked then, in this loop, it held input and pings for about 450 ms at each session's start).
    start_encoder_probe(None);
    // That PC's pointer shape as last sent, and how many were sent or left out.
    let mut last_pointer: Option<queqiao_core::protocol::PointerShape> = None;
    let (mut pointer_shapes, mut pointer_skipped) = (0u32, 0u32);
    // The pointer shapes the viewer keeps (their fingerprints; the first POINTER_SHAPES_KEPT sent in full, as the viewer
    // counts them), and how many went as a fingerprint only.
    let mut shapes_kept: Vec<u64> = Vec::new();
    let mut pointer_again = 0u32;
    // The pointer hidden or shown, and shapes with nothing to see: the first few go into the report, with what Windows
    // says of its pointer then (a viewer's pointer went while a window was dragged, 2026-12-05).
    let mut pointer_events = 0u32;
    // The local keyboard and mouse off while the privacy screen is up.
    let mut local_block: Option<queqiao_input::LocalInputBlock> = None;
    // The speakers this session muted: put back when it ends, however it ends (an error that ends it early included),
    // unless the viewer asked that they stay muted.
    let mut speakers = crate::speakers::MutedSpeakers::new(options.sound_device.clone());
    // The viewer's "lock that PC when the session ends".
    let mut lock_requested = false;
    // The viewer's drawing on this PC's screen (annotate.rs), while drawing mode is on there.
    let mut drawing = crate::annotate::Drawing::default();
    // Adaptive bitrate: start at the transport's starting estimate, then follow the estimate (85 % of it),
    // never above the size-based bitrate the encoder was opened with.
    // The viewer's picture settings change the highest bitrate (quality) and the frame interval (frame rate).
    let mut size_bitrate = config.bitrate;
    // The quality the viewer chose (a share of the size-based bitrate), kept when the size changes.
    let mut quality_factor = 1.0f64;
    // A bitrate ceiling the viewer typed in (bit/s), instead of the preset's share of the size-based one.
    let mut custom_bitrate: Option<u32> = None;
    let mut max_bitrate = picture_ceiling(
        size_bitrate,
        encoder.format(),
        quality_factor,
        custom_bitrate,
    );
    let mut last_estimate = start_bitrate();
    // The last keyframe's size: a still-screen refresh waits until the link carries one quickly (see below).
    let mut last_keyframe_bytes = 0usize;
    // The last keyframe's bytes per bit/s of the bitrate it was made at, and keyframes made at a lower bitrate to go
    // within KEYFRAME_TIME (narrow.rs).
    let mut keyframe_weight: Option<f64> = None;
    let mut keyframes_lighter = 0u32;
    // The encoder's target follows the frames it really makes (RateFit).
    let mut rate_fit = RateFit::new();
    // The estimate kept from collapsing while little is sent, and str0m's probes kept near what the picture needs
    // (estimate.rs).
    let mut estimate_guard = crate::estimate::Guard::default();
    let mut last_desired: u64;
    macro_rules! set_range {
        () => {
            set_range!(rate_fit.probe_target(last_estimate, max_bitrate))
        };
        ($desired:expr) => {{
            last_desired = $desired;
            peer.set_bitrate_range(u64::from(MIN_BITRATE), last_desired);
        }};
    }
    set_range!();
    let start_bitrate = adapted_bitrate(last_estimate, max_bitrate);
    if start_bitrate != encoder.bitrate()
        && let Err(error) = encoder.set_bitrate(start_bitrate)
    {
        lines.push(format!(
            "the encoder keeps {:.1} Mbit/s: {}",
            f64::from(encoder.bitrate()) / 1e6,
            describe(error)
        ));
    }
    let mut bitrate_changes = 0u32;
    let mut course: Vec<String> = Vec::new();
    let mut course_at = (Instant::now(), 0usize, 0u32, 0u32);
    // This second's longest backlog in the video's send queue, and the frames held back for it (the course's q and h).
    let mut course_queue = Duration::ZERO;
    let mut course_held = 0u32;
    // The report: every frame's size and each keyframe's (kB).
    let mut frame_sizes: Vec<f64> = Vec::new();
    let mut keyframe_sizes: Vec<String> = Vec::new();
    // Tests (--frame-times): a line for each frame sent.
    let mut frame_times = options
        .frame_times
        .as_ref()
        .and_then(|path| std::fs::File::create(path).ok())
        .map(std::io::BufWriter::new);
    let mut lowest_bitrate = encoder.bitrate();
    let mut last_bitrate_change: Option<Instant> = None;
    // Sharp pictures on a narrow link (hold.rs; the user, 2026-11-26): the bitrate the link carried, held while the
    // screen is still, and a keyframe of the still screen after motion.
    let mut hold = crate::hold::Hold::new(Instant::now());
    let mut refresh = crate::hold::Refresh::default();
    let mut refine = crate::hold::Refine::default();
    // The frame being encoded is the still picture once more (Refine).
    let mut refining = false;
    let mut motion = crate::hold::Motion::default();
    // A link narrower than the picture (narrow.rs): frames held back while the send queue is full, the last keyframe
    // on its way; the first picture waits for the viewer's codec choice (when its hello promised it and this PC may
    // send another codec than H.264: the probe has not said, or found one) and for the estimate's first measurement
    // (`estimates`: those told so far, and the first few for the report).
    let mut held = crate::narrow::Held::default();
    // Pointer moves waiting behind each other: only the last injected (pointer.rs).
    let mut moves = crate::pointer::Moves::new();
    // The viewer's messages taken in and not handled yet (MESSAGES_A_PASS).
    let mut inbox: VecDeque<PeerEvent> = VecDeque::new();
    let mut keyframe_way = crate::narrow::KeyframeWay::default();
    // Also where the viewer may want recovery frames, which NVIDIA's encoder is made again for (recover.rs).
    let codec_wait = codec_first
        && (GPU_ENCODERS
            .get()
            .is_none_or(|encoders| encoders.av1 || encoders.hevc || encoders.av1_software)
            || crate::recover::remake(true, false, encoder.codec(), encoder.encoder().name()));
    let mut codec_awaited = codec_wait;
    let mut estimates = 0u32;
    let mut start_estimates: Vec<String> = Vec::new();
    let mut first_frame_after: Option<Duration> = None;

    let pointer_start = cursor_position();
    let mut interval = Duration::from_secs_f64(1.0 / f64::from(config.fps));
    // The picture's frame rate as the viewer last chose it (the screens in windows of their own take it too).
    let mut picture_fps = config.fps;
    // What the viewer asked for (Command::Picture; 0: all the screen shows; the encoder's rate until it asks) and
    // the most the shown screen gives: the picture takes the lower, again whenever another screen is shown (a Super
    // Screen made at the viewer's rate, up to 240 Hz).
    let mut asked_fps = config.fps;
    let mut screen_fps = screen_rate(info.refresh_hz);
    let mut stats = Stats::default();
    let mut connected_after: Option<Duration> = None;
    // The GDI snapshot is the first picture to send; its screen time is unknown (0).
    let mut waiting: Option<(i64, i64)> = Some((0, qpc_now()));
    let mut force_keyframe = false;
    // The viewer's app is not on its screen (Command::Pause, a phone's app in the background): no pictures are made
    // until it is shown again (no data, battery or encoder spent on a picture nobody sees). How often, for the report.
    let mut paused = false;
    let mut pauses = 0u32;
    let mut last_encode: Option<Instant> = None;
    // When the last frame's encoding began (the frame clock's `last_encode` is when it was due), for the timings.
    let mut last_encode_started: Option<Instant> = None;
    let mut closed = None;

    // The clipboard both ways, while the person at this PC allows it.
    let clipboard = if share_clipboard {
        Clipboard::start()
            .map_err(|error| lines.push(format!("clipboard: not shared ({error})")))
            .ok()
    } else {
        lines.push("clipboard: not shared (turned off on this PC)".into());
        None
    };
    let mut clipboard_stats = ClipboardStats::default();
    let mut channel_open_at: Option<Instant> = None;
    // What the viewer's session card was told of the encoder (Message::Encoder).
    let mut announced_encoder: Option<(String, bool)> = None;
    // Recovery from a loss without a keyframe (recover.rs): the codecs in which the viewer's decoders take recovery
    // frames (`protocol::recovery` bits, with its codec choice; 0 from viewers before them), whether the encoder is to
    // be made again to match (at the next keyframe), and what the viewer was last told the encoder does.
    let mut recovery = crate::recover::Recovery::default();
    let mut viewer_recovery = 0u8;
    let mut remake_for_recovery = false;
    let mut announced_recovery = false;
    // Files both ways while the person at this PC allows them; then also the viewer's file transfer window: it may
    // list this PC's folders, fetch from them and send into them (never at the sign-in screen, nor for someone of
    // another account unless files are allowed for helpers too).
    let mut transfers = Transfers::new(downloads_folder(), receive_files);
    transfers.serve_browsing(receive_files);
    // Someone helping from another account lists, fetches, counts and sends into the Downloads folder only: no new
    // folder, rename or delete, no file into a folder they name (the security check of 2026-11-28, M-2).
    transfers.serve_changes(!helper);
    // Clipboard images both ways, on their own stream.
    let (mut images, mut image_in) = (ImageSender::default(), ImageReceiver::default());
    let (mut images_received, mut images_sent, mut image_test_received) = (0u32, 0u32, false);
    // The image last received: not put on the clipboard again, nor sent back (as for text).
    let mut last_image_in: Option<u64> = None;
    // Files from the other side's clipboard copies, by copy; they go on this clipboard as they arrive.
    let mut clip_files: std::collections::HashMap<u32, Vec<PathBuf>> =
        std::collections::HashMap::new();
    let mut clip_files_set = 0u32;
    // Remote command lines (while the person at this PC allows them).
    let mut terminals = Terminals::new(allow_terminal);
    // Port mapping (on the command lines' stream): for a device of the same account, never for someone helping; with
    // the command lines' switch ("Allow command lines and port mapping"), never at the sign-in screen (the security
    // check of 2026-11-28, M-1). Each place it reaches is told to the person here, once a session.
    let mut tunnels = queqiao_tunnel::Tunnels::new();
    tunnels.serve(allow_terminal && !options.logon);
    let mut mapped_to: std::collections::HashSet<String> = std::collections::HashSet::new();
    for path in &options.send_files {
        let _ = transfers.send(path);
    }
    let mut end_pressed = false;
    let mut ended_here = false;
    let mut last_own_try = Instant::now();
    // A size of the desktop helper's pictures no encoder could be made for (tried once a size).
    let mut no_encoder_for: Option<(u32, u32)> = None;
    // Another screen shown (or the same one opened again at another refresh rate): the picture's frame rate follows
    // it, up to what the viewer asked for.
    macro_rules! follow_screen_rate {
        () => {{
            let refresh = screen_rate(info.refresh_hz);
            let frames = picture_rate(asked_fps, refresh);
            if (refresh, frames) != (screen_fps, picture_fps) {
                screen_fps = refresh;
                picture_fps = frames;
                interval = Duration::from_secs_f64(1.0 / f64::from(frames));
                lines.push(format!(
                    "the screen shown refreshes at {refresh} Hz: pictures at up to {frames} fps"
                ));
            }
        }};
    }
    // An encoder for a screen of another size (`screen` already that size) replaces the old one.
    macro_rules! take_encoder {
        ($encoder:expr) => {{
            let before = picture_name(encoder.codec(), encoder.format());
            encoder = $encoder;
            let now = picture_name(encoder.codec(), encoder.format());
            if now != before {
                // The encoder for the new screen cannot make the picture as it was (4:4:4, 10-bit at this size): the
                // viewer is told, so that what it shows of its switches is not taken for what it gets.
                let notice = format!(
                    "picture: {now} ({}: {before} not possible at {}x{})",
                    encoder.encoder().name(),
                    screen.0,
                    screen.1
                );
                lines.push(format!("the screen opened again: {notice}"));
                peer.send_data(Message::Notice(notice).encode());
            }
            size_bitrate = encoder.config().bitrate;
            max_bitrate = picture_ceiling(size_bitrate, encoder.format(), quality_factor, custom_bitrate);
            set_range!();
            let _ = encoder.set_bitrate(rate_fit.target(last_estimate, max_bitrate));
            force_keyframe = true;
            waiting = Some((0, qpc_now()));
            follow_screen_rate!();
        }};
    }
    // A newly opened screen of this PC (after a desktop or display change) replaces the old one.
    macro_rules! adopt {
        ($opened:expr) => {{
            let opened = $opened;
            duplicator = Some(opened.duplicator);
            info = opened.info;
            (device, context) = (opened.device, opened.context);
            latest = opened.latest;
            screen = opened.screen;
            injector = opened.injector;
            take_encoder!(opened.encoder);
        }};
    }
    // The capture opened again at screen `index` (Super Screen on or off: the screens change under it), trying while
    // Windows settles.
    macro_rules! reopen {
        ($index:expr, $why:expr) => {
            reopen!($index, $why, false)
        };
        ($index:expr, $why:expr, $allow_h264:expr) => {{
            drop(duplicator.take());
            let mut reopened = Err(String::new());
            let mut compatible = false;
            for _ in 0..25 {
                let (codec, format) = if compatible {
                    (queqiao_core::protocol::VideoCodec::H264, EncodeFormat::H264)
                } else {
                    (encoder.codec(), encoder.format())
                };
                reopened = open_screen(
                    $index,
                    fps,
                    options.fps.is_some(),
                    resolution_limit,
                    codec,
                    format,
                )
                .map_err(|e| e.to_string());
                if reopened.is_ok() {
                    break;
                }
                if $allow_h264
                    && automatic_video
                    && encoder.codec() != queqiao_core::protocol::VideoCodec::H264
                    && reopened
                        .as_ref()
                        .is_err_and(|reason| reason.starts_with("encoder:"))
                {
                    compatible = true;
                }
                std::thread::sleep(Duration::from_millis(200));
            }
            match reopened {
                Ok(opened) => {
                    adopt!(opened);
                    lines.push(format!(
                        "{} ms: {}: captured again ({}x{})",
                        started.elapsed().as_millis(),
                        $why,
                        info.width,
                        info.height
                    ));
                    Ok(())
                }
                Err(error) => Err(error),
            }
        }};
    }
    // Screens added beside this PC's own (Command::AddScreen): the display driver's monitor id and the monitor. They
    // go when the session ends (with Super Screen's, leave_super_screen) or when Super Screen comes on.
    #[cfg(windows)]
    let mut added_screens: Vec<(u32, queqiao_vdisplay::MonitorInfo)> = Vec::new();
    macro_rules! restore_screen {
        ($before:expr) => {{
            #[cfg(windows)]
            let result = restore_ordinary_screen(links, $before, stand_in, lines);
            #[cfg(not(windows))]
            let result: Result<usize, String> = {
                #[cfg(any(target_os = "linux", target_os = "macos"))]
                crate::super_screen::leave(lines);
                Ok($before)
            };
            result
        }};
    }
    // More screens shown at once, each in a window of its own on the viewer's side, on video tracks of their own
    // (streams.rs; Command::StreamScreen). They end with the session or when Super Screen comes on.
    let mut streams = crate::streams::Streams::new();
    // The picture's choices the screens' threads last started from: new ones go to them (Streams::restyle), so every
    // window looks alike when the viewer changes them during the session.
    let mut streams_style: Option<crate::streams::StreamStart> = None;
    // A screen in a window of its own whose resolution the viewer changed there (Command::TrackDisplayMode), by track:
    // its own resolution back when the track stops or the session ends.
    let mut track_modes: HashMap<u8, ChangedMode> = HashMap::new();
    // That PC's screens for the viewer's tabs and menu: their sizes and the one shown, then what each is and how many
    // more may be added (an agent before 2026-12-03 sent the sizes once, when the channel opened).
    macro_rules! send_screens {
        () => {{
            if let Ok(list) = queqiao_capture::screens() {
                let sizes = list
                    .iter()
                    .map(|s| (s.width.min(65535) as u16, s.height.min(65535) as u16))
                    .collect();
                let current = screen_index.min(255) as u8;
                peer.send_data(Message::Screens { current, sizes }.encode());
                #[cfg(windows)]
                let (mut kinds, more) = (
                    screen_kinds(&added_screens),
                    if helper || super_screen.is_some() || options.logon {
                        0
                    } else {
                        queqiao_core::protocol::MAX_ADDED_SCREENS
                            .saturating_sub(added_screens.len() as u8)
                    },
                );
                #[cfg(not(windows))]
                let (mut kinds, more) = (vec![queqiao_core::protocol::SCREEN_OWN; list.len()], 0u8);
                kinds.resize(list.len(), queqiao_core::protocol::SCREEN_OWN);
                if super_screen.is_some()
                    && let Some(kind) = kinds.get_mut(screen_index)
                {
                    *kind = queqiao_core::protocol::SCREEN_VIRTUAL;
                }
                peer.send_data(Message::ScreenKinds { kinds, more }.encode());
                // The screens in windows of their own, as counted now.
                for (track, screen) in streams.screens() {
                    let screen = screen.min(255) as u8;
                    peer.send_data(Message::TrackScreen { track, screen }.encode());
                }
            }
        }};
    }
    let mut trust_checked = Instant::now();
    // Requests of other devices and "end this session" from the account, looked at four times a second.
    let mut interruptions_checked = Instant::now();
    let mut controller_told = false;
    // ICE started again inside the session after a network change on either side (queqiao_transport::Restarter).
    let mut restarter = queqiao_transport::Restarter::new(queqiao_transport::Role::Agent);
    // The lock screen: the picture and input wait for this PC's Windows password; at the sign-in screen (nobody
    // signed in) for the password of the Windows user who set it up.
    let mut gate = if options.logon {
        lock_gate::LockGate::signed_out()
    } else {
        lock_gate::LockGate::new(options.test_locked)
    };
    // A device of the account unlocks this PC at its own lock or sign-in screen (lock_gate.rs: no Queqiao password),
    // a Mac's too (the user, 2026-12-06: its lock screen is captured and worked as any screen); someone helping from
    // another account waits for the person here.
    if !helper && !options.test_locked {
        gate.open_for_account();
        if gate.locked() || lock_gate::locked_now() {
            lines.push(
                "lock: this PC is locked: the viewer unlocks it at its own lock screen".into(),
            );
        }
    }
    // Whether command lines, files, port mapping, the clipboard and sound are held for the gate (synced each pass).
    let mut held_by_gate = false;
    // Passes of the loop that took long: a note names the slowest stage (at most 8 notes).
    let mut slow_notes = 0u32;
    'session: loop {
        let mut watch = Stages::new();
        hold.tick(
            Instant::now(),
            stats.bytes,
            rate_fit.effective(encoder.bitrate()),
            last_estimate,
        );
        // The report: once a second for the first two minutes, the bandwidth estimate, the encoder's bitrate, what
        // was sent and how many frames (K: a keyframe among them), to see how the picture's bitrate followed.
        if course.len() < 120 && course_at.0.elapsed() >= Duration::from_secs(1) {
            let seconds = course_at.0.elapsed().as_secs_f64();
            course.push(format!(
                "{:.1}/{:.1}/{:.1}@{:.0}{}{}{}",
                last_estimate as f64 / 1e6,
                f64::from(rate_fit.effective(encoder.bitrate())) / 1e6,
                (stats.bytes - course_at.1) as f64 * 8.0 / seconds / 1e6,
                f64::from(stats.sent - course_at.2) / seconds,
                if stats.keyframes > course_at.3 {
                    "K"
                } else {
                    ""
                },
                if course_queue >= Duration::from_millis(20) {
                    format!(" q{}", course_queue.as_millis())
                } else {
                    String::new()
                },
                if course_held > 0 {
                    format!(" h{course_held}")
                } else {
                    String::new()
                }
            ));
            course_at = (Instant::now(), stats.bytes, stats.sent, stats.keyframes);
            course_queue = Duration::ZERO;
            course_held = 0;
        }
        if gate.refresh() {
            let (reason, tries_left) = if helper {
                (queqiao_core::protocol::PasswordReason::OnlyTheOwner, 0)
            } else if gate.signed_out_mode() {
                (
                    queqiao_core::protocol::PasswordReason::SignedOut,
                    gate.tries_left(),
                )
            } else {
                (
                    queqiao_core::protocol::PasswordReason::Locked,
                    gate.tries_left(),
                )
            };
            peer.send_data(Message::PasswordNeeded { reason, tries_left }.encode());
            lines.push(format!(
                "lock: this PC is locked: its picture and input wait for its account's password ({tries_left} tries)"
            ));
        }
        // macOS 13 and earlier capture the lock screen through CGDisplayStream while it lasts (queqiao-capture).
        #[cfg(target_os = "macos")]
        queqiao_capture::set_screen_locked(gate.locked() && !options.test_locked && !options.logon);
        // While the gate is closed, nothing else acts on this PC or leaves it either (the security check of
        // 2026-11-28, H-2): no command line, file, change or port mapping; the clipboard and sound wait. Those
        // already going go on (asked for while it was open).
        sound_held.store(gate.closed(), Ordering::Relaxed);
        if gate.closed() != held_by_gate {
            held_by_gate = gate.closed();
            let reason = held_by_gate.then(|| locked_reason(&gate).to_string());
            terminals.hold(reason.clone());
            transfers.hold(reason.clone());
            tunnels.hold(reason);
            lines.push(if held_by_gate {
                "lock: command lines, files, port mapping, the clipboard and sound wait too"
                    .to_string()
            } else {
                "lock: command lines, files, port mapping, the clipboard and sound go on"
                    .to_string()
            });
        }
        if end.is_some_and(|end| Instant::now() > end) {
            break;
        }
        restarter.step(peer, signal, lines);
        // The drawing follows the shown screen (another one shown, its resolution changed), and goes at once where it
        // cannot be shown now (this PC locked, another desktop), not only when the viewer's next step comes.
        if drawing.shown() {
            drawing.recheck(
                crate::annotate::refusal(&info.adapter, gate.locked(), duplicator.is_none()),
                peer,
                lines,
            );
        }
        drawing.follow(injector.screen(), lines);
        // The session card's encoding line (the user, 2026-11-27): once the channel is open, and when the encoder changes.
        if channel_open_at.is_some() {
            let current = (
                picture_name(encoder.codec(), encoder.format()),
                encoder.encoder().is_hardware(),
            );
            if announced_encoder.as_ref() != Some(&current) {
                peer.send_data(
                    Message::Encoder {
                        picture: current.0.clone(),
                        gpu: current.1,
                    }
                    .encode(),
                );
                announced_encoder = Some(current);
            }
        }
        // Who records, as the watch saw it last (it looks on its own thread): told to the viewer on each change.
        if let Some(users) = microphone_watch.as_ref().and_then(|watch| watch.take()) {
            let (message, line) = crate::microphone::tell(&users);
            // The first changes in the log (a program that opens and closes its recording often would fill it).
            microphone_changes += 1;
            if microphone_changes <= 40 {
                lines.push(line);
            }
            peer.send_data(message.encode());
        }
        // Once a second: a viewer taken out of the account, or this PC's login ended (the password was changed), ends
        // the session: a device taken out of the account is logged out.
        if trust_checked.elapsed() >= Duration::from_secs(1) {
            trust_checked = Instant::now();
            #[cfg(target_os = "macos")]
            while let Some((index, error)) = gamepads.take_failure() {
                gamepad_error(index, error, &mut stats, lines);
            }
            if !signal.peer_trusted() {
                closed = Some(
                    "the viewer's device is no longer on this account, or this PC's login ended"
                        .to_string(),
                );
                break 'session;
            }
        }
        // One device controls this PC at a time (the user, 2026-11-26): a device of the account that asks
        // to take control (its person confirmed it) ends this session and gets the next; any other request is told this
        // PC is busy, and with whom (someone of another account only that it is). A device of the account may also end
        // this session from its device list ("Disconnect").
        if interruptions_checked.elapsed() >= Duration::from_millis(250) {
            interruptions_checked = Instant::now();
            if let (Some(help), Some(account)) = (help.as_deref_mut(), signal.account()) {
                help.during_session(account, ui, options, lines);
            }
            while let Some(interruption) = signal.interruption() {
                match interruption {
                    Interruption::Ended { by } => {
                        let notice = trf(
                            "{device}, a device of your account, ended this remote control session.",
                            &[("device", &by)],
                        );
                        peer.send_data(Message::Notice(notice).encode());
                        lines.push(format!("{by} ended this session from its device list"));
                        closed = Some(format!("ended from {by}"));
                        ended_here = true;
                        break 'session;
                    }
                    Interruption::Request(request) => {
                        // The device in control asks again: the session here is its stale one (its window lost the
                        // connection, or was closed, and connects again; a viewer keeps one window per device). Taken
                        // up at once, nobody asked, as a device asking to take over (the user, 2026-12-06: a reconnect
                        // asked to take over from itself). Its id is the server's word, not the request's.
                        let again = request.helper.is_none() && request.from == viewer_id;
                        if again {
                            let notice = trf(
                                "{device} connected to this PC again, so this session has ended.",
                                &[("device", &request.from_name)],
                            );
                            peer.send_data(Message::Notice(notice).encode());
                            lines.push(format!(
                                "{} connected again: its earlier session here ends",
                                request.from_name
                            ));
                            closed = Some(format!("connected again from {}", request.from_name));
                            ended_here = true;
                            signal.requeue(request);
                            break 'session;
                        }
                        let take_over = request.helper.is_none()
                            && check_hello(&request.body, "agent").is_ok_and(|h| h.take_over);
                        if take_over {
                            let notice = trf(
                                "{device}, a device of your account, took over control of this PC.",
                                &[("device", &request.from_name)],
                            );
                            peer.send_data(Message::Notice(notice).encode());
                            lines.push(format!(
                                "{} took over control of this PC",
                                request.from_name
                            ));
                            closed = Some(format!("taken over by {}", request.from_name));
                            ended_here = true;
                            // Its hello is taken up as soon as this session is over.
                            signal.requeue(request);
                            break 'session;
                        }
                        let named = if request.helper.is_none() {
                            controller.as_str()
                        } else {
                            ""
                        };
                        signal.answer_request(&request, "error", &format!("{BUSY}{named}"));
                        lines.push(format!(
                            "{} asked for a session meanwhile: told this PC is busy",
                            request.from_name
                        ));
                    }
                }
            }
        }
        if !end_pressed
            && options
                .end_after
                .is_some_and(|seconds| started.elapsed() >= Duration::from_secs(seconds))
        {
            ui.press_end();
            end_pressed = true;
        }
        while let Some(event) = ui.try_event() {
            match event {
                PresenceEvent::EndSession => {
                    closed = Some("ended by the person at this PC".to_string());
                    ended_here = true;
                    break 'session;
                }
                PresenceEvent::Quit => {
                    closed = Some("ended by the person at this PC (quit)".to_string());
                    ended_here = true;
                    deferred.push(PresenceEvent::Quit);
                    break 'session;
                }
                PresenceEvent::SettingsLocked => lines.push(
                    "a setting was chosen while someone of another account controls this PC: refused".into(),
                ),
                // The main window's actions that only start the person's own viewer (Connect, Send files, Command
                // line, ...), chosen while a device of this account controls this PC: at once. Held until the session
                // ended, they did nothing while the person worked on this PC through it, then all came at once, an
                // error box each (the user, 2026-12-06, on a Mac used only that way: "clicking Command Line or Send
                // File does nothing").
                event @ (PresenceEvent::Connect(_)
                | PresenceEvent::TakeOver(_)
                | PresenceEvent::SendFiles(_)
                | PresenceEvent::OpenCommandLine(_)
                | PresenceEvent::Watch(_)
                | PresenceEvent::OpenPortMapping(_)
                | PresenceEvent::RestartDevice(_)
                | PresenceEvent::ShutDownDevice(_)
                | PresenceEvent::HelpSomeone { .. })
                    if !helper =>
                {
                    crate::account::open_viewer_for(&event, lines);
                }
                event @ (PresenceEvent::OpenHelp | PresenceEvent::HelpNewCode | PresenceEvent::NewHelpId | PresenceEvent::HelpClose)
                    if !helper || event == PresenceEvent::HelpClose => {
                    if let Some(offer) = help.as_deref_mut() {
                        let account = signal.account().filter(|a| a.online());
                        offer.button(event, account.as_deref(), queqiao_display::AccountState::Offline, ui, lines);
                    }
                }
                PresenceEvent::RenameDevice { device_id, name } if !helper => {
                    if let Some(account) = signal.account().filter(|a| a.online()) {
                        let id = if device_id.is_empty() { &account.device_id } else { &device_id };
                        let message = queqiao_account::ClientMessage::RenameDevice {
                            device_id: id.clone(),
                            name: name.clone(),
                        };
                        if account.messenger().send(message) {
                            lines.push(format!("main window: {id} renamed (during the session)"));
                            continue;
                        }
                    }
                    deferred.push(PresenceEvent::RenameDevice { device_id, name });
                }
                // The main window's account and device actions, chosen while someone of another account controls the
                // mouse (the security check of 2026-12-02: queued, they ran once the session ended, as the owner:
                // connecting to the account's other PCs, taking devices out, renaming them). The settings are
                // locked meanwhile already; these are refused the same way.
                PresenceEvent::Connect(_)
                | PresenceEvent::TakeOver(_)
                | PresenceEvent::EndControl(_)
                | PresenceEvent::SendFiles(_)
                | PresenceEvent::OpenCommandLine(_)
                | PresenceEvent::Watch(_)
                | PresenceEvent::OpenPortMapping(_)
                | PresenceEvent::RestartDevice(_)
                | PresenceEvent::ShutDownDevice(_)
                | PresenceEvent::Wake(_)
                | PresenceEvent::RemoveDevice(_)
                | PresenceEvent::RenameDevice { .. }
                | PresenceEvent::OpenHelp
                | PresenceEvent::HelpNewCode
                | PresenceEvent::NewHelpId
                | PresenceEvent::SetHelpMode(_)
                | PresenceEvent::SetHelpFiles(_)
                | PresenceEvent::CheckPassword { .. }
                | PresenceEvent::ChangePassword { .. }
                | PresenceEvent::HelpSomeone { .. }
                | PresenceEvent::LogOut
                | PresenceEvent::LogIn
                    if helper =>
                {
                    lines.push(
                        "the main window's account or device action was chosen while someone of another account controls this PC: refused"
                            .into(),
                    );
                }
                other => deferred.push(other),
            }
        }
        // End pressed on the helper's banner (on the sign-in, lock or UAC screen).
        if links
            .desktop
            .as_mut()
            .is_some_and(|link| std::mem::take(&mut link.end_pressed))
        {
            closed = Some("ended by the person at this PC".to_string());
            ended_here = true;
            break 'session;
        }
        // The helper could not show its banner on the screen taking input (sign-in, lock, UAC): on Windows nothing goes
        // on unseen; on Linux (GNOME shows no other program on its sign-in and lock screens) the session goes on and
        // the person is told afterwards (their choice, 2026-11-25).
        if let Some(reason) = links
            .desktop
            .as_mut()
            .and_then(|link| link.no_banner.take())
        {
            if !cfg!(target_os = "linux") {
                closed = Some(format!(
                    "the banner could not be shown on the screen in use ({reason}): ended"
                ));
                break 'session;
            }
            lines.push(format!(
                "{} ms: no banner on that screen ({reason}): the person is told afterwards",
                started.elapsed().as_millis()
            ));
        }
        if connected_after.is_none() && started.elapsed() > CONNECT_LIMIT {
            closed = Some(format!(
                "could not connect within {} s",
                CONNECT_LIMIT.as_secs()
            ));
            break;
        }
        watch.mark("the start of the pass (course, gate, trust, UI)");
        // The viewer's messages waiting now, at most MESSAGES_A_PASS: those that come meanwhile wait for the next pass,
        // so a flood of them never keeps the screen from being taken. The one after each tells whether a pointer move
        // is needed at all (pointer.rs).
        #[cfg(windows)]
        if let Some((previous, command)) = &mut hdr_offer {
            let active = duplicator
                .as_ref()
                .and_then(Duplicator::hdr_picture)
                .is_some();
            if active != *previous {
                *previous = active;
                inbox.push_front(PeerEvent::Data(Message::Command(*command).encode()));
            }
        }
        while inbox.len() < MESSAGES_A_PASS
            && let Some(event) = peer.try_event()
        {
            inbox.push_back(event);
        }
        let messages_started = Instant::now();
        'messages: while messages_started.elapsed() < MESSAGES_TIME
            && let Some(event) = inbox.pop_front()
        {
            let event_started = Instant::now();
            let event_name = peer_event_name(&event);
            let kind = match &event {
                PeerEvent::Data(bytes) => (bytes.first().copied(), bytes.get(1).copied()),
                _ => (None, None),
            };
            watch.event(event_name, kind);
            match event {
                PeerEvent::Connected => {
                    let at = peer.connected_at().unwrap_or_else(Instant::now);
                    connected_after = Some(at.saturating_duration_since(network_start));
                    connection.connected = true;
                    // The account's devices are shown who controls this PC now.
                    if !controller_told {
                        signal.set_controller(Some(&controller));
                        controller_told = true;
                    }
                }
                PeerEvent::TrackKeyframeRequested(track) => streams.keyframe(track),
                PeerEvent::KeyframeRequested => {
                    stats.keyframe_requests += 1;
                    // Answered by the keyframe still on its way, if one is (narrow.rs).
                    let round_trip = peer
                        .round_trip()
                        .unwrap_or(crate::narrow::ASSUMED_ROUND_TRIP);
                    // Else one now, or once KEYFRAME_GAP has passed since the last (narrow.rs).
                    if !keyframe_way.answers(Instant::now(), round_trip)
                        && keyframe_way.request(Instant::now())
                    {
                        force_keyframe = true;
                        waiting.get_or_insert((0, qpc_now()));
                    }
                }
                PeerEvent::Data(bytes) => match Message::decode(&bytes) {
                    Some(Message::TrackInput { .. }) if gate.closed() => {}
                    // Input in the window of a screen shown on a track of its own: on that screen. Not while another
                    // desktop takes input (sign-in, lock, UAC): that screen's window keeps its last picture then.
                    Some(Message::TrackInput { track, event }) => {
                        stats.inputs += 1;
                        if duplicator.is_some()
                            && let Some(injector) = streams.injector(track)
                            && let Err(error) = injector.inject(&event)
                        {
                            stats.inject_failures += 1;
                            stats.last_inject_error = error;
                        }
                    }
                    Some(Message::Input(_)) if gate.closed() => {}
                    Some(Message::Input(event)) => 'input: {
                        stats.inputs += 1;
                        let next = match inbox.front() {
                            Some(PeerEvent::Data(bytes)) => Some(bytes.as_slice()),
                            _ => None,
                        };
                        let Some(event) = moves.take(event, next) else {
                            break 'input;
                        };
                        // Caps Lock told while input waited for the password: the viewer's before its first key after.
                        if let InputEvent::Key { down: true, .. } = event
                            && let Some(on) = caps_lock.later.take()
                        {
                            let desktop = links.desktop.as_mut().filter(|_| duplicator.is_none());
                            caps_lock.follow(on, &injector, desktop, helper, lines);
                        }
                        // On another desktop (sign-in, lock, Ctrl+Alt+Del, UAC) the desktop helper injects; never for
                        // someone helping from another account: the person at this PC answers those screens.
                        if duplicator.is_none()
                            && let Some(link) = links.desktop.as_mut()
                        {
                            if helper {
                                if !secure_refused_told {
                                    secure_refused_told = true;
                                    let notice = queqiao_core::text::tr("The person at that PC answers this screen (sign-in, UAC or Ctrl+Alt+Del) themselves: someone helping cannot operate it.").to_string();
                                    peer.send_data(Message::Notice(notice).encode());
                                    lines.push("helper: input on a secure desktop refused".into());
                                }
                                continue 'messages;
                            }
                            link.input(event, injector.screen());
                            secure_inputs += 1;
                            continue 'messages;
                        }
                        secure_refused_told = false;
                        let before = cursor_position();
                        match injector.inject(&event) {
                            Ok(())
                                if options.verify_input
                                    && matches!(event, InputEvent::MouseDelta { .. }) =>
                            {
                                verify_delta(&event, before, &mut stats)
                            }
                            Ok(()) if options.verify_input => verify(&injector, &event, &mut stats),
                            Ok(()) => {}
                            Err(error) => {
                                stats.inject_failures += 1;
                                stats.last_inject_error = error;
                            }
                        }
                    }
                    // The viewer's Caps Lock (the user, 2026-12-06: with Caps Lock on at a Windows PC, M typed on the
                    // Mac it controlled came as a lowercase m): this PC's made the same where it is not. While input
                    // waits for the password, kept for its first key after.
                    Some(Message::CapsLock(on)) if gate.closed() => caps_lock.later = Some(on),
                    Some(Message::CapsLock(on)) => {
                        caps_lock.later = None;
                        let desktop = links.desktop.as_mut().filter(|_| duplicator.is_none());
                        caps_lock.follow(on, &injector, desktop, helper, lines);
                    }
                    Some(Message::TypeText(_)) if gate.closed() => {}
                    // Text typed on a phone, as characters (any language, whatever this PC's layout). On another
                    // desktop (sign-in, lock, UAC) the desktop helper takes keys only: the text goes as the keys that
                    // type it on this PC's layout (the user, 2026-12-03: an Android phone typed nothing at a locked
                    // PC's sign-in screen, where an account's device unlocks it); what no key types is left out.
                    Some(Message::TypeText(text)) => {
                        stats.inputs += 1;
                        if duplicator.is_none()
                            && let Some(link) = links.desktop.as_mut()
                        {
                            if helper {
                                if !secure_refused_told {
                                    secure_refused_told = true;
                                    let notice = queqiao_core::text::tr("The person at that PC answers this screen (sign-in, UAC or Ctrl+Alt+Del) themselves: someone helping cannot operate it.").to_string();
                                    peer.send_data(Message::Notice(notice).encode());
                                    lines.push("helper: input on a secure desktop refused".into());
                                }
                                continue;
                            }
                            #[cfg(windows)]
                            {
                                let (keys, left_out) = queqiao_input::Injector::text_as_keys(&text);
                                for key in keys {
                                    link.input(key, injector.screen());
                                    secure_inputs += 1;
                                }
                                typed_as_keys += 1;
                                if left_out > 0 {
                                    stats.inject_failures += left_out as u32;
                                    stats.last_inject_error = format!(
                                        "{left_out} typed characters no key of this PC's layout types, left out on the sign-in or UAC screen"
                                    );
                                }
                            }
                            #[cfg(not(windows))]
                            {
                                let _ = link;
                                stats.inject_failures += 1;
                                stats.last_inject_error =
                                    "typed text on the sign-in screen (keys only there)".into();
                            }
                            continue;
                        }
                        if let Err(error) = injector.type_text(&text) {
                            stats.inject_failures += 1;
                            stats.last_inject_error = error;
                        }
                    }
                    Some(Message::Touch { .. } | Message::Gamepad { .. }) if gate.closed() => {}
                    // A viewer's fingers on the shown screen. While another desktop takes input (sign-in, lock, UAC)
                    // the desktop helper takes a mouse and keys only: fingers down here are lifted, and the first
                    // finger is the mouse there (the user, 2026-12-05: a phone's "Screen touch" could not touch a
                    // locked PC's lock screen at all); never for someone helping from another account.
                    Some(Message::Touch { points, cancel }) => {
                        stats.inputs += 1;
                        if duplicator.is_none() {
                            #[cfg(target_os = "macos")]
                            touch.lift_all(&injector, true);
                            #[cfg(not(target_os = "macos"))]
                            touch.lift_all(true);
                            if let Some(link) = links.desktop.as_mut() {
                                if helper {
                                    if !secure_refused_told {
                                        secure_refused_told = true;
                                        let notice = queqiao_core::text::tr("The person at that PC answers this screen (sign-in, UAC or Ctrl+Alt+Del) themselves: someone helping cannot operate it.").to_string();
                                        peer.send_data(Message::Notice(notice).encode());
                                        lines.push("helper: input on a secure desktop refused".into());
                                    }
                                    continue;
                                }
                                secure_touches += 1;
                                for event in touch_mouse.fingers(&points, cancel) {
                                    link.input(event, injector.screen());
                                    secure_inputs += 1;
                                }
                            }
                        } else {
                            // Back on this PC's own desktop: a finger that held the button on the other one lets go.
                            for event in touch_mouse.release() {
                                let _ = injector.inject(&event);
                            }
                            // A Mac's fingers go through the injector (touch_mac.rs: a mouse and a trackpad).
                            #[cfg(target_os = "macos")]
                            let touched = touch.touch(&injector, &points, cancel);
                            #[cfg(not(target_os = "macos"))]
                            let touched = touch.touch(injector.screen(), &points, cancel);
                            if let Err(error) = touched {
                                stats.inject_failures += 1;
                                stats.last_inject_error = error;
                            }
                        }
                    }
                    Some(Message::Gamepad { index, state }) => {
                        if let Err(error) = gamepads.state(index, &state) {
                            gamepad_error(index, error, &mut stats, lines);
                        }
                    }
                    Some(Message::GamepadGone(index)) => gamepads.gone(index),
                    // The viewer's decoder takes recovery frames in this codec after all, or not (it was made, or took
                    // one badly): the encoder made again with long-term references or without them, where that changes
                    // anything (NVIDIA's encoders keep them; recover.rs): at once when the stream has references the
                    // decoder does not take (the viewer asks for a keyframe), else at the next keyframe.
                    Some(Message::Recovery(takes)) => {
                        let bit = queqiao_core::protocol::recovery::bit(encoder.codec());
                        if takes {
                            viewer_recovery |= bit;
                        } else {
                            viewer_recovery &= !bit;
                        }
                        queqiao_codec::want_recovery(takes);
                        remake_for_recovery = crate::recover::remake(
                            takes,
                            encoder.recovers(),
                            encoder.codec(),
                            encoder.encoder().name(),
                        );
                        if remake_for_recovery && !takes {
                            force_keyframe = true;
                            waiting.get_or_insert((0, qpc_now()));
                        }
                        lines.push(format!(
                            "{} ms: the viewer's decoder {} recovery frames{}",
                            started.elapsed().as_millis(),
                            if takes { "takes" } else { "does not take" },
                            match (remake_for_recovery, takes) {
                                (true, true) => "; the encoder is made again at the next keyframe",
                                (true, false) => "; the encoder is made again now",
                                _ => "",
                            }
                        ));
                    }
                    // A frame lost after the viewer's last good one: the next frame made from what it has, if the
                    // encoder can (recover.rs); else a keyframe, as for a keyframe request (an encoder made again
                    // without long-term references meanwhile refuses).
                    Some(Message::Recover { good_90khz }) => {
                        let round_trip = peer
                            .round_trip()
                            .unwrap_or(crate::narrow::ASSUMED_ROUND_TRIP);
                        match recovery.request(good_90khz) {
                            crate::recover::Ask::Answered => {}
                            crate::recover::Ask::Recover(time)
                                if !force_keyframe && encoder.recover(time) =>
                            {
                                recovery.recovering(good_90khz);
                                waiting.get_or_insert((0, qpc_now()));
                            }
                            ask => {
                                if matches!(ask, crate::recover::Ask::Recover(_)) {
                                    recovery.refused();
                                }
                                if !keyframe_way.answers(Instant::now(), round_trip)
                                    && keyframe_way.request(Instant::now())
                                {
                                    force_keyframe = true;
                                    waiting.get_or_insert((0, qpc_now()));
                                }
                            }
                        }
                    }
                    Some(Message::Ping { id, sent_us }) => {
                        peer.send_data(Message::Pong { id, sent_us }.encode());
                    }
                    // Drawing on this PC's screen (annotate.rs): also for someone helping, which is what it is for.
                    Some(Message::Annotate(annotation)) => {
                        let refused = crate::annotate::refusal(
                            &info.adapter,
                            gate.locked(),
                            duplicator.is_none(),
                        );
                        drawing.handle(annotation, injector.screen(), refused, peer, lines);
                    }
                    Some(Message::Leave) => {
                        closed = Some("the viewer left".to_string());
                        break 'session;
                    }
                    // Only while asked for, and never from someone helping.
                    Some(Message::Password(password)) if !helper && gate.closed() => {
                        let right = match links.service.as_mut() {
                            // Linux and macOS: the service checks it (PAM or Open Directory as root; it decides whose
                            // password it is).
                            Some(service)
                                if cfg!(any(target_os = "linux", target_os = "macos"))
                                    && options.test_password.is_none() =>
                            {
                                gate.check_by(&password, |password| {
                                    service.check_password(password).unwrap_or(false)
                                })
                            }
                            _ => gate.check(&password, options.test_password.as_deref()),
                        };
                        let tries_left = gate.tries_left();
                        peer.send_data(
                            Message::PasswordResult {
                                ok: right,
                                tries_left,
                            }
                            .encode(),
                        );
                        if right {
                            lines.push(format!(
                                "lock: the viewer gave this PC's account password ({} frames sent before)",
                                stats.sent
                            ));
                            force_keyframe = true;
                            waiting.get_or_insert((0, qpc_now()));
                        } else {
                            lines.push(format!("lock: wrong password ({tries_left} tries left)"));
                            if tries_left == 0 {
                                closed = Some("too many wrong passwords for this PC".to_string());
                                break 'session;
                            }
                        }
                    }
                    Some(Message::Password(_)) => {}
                    Some(Message::Command(command))
                        if gate.closed() && waits_for_gate(&command) =>
                    {
                        let notice = locked_reason(&gate).to_string();
                        lines.push(format!(
                            "command from the viewer refused, this PC is locked: {command:?}"
                        ));
                        peer.send_data(Message::Notice(notice).encode());
                    }
                    Some(Message::Command(
                        Command::PrivacyOn
                        | Command::Restart
                        | Command::ShutDown
                        | Command::RestartQueqiao
                        | Command::CtrlAltDel,
                    )) if helper => {
                        let notice =
                            "someone helping from another account cannot do that on this PC"
                                .to_string();
                        lines.push(format!("command from the helper refused: {notice}"));
                        peer.send_data(Message::Notice(notice).encode());
                    }
                    Some(Message::Command(Command::PrivacyOn)) => {
                        let look = if options.privacy_test {
                            ui::PrivacyLook {
                                area: Some(privacy_test_area(info.left, info.top)),
                                color: PRIVACY_TEST_COLOR,
                            }
                        } else {
                            ui::PrivacyLook {
                                area: None,
                                color: 0x0010_1010,
                            }
                        };
                        let notice = match ui.set_privacy(Some(look)) {
                            Ok(banner_above) => {
                                privacy_check_due = options.privacy_test;
                                lines.push(format!(
                                    "privacy: the session banner is above the dark screen: {}",
                                    if banner_above { "yes" } else { "no" }
                                ));
                                // Band 2 (UIAccess, from the service): above Task View, Start and the taskbar
                                // too, which a viewer's Win+Tab, Windows key or Win+D bring up (2026-12-07).
                                if let Some(band) = ui::privacy_band() {
                                    lines.push(format!(
                                        "privacy: the dark screen's window band: {band} ({})",
                                        if band == 2 {
                                            "above the shell's own surfaces"
                                        } else {
                                            "the shell's own surfaces can come above it"
                                        }
                                    ));
                                }
                                // Nobody types or clicks unseen there meanwhile: its own keyboard and mouse are
                                // off (Ctrl+Alt+Del gives them back).
                                match queqiao_input::LocalInputBlock::start() {
                                    Ok(block) => {
                                        #[cfg(windows)]
                                        if !block.cursor_suppressed() {
                                            lines.push(
                                                "privacy: the local mouse pointer could not be hidden"
                                                    .into(),
                                            );
                                        }
                                        local_block = Some(block);
                                        lines.push(
                                            "privacy: the local keyboard and mouse are off".into(),
                                        );
                                        "that PC's screen is dark and its keyboard and mouse are off: only you see and use it".to_string()
                                    }
                                    Err(error) => {
                                        lines.push(format!("privacy: {error}"));
                                        "that PC's screen is dark: only you see it (its keyboard and mouse still work)".to_string()
                                    }
                                }
                            }
                            Err(error) => format!("that PC's screen could not be hidden: {error}"),
                        };
                        lines.push(format!("command from the viewer: PrivacyOn: {notice}"));
                        peer.send_data(Message::Notice(notice).encode());
                    }
                    Some(Message::Command(Command::PrivacyOff)) => {
                        let _ = ui.set_privacy(None);
                        end_local_block(&mut local_block, lines);
                        let notice = "that PC's screen is shown again".to_string();
                        lines.push(format!("command from the viewer: PrivacyOff: {notice}"));
                        peer.send_data(Message::Notice(notice).encode());
                    }
                    Some(Message::Command(Command::Picture { fps, quality })) => {
                        // At most what the screen shows; 0 asks for exactly that.
                        asked_fps = u32::from(fps);
                        let frames = picture_rate(asked_fps, screen_fps);
                        interval = Duration::from_secs_f64(1.0 / f64::from(frames));
                        picture_fps = frames;
                        queqiao_codec::want_nvenc_frame_rate(frames);
                        // A pacing change keeps the active encoder and its reference chain. Some
                        // backends restart even for a bitrate write, so only write on a quality change.
                        let mut changed = true;
                        if quality.bitrate_factor() != quality_factor {
                            quality_factor = quality.bitrate_factor();
                            max_bitrate = picture_ceiling(size_bitrate, encoder.format(), quality_factor, custom_bitrate);
                            set_range!();
                            let target = rate_fit.target(last_estimate, max_bitrate);
                            changed = target == encoder.bitrate() || encoder.set_bitrate(target).is_ok();
                        }
                        let notice = format!(
                            "picture: up to {frames} fps, quality {quality:?}: up to {:.1} Mbit/s{}",
                            f64::from(max_bitrate) / 1e6,
                            if changed {
                                ""
                            } else {
                                " (the encoder keeps its bitrate)"
                            }
                        );
                        lines.push(format!("command from the viewer: {notice}"));
                        peer.send_data(Message::Notice(notice).encode());
                    }
                    Some(Message::Command(Command::MuteSpeakers(on))) => {
                        let notice = if on {
                            match speakers.mute() {
                                Ok(()) => "that PC's speakers are muted (you still hear its sound)"
                                    .to_string(),
                                Err(error) => {
                                    format!("that PC's speakers could not be muted: {error}")
                                }
                            }
                        } else if speakers.unmute() {
                            "that PC's speakers play again".to_string()
                        } else {
                            // Only a mute from this session is undone: the person's own stays, the PC locked or not
                            // (the security check of 2026-11-29, L-2: this unmuted a PC the session had never muted,
                            // a locked one too).
                            "that PC's speakers were not muted from here: left as they are".to_string()
                        };
                        lines.push(format!("command from the viewer: {notice}"));
                        peer.send_data(Message::Notice(notice).encode());
                    }
                    Some(Message::Command(Command::SuperScreen {
                        width,
                        height,
                        refresh,
                        scale,
                    })) => {
                        // 0 Hz: 60 (a viewer before 2026-12-04 always asked 60); the display drivers take 24 to 240.
                        let mode = (
                            u32::from(width),
                            u32::from(height),
                            u32::from(if refresh == 0 { 60 } else { refresh }).clamp(
                                SUPER_REFRESH_LEAST,
                                SUPER_REFRESH_MOST,
                            ),
                        );
                        // A viewer before 2026-11-28 leaves the scale to this side (0).
                        let asked_scale = scale;
                        let scale = if scale == 0 {
                            default_super_scale(mode.1)
                        } else {
                            scale.clamp(100, 500)
                        };
                        let only_scale = super_screen.is_some() && asked_scale > 0 && (info.width, info.height) == (mode.0, mode.1) && super_refresh == mode.2 && !cfg!(target_os = "macos");
                        let mut ordinary = super_screen.unwrap_or(screen_index);
                        let outcome: Result<Option<(usize, &str)>, String> = if helper {
                            Err("someone helping from another account cannot turn this PC's screens off".into())
                        } else if only_scale
                        {
                            // On at this size and refresh rate already: only the scale changes (the virtual screen
                            // stays). Another refresh rate (the viewer's frame rate changed) makes it again.
                            #[cfg(windows)]
                            let changed = rescale_super_screen(scale, links.desktop.as_mut());
                            #[cfg(target_os = "linux")]
                            let changed = crate::super_screen::rescale(scale);
                            #[cfg(not(any(windows, target_os = "linux")))]
                            let changed: Result<String, String> =
                                Err("Super Screen's scale changes alone on Windows and Linux only".into());
                            changed.map(|line| {
                                lines.push(line);
                                None
                            })
                        } else if width == 0 || height == 0 {
                            match super_screen.take() {
                                Some(before) => restore_screen!(before).map(|index| Some((index, "Super Screen off, this PC's own screens back"))),
                                None => Ok(None),
                            }
                        } else {
                            #[cfg(windows)]
                            {
                                if let Some(line) = changed_mode.restore() {
                                    lines.push(line);
                                }
                                // Super Screen is the only screen: the screens in windows of their own end, and the
                                // screens added beside this PC's own go first (the one shown then is the main screen,
                                // for Super Screen to come back to).
                                for (track, line) in streams.stop_all() {
                                    lines.push(line);
                                    peer.send_data(
                                        Message::StreamEnded {
                                            track,
                                            reason: "Super Screen came on: the screens are back in the session window."
                                                .into(),
                                        }
                                        .encode(),
                                    );
                                }
                                rate_fit.share = streams.share();
                                if !added_screens.is_empty() {
                                    let shown_added = screen_kinds(&added_screens)
                                        .get(screen_index)
                                        == Some(&queqiao_core::protocol::SCREEN_ADDED);
                                    for (id, _) in added_screens.drain(..) {
                                        remove_added_screen(links, id);
                                    }
                                    lines.push("Super Screen: the screens added beside this PC's own taken away".into());
                                    if shown_added {
                                        screen_index = 0;
                                    }
                                }
                                let before = super_screen.unwrap_or(screen_index);
                                ordinary = before;
                                enter_super_screen(links, mode, scale, lines).map(|index| {
                                    super_screen = Some(before);
                                    super_refresh = mode.2;
                                    Some((index, "Super Screen on"))
                                })
                            }
                            #[cfg(any(target_os = "linux", target_os = "macos"))]
                            {
                                let before = super_screen.unwrap_or(screen_index);
                                crate::super_screen::enter(mode, scale, lines, || {
                                    changed_mode.restore()
                                })
                                .map(|index| {
                                    super_screen = Some(before);
                                    super_refresh = mode.2;
                                    Some((index, "Super Screen on"))
                                })
                            }
                            #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
                            {
                                let _ = (mode, scale);
                                Err("Super Screen is on Windows, Linux and macOS only".to_string())
                            }
                        };
                        // Windows, the sign-in, lock or UAC screen taking input: the desktop helper captures.
                        let by_helper = cfg!(windows)
                            && duplicator.is_none()
                            && links.desktop.as_ref().is_some_and(|link| !link.closed);
                        let note = match outcome {
                            Ok(Some((index, why))) if by_helper => {
                                // The screen now shown, captured by the helper: its pictures come at the new size and
                                // are encoded at it as they come; the virtual screen's size is told meanwhile.
                                if let Some(link) = links.desktop.as_mut() {
                                    link.capture(index);
                                }
                                screen_index = index;
                                if super_screen.is_some() {
                                    (info.width, info.height) = (mode.0, mode.1);
                                }
                                lines.push(format!(
                                    "{} ms: {why}: screen {} captured by the desktop helper",
                                    started.elapsed().as_millis(),
                                    index + 1
                                ));
                                String::new()
                            }
                            Ok(Some((index, why))) => match reopen!(index, why, true) {
                                Ok(()) => {
                                    screen_index = index;
                                    String::new()
                                }
                                Err(error) => {
                                    lines.push(format!("{why}: {error}"));
                                    if error.starts_with("encoder:") {
                                        queqiao_core::protocol::SUPER_ENCODER_FAILED.into()
                                    } else {
                                        queqiao_core::protocol::SUPER_CAPTURE_FAILED.into()
                                    }
                                }
                            },
                            Ok(None) => String::new(),
                            Err(error) => {
                                lines.push(format!("Super Screen not changed: {error}"));
                                // The service's notes in this PC's language, as the agent's own are.
                                queqiao_core::text::tr_known(&error)
                            }
                        };
                        let mut note = note;
                        if !note.is_empty() && !helper && !only_scale {
                            super_screen = None;
                            super_refresh = 0;
                            let restored = restore_screen!(ordinary).and_then(|index| {
                                if by_helper {
                                    if let Some(link) = links.desktop.as_mut() { link.capture(index); }
                                } else { reopen!(index, "ordinary screen after failed switch", true)?; }
                                Ok(index)
                            });
                            match restored {
                                Ok(index) => screen_index = index,
                                Err(error) => {
                                    lines.push(format!("ordinary screen recovery failed: {error}"));
                                    note = queqiao_core::protocol::SUPER_RESTORE_FAILED.into();
                                }
                            }
                        }
                        if !by_helper && !helper {
                            peer.send_data(Message::SuperScreenVideoFrom(video_clock.next()).encode());
                            force_keyframe = true;
                            waiting = Some((0, qpc_now()));
                        }
                        let size = if super_screen.is_some() {
                            (info.width.min(65535) as u16, info.height.min(65535) as u16)
                        } else {
                            (0, 0)
                        };
                        peer.send_data(
                            Message::SuperScreenState {
                                on: super_screen.is_some(),
                                size,
                                note,
                            }
                            .encode(),
                        );
                        peer.send_data(
                            display_modes_message(screen_index, &changed_mode, helper).encode(),
                        );
                        send_screens!();
                    }
                    Some(Message::Command(Command::AddScreen {
                        width,
                        height,
                        scale,
                    })) => {
                        #[cfg(windows)]
                        let outcome: Result<usize, String> = if helper {
                            Err("Someone helping from another account cannot add screens to this PC.".into())
                        } else if super_screen.is_some() {
                            Err("Super Screen is on: turn it off to add a screen beside this PC's own.".into())
                        } else if added_screens.len()
                            >= usize::from(queqiao_core::protocol::MAX_ADDED_SCREENS)
                        {
                            const _: () = assert!(queqiao_core::protocol::MAX_ADDED_SCREENS == 3);
                            Err(
                                "At most three virtual screens can be added beside this PC's own."
                                    .into(),
                            )
                        } else {
                            let id = (2..)
                                .find(|id| !added_screens.iter().any(|(used, _)| used == id))
                                .unwrap_or(2);
                            let mode = if width == 0 || height == 0 {
                                (1920, 1080, 60)
                            } else {
                                (
                                    u32::from(width.clamp(640, 7680)) & !1,
                                    u32::from(height.clamp(480, 4320)) & !1,
                                    60,
                                )
                            };
                            let scale = if scale == 0 {
                                default_super_scale(mode.1)
                            } else {
                                scale.clamp(100, 500)
                            };
                            // The screen left gets its own resolution back, as when another screen is shown.
                            if let Some(line) = changed_mode.restore() {
                                lines.push(line);
                            }
                            add_screen(links, id, mode, scale, lines).map(|(info, index)| {
                                added_screens.push((id, info));
                                index
                            })
                        };
                        #[cfg(not(windows))]
                        let outcome: Result<usize, String> = {
                            let _ = (width, height, scale);
                            Err(
                                "Screens can be added beside a PC's own on Windows only for now."
                                    .into(),
                            )
                        };
                        match outcome {
                            Ok(index) => {
                                let before = screen_index;
                                match reopen!(index, "a screen added") {
                                    Ok(()) => screen_index = index,
                                    Err(error) => {
                                        lines.push(format!(
                                            "the added screen cannot be shown: {error}"
                                        ));
                                        if let Err(again) =
                                            reopen!(before, "the screen before again")
                                        {
                                            return Err(format!(
                                                "the screen cannot be captured after a screen was added: {again}"
                                            ));
                                        }
                                    }
                                }
                                peer.send_data(
                                    display_modes_message(screen_index, &changed_mode, helper)
                                        .encode(),
                                );
                            }
                            Err(error) => {
                                lines.push(format!("no screen added: {error}"));
                                peer.send_data(
                                    Message::Notice(queqiao_core::text::tr_known(&error)).encode(),
                                );
                            }
                        }
                        send_screens!();
                    }
                    Some(Message::Command(Command::StreamScreen { track, screen })) => {
                        let count = queqiao_capture::screens().map_or(0, |list| list.len());
                        let refused = if !cfg!(windows) {
                            Some(
                                "Screens can be shown in windows of their own from a Windows PC only for now.",
                            )
                        } else if track == 0 || track > peer.extra_tracks() {
                            Some("No more screens can be shown in windows of their own.")
                        } else if super_screen.is_some() {
                            Some(
                                "Super Screen is on: turn it off to show a screen in a window of its own.",
                            )
                        } else if usize::from(screen) >= count {
                            Some("That screen is not there any more.")
                        } else {
                            None
                        };
                        match refused {
                            Some(reason) => {
                                lines.push(format!(
                                    "command from the viewer: screen {} on track {track} refused: {reason}",
                                    usize::from(screen) + 1
                                ));
                                peer.send_data(
                                    Message::StreamEnded {
                                        track,
                                        reason: reason.into(),
                                    }
                                    .encode(),
                                );
                            }
                            None => {
                                // A resolution changed for the screen the track showed goes back first.
                                if let Some(line) =
                                    track_modes.remove(&track).and_then(|mut old| old.restore())
                                {
                                    lines.push(line);
                                }
                                let start = crate::streams::StreamStart {
                                    fps: picture_fps,
                                    limit: resolution_limit,
                                    codec: encoder.codec(),
                                    format: encoder.format(),
                                };
                                streams_style = Some(start.clone());
                                if let Some(line) = streams.start(
                                    track,
                                    usize::from(screen),
                                    start,
                                    peer.track_sender(),
                                ) {
                                    lines.push(line);
                                }
                                // Its resolutions, for that window's control center.
                                peer.send_data(
                                    track_display_modes_message(track, usize::from(screen), None, helper)
                                        .encode(),
                                );
                                lines.push(format!(
                                    "{} ms: command from the viewer: screen {} shown on track {track} ({} screens in windows of their own)",
                                    started.elapsed().as_millis(),
                                    usize::from(screen) + 1,
                                    streams.count()
                                ));
                                rate_fit.share = streams.share();
                                let _ = encoder
                                    .set_bitrate(rate_fit.target(last_estimate, max_bitrate));
                            }
                        }
                    }
                    // A screen in a window of its own: its resolution while it is shown there (its own back when the
                    // track stops). Its thread opens it again by itself: the display changed.
                    Some(Message::Command(Command::TrackDisplayMode {
                        track,
                        width,
                        height,
                    })) => match streams.screen_of(track) {
                        None => lines.push(format!(
                            "command from the viewer: a resolution for track {track}, which shows no screen"
                        )),
                        // The session window's screen has its own (Command::DisplayMode): never both at once.
                        Some(index) if index == screen_index => lines.push(format!(
                            "command from the viewer: a resolution for track {track}, which shows the session window's screen: refused"
                        )),
                        Some(index) => {
                            let changed = track_modes.entry(track).or_insert(ChangedMode(None));
                            let (width, height) = (u32::from(width), u32::from(height));
                            let result = if helper {
                                Err("someone helping from another account cannot change this PC's resolution".to_string())
                            } else if width == 0 || height == 0 {
                                Ok(changed
                                    .restore()
                                    .unwrap_or_else(|| "the resolution is the screen's own".into()))
                            } else {
                                // The screen's own size is noted before the first change, to come back to.
                                let own = match changed.0 {
                                    Some((at, own)) if at == index => Ok(own),
                                    _ => {
                                        let _ = changed.restore();
                                        queqiao_capture::display_mode::display_modes(index)
                                            .map(|m| m.current)
                                    }
                                };
                                own.and_then(|own| {
                                    queqiao_capture::display_mode::set_display_mode(index, width, height)?;
                                    changed.0 = Some((index, own));
                                    Ok(format!(
                                        "screen {} (track {track}): resolution {width}x{height} while in its own window (its own: {}x{})",
                                        index + 1,
                                        own.0,
                                        own.1
                                    ))
                                })
                            };
                            match result {
                                Ok(line) => lines.push(format!("command from the viewer: {line}")),
                                Err(error) => {
                                    let notice = format!("the resolution was not changed: {error}");
                                    lines.push(format!("command from the viewer: {notice}"));
                                    peer.send_data(Message::Notice(notice).encode());
                                }
                            }
                            peer.send_data(
                                track_display_modes_message(track, index, Some(changed), helper).encode(),
                            );
                        }
                    },
                    Some(Message::Command(Command::StopStream(track))) => {
                        if let Some(line) = streams.stop(track) {
                            lines.push(format!(
                                "{} ms: command from the viewer: {line}",
                                started.elapsed().as_millis()
                            ));
                            rate_fit.share = streams.share();
                            let _ =
                                encoder.set_bitrate(rate_fit.target(last_estimate, max_bitrate));
                        }
                    }
                    Some(Message::Command(Command::RemoveScreen(index))) => {
                        #[cfg(windows)]
                        {
                            let names = queqiao_capture::screen_names().unwrap_or_default();
                            let named = names.get(usize::from(index)).cloned();
                            let at = named.as_ref().and_then(|name| {
                                added_screens.iter().position(|(_, info)| {
                                    queqiao_vdisplay::topology::gdi_name(info)
                                        .ok()
                                        .flatten()
                                        .is_some_and(|one| one.eq_ignore_ascii_case(name))
                                })
                            });
                            match (at, named) {
                                (Some(at), Some(name)) => {
                                    let (id, _) = added_screens.remove(at);
                                    // The screen shown, by name: the counting changes as one goes.
                                    let shown = names.get(screen_index).cloned();
                                    remove_added_screen(links, id);
                                    let waited = Instant::now();
                                    while waited.elapsed() < Duration::from_secs(4)
                                        && queqiao_capture::screen_index_named(&name).is_some()
                                    {
                                        std::thread::sleep(Duration::from_millis(200));
                                    }
                                    let next = shown
                                        .filter(|shown| !shown.eq_ignore_ascii_case(&name))
                                        .and_then(|shown| {
                                            queqiao_capture::screen_index_named(&shown)
                                        })
                                        .unwrap_or(0);
                                    if let Some(line) = changed_mode.restore() {
                                        lines.push(line);
                                    }
                                    if let Err(error) = reopen!(next, "an added screen taken away")
                                    {
                                        return Err(format!(
                                            "the screen cannot be captured after an added screen went: {error}"
                                        ));
                                    }
                                    screen_index = next;
                                    lines.push(format!(
                                        "command from the viewer: the added screen {} ({name}) taken away; screen {} shown",
                                        usize::from(index) + 1,
                                        next + 1
                                    ));
                                    peer.send_data(
                                        display_modes_message(screen_index, &changed_mode, helper)
                                            .encode(),
                                    );
                                }
                                _ => {
                                    let n = (usize::from(index) + 1).to_string();
                                    lines.push(format!(
                                        "command from the viewer: screen {n} was not added in this session: it stays"
                                    ));
                                    let notice = queqiao_core::text::trf(
                                        "Screen {n} was not added in this session: it stays.",
                                        &[("n", &n)],
                                    );
                                    peer.send_data(Message::Notice(notice).encode());
                                }
                            }
                        }
                        #[cfg(not(windows))]
                        let _ = index;
                        send_screens!();
                    }
                    Some(Message::Command(Command::DisplayMode { width, height })) => {
                        let (width, height) = (u32::from(width), u32::from(height));
                        let result = if helper {
                            Err("someone helping from another account cannot change this PC's resolution".to_string())
                        } else if width == 0 || height == 0 {
                            Ok(changed_mode
                                .restore()
                                .unwrap_or_else(|| "the resolution is the screen's own".into()))
                        } else {
                            // The screen's own size is noted before the first change, to come back to.
                            let own = match changed_mode.0 {
                                Some((at, own)) if at == screen_index => Ok(own),
                                _ => {
                                    let _ = changed_mode.restore();
                                    queqiao_capture::display_mode::display_modes(screen_index)
                                        .map(|m| m.current)
                                }
                            };
                            own.and_then(|own| {
                                queqiao_capture::display_mode::set_display_mode(screen_index, width, height)?;
                                changed_mode.0 = Some((screen_index, own));
                                Ok(format!(
                                    "screen {}: resolution {width}x{height} for this session (its own: {}x{})",
                                    screen_index + 1,
                                    own.0,
                                    own.1
                                ))
                            })
                        };
                        // The capture opened again at the screen's new size: a capture of a region (X11) would go on
                        // with the old one when the screen grows back, and a new mode may take a moment to settle.
                        if result.is_ok() {
                            drop(duplicator.take());
                            let fixed = options.fps.is_some();
                            let mut reopened = Err(String::new());
                            for _ in 0..10 {
                                reopened = open_screen(
                                    screen_index,
                                    fps,
                                    fixed,
                                    resolution_limit,
                                    encoder.codec(),
                                    encoder.format(),
                                )
                                .map_err(|e| e.to_string());
                                if reopened.is_ok() {
                                    break;
                                }
                                std::thread::sleep(Duration::from_millis(200));
                            }
                            match reopened {
                                Ok(opened) => {
                                    adopt!(opened);
                                    lines.push(format!(
                                        "{} ms: the resolution changed: captured again ({}x{})",
                                        started.elapsed().as_millis(),
                                        info.width,
                                        info.height
                                    ));
                                }
                                Err(error) => {
                                    return Err(format!(
                                        "the screen cannot be captured after its resolution changed: {error}"
                                    ));
                                }
                            }
                        }
                        match result {
                            Ok(line) => lines.push(format!("command from the viewer: {line}")),
                            Err(error) => {
                                let notice = format!("the resolution was not changed: {error}");
                                lines.push(format!("command from the viewer: {notice}"));
                                peer.send_data(Message::Notice(notice).encode());
                            }
                        }
                        // The menu shows what the screen has now (the capture follows by itself: the display changed).
                        peer.send_data(
                            display_modes_message(screen_index, &changed_mode, helper).encode(),
                        );
                    }
                    Some(Message::Command(Command::Resolution(short))) => {
                        // A new encoder for the new size (the screen is still captured whole and scaled).
                        let limit =
                            (short > 0).then(|| (u32::from(short) * 16 / 9, u32::from(short)));
                        let resolution_limit_before = resolution_limit;
                        resolution_limit = limit;
                        // In the picture's format (4:4:4, 10-bit as the viewer asked), as open_screen keeps it; else
                        // the codec's plain one (2026-12-04: a picture size chosen brought 4:2:0 back).
                        let format = encoder.format();
                        let made = ScreenEncoder::with_format(
                            &device,
                            &context,
                            screen,
                            fps,
                            options.fps.is_some(),
                            limit,
                            encoder.codec(),
                            format,
                        )
                        .or_else(|error| {
                            if format.chroma444 || format.ten_bit {
                                ScreenEncoder::with_codec(
                                    &device,
                                    &context,
                                    screen,
                                    fps,
                                    options.fps.is_some(),
                                    limit,
                                    encoder.codec(),
                                )
                            } else {
                                Err(error)
                            }
                        });
                        let notice = match made {
                            Ok(new) => {
                                trial.start(
                                    Setup {
                                        limit: resolution_limit_before,
                                        ..setup_now!()
                                    },
                                    Instant::now(),
                                );
                                encoder = new;
                                force_keyframe = true;
                                size_bitrate = encoder.config().bitrate;
                                max_bitrate = picture_ceiling(size_bitrate, encoder.format(), quality_factor, custom_bitrate);
                                set_range!();
                                let _ = encoder
                                    .set_bitrate(rate_fit.target(last_estimate, max_bitrate));
                                format!(
                                    "picture size {}x{}",
                                    encoder.config().width,
                                    encoder.config().height
                                )
                            }
                            Err(error) => format!("the picture size stays: {}", describe(error)),
                        };
                        lines.push(format!(
                            "command from the viewer: {notice} ({})",
                            encoder.encoder().name()
                        ));
                        peer.send_data(Message::Notice(notice).encode());
                    }
                    Some(Message::Command(Command::VideoCodec {
                        prefer,
                        can_decode_av1,
                        can_decode_hevc,
                        chroma444,
                        ten_bit,
                        recovery: takes_recovery,
                    })) => {
                        use queqiao_core::protocol::{CodecPreference, VideoCodec, hevc};
                        // Waits for the background probe if it is still at it.
                        let probe = Instant::now();
                        let encoders = *GPU_ENCODERS.get_or_init(|| GpuEncoders::of(&device));
                        if codec_awaited {
                            lines.push(format!(
                                "session startup: waited {} ms for encoder capabilities",
                                probe.elapsed().as_millis()
                            ));
                        }
                        // AV1 asked for by name: the GPU's, else the CPU's (SVT-AV1).
                        let can_encode_av1 = encoders.av1 || encoders.av1_software;
                        viewer_hevc = can_decode_hevc;
                        automatic_video = prefer == CodecPreference::Automatic;
                        // The viewer says it decodes H.265 only where its GPU does (Main at least).
                        let decodes_hevc = can_decode_hevc & hevc::MAIN != 0;
                        // 4:4:4 colour wanted, and both ends do it (H.265; the viewer's GPU decodes it).
                        let both_444 =
                            chroma444 && can_decode_hevc & hevc::CHROMA444 != 0 && encoders.hevc444;
                        #[cfg(windows)]
                        let hdr = {
                            let active = duplicator.as_ref().and_then(Duplicator::hdr_picture).is_some();
                            let required = hevc::HDR_PQ | hevc::MAIN10;
                            let requested = can_decode_hevc & required == required;
                            hdr_offer = requested.then_some((active, Command::VideoCodec {
                                prefer, can_decode_av1, can_decode_hevc, chroma444, ten_bit, recovery: takes_recovery,
                            }));
                            requested && active && encoders.hevc
                        };
                        #[cfg(not(windows))]
                        let hdr = false;
                        let wanted = match prefer {
                            _ if hdr => VideoCodec::H265,
                            CodecPreference::Av1 if can_decode_av1 && can_encode_av1 => {
                                VideoCodec::Av1
                            }
                            CodecPreference::H265 if decodes_hevc => VideoCodec::H265,
                            CodecPreference::Automatic => automatic_codec(
                                can_decode_av1 && encoders.av1,
                                decodes_hevc && encoders.hevc,
                                both_444,
                                can_decode_av1 && encoders.av1_software,
                            ),
                            _ => VideoCodec::H264,
                        };
                        let format = if hdr {
                            EncodeFormat { codec: queqiao_codec::Codec::H265, ten_bit: true, chroma444: false, hdr: true }
                        } else if wanted == VideoCodec::H265 {
                            hevc_format(can_decode_hevc, chroma444, ten_bit)
                        } else {
                            EncodeFormat::H264
                        };
                        // Long-term references for recovery frames where the viewer's decoder for this codec takes
                        // them (recover.rs): NVIDIA's encoder is made again for them.
                        viewer_recovery = takes_recovery;
                        let recover = takes_recovery & queqiao_core::protocol::recovery::bit(wanted) != 0;
                        queqiao_codec::want_recovery(recover);
                        let making = Instant::now();
                        let same = wanted == encoder.codec()
                            && (wanted != VideoCodec::H265 || format == encoder.format())
                            && !crate::recover::remake(
                                recover,
                                encoder.recovers(),
                                wanted,
                                encoder.encoder().name(),
                            );
                        let mut notice = if same {
                            format!(
                                "picture: {} ({})",
                                picture_name(wanted, format),
                                encoder.encoder().name()
                            )
                        } else {
                            // H.265: as asked, then with less (4:2:0, 8 bits) when this PC's encoder cannot.
                            let mut made = None;
                            let mut refused = Vec::new();
                            // What failed here earlier, told to the viewer too: why it gets less than it asked for.
                            let mut failed_earlier = Vec::new();
                            for format in fallbacks(wanted, format, can_decode_hevc) {
                                // What failed at once here earlier is not tried again (fallback.rs; H.264 is made
                                // as this session makes it, the GPU's or the CPU's).
                                let setup = Setup {
                                    codec: wanted,
                                    format,
                                    limit: resolution_limit,
                                    software: false,
                                };
                                if wanted != VideoCodec::H264
                                    && let Some(why) = crate::fallback::failed_before(setup)
                                {
                                    refused.push(format!(
                                        "{}: failed on this PC earlier ({why})",
                                        picture_name(wanted, format)
                                    ));
                                    failed_earlier.push(format!(
                                        "{} failed on this PC earlier ({why})",
                                        picture_name(wanted, format)
                                    ));
                                    continue;
                                }
                                match ScreenEncoder::with_format(
                                    &device,
                                    &context,
                                    screen,
                                    fps,
                                    options.fps.is_some(),
                                    resolution_limit,
                                    wanted,
                                    format,
                                ) {
                                    Ok(new) => {
                                        made = Some((new, format));
                                        break;
                                    }
                                    Err(error) => refused.push(format!(
                                        "{}: {}",
                                        picture_name(wanted, format),
                                        describe(error)
                                    )),
                                }
                            }
                            // A viewer withdrawing HDR must receive an SDR keyframe even if its preferred codec fails.
                            if made.is_none() && encoder.format().hdr && !hdr {
                                let sdr = ScreenEncoder::with_limit(
                                    &device, &context, screen, fps, options.fps.is_some(), resolution_limit,
                                ).map_err(describe)?;
                                made = Some((sdr, EncodeFormat::H264));
                            }
                            match made {
                                Some((new, format)) => {
                                    let actual = new.codec();
                                    trial.start(setup_now!(), Instant::now());
                                    encoder = new;
                                    force_keyframe = true;
                                    waiting.get_or_insert((0, qpc_now()));
                                    size_bitrate = encoder.config().bitrate;
                                    max_bitrate = picture_ceiling(size_bitrate, encoder.format(), quality_factor, custom_bitrate);
                                    set_range!();
                                    let _ = encoder
                                        .set_bitrate(rate_fit.target(last_estimate, max_bitrate));
                                    lines.push(format!(
                                        "{} ms: the encoder for {} took {} ms to make",
                                        started.elapsed().as_millis(),
                                        picture_name(actual, format),
                                        making.elapsed().as_millis()
                                    ));
                                    for line in &refused {
                                        lines.push(format!("not made: {line}"));
                                    }
                                    let mut notice = format!(
                                        "picture: {} ({})",
                                        picture_name(actual, format),
                                        encoder.encoder().name()
                                    );
                                    if !failed_earlier.is_empty() {
                                        notice.push_str(": ");
                                        notice.push_str(&failed_earlier.join("; "));
                                    }
                                    notice
                                }
                                None => format!(
                                    "picture: {} did not start ({}); {} stays",
                                    picture_name(wanted, format),
                                    refused.join("; "),
                                    picture_name(encoder.codec(), encoder.format())
                                ),
                            }
                        };
                        if prefer == CodecPreference::Av1 && wanted != VideoCodec::Av1 {
                            notice.push_str(if can_encode_av1 {
                                " (AV1 asked for, but the viewer cannot decode it)"
                            } else {
                                " (AV1 asked for, but this PC has no AV1 encoder)"
                            });
                        }
                        if prefer == CodecPreference::H265 && wanted != VideoCodec::H265 {
                            notice.push_str(" (H.265 asked for, but the viewer cannot decode it)");
                        }
                        if can_decode_hevc & hevc::HDR_PQ != 0 && !encoder.format().hdr {
                            notice.push_str(" · SDR (HDR unavailable on the captured display or encoder)");
                        }
                        codec_awaited = false;
                        lines.push(format!("command from the viewer: {notice}"));
                        peer.send_data(Message::Notice(notice).encode());
                    }
                    Some(Message::Command(Command::Microphone(on))) if helper => {
                        let _ = on;
                        let notice =
                            "someone helping from another account cannot send a microphone to this PC"
                                .to_string();
                        lines.push(format!("command from the helper refused: {notice}"));
                        peer.send_data(Message::Notice(notice).encode());
                    }
                    Some(Message::Command(Command::MicrophoneAsDefault(on))) => {
                        microphone_as_default = on;
                        lines.push(format!(
                            "command from the viewer: the virtual microphone as the default: {on}"
                        ));
                        if let Some((_, cable)) = &microphone {
                            if on && microphone_default.is_none() {
                                let (made, line) = crate::microphone::make_default(cable);
                                microphone_default = made;
                                lines.push(line);
                            } else if let (false, Some(made)) = (on, microphone_default.take()) {
                                lines.push(made.put_back());
                            }
                        }
                    }
                    Some(Message::Command(Command::Microphone(on))) => {
                        // A player that played already: what it did (asked again while it comes, it is made anew).
                        if let Some((player, _)) = microphone.take() {
                            lines.push(microphone_line(&player));
                        }
                        let notice = if !on {
                            if let Some(made) = microphone_default.take() {
                                lines.push(made.put_back());
                            }
                            if microphone_watch.take().is_some() {
                                peer.send_data(
                                    Message::MicrophoneUse {
                                        listening: Vec::new(),
                                        elsewhere: Vec::new(),
                                    }
                                    .encode(),
                                );
                            }
                            "the microphone from you stopped".to_string()
                        } else {
                            // macOS: Queqiao's own virtual microphone, put in place by the service (root) the first
                            // time (it restarts Core Audio, which takes a moment).
                            #[cfg(target_os = "macos")]
                            lines.push(format!(
                                "microphone: {}",
                                crate::mac::daemon::ask(
                                    &queqiao_local::ToService::InstallMicrophone,
                                    Duration::from_secs(30)
                                )
                                .unwrap_or_else(|error| error)
                            ));
                            match queqiao_audio::virtual_microphone() {
                                Some(cable) => {
                                    let player = queqiao_audio::Player::start(Some(cable.speaker.clone()), false);
                                    // Tests: listen to the virtual microphone for the viewer's test tone.
                                    if options.mic_check && microphone_check.is_none() {
                                        let listen_to = cable.microphone.clone();
                                        microphone_check = Some(std::thread::spawn(move || {
                                            std::thread::sleep(Duration::from_millis(1500));
                                            queqiao_audio::listen_for_tone(&listen_to, Duration::from_secs(3))
                                        }));
                                    }
                                    let text = format!(
                                        "your microphone plays into \"{}\" on that PC; its programs hear it on the microphone \"{}\"",
                                        cable.speaker, cable.microphone
                                    );
                                    // Asked again while it comes (a viewer's second window): the default and the
                                    // watch stay as they are.
                                    if microphone_as_default && microphone_default.is_none() {
                                        let (made, line) = crate::microphone::make_default(&cable);
                                        microphone_default = made;
                                        lines.push(line);
                                    }
                                    if microphone_watch.is_none() {
                                        microphone_watch = Some(queqiao_audio::MicrophoneWatch::start(
                                            cable.microphone.clone(),
                                        ));
                                    }
                                    microphone = Some((player, cable));
                                    text
                                }
                                None if cfg!(target_os = "macos") => "Queqiao's virtual microphone is not installed on that Mac (the Queqiao service installs it: is it running?)".to_string(),
                                None => "that PC has no virtual microphone (VB-CABLE, for example, gives it one)".to_string(),
                            }
                        };
                        lines.push(format!("command from the viewer: microphone: {notice}"));
                        peer.send_data(Message::Notice(notice).encode());
                    }
                    Some(Message::Command(Command::Screen(_))) if duplicator.is_none() => {
                        let notice =
                            "the screen can be changed once this PC's own desktop takes input again"
                                .to_string();
                        lines.push(format!("command from the viewer: {notice}"));
                        peer.send_data(Message::Notice(notice).encode());
                    }
                    Some(Message::Command(Command::Screen(index))) => {
                        let fixed = options.fps.is_some();
                        // DXGI lets a process duplicate a screen once: the current duplication goes first. If the
                        // new screen cannot be opened, the one before is opened again (or the session ends).
                        drop(duplicator.take());
                        let (opened, shown) = match open_screen(
                            usize::from(index),
                            fps,
                            fixed,
                            resolution_limit,
                            encoder.codec(),
                            encoder.format(),
                        ) {
                            Ok(opened) => (opened, true),
                            Err(error) => {
                                lines.push(format!(
                                    "screen {} cannot be shown: {error}",
                                    usize::from(index) + 1
                                ));
                                let back = open_screen(
                                    screen_index,
                                    fps,
                                    fixed,
                                    resolution_limit,
                                    encoder.codec(),
                                    encoder.format(),
                                )
                                .map_err(|again| {
                                    format!(
                                        "the screen before cannot be shown again either: {again}"
                                    )
                                })?;
                                (back, false)
                            }
                        };
                        duplicator = Some(opened.duplicator);
                        info = opened.info;
                        (device, context) = (opened.device, opened.context);
                        latest = opened.latest;
                        screen = opened.screen;
                        encoder = opened.encoder;
                        injector = opened.injector;
                        if shown {
                            screen_index = usize::from(index);
                            // The screen left gets its own resolution back; the menu shows the new one's.
                            if changed_mode.0.is_some_and(|(at, _)| at != screen_index)
                                && let Some(line) = changed_mode.restore()
                            {
                                lines.push(line);
                            }
                            peer.send_data(
                                display_modes_message(screen_index, &changed_mode, helper).encode(),
                            );
                        }
                        size_bitrate = encoder.config().bitrate;
                        max_bitrate = picture_ceiling(size_bitrate, encoder.format(), quality_factor, custom_bitrate);
                        set_range!();
                        let _ = encoder.set_bitrate(rate_fit.target(last_estimate, max_bitrate));
                        // The screen's first picture goes at once.
                        force_keyframe = true;
                        waiting = Some((0, qpc_now()));
                        follow_screen_rate!();
                        let notice = if shown {
                            format!(
                                "screen {} ({}x{}), picture {}x{}",
                                usize::from(index) + 1,
                                info.width,
                                info.height,
                                encoder.config().width,
                                encoder.config().height
                            )
                        } else {
                            format!(
                                "screen {} cannot be shown; screen {} again",
                                usize::from(index) + 1,
                                screen_index + 1
                            )
                        };
                        lines.push(format!("command from the viewer: {notice}"));
                        peer.send_data(Message::Notice(notice).encode());
                        send_screens!();
                    }
                    Some(Message::Command(Command::MaxBitrate(kbit))) => {
                        // 0.5 to 200 Mbit/s; 0 goes back to the preset.
                        custom_bitrate = (kbit > 0).then(|| kbit.clamp(500, 200_000) * 1000);
                        max_bitrate = picture_ceiling(size_bitrate, encoder.format(), quality_factor, custom_bitrate);
                        set_range!();
                        let changed = encoder
                            .set_bitrate(rate_fit.target(last_estimate, max_bitrate))
                            .is_ok();
                        let notice = format!(
                            "bitrate: up to {:.1} Mbit/s{}",
                            f64::from(max_bitrate) / 1e6,
                            if changed {
                                ""
                            } else {
                                " (the encoder keeps its bitrate)"
                            }
                        );
                        lines.push(format!("command from the viewer: {notice}"));
                        peer.send_data(Message::Notice(notice).encode());
                    }
                    Some(Message::Command(Command::SoundOff)) => {
                        if let Some(capture) = sound.take() {
                            sound_report.push(sound_line(&capture));
                        }
                        lines.push("the viewer turned this PC's sound off".into());
                    }
                    Some(Message::Command(Command::SoundOn)) => {
                        if sound.is_none() {
                            sound = start_sound(peer, options, &sound_held, lines);
                        }
                        lines.push("the viewer turned this PC's sound on".into());
                    }
                    Some(Message::Command(Command::CtrlAltDel)) if links.service.is_some() => {
                        let notice = links
                            .service
                            .as_mut()
                            .map(|service| service.send_sas())
                            .unwrap_or_default();
                        lines.push(format!("command from the viewer: CtrlAltDel: {notice}"));
                        peer.send_data(Message::Notice(notice).encode());
                    }
                    Some(Message::Command(Command::RestartQueqiao)) => {
                        let notice = match &links.service {
                            Some(_) if options.dry_run_commands => {
                                "Queqiao would restart on that PC now (test run)"
                            }
                            Some(_) => "Queqiao restarts on that PC: connect again in a few seconds",
                            None => "restarting Queqiao needs the Queqiao service on that PC, which is not running",
                        }
                        .to_string();
                        lines.push(format!("command from the viewer: RestartQueqiao: {notice}"));
                        peer.send_data(Message::Notice(notice).encode());
                        if !options.dry_run_commands
                            && let Some(service) = links.service.as_mut()
                        {
                            // The notice first; then the service ends this agent.
                            std::thread::sleep(Duration::from_millis(300));
                            if let Err(error) = service.restart() {
                                lines.push(format!("restarting Queqiao failed: {error}"));
                            }
                        }
                    }
                    Some(Message::Command(Command::Pause(on))) => {
                        if on != paused {
                            paused = on;
                            if on {
                                pauses += 1;
                            } else {
                                // Shown again: the screen as it is now, as a keyframe, at once (the viewer's decoder
                                // may have been made again meanwhile, and nothing was sent while paused).
                                force_keyframe = true;
                                waiting = Some((0, qpc_now()));
                            }
                            lines.push(format!(
                                "{} ms: the viewer's app {}",
                                started.elapsed().as_millis(),
                                if on {
                                    "left its screen: no pictures until it is back"
                                } else {
                                    "is on its screen again: a keyframe now"
                                }
                            ));
                        }
                    }
                    // Not behind the lock gate: it changes nothing now, and only a mute this session made (which
                    // waits there) can stay.
                    Some(Message::Command(Command::RestoreSpeakersAfter(on))) => {
                        speakers.restore_after = on;
                        lines.push(format!(
                            "command from the viewer: restore the speakers after the session: {on}"
                        ));
                        // Told only while this session has them muted: otherwise it changes nothing the person
                        // would notice (a viewer with it off sends it at every start).
                        if speakers.muted_here() {
                            let notice = if on {
                                "that PC's speakers play again when this session ends"
                            } else {
                                "that PC's speakers stay muted after this session"
                            };
                            peer.send_data(Message::Notice(notice.to_string()).encode());
                        }
                    }
                    Some(Message::Command(Command::LockAfter(on))) => {
                        lock_requested = on;
                        lines.push(format!(
                            "command from the viewer: lock this PC after the session: {on}"
                        ));
                        let notice = if on {
                            "that PC will be locked when this session ends"
                        } else {
                            "that PC will not be locked when this session ends (unless its own setting says so)"
                        };
                        peer.send_data(Message::Notice(notice.to_string()).encode());
                    }
                    Some(Message::Command(command)) => {
                        let notice = run_command(command, options.dry_run_commands);
                        lines.push(format!("command from the viewer: {command:?}: {notice}"));
                        peer.send_data(Message::Notice(notice).encode());
                    }
                    // Not onto a locked PC's clipboard (pasted there later).
                    Some(Message::ClipboardText(_)) if gate.closed() => {}
                    Some(Message::ClipboardText(text)) => {
                        clipboard_stats.received(&text);
                        if let Some(clipboard) = &clipboard {
                            clipboard.set_text(text);
                        }
                    }
                    _ => {}
                },
                PeerEvent::Closed(reason) => {
                    closed = Some(reason);
                    break 'session;
                }
                event @ (PeerEvent::NetworkChanged
                | PeerEvent::Disconnected
                | PeerEvent::Reconnected
                | PeerEvent::Stalled
                | PeerEvent::Regathered
                | PeerEvent::DirectCandidate(_)
                | PeerEvent::RelayCandidate(_)
                | PeerEvent::RestartSdp(_)) => {
                    restarter.on_event(&event, peer, signal, lines);
                }
                // The viewer reports the path (the agent would count each session twice).
                PeerEvent::PathReport(_) => {}
                PeerEvent::PathTransport(path, transport) => lines.push(format!("relay media {transport}: {path}")),
                PeerEvent::Path(path) => {
                    rate_fit.delivery = Default::default();
                    peer.set_delivery_limit(None);
                    lines.push(format!(
                        "path after {} ms: {path}",
                        started.elapsed().as_millis()
                    ));
                    if let Some(start) = estimate_guard.path_changed(last_estimate) {
                        hold = crate::hold::Hold::new(Instant::now());
                        motion = Default::default();
                        if estimate_guard.path_restarts <= 20 {
                            lines.push(format!(
                                "{} ms: the path changed: the estimate starts again from {:.1} Mbit/s (its delay trend made anew)",
                                started.elapsed().as_millis(),
                                start as f64 / 1e6
                            ));
                        }
                        peer.reset_bitrate(rate_fit.limited(start));
                        last_estimate = start;
                        let target = rate_fit.target(start, max_bitrate);
                        if target != encoder.bitrate() && encoder.set_bitrate(target).is_ok() {
                            bitrate_changes += 1;
                            last_bitrate_change = Some(Instant::now());
                        }
                    }
                    set_range!();
                }
                PeerEvent::Note(note) => {
                    lines.push(format!("{} ms: {note}", started.elapsed().as_millis()))
                }
                // Ignore in-flight feedback from the old path while ICE finds a new one.
                PeerEvent::Delivery(_) if restarter.busy() => {}
                PeerEvent::Delivery(sample) => {
                    estimate_guard.receiver_loss(sample.at, sample.loss_fraction());
                    let previous = rate_fit.delivery.limit;
                    let budget = rate_fit.effective(encoder.bitrate());
                    let ceiling = capacity_for_picture(max_bitrate).max(queqiao_transport::start_bitrate());
                    let report = rate_fit.delivery.sample(sample, budget, rate_fit.share, ceiling);
                    if rate_fit.delivery.limit != previous {
                        let limit = rate_fit.delivery.limit;
                        peer.set_delivery_limit(limit);
                        if let Some(cap) = limit.filter(|cap| previous.is_none_or(|old| *cap < old)) {
                            if previous.is_none_or(|old| cap < old * 3 / 4) {
                                lines.push(format!(
                                    "{} ms: receiver feedback limited media and repair to {:.1} Mbit/s",
                                    started.elapsed().as_millis(), cap as f64 / 1e6
                                ));
                            }
                            last_estimate = last_estimate.min(cap);
                            peer.reset_bitrate(last_estimate);
                        }
                        set_range!();
                        let target = rate_fit.target(last_estimate, max_bitrate);
                        if target != encoder.bitrate() && encoder.set_bitrate(target).is_ok() {
                            last_bitrate_change = Some(Instant::now());
                            bitrate_changes += 1;
                        }
                    }
                    if let Some((kbps, constrained)) = report
                        && let Some(relay) = sample.relay
                        && peer.path_via() == Some(queqiao_transport::PathVia::Relay(relay))
                        && !restarter.busy()
                    {
                        // Delivery history informs the next session, never a live switch.
                        signal.report_relay_quality(relay, kbps, constrained);
                    }
                }
                PeerEvent::Bitrate(estimate) => {
                    // Fallen to a fraction while little was sent (str0m's cut from what was acknowledged, on a
                    // still screen): started again from most of what it was (estimate.rs).
                    let estimate = match estimate_guard.estimate(
                        Instant::now(),
                        estimate,
                        // What every screen's encoder sends together (each has the picture's share).
                        (f64::from(rate_fit.effective(encoder.bitrate())) / rate_fit.share) as u32,
                        peer.video_backlog(),
                    ) {
                        Some(restart) => {
                            if estimate_guard.restarts <= 20 {
                                lines.push(format!(
                                    "{} ms: the estimate fell to {:.1} Mbit/s while little was sent: started again from {:.1}",
                                    started.elapsed().as_millis(),
                                    estimate as f64 / 1e6,
                                    restart as f64 / 1e6
                                ));
                            }
                            peer.reset_bitrate(rate_fit.limited(restart));
                            restart
                        }
                        // Fallen to a fraction of what went out, with the round trip steady and moderate loss: random
                        // loss, not a queue on the path; started again from most of what went out (estimate.rs).
                        None => match estimate_guard.carried(
                            Instant::now(),
                            estimate,
                            peer.video_loss_out(),
                        ) {
                            Some(restart) => {
                                if estimate_guard.carried_restarts <= 20 {
                                    lines.push(format!(
                                        "{} ms: the estimate fell to {:.1} Mbit/s while sending, {:.1} % lost and the round trip steady: started again from {:.1}",
                                        started.elapsed().as_millis(),
                                        estimate as f64 / 1e6,
                                        peer.video_loss_out().unwrap_or(0.0) * 100.0,
                                        restart as f64 / 1e6
                                    ));
                                }
                                peer.reset_bitrate(rate_fit.limited(restart));
                                restart
                            }
                            None => estimate,
                        },
                    };
                    last_estimate = estimate;
                    estimates += 1;
                    if start_estimates.len() < 10 && started.elapsed() < Duration::from_secs(5) {
                        start_estimates.push(format!(
                            "{}: {:.1}",
                            started.elapsed().as_millis(),
                            estimate as f64 / 1e6
                        ));
                    }
                    let target = rate_fit.target(estimate, max_bitrate);
                    let current = encoder.bitrate();
                    let big_enough = target.abs_diff(current) > current / 20;
                    let spaced =
                        last_bitrate_change.is_none_or(|at| at.elapsed() >= BITRATE_CHANGE_GAP);
                    if big_enough && spaced && encoder.set_bitrate(target).is_ok() {
                        bitrate_changes += 1;
                        lowest_bitrate = lowest_bitrate.min(target);
                        last_bitrate_change = Some(Instant::now());
                    }
                    // An increase in frame rate can cancel a rise in the estimate at the
                    // encoder. Update the probe range even when its setting stayed put.
                    let desired = rate_fit.probe_target(last_estimate, max_bitrate);
                    if desired.abs_diff(last_desired) > last_desired / 10 {
                        set_range!(desired);
                    }
                }
                PeerEvent::ChannelOpen => {
                    channel_open_at = Some(Instant::now());
                    #[cfg(windows)]
                    if std::mem::take(&mut stand_in_untold) {
                        peer.send_data(
                            Message::Notice(queqiao_core::protocol::NO_SCREEN_STAND_IN.into())
                                .encode(),
                        );
                    }
                    // The ordered reply precedes Screens and DisplayModes, so the viewer
                    // never issues a second switch. All frames here belong to the initial mode.
                    #[cfg(windows)]
                    if let Some(note) = startup_note.take() {
                        let on = super_screen.is_some();
                        let size = if on { (info.width as u16, info.height as u16) } else { (0, 0) };
                        peer.send_data(Message::SuperScreenVideoFrom(0).encode());
                        peer.send_data(Message::SuperScreenState { on, size, note }.encode());
                    }
                    // The viewer can offer the other screens in its menu and tabs.
                    send_screens!();
                    // Touch and game controllers, where this PC takes them (a viewer before it ignores this).
                    let kinds = Message::InputKinds {
                        touch: queqiao_input::Touch::available(),
                        gamepads: *gamepads_here.as_ref().unwrap_or(&0),
                    };
                    peer.send_data(kinds.encode());
                    lines.push(format!(
                        "touch {}; game controllers: {}",
                        if queqiao_input::Touch::available() {
                            "taken"
                        } else {
                            "not taken here"
                        },
                        match &gamepads_here {
                            Ok(most) => format!("up to {most}"),
                            Err(why) => why.clone(),
                        }
                    ));
                    peer.send_data(
                        display_modes_message(screen_index, &changed_mode, helper).encode(),
                    );
                    // And more of them at once, in windows of their own (Windows for now), on the video tracks it
                    // offered besides the picture's.
                    if cfg!(windows) && peer.extra_tracks() > 0 {
                        let tracks = peer.extra_tracks();
                        peer.send_data(Message::ScreenStreams { tracks }.encode());
                        lines.push(format!(
                            "{} ms: up to {tracks} more screens may be shown in windows of their own",
                            started.elapsed().as_millis()
                        ));
                    }
                }
                PeerEvent::StreamOpen(Stream::Files) => {
                    report_files(transfers.opened(), viewer, lines, started.elapsed())
                }
                PeerEvent::StreamOpen(Stream::Clipboard) => {}
                PeerEvent::StreamData(Stream::Clipboard, bytes) => {
                    if let Some(result) = image_in.handle(&bytes) {
                        match result {
                            Ok(_) if gate.closed() => {
                                lines.push("clipboard image dropped: this PC is locked".into())
                            }
                            Ok(image) => {
                                images_received += 1;
                                image_test_received |= image == test_picture(1);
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
                PeerEvent::StreamOpen(Stream::Terminal) => {}
                PeerEvent::StreamData(Stream::Terminal, bytes) => {
                    if tunnels.handle(&bytes) {
                        // A port mapping's message: answered by its poll below.
                    } else if let Some(message) = TerminalMessage::decode(&bytes) {
                        for reply in terminals.handle(message) {
                            match &reply {
                                TerminalMessage::Opened { id, shell } => {
                                    lines.push(format!("command line {id} opened ({shell})"))
                                }
                                TerminalMessage::Failed { id, reason } => {
                                    lines.push(format!("command line {id} failed: {reason}"))
                                }
                                _ => {}
                            }
                            peer.send_stream(Stream::Terminal, reply.encode());
                        }
                    }
                }
                PeerEvent::StreamData(Stream::Files, bytes) => {
                    for reply in transfers.on_message(&bytes) {
                        peer.send_stream(Stream::Files, reply);
                    }
                }
                // The viewer's microphone, into the virtual microphone (not while this PC is locked).
                PeerEvent::Audio { .. } if gate.closed() => {}
                PeerEvent::Audio { data, time_48khz } => {
                    if let Some((player, _)) = &microphone {
                        player.push(data, time_48khz);
                        microphone_packets += 1;
                    }
                }
                PeerEvent::RelayPicture { .. } | PeerEvent::PictureStalled | PeerEvent::Video { .. } | PeerEvent::TrackVideo { .. } => {}
            }
            watch.event_done(event_started);
        }
        watch.mark("the viewer's messages");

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
                // Not onto a locked PC's clipboard (files that finished after it locked: the check of 2026-11-29, L-1).
                if let Some(clipboard) = clipboard.as_ref().filter(|_| !gate.closed()) {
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
        report_files(outcomes, viewer, lines, started.elapsed());
        lines.extend(transfers.served());
        for message in images.take(peer.room(Stream::Clipboard)) {
            peer.send_stream(Stream::Clipboard, message);
        }
        for message in terminals.poll(peer.room(Stream::Terminal)) {
            if let TerminalMessage::Exited { id, code } = &message {
                lines.push(format!("command line {id} ended with exit code {code}"));
            }
            peer.send_stream(Stream::Terminal, message.encode());
        }
        for message in tunnels.poll(peer.room(Stream::Terminal)) {
            peer.send_stream(Stream::Terminal, message);
        }
        lines.extend(tunnels.notes());
        for target in tunnels.reached() {
            if mapped_to.insert(target.clone()) {
                ui.notice(Notice::security(
                    tr("Port mapping"),
                    &trf(
                        "{device} reaches {target} from this PC through port mapping.",
                        &[("device", viewer), ("target", &target)],
                    ),
                ));
                lines.push(format!("port mapping: the person here was told: {target}"));
            }
        }

        if privacy_check_due {
            privacy_check_due = false;
            if let Some(own) = duplicator.as_mut() {
                lines.push(privacy_check(own, ui));
            }
        }
        if let Some((player, _)) = &microphone {
            for note in player.notes() {
                lines.push(format!(
                    "{} ms: microphone: {note}",
                    started.elapsed().as_millis()
                ));
            }
        }
        if let Some(capture) = &sound {
            for note in capture.notes() {
                lines.push(format!("{} ms: {note}", started.elapsed().as_millis()));
            }
            let refused = capture.refused();
            if refused != sound_refused && channel_open_at.is_some() {
                sound_refused = refused;
                let notice = if refused {
                    let products = security_software::running();
                    lines.push(format!(
                        "{} ms: sound: the system refuses Queqiao the recording; security software running: {}; the viewer is told",
                        started.elapsed().as_millis(),
                        if products.is_empty() { "none known".to_string() } else { products.join(", ") }
                    ));
                    sound_refused_notice(&products)
                } else {
                    lines.push(format!(
                        "{} ms: sound: recorded now; the viewer is told",
                        started.elapsed().as_millis()
                    ));
                    tr("That PC's sound comes through now.").to_string()
                };
                peer.send_data(Message::Notice(notice).encode());
            }
        }
        if gate.closed() {
            // What is copied on a locked PC is not sent, then or later (its password not yet given).
            let _ = clipboard.as_ref().and_then(Clipboard::changed);
        } else if let Some(opened) = channel_open_at {
            match clipboard.as_ref().and_then(Clipboard::changed) {
                Some(ClipContent::Text(text)) if text.len() <= MAX_CLIPBOARD_TEXT => {
                    peer.send_data(Message::ClipboardText(text).encode());
                    clipboard_stats.sent += 1;
                }
                // Files copied here go over at once (not those that came from the other side).
                Some(ClipContent::Files(paths)) if !helper || receive_files => {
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
            if options.clipboard_test
                && !clipboard_stats.test_sent
                && opened.elapsed() >= Duration::from_secs(1)
            {
                let text = format!("{CLIPBOARD_TEST_TEXT} (from the agent)");
                peer.send_data(Message::ClipboardText(text).encode());
                clipboard_stats.sent += 1;
                if images.send(&test_picture(2)).is_ok() {
                    images_sent += 1;
                }
                clipboard_stats.test_sent = true;
            }
        }

        watch.mark("files, clipboard, command lines, sound, the channel's first seconds");
        // The screens in windows of their own: the estimate for their share; a track whose screen went (or could not
        // be captured) is told to the viewer, which puts that screen back as a tab of the session window.
        streams.update(rate_fit.limited(last_estimate), max_bitrate, gate.closed());
        // The picture's choices changed (frame rate, size, codec, colour): the screens' threads take them too.
        if streams.count() == 0 {
            streams_style = None;
        } else {
            let style = crate::streams::StreamStart {
                fps: picture_fps,
                limit: resolution_limit,
                codec: encoder.codec(),
                format: encoder.format(),
            };
            if streams_style.as_ref() != Some(&style) {
                lines.push(format!(
                    "{} ms: the screens in windows of their own follow the picture's choices ({} fps, {:?}, {}, {:?})",
                    started.elapsed().as_millis(),
                    style.fps,
                    style.limit,
                    style.codec.name(),
                    style.format
                ));
                streams.restyle(&style);
                streams_style = Some(style);
            }
        }
        // A screen whose track stopped gets its own resolution back.
        if !track_modes.is_empty() {
            let gone: Vec<u8> = track_modes
                .keys()
                .copied()
                .filter(|track| !streams.has(*track))
                .collect();
            for track in gone {
                if let Some(line) = track_modes
                    .remove(&track)
                    .and_then(|mut changed| changed.restore())
                {
                    lines.push(format!("{} ms: {line}", started.elapsed().as_millis()));
                }
            }
        }
        for (track, reason, line) in streams.take_ended() {
            lines.push(format!("{} ms: {line}", started.elapsed().as_millis()));
            rate_fit.share = streams.share();
            let _ = encoder.set_bitrate(rate_fit.target(last_estimate, max_bitrate));
            let reason = if reason.is_empty() {
                "That screen's window ended.".to_string()
            } else {
                reason
            };
            peer.send_data(Message::StreamEnded { track, reason }.encode());
        }
        // Capture: wait for a screen change, at most until the next frame is due and at most 5 ms, so
        // input from the viewer is handled quickly.
        let now = Instant::now();
        let due = last_encode.map_or(now, |last| last + interval);
        // No frame is made while the send queue is full, nor before the first picture can be made right (narrow.rs).
        let backlog = peer.video_backlog();
        rate_fit.delivery.queue(backlog);
        // A start again of the estimate shortly before, and the video now waits long in the send queue (beyond what the
        // keyframe being sent takes there at this estimate), or the loss grew: the link really narrowed. Back to what
        // str0m had found, the encoder at once too (estimate.rs).
        estimate_guard.round_trip(now, peer.round_trip());
        let keyframe_drain = if keyframe_way.in_queue() {
            Duration::from_micros(
                last_keyframe_bytes as u64 * 8 * 1_000_000
                    / (last_estimate.max(1) * 11 / 10).max(1),
            )
        } else {
            Duration::ZERO
        };
        if let Some(fallen) =
            estimate_guard.queue(now, backlog, keyframe_drain, peer.video_loss_out())
        {
            lines.push(format!(
                "{} ms: the video waited {} ms in the send queue after a start again ({} ms of it a keyframe's), or {:.1} % was lost: the estimate back to {:.1} Mbit/s, the guard resting 12 s",
                started.elapsed().as_millis(),
                backlog.as_millis(),
                keyframe_drain.as_millis(),
                peer.video_loss_out().unwrap_or(0.0) * 100.0,
                fallen as f64 / 1e6
            ));
            peer.reset_bitrate(rate_fit.limited(fallen));
            last_estimate = fallen;
            set_range!();
            let target = rate_fit.target(fallen, max_bitrate);
            if target < encoder.bitrate() && encoder.set_bitrate(target).is_ok() {
                bitrate_changes += 1;
                lowest_bitrate = lowest_bitrate.min(target);
                last_bitrate_change = Some(Instant::now());
            }
        }
        let link_full = backlog > crate::narrow::SEND_BACKLOG_LIMIT;
        let start_waits = stats.sent == 0
            && connected_after.is_some_and(|after| {
                crate::narrow::start_waits(
                    network_start.elapsed().saturating_sub(after),
                    codec_awaited,
                    estimates,
                )
            });
        let wait = if waiting.is_some() && !link_full && !start_waits {
            due.saturating_duration_since(now).as_millis().min(5) as u32
        } else {
            5
        };
        let fixed = options.fps.is_some();
        #[cfg(target_os = "macos")]
        {
            if let Some(capture) = duplicator.as_mut()
                && let Err(error) = capture.set_frame_rate(picture_fps)
            {
                lines.push(format!("capture frame rate: {}", describe(error)));
            }
            if let Err(error) = encoder.set_frame_rate(picture_fps) {
                lines.push(format!("encoder frame rate: {}", describe(error)));
            }
        }
        // The pointer: its shape when it changed (the viewer's cursor takes it), and when it hides or shows. A screen
        // shown on a track of its own tells it too while the pointer is there (streams.rs).
        if let Some(own) = duplicator.as_mut() {
            let changed: Vec<queqiao_capture::PointerShapeRaw> = streams
                .take_pointer_shape()
                .into_iter()
                .chain(own.take_pointer_shape())
                .collect();
            for raw in changed {
                match pointer_shape(&raw) {
                    Some(shape) if last_pointer.as_ref() != Some(&shape) => {
                        if shape
                            .argb()
                            .is_some_and(|pixels| pixels.iter().all(|pixel| pixel >> 24 == 0))
                        {
                            pointer_events += 1;
                            if pointer_events <= POINTER_EVENTS_REPORTED {
                                lines.push(format!(
                                    "pointer: a shape with nothing to see ({:?}, {}x{}) at {:.1} s{}",
                                    shape.kind,
                                    shape.width,
                                    shape.height,
                                    started.elapsed().as_secs_f32(),
                                    cursor_note()
                                ));
                            }
                        }
                        let fingerprint = shape.fingerprint();
                        if shapes_again && shapes_kept.contains(&fingerprint) {
                            peer.send_data(Message::PointerShapeAgain(fingerprint).encode());
                            pointer_again += 1;
                        } else {
                            peer.send_data(Message::PointerShape(shape.clone()).encode());
                            pointer_shapes += 1;
                            if shapes_again
                                && shapes_kept.len() < queqiao_core::protocol::POINTER_SHAPES_KEPT
                            {
                                shapes_kept.push(fingerprint);
                            }
                        }
                        last_pointer = Some(shape);
                    }
                    Some(_) => {}
                    None => pointer_skipped += 1,
                }
            }
            if let Some(visible) = own.take_pointer_visible() {
                peer.send_data(Message::PointerVisible(visible).encode());
                pointer_events += 1;
                if pointer_events <= POINTER_EVENTS_REPORTED {
                    lines.push(format!(
                        "pointer: {} at {:.1} s{}",
                        if visible { "shown" } else { "hidden" },
                        started.elapsed().as_secs_f32(),
                        cursor_note()
                    ));
                }
            }
        }
        let acquire_started = Instant::now();
        let acquired = duplicator.as_mut().map(|own| own.acquire(wait));
        match acquired {
            Some(Ok(Some(frame))) if frame.present_qpc != 0 => {
                stats.captured += 1;
                if stats.acquire_ms.len() < TIMING_SAMPLES {
                    stats
                        .acquire_ms
                        .push(acquire_started.elapsed().as_secs_f64() * 1e3);
                }
                stats.merged[(frame.accumulated.max(1) as usize - 1).min(2)] += 1;
                keep_frame(&context, &mut latest, &frame);
                // The frame goes back to Windows at once (its copy is queued on the GPU before), not at the next
                // acquire: held through an encoding longer than the screen's refresh it kept the next screen change
                // from coming. H.265 4:4:4 (3.3 ms to encode at 2560x1440) on a 320 Hz screen (3.1 ms) then sent
                // 160-200 frames a second of the 240 asked, every second change missed; given back at once, 240
                // (2026-12-03).
                #[cfg(windows)]
                if let Some(own) = duplicator.as_mut() {
                    let _ = own.release();
                }
                waiting = Some((frame.present_qpc, frame.acquired_qpc));
            }
            // Only the pointer moved: given back at once as well.
            #[cfg(windows)]
            Some(Ok(Some(_))) => {
                if let Some(own) = duplicator.as_mut() {
                    let _ = own.release();
                }
            }
            Some(Ok(_)) => {}
            Some(Err(error)) if needs_restart(&error) => {
                // The desktop switched (sign-in, lock, Ctrl+Alt+Del or UAC screen) or the display changed.
                duplicator = None;
                #[cfg(windows)]
                if let Some(line) = super_screen_kept_only() {
                    lines.push(format!("{} ms: {line}", started.elapsed().as_millis()));
                }
                #[cfg(target_os = "macos")]
                if let Some(line) = crate::super_screen::kept_only() {
                    lines.push(format!("{} ms: {line}", started.elapsed().as_millis()));
                }
                // The lid closed meanwhile (no monitor plugged in): a virtual screen stands in.
                #[cfg(windows)]
                if may_stand_in && super_screen.is_none() && no_screen_on() {
                    stand_in_tried = Some(Instant::now());
                    if let Ok(index) = stand_in_screen(links, Some(peer), lines) {
                        screen_index = index;
                        stand_in = true;
                    }
                }
                match open_screen(
                    screen_index,
                    fps,
                    fixed,
                    resolution_limit,
                    encoder.codec(),
                    encoder.format(),
                ) {
                    Ok(opened) => {
                        adopt!(opened);
                        lines.push(format!(
                            "{} ms: the display changed: captured again ({}x{})",
                            started.elapsed().as_millis(),
                            info.width,
                            info.height
                        ));
                    }
                    Err(error) => match links.desktop.as_mut() {
                        Some(link) if !link.closed => {
                            link.capture(screen_index);
                            secure_switches += 1;
                            last_own_try = Instant::now();
                            lines.push(format!(
                                "{} ms: another desktop takes input ({error}): pictures and input through the desktop helper",
                                started.elapsed().as_millis()
                            ));
                            // Windows' own screen came up (Ctrl+Alt+Del, the lock screen, a UAC prompt): the dark
                            // screen and the local block end, so the person there is never shut out.
                            if local_block.is_some() {
                                let _ = ui.set_privacy(None);
                                end_local_block(&mut local_block, lines);
                                peer.send_data(
                                    Message::Notice(
                                        "Windows' own screen came up on that PC (Ctrl+Alt+Del, lock or UAC): its screen is shown again and its keyboard and mouse work"
                                            .into(),
                                    )
                                    .encode(),
                                );
                            }
                        }
                        _ => {
                            return Err(format!(
                                "the desktop switched (sign-in, lock or UAC screen, or a display change) and cannot be captured: {error}"
                            ));
                        }
                    },
                }
            }
            Some(Err(error)) => return Err(describe(error)),
            None => {
                // No screen came on since (the lid closed as the display changed): a virtual one stands in, tried at
                // most once a minute; the capture opens on it just below.
                #[cfg(windows)]
                if may_stand_in
                    && super_screen.is_none()
                    && last_own_try.elapsed() >= Duration::from_secs(3)
                    && stand_in_tried.is_none_or(|at| at.elapsed() >= Duration::from_secs(60))
                    && no_screen_on()
                {
                    stand_in_tried = Some(Instant::now());
                    if let Ok(index) = stand_in_screen(links, Some(peer), lines) {
                        screen_index = index;
                        stand_in = true;
                    }
                }
                // Pictures from the desktop helper until this PC's own desktop takes input again.
                let Some(link) = links.desktop.as_mut() else {
                    return Err("nothing captures this PC's screen".into());
                };
                let gap = last_own_try.elapsed();
                // Linux: this PC's own capture works on a locked session too, so only the helper's word brings it
                // back (Windows: a failed capture is how a secure desktop shows).
                let back = ((link.on_own_desktop() || link.closed)
                    && gap >= Duration::from_millis(250))
                    || (gap >= Duration::from_secs(3) && !cfg!(target_os = "linux"));
                if back {
                    last_own_try = Instant::now();
                    if let Ok(opened) = open_screen(
                        screen_index,
                        fps,
                        fixed,
                        resolution_limit,
                        encoder.codec(),
                        encoder.format(),
                    ) {
                        link.stop_capture();
                        adopt!(opened);
                        lines.push(format!(
                            "{} ms: this PC's own desktop takes input again: captured here",
                            started.elapsed().as_millis()
                        ));
                        #[cfg(windows)]
                        if let Some(line) = owed_super_scale() {
                            lines.push(line);
                        }
                        tell_afterwards(&mut unseen, viewer, options.logon, ui, links, lines);
                    }
                }
                if let Some(link) = links.desktop.as_mut().filter(|_| duplicator.is_none()) {
                    if link.closed {
                        return Err(
                            "the desktop helper is gone and this PC's own desktop cannot be captured"
                                .into(),
                        );
                    }
                    match link.next(Duration::from_millis(u64::from(wait))) {
                        Some(FromHelper::Frame {
                            width,
                            height,
                            pixels,
                        }) => {
                            if (width, height) != screen && no_encoder_for != Some((width, height))
                            {
                                // The screen the helper captures changed its size (Super Screen on or off, or another
                                // resolution, while the sign-in, lock or UAC screen takes input): encoded at its new
                                // size, input mapped to its place.
                                match encoder_for(
                                    &device,
                                    &context,
                                    (width, height),
                                    fps,
                                    fixed,
                                    resolution_limit,
                                    encoder.codec(),
                                    encoder.format(),
                                ) {
                                    Ok(new) => {
                                        let place = link
                                            .screen
                                            .filter(|place| {
                                                (place.width, place.height) == (width, height)
                                            })
                                            .unwrap_or(ScreenRect {
                                                left: info.left,
                                                top: info.top,
                                                width,
                                                height,
                                            });
                                        (info.left, info.top) = (place.left, place.top);
                                        (info.width, info.height) = (width, height);
                                        injector = Injector::new(place);
                                        screen = (width, height);
                                        take_encoder!(new);
                                        no_encoder_for = None;
                                        lines.push(format!(
                                            "{} ms: the screen the desktop helper captures is {width}x{height} now: encoded at that size",
                                            started.elapsed().as_millis()
                                        ));
                                    }
                                    Err(error) => {
                                        no_encoder_for = Some((width, height));
                                        lines.push(format!(
                                            "a {width}x{height} picture from the desktop helper does not fit the {}x{} screen, and no encoder is made for it ({error}): left out",
                                            screen.0, screen.1
                                        ));
                                    }
                                }
                            }
                            if (width, height) == screen {
                                latest = upload(
                                    &device,
                                    &BgraImage {
                                        width,
                                        height,
                                        pixels,
                                    },
                                )?;
                                stats.captured += 1;
                                secure_frames += 1;
                                if unseen.is_none() && cfg!(target_os = "linux") && !sign_in_told {
                                    unseen = Some((
                                        queqiao_core::local_time_minutes(),
                                        link.desktop.clone(),
                                    ));
                                }
                                waiting = Some((0, qpc_now()));
                            }
                        }
                        Some(FromHelper::Failed(error)) => lines.push(format!(
                            "{} ms: desktop helper: {error}",
                            started.elapsed().as_millis()
                        )),
                        Some(FromHelper::Desktop(name)) => lines.push(format!(
                            "{} ms: input desktop: {name}",
                            started.elapsed().as_millis()
                        )),
                        // The captured screen moved (another screen captured, of the same size): input follows it.
                        Some(FromHelper::Screen {
                            left,
                            top,
                            width,
                            height,
                        }) if (width, height) == screen => {
                            (info.left, info.top) = (left, top);
                            injector = Injector::new(ScreenRect {
                                left,
                                top,
                                width,
                                height,
                            });
                        }
                        Some(
                            FromHelper::EndPressed
                            | FromHelper::NoBanner(_)
                            | FromHelper::Screen { .. }
                            | FromHelper::SuperScreen(_),
                        )
                        | None => {}
                    }
                }
            }
        }
        if options.logon && unseen.is_some() && !sign_in_told {
            sign_in_told = true;
            tell_afterwards(&mut unseen, viewer, options.logon, ui, links, lines);
        }
        // While capturing here: the helper's word on desktop changes (and no pictures).
        if duplicator.is_some()
            && let Some(link) = links.desktop.as_mut()
        {
            for name in link.poll_desktop() {
                lines.push(format!(
                    "{} ms: input desktop: {name}",
                    started.elapsed().as_millis()
                ));
            }
            // Linux: a lock screen does not stop this PC's own capture (X11 and the portals go on), so the helper's
            // word decides: off the person's own desktop, pictures and input go through it.
            if cfg!(target_os = "linux") && !link.closed && !link.on_own_desktop() {
                duplicator = None;
                link.capture(screen_index);
                secure_switches += 1;
                last_own_try = Instant::now();
                lines.push(format!(
                    "{} ms: another screen takes input ({}): pictures and input through the desktop helper",
                    started.elapsed().as_millis(),
                    link.desktop
                ));
            }
        }

        watch.mark("capture");
        // After motion, the still screen once more as a keyframe (hold.rs) — only once the link carries a keyframe within
        // REFRESH_KEYFRAME_TIME: on a narrow link (LTE at its start: 0.3-0.8 Mbit/s) a 90-160 kB keyframe held every
        // later frame behind it for 1.4-2.2 s, the freezes of 2026-11-28. It waits (not dropped) until the estimate
        // has come back up.
        if connected_after.is_some()
            && waiting.is_none()
            && !gate.closed()
            && !paused
            && refresh_affordable(last_keyframe_bytes, last_estimate)
            && refresh.due(
                Instant::now(),
                motion.still(Instant::now(), rate_fit.effective(encoder.bitrate())),
            )
        {
            force_keyframe = true;
            waiting = Some((0, qpc_now()));
        } else if connected_after.is_some()
            && waiting.is_none()
            && !gate.closed()
            && !paused
            && !link_full
            && refine.due(Instant::now())
        {
            // Then the still picture a few more times, sharper each time (hold.rs).
            refining = true;
            waiting = Some((0, qpc_now()));
        }
        // The link full (narrow.rs): while a frame made now would wait longer than SEND_BACKLOG_LIMIT behind the ones
        // before it, none is made. The newest picture stays in `latest`, so the next frame shows it: on a link
        // narrower than the picture frames go less often instead of queueing up, and the picture never runs seconds
        // behind. A frame held back counts for RateFit as one the screen made.
        course_queue = course_queue.max(backlog);
        keyframe_way.tick(Instant::now(), backlog);
        // A keyframe request that waited for KEYFRAME_GAP (narrow.rs).
        if keyframe_way.due(Instant::now()) {
            force_keyframe = true;
            waiting.get_or_insert((0, qpc_now()));
        }
        if link_full
            && connected_after.is_some()
            && Instant::now() >= due
            && waiting.is_some()
            && !gate.closed()
            && !paused
            && held.held(Instant::now(), stats.captured, interval)
        {
            rate_fit.frame(Instant::now());
            course_held += 1;
        }
        // Encode as soon as there is a change and the frame time has passed.
        if connected_after.is_some()
            && !link_full
            && !start_waits
            && Instant::now() >= due
            && !gate.closed()
            && !paused
            && let Some((screen_time, captured_time)) = waiting.take()
        {
            // Another NVENC preset (preset.rs): the encoder made again; this thread's new slowness picks the preset.
            if force_keyframe && let Some(step) = preset_step.take() {
                let making = Instant::now();
                match ScreenEncoder::with_format(
                    &device,
                    &context,
                    screen,
                    fps,
                    options.fps.is_some(),
                    resolution_limit,
                    encoder.codec(),
                    encoder.format(),
                ) {
                    Ok(new) => {
                        let bitrate = encoder.bitrate();
                        encoder = new;
                        let _ = encoder.set_bitrate(bitrate);
                        set_range!();
                        preset_steps.push(format!(
                            "P{} to P{} at {} s",
                            step.from,
                            step.to,
                            started.elapsed().as_secs()
                        ));
                        lines.push(format!(
                            "{} ms: NVENC preset P{} to P{} ({}): the encoder made again in {} ms: {}",
                            started.elapsed().as_millis(),
                            step.from,
                            step.to,
                            step.why,
                            making.elapsed().as_millis(),
                            encoder.encoder().name()
                        ));
                    }
                    Err(error) => lines.push(format!(
                        "{} ms: the encoder could not be made again for preset P{}: {}",
                        started.elapsed().as_millis(),
                        step.to,
                        describe(error)
                    )),
                }
            }
            // Made again for the viewer's recovery frames (or without them) now that a keyframe goes anyway
            // (recover.rs).
            if remake_for_recovery && force_keyframe {
                remake_for_recovery = false;
                let making = Instant::now();
                match ScreenEncoder::with_format(
                    &device,
                    &context,
                    screen,
                    fps,
                    options.fps.is_some(),
                    resolution_limit,
                    encoder.codec(),
                    encoder.format(),
                ) {
                    Ok(new) => {
                        let bitrate = encoder.bitrate();
                        encoder = new;
                        let _ = encoder.set_bitrate(bitrate);
                        set_range!();
                        lines.push(format!(
                            "{} ms: the encoder made again in {} ms for the viewer's recovery frames: {} ({})",
                            started.elapsed().as_millis(),
                            making.elapsed().as_millis(),
                            encoder.encoder().name(),
                            if encoder.recovers() {
                                "makes them"
                            } else {
                                "does not make them"
                            }
                        ));
                    }
                    Err(error) => lines.push(format!(
                        "{} ms: the encoder could not be made again for recovery frames: {}",
                        started.elapsed().as_millis(),
                        describe(error)
                    )),
                }
            }
            let budget_bitrate = rate_fit.effective(encoder.bitrate());
            let encode_started = Instant::now();
            // A keyframe that would take longer than KEYFRAME_TIME to go is made at a lower bitrate, that frame alone
            // (narrow.rs); not the first picture's.
            let bitrate = encoder.bitrate();
            let mut lighter = if force_keyframe
                && stats.sent > 0
                && !crate::narrow::bitrate_change_restarts(encoder.encoder().name())
            {
                let capacity = rate_fit.limited(last_estimate);
                crate::narrow::keyframe_bitrate(keyframe_weight, bitrate, capacity)
                    .filter(|lighter| encoder.set_bitrate(*lighter).is_ok())
            } else {
                None
            };
            // Test switch encode_fail: this setup fails as on a PC that cannot make it (fallback.rs).
            let encoded = if crate::fallback::forced_failure(setup_now!()) {
                Err("failed by the test switch encode_fail".to_string())
            } else {
                encode_screen(&mut encoder, duplicator.as_ref(), &latest, force_keyframe)
            };
            let frames = match encoded {
                Ok(frames) => {
                    trial.encoded(encode_started);
                    last_good = Some(setup_now!());
                    frames
                }
                Err(why) => {
                    // The next way that works takes the place of what failed (fallback.rs): the setup before a change
                    // still on trial (a picture size, codec or format the viewer chose that this PC's driver does not
                    // encode), less of the same codec, H.264, the CPU's H.264. The viewer is told; the session ends
                    // only when none works.
                    let failed = setup_now!();
                    let worked = last_good == Some(failed);
                    let failed_size = (encoder.config().width, encoder.config().height);
                    let mut refused = Vec::new();
                    let mut next = None;
                    for step in
                        crate::fallback::steps_down(failed, worked, trial.failed(), viewer_hevc)
                    {
                        if let Some(earlier) = crate::fallback::failed_before(step) {
                            refused.push(format!(
                                "{}: failed on this PC earlier ({earlier})",
                                step.name()
                            ));
                            continue;
                        }
                        queqiao_codec::want_software(step.software);
                        let tried = ScreenEncoder::with_format(
                            &device,
                            &context,
                            screen,
                            fps,
                            options.fps.is_some(),
                            step.limit,
                            step.codec,
                            step.format,
                        )
                        .map_err(describe)
                        .and_then(|mut new| {
                            let made = Setup {
                                software: !new.encoder().is_hardware(),
                                ..step
                            };
                            if crate::fallback::forced_failure(made) {
                                return Err("failed by the test switch encode_fail".to_string());
                            }
                            let frames = encode_screen(&mut new, duplicator.as_ref(), &latest, true)?;
                            Ok((new, frames))
                        });
                        match tried {
                            Ok((new, frames)) => {
                                next = Some((step, new, frames));
                                break;
                            }
                            Err(error) => refused.push(format!("{}: {error}", step.name())),
                        }
                    }
                    let Some((step, new, frames)) = next else {
                        return Err(if refused.is_empty() {
                            format!("encode: {why}")
                        } else {
                            format!(
                                "encode: {why}; nothing else encodes here ({})",
                                refused.join("; ")
                            )
                        });
                    };
                    let encoder_before = encoder.encoder().name().to_string();
                    encoder = new;
                    resolution_limit = step.limit;
                    let now = setup_now!();
                    last_good = Some(now);
                    let same_kind = (now.codec, now.format, now.software)
                        == (failed.codec, failed.format, failed.software);
                    // Failed at its first frame and another kind encodes: this PC cannot make it (not a passing
                    // fault), so it is not tried again until Queqiao starts again.
                    if !worked && !same_kind {
                        crate::fallback::note_failed(failed, &why);
                    }
                    size_bitrate = encoder.config().bitrate;
                    max_bitrate = picture_ceiling(
                        size_bitrate,
                        encoder.format(),
                        quality_factor,
                        custom_bitrate,
                    );
                    set_range!();
                    let _ = encoder.set_bitrate(rate_fit.target(last_estimate, max_bitrate));
                    // The lighter keyframe was the failed encoder's.
                    lighter = None;
                    let size = (encoder.config().width, encoder.config().height);
                    let notice = if !same_kind {
                        Some(crate::fallback::notice(
                            failed,
                            now,
                            encoder.encoder().name(),
                            &why,
                        ))
                    } else if size != failed_size {
                        // The words the Android app reads (Engine.kt's SIZE_FAILED).
                        Some(size_failed_notice(size.0, size.1))
                    } else {
                        None
                    };
                    lines.push(format!(
                        "{} ms: {} at {}x{} failed to encode ({why}){}: {} at {}x{} now ({}){}",
                        started.elapsed().as_millis(),
                        failed.name(),
                        failed_size.0,
                        failed_size.1,
                        if worked { "" } else { " at its first frame" },
                        now.name(),
                        size.0,
                        size.1,
                        encoder.encoder().name(),
                        if refused.is_empty() {
                            String::new()
                        } else {
                            format!("; before it: {}", refused.join("; "))
                        }
                    ));
                    if let Some(notice) = notice {
                        peer.send_data(Message::Notice(notice).encode());
                    } else {
                        lines.push(format!(
                            "{} ms: the encoder made again ({encoder_before} before)",
                            started.elapsed().as_millis()
                        ));
                    }
                    frames
                }
            };
            let encode_ms = encode_started.elapsed().as_secs_f64() * 1e3;
            force_keyframe = false;
            if lighter.is_some() {
                keyframes_lighter += 1;
                let _ = encoder.set_bitrate(bitrate);
            }
            if stats.encode_ms.len() < TIMING_SAMPLES {
                stats
                    .encode_ms
                    .push(encode_started.elapsed().as_secs_f64() * 1e3);
                if let Some(before) = last_encode_started {
                    stats
                        .between_ms
                        .push(encode_started.duration_since(before).as_secs_f64() * 1e3);
                }
            }
            last_encode_started = Some(encode_started);
            // The frame clock keeps its beat: the next frame is due one interval after this one was due, not after
            // its encoding ended (that added the encoding's time to every frame: 16.7 ms + ~7 ms capped 60 fps at
            // about 42 on every network, 2026-11-28). Only a frame started more than an interval late begins a new beat.
            last_encode = Some(
                if encode_started.saturating_duration_since(due) < interval {
                    due
                } else {
                    encode_started
                },
            );
            // Motion (the changed frames of the last moments use most of the bitrate, not a clock's tick or an
            // animation's; hold.rs): after a pause, the estimate starts again from what the link carried if it sank
            // meanwhile, and once the motion stops the still screen goes once more as a keyframe.
            let bytes: usize = frames.iter().map(|frame| frame.data.len()).sum();
            let keyframe_sent = frames.iter().any(|frame| frame.keyframe);
            let changed = screen_time != 0 && !keyframe_sent;
            if changed {
                rate_fit.delivery.frame(bytes);
                motion.record(Instant::now(), bytes);
            }
            // NVIDIA's preset (preset.rs): a changed frame's encode time counts (not a keyframe's, nor the still
            // picture's sharpening), judged against the rate pictures go at; a new encoder starts a new span.
            if preset_encoder != encoder.encoder().name() {
                preset_encoder = encoder.encoder().name().to_string();
                preset_watch.restart(Instant::now());
            } else if changed {
                preset_watch.sample(encode_ms);
            }
            queqiao_codec::want_nvenc_frame_rate(picture_fps);
            if preset_step.is_none() {
                let made = encoder.config();
                if let Some(step) = preset_watch.check(
                    Instant::now(),
                    encoder.encoder().name(),
                    made.width,
                    made.height,
                    picture_fps,
                ) {
                    queqiao_codec::want_nvenc_slowness(step.slowness);
                    preset_step = Some(step);
                    force_keyframe = true;
                    waiting.get_or_insert((0, qpc_now()));
                }
            }
            // A change or a keyframe is refined once the screen is still (hold.rs); a frame of the still picture says
            // whether there is more to sharpen.
            let was_refining = std::mem::take(&mut refining);
            if changed || keyframe_sent {
                refine.changed(Instant::now());
            } else if was_refining {
                refine.sent(
                    bytes,
                    f64::from(budget_bitrate) / 8.0 / f64::from(encoder.config().fps.max(1)),
                );
            }
            if changed && motion.moving(Instant::now(), budget_bitrate) {
                refresh.changed(Instant::now());
                if let Some(carried) = hold.changed(Instant::now(), last_estimate) {
                    peer.reset_bitrate(rate_fit.limited(carried));
                    last_estimate = carried;
                    set_range!();
                    let target = rate_fit.target(carried, max_bitrate);
                    if target != encoder.bitrate() && encoder.set_bitrate(target).is_ok() {
                        bitrate_changes += 1;
                        last_bitrate_change = Some(Instant::now());
                    }
                }
            }
            for frame in frames {
                let time_90khz = video_clock.stamp((frame.time.max(0) as u64) * 9 / 1000);
                stats.sent += 1;
                rate_fit.frame(Instant::now());
                stats.bytes += frame.data.len();
                estimate_guard.sent(Instant::now(), frame.data.len());
                stats.keyframes += u32::from(frame.keyframe);
                if frame.keyframe {
                    refresh.keyframe();
                    last_keyframe_bytes = frame.data.len();
                    keyframe_weight = Some(
                        frame.data.len() as f64 / f64::from(lighter.unwrap_or(bitrate).max(1)),
                    );
                    keyframe_way.sent(Instant::now());
                }
                first_frame_after.get_or_insert_with(|| network_start.elapsed());
                if frame_sizes.len() < 200_000 {
                    frame_sizes.push(frame.data.len() as f64 / 1e3);
                }
                if frame.keyframe && keyframe_sizes.len() < 100 {
                    keyframe_sizes.push(format!("{:.0}", frame.data.len() as f64 / 1e3));
                }
                let (frame_bytes, frame_keyframe) = (frame.data.len(), frame.keyframe);
                // Whether a loss is answered with a frame made from an older one, said before the first frame of an
                // encoder that changes it (a viewer whose decoder takes no long-term references then knows its
                // decoding errors for what they are); and the recovery frame, told before it goes (recover.rs).
                if announced_recovery != encoder.recovers() {
                    announced_recovery = encoder.recovers();
                    peer.send_data(Message::Recovery(announced_recovery).encode());
                }
                if let Some(told) = recovery.made(time_90khz, frame_keyframe) {
                    peer.send_data(told.encode());
                }
                recovery.sent(time_90khz, frame.time, frame_keyframe);
                peer.send_video(frame.data, time_90khz, encoder.codec(), frame_keyframe);
                let origin = if screen_time != 0 {
                    screen_time
                } else {
                    captured_time
                };
                let agent_ms = ms(qpc_now() - origin);
                // Tests: the frame's time stamp, when its picture changed and when it went (µs since 1970), its size,
                // whether a keyframe and whether a screen change (not the start-up picture or a keyframe sent again).
                if let Some(file) = frame_times.as_mut() {
                    use std::io::Write;
                    let now = queqiao_core::unix_micros();
                    let _ = writeln!(
                        file,
                        "{time_90khz} {} {now} {frame_bytes} {} {}",
                        now - (agent_ms * 1000.0) as i64,
                        u8::from(frame_keyframe),
                        u8::from(screen_time != 0)
                    );
                }
                // Pictures without a screen time (the start-up screenshot, keyframes sent again on
                // request) say nothing about the delay of a screen change.
                if screen_time != 0 {
                    stats.agent_ms.push(agent_ms);
                }
                let info = Message::FrameInfo {
                    time_90khz,
                    agent_ms: agent_ms as f32,
                };
                peer.send_data(info.encode());
            }
            // The encoder's target for the frames it really makes now (RateFit), changed when it is 10 % off.
            rate_fit.update(Instant::now(), encoder.config().fps);
            let target = rate_fit.target(last_estimate, max_bitrate);
            let current = encoder.bitrate();
            if target.abs_diff(current) > current / 10
                && last_bitrate_change.is_none_or(|at| at.elapsed() >= BITRATE_CHANGE_GAP)
                && encoder.set_bitrate(target).is_ok()
            {
                bitrate_changes += 1;
                last_bitrate_change = Some(Instant::now());
            }
        }
        watch.mark("encode");
        if let Some(note) = watch.slow(Duration::from_millis(300))
            && slow_notes < 8
        {
            slow_notes += 1;
            lines.push(format!("{} ms: {note}", started.elapsed().as_millis()));
        }
    }
    if pauses > 0 {
        lines.push(format!(
            "the viewer's app left its screen {pauses} times (no pictures meanwhile)"
        ));
    }
    for (_, line) in streams.stop_all() {
        lines.push(line);
    }
    for (_, mut changed) in track_modes.drain() {
        lines.extend(changed.restore());
    }
    // The drawing on this PC's screen goes with the session.
    let drawing_report = drawing.report();
    drop(drawing);
    if links.desktop.is_some() {
        lines.push(format!(
            "desktop helper: {secure_switches} switches to another desktop, {secure_frames} pictures from it, {secure_inputs} inputs passed to it"
        ));
        if secure_touches > 0 {
            lines.push(format!(
                "desktop helper: {secure_touches} touches passed as the mouse (the first finger)"
            ));
        }
        #[cfg(windows)]
        if typed_as_keys > 0 {
            lines.push(format!(
                "desktop helper: {typed_as_keys} pieces of typed text (a phone's) passed as keys of this PC's layout"
            ));
        }
    }
    tell_afterwards(&mut unseen, viewer, options.logon, ui, links, lines);
    if controller_told {
        signal.set_controller(None);
    }
    // Our end (time is up, or the person here ended it): tell the viewer at once.
    leave.armed = closed.is_none() || ended_here;
    connection.leave = None;
    connection.peer = None;
    if options.verify_input {
        set_cursor_position(pointer_start.0, pointer_start.1);
    }

    let elapsed = started.elapsed().as_secs_f64();
    lines.push(format!(
        "connected after {}",
        connected_after.map_or("never".into(), |d| format!("{} ms", d.as_millis()))
    ));
    lines.push(format!(
        "{elapsed:.1} s: {} screen changes, {} frames sent ({} keyframes, {:.2} MB, {:.1} Mbit/s), {} keyframe requests",
        stats.captured,
        stats.sent,
        stats.keyframes,
        stats.bytes as f64 / 1e6,
        stats.bytes as f64 * 8.0 / elapsed / 1e6,
        stats.keyframe_requests
    ));
    lines.push(format!(
        "screen change -> sent, ms: {}",
        summary(&mut stats.agent_ms)
    ));
    lines.push(format!(
        "a frame's time, ms: waiting for the screen to change {}; encoding (conversion, encoder, output) {}; between \
         frames {}",
        summary(&mut stats.acquire_ms),
        summary(&mut stats.encode_ms),
        summary(&mut stats.between_ms)
    ));
    lines.push(format!(
        "screen changes in each captured frame (more than 1: the others were not captured on their own): 1: {}, 2: \
         {}, 3 or more: {}",
        stats.merged[0], stats.merged[1], stats.merged[2]
    ));
    // The encoder in use at the end (a codec or size chosen later makes a new one), and its input: on Linux whether
    // the pictures stayed on the GPU.
    lines.push(format!(
        "encoder at the end: {} at {}x{}; convert: {}",
        encoder.encoder().name(),
        encoder.config().width,
        encoder.config().height,
        encoder.converter_description()
    ));
    lines.push(clipboard_stats.line());
    lines.extend(drawing_report);
    if clip_files_set > 0 {
        lines.push(format!(
            "clipboard files: {clip_files_set} put on the clipboard from the other side"
        ));
        // What the clipboard holds now (the watcher puts them there on its own thread).
        std::thread::sleep(Duration::from_millis(300));
        let held = queqiao_input::clipboard_files(None).unwrap_or_default();
        let names: Vec<String> = held.iter().map(|path| path.display().to_string()).collect();
        lines.push(format!("clipboard now holds: {}", names.join(", ")));
    }
    lines.push(format!(
        "clipboard images: {images_received} received, {images_sent} sent; test image from the other side received: {}",
        if image_test_received { "yes" } else { "no" }
    ));
    // The speakers go back to how the person left them; unless the viewer asked that they stay muted. (A session an
    // error ends early does the same when `speakers` is dropped.)
    lines.extend(speakers.end());
    if !terminals.is_empty() {
        lines.push(format!(
            "{} command lines closed with the session",
            terminals.len()
        ));
    }
    drop(terminals);
    sound_report.extend(sound.as_ref().map(sound_line));
    if microphone.is_some() || microphone_packets > 0 {
        lines.push(format!(
            "microphone from the viewer: {microphone_packets} packets played"
        ));
    }
    if let Some((player, _)) = &microphone {
        lines.push(microphone_line(player));
    }
    // The default microphone goes back however the session ended.
    drop(microphone_watch);
    if microphone_changes > 40 {
        lines.push(format!(
            "microphone: who records changed {microphone_changes} times (the first 40 above)"
        ));
    }
    if let Some(made) = microphone_default.take() {
        lines.push(made.put_back());
    }
    if let Some(check) = microphone_check.take() {
        lines.push(match check.join() {
            Ok(Ok((heard, tone))) => format!(
                "microphone check: {} (the test tone on the virtual microphone in {tone} of {heard} frames with sound)",
                if tone >= 50 { "PASS" } else { "FAIL" }
            ),
            Ok(Err(error)) => format!("microphone check: FAIL ({error})"),
            Err(_) => "microphone check: FAIL (its thread failed)".into(),
        });
    }
    lines.extend(sound_report);
    if transfers.busy() {
        lines.push("files: a transfer was cut off when the session ended".into());
    }
    if let Some(slowness) = preset_watch.measured() {
        crate::preset::keep_slowness(slowness);
        lines.push(format!(
            "NVENC preset: this GPU took {slowness:.2} times the encode time expected (kept for the next session){}",
            if preset_steps.is_empty() {
                String::new()
            } else {
                format!("; steps: {}", preset_steps.join(", "))
            }
        ));
    }
    lines.push(format!(
        "pointer: {pointer_shapes} shapes sent{}{}",
        if pointer_again > 0 {
            format!(", {pointer_again} again by their fingerprint only")
        } else {
            String::new()
        },
        if pointer_skipped > 0 {
            format!(", {pointer_skipped} not (too large or of an unknown kind)")
        } else {
            String::new()
        }
    ));
    lines.push(format!(
        "bitrate course, every second (estimate/encoder/sent Mbit/s@frames, K a keyframe): {}",
        course.join(" ")
    ));
    lines.push(format!(
        "frame size, kB: {}; keyframes, kB: {}",
        summary(&mut frame_sizes),
        keyframe_sizes.join(" ")
    ));
    lines.push(format!(
        "bitrate: started at {:.1}, lowest {:.1}, last {:.1}, highest allowed {:.1} Mbit/s; {bitrate_changes} changes",
        f64::from(start_bitrate) / 1e6,
        f64::from(lowest_bitrate) / 1e6,
        f64::from(encoder.bitrate()) / 1e6,
        f64::from(max_bitrate) / 1e6
    ));
    lines.push(format!(
        "frame-rate fit: the encoder (made for {} fps) given up to {:.2} times its share, for the frames it really made",
        encoder.config().fps,
        rate_fit.highest
    ));
    lines.push(format!(
        "estimate: started again {} times after falling while little was sent, {} times after falling while sending with the round trip steady, and {} times at a change of path ({} undone: the link had narrowed); str0m's probes toward {:.1} Mbit/s at the end",
        estimate_guard.restarts,
        estimate_guard.carried_restarts,
        estimate_guard.path_restarts,
        estimate_guard.undone,
        last_desired as f64 / 1e6
    ));
    lines.push(format!(
        "sharp pictures: the estimate started again from what the link carried {} times (held {} at the end); {} keyframes of the still screen after motion (each only once the link carried it within 250 ms); {} frames of the still picture again to sharpen it",
        hold.resets,
        hold.carried().map_or("nothing".to_string(), |carried| format!(
            "{:.1} Mbit/s",
            carried as f64 / 1e6
        )),
        refresh.count,
        refine.count
    ));
    lines.push(format!(
        "narrow link: {} frames held back while the send queue was full (one made then would have waited over {} ms); {} keyframe requests answered by the keyframe still on its way, {} waited for {} ms after the last keyframe; {} keyframes made at a lower bitrate to go within {} ms",
        held.count,
        crate::narrow::SEND_BACKLOG_LIMIT.as_millis(),
        keyframe_way.answered,
        keyframe_way.spaced,
        crate::narrow::KEYFRAME_GAP.as_millis(),
        keyframes_lighter,
        crate::narrow::KEYFRAME_TIME.as_millis()
    ));
    if viewer_recovery != 0 || announced_recovery {
        lines.push(format!(
            "recovery: the viewer takes frames made from an older one after a loss ({}), this PC's encoder {}; {} made, {} requests answered by one about to be made, {} answered with a keyframe",
            match viewer_recovery {
                queqiao_core::protocol::recovery::H264 => "H.264",
                queqiao_core::protocol::recovery::H265 => "H.265",
                0 => "no longer",
                _ => "H.264, H.265",
            },
            if announced_recovery {
                "makes them"
            } else {
                "does not (keyframes)"
            },
            recovery.made,
            recovery.repeated,
            recovery.keyframes
        ));
    }
    lines.push(format!(
        "first picture: sent {} after connecting ({}); bandwidth estimates in the first 5 s (ms: Mbit/s): {}",
        match (first_frame_after, connected_after) {
            (Some(first), Some(connected)) => {
                format!("{} ms", first.saturating_sub(connected).as_millis())
            }
            _ => "never".to_string(),
        },
        match (codec_first, codec_wait, codec_awaited) {
            (false, ..) => "the viewer sends no codec choice first",
            (true, false, _) => "this PC sends H.264 only: no wait for the viewer's codec choice",
            (true, true, false) => "the viewer's codec choice came",
            (true, true, true) => "the viewer's codec choice never came",
        },
        start_estimates.join(", ")
    ));
    lines.push(format!(
        "input: {} events, {} refused{}; {} pointer moves left out (a later one waiting)",
        stats.inputs,
        stats.inject_failures,
        if stats.inject_failures > 0 {
            format!(" ({})", stats.last_inject_error)
        } else {
            String::new()
        },
        moves.skipped
    ));
    if options.verify_input {
        lines.push(format!(
            "input check: pointer at the expected place {}/{}, test key state right {}/{}{}",
            stats.moves_ok,
            stats.moves_checked,
            stats.keys_ok,
            stats.keys_checked,
            if stats.deltas_checked > 0 {
                format!(
                    ", relative moves right {}/{}",
                    stats.deltas_ok, stats.deltas_checked
                )
            } else {
                String::new()
            }
        ));
        lines.push(format!("test key checks: {}", stats.key_notes.join(", ")));
    }
    let ended = closed.unwrap_or_else(|| "time is up".into());
    lines.push(format!("ended: {ended}"));
    let input_ok = !options.verify_input
        || (stats.moves_checked > 0
            && stats.moves_ok == stats.moves_checked
            && stats.keys_checked == 2
            && stats.keys_ok == 2
            && stats.deltas_ok == stats.deltas_checked);
    let passed =
        connected_after.is_some() && stats.sent > 0 && stats.inject_failures == 0 && input_ok;
    Ok(SessionOutcome {
        passed,
        ended,
        lock_after: lock_requested,
        connected: connected_after.is_some(),
    })
}

/// After an injected event: is the pointer where it should be, is the test key in the right state?
/// A relative move must move the pointer the same way (the distance follows the PC's pointer speed), unless it
/// was already at that edge of the desktop.
pub(crate) fn verify_delta(event: &InputEvent, before: (i32, i32), stats: &mut Stats) {
    let InputEvent::MouseDelta { dx, dy } = *event else {
        return;
    };
    let after = cursor_position();
    let right_way =
        |moved: i32, wanted: i16| wanted == 0 || moved.signum() == i32::from(wanted.signum());
    stats.deltas_checked += 1;
    if right_way(after.0 - before.0, dx) && right_way(after.1 - before.1, dy) {
        stats.deltas_ok += 1;
    }
}

/// Windows applies injected input asynchronously (SendInput returns before the key state or the pointer has
/// changed, later still when another program has a low-level hook): a check waits up to this long for it. The time
/// it took is reported. 50 ms was too short on the test laptop on 2026-11-23 (its key down "NOT within 50 ms" once, in
/// 0 ms otherwise): up to a second tells a late key from a lost one.
pub(crate) const VERIFY_WAIT: Duration = Duration::from_millis(1000);

/// Whether `done` turns true within [`VERIFY_WAIT`].
pub(crate) fn within_verify_wait(mut done: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + VERIFY_WAIT;
    loop {
        if done() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

pub(crate) fn verify(injector: &Injector, event: &InputEvent, stats: &mut Stats) {
    match *event {
        InputEvent::MouseMove { x, y } => {
            let expected = injector.screen().desktop_point(x, y);
            stats.moves_checked += 1;
            if within_verify_wait(|| {
                let actual = cursor_position();
                (expected.0 - actual.0).abs() <= 2 && (expected.1 - actual.1).abs() <= 2
            }) {
                stats.moves_ok += 1;
            }
        }
        InputEvent::Key { scancode, down, .. } if scancode == TEST_SCANCODE => {
            stats.keys_checked += 1;
            let checking = Instant::now();
            let ok = within_verify_wait(|| key_is_down(VK_F24) == down);
            stats.key_notes.push(format!(
                "{} {}",
                if down { "down" } else { "up" },
                if ok {
                    format!("in {} ms", checking.elapsed().as_millis())
                } else {
                    format!("NOT within {} ms", VERIFY_WAIT.as_millis())
                }
            ));
            if ok {
                stats.keys_ok += 1;
            }
        }
        _ => {}
    }
}

/// The desktop helper's first picture (a session that starts while another desktop takes input).
pub(crate) fn first_helper_picture(
    link: &mut service_link::DesktopLink,
) -> Result<BgraImage, String> {
    // A laptop panel coming out of standby can take longer than three seconds.
    // The Windows helper already retries duplication as the display wakes.
    let timeout = Duration::from_secs(if cfg!(windows) { 12 } else { 3 });
    let until = Instant::now() + timeout;
    let mut failure = String::new();
    let mut reason = format!("the desktop helper sent no picture within {} s", timeout.as_secs());
    while let Some(left) = until.checked_duration_since(Instant::now()) {
        match link.next(left) {
            Some(FromHelper::Frame {
                width,
                height,
                pixels,
            }) => {
                return Ok(BgraImage {
                    width,
                    height,
                    pixels,
                });
            }
            Some(FromHelper::Failed(error)) => failure = error,
            Some(FromHelper::EndPressed) => return Err("ended by the person at this PC".into()),
            Some(FromHelper::NoBanner(reason)) if !cfg!(target_os = "linux") => {
                return Err(format!("the banner could not be shown on the screen in use ({reason}): ended"));
            }
            Some(
                FromHelper::Desktop(_)
                | FromHelper::NoBanner(_)
                | FromHelper::Screen { .. }
                | FromHelper::SuperScreen(_),
            ) => {}
            None if link.closed => {
                reason = "the desktop helper disconnected before the first picture".into();
                break;
            }
            None => {}
        }
    }
    if !failure.is_empty() {
        reason.push_str(&format!(" ({failure})"));
    }
    Err(reason)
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

/// A device or account name as prompts and banners show it: no control or direction characters (a name with line
/// breaks or a right-to-left mark could push the account out of sight: the security review of 2026-11-22), at most
/// 40 characters.
pub(crate) fn clean_name(name: &str) -> String {
    let direction = |c: char| matches!(c, '\u{200E}' | '\u{200F}' | '\u{061C}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}');
    let kept: String = name
        .chars()
        .filter(|c| !c.is_control() && !direction(*c))
        .collect();
    let kept = kept.trim();
    if kept.chars().count() > 40 {
        format!("{}…", kept.chars().take(39).collect::<String>())
    } else {
        kept.to_string()
    }
}

/// Linux: tells the person what a viewer did on the sign-in or lock screen, where no notice could be shown (the
/// person's choice, 2026-11-25): a notification from this agent, or, from the agent for the sign-in screen, through
/// the service to whoever signs in next.
fn tell_afterwards(
    unseen: &mut Option<(String, String)>,
    viewer: &str,
    logon: bool,
    ui: &ui::Ui,
    links: &mut Links,
    lines: &mut Vec<String>,
) {
    let Some((since, screen)) = unseen.take() else {
        return;
    };
    let screen = match screen.as_str() {
        "Greeter" => "sign-in screen",
        "Lock" => "lock screen",
        _ => "screen (another session's)",
    };
    let now = queqiao_core::local_time_minutes();
    let when = if now == since {
        format!("at {since}")
    } else {
        format!("from {since} to {now}")
    };
    let notice = format!(
        "{viewer} used this PC's {screen} remotely {when}. Queqiao could not show its notice there."
    );
    if let Some(service) = links.service.as_mut().filter(|_| logon) {
        lines.push(match service.leave_notice(&notice) {
            Ok(()) => format!("notice left for the next person to sign in: {notice}"),
            Err(error) => format!("the notice could not be left with the service: {error}"),
        });
    } else {
        ui.notice(Notice::security(tr("This PC was used remotely"), &notice));
        lines.push(format!("notice shown: {notice}"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn screen_reopen_does_not_reuse_a_previous_picture_timestamp() {
        let mut clock = VideoClock::default();
        assert_eq!(clock.stamp(0), 0);
        assert_eq!(clock.stamp(1500), 1500);
        let boundary = clock.next();
        assert_eq!(clock.stamp(0), boundary);
        assert_eq!(clock.stamp(1500), boundary + 1500);
    }

    #[test]
    fn full_chroma_has_motion_headroom_and_still_yields_to_a_narrow_link() {
        let base = 17_122_560;
        let full = queqiao_codec::EncodeFormat::from_name("hevc444").unwrap();
        let smooth = picture_ceiling(base, full, 0.5, None);
        let balanced = picture_ceiling(base, full, 1.0, None);
        assert_eq!(smooth, base / 2);
        assert_eq!(balanced, base * 2);
        assert_eq!(
            picture_ceiling(base, queqiao_codec::EncodeFormat::H264, 1.0, None),
            base
        );
        assert_eq!(picture_ceiling(base, full, 2.0, Some(8_000_000)), 8_000_000);
        assert_eq!(
            adapted_bitrate(capacity_for_picture(balanced), balanced),
            balanced
        );
        assert_eq!(adapted_bitrate(8_000_000, balanced), 6_800_000);
    }

    #[test]
    fn a_picture_size_on_trial_goes_back_to_the_last_one_that_encoded() {
        let t0 = Instant::now();
        let mut trial = ChangeTrial::<Option<(u32, u32)>>::default();
        // Nothing on trial: an encode error ends the session.
        assert_eq!(trial.failed(), None);
        // The PC's own size, then 1080: back to the own size, once.
        trial.start(None, t0);
        assert_eq!(trial.failed(), Some(None));
        assert_eq!(trial.failed(), None);
        // 1080, then 720 before 1080 had its time: back to the own size, the last one proven.
        trial.start(None, t0);
        trial.encoded(t0 + Duration::from_secs(3));
        trial.start(Some((1920, 1080)), t0 + Duration::from_secs(4));
        assert_eq!(trial.failed(), Some(None));
        // 1080 after its time: the trial over, an error later is not the size's.
        trial.start(Some((1280, 720)), t0);
        trial.encoded(t0 + CHANGE_TRIAL - Duration::from_millis(1));
        trial.encoded(t0 + CHANGE_TRIAL);
        assert_eq!(trial.failed(), None);
        // The next size's trial goes back to 1080, proven by then.
        trial.start(Some((1920, 1080)), t0 + CHANGE_TRIAL);
        assert_eq!(trial.failed(), Some(Some((1920, 1080))));
    }

    #[test]
    fn a_failed_picture_size_is_told_in_the_words_the_android_app_reads() {
        // Engine.kt's SIZE_FAILED.
        assert_eq!(
            size_failed_notice(2240, 1400),
            "that picture size failed on this PC: 2240x1400 again"
        );
    }

    #[test]
    fn the_picture_follows_the_screen_shown_up_to_the_rate_asked() {
        // 144 asked on a 60 Hz screen, then a Super Screen made at 144 Hz.
        assert_eq!(picture_rate(144, screen_rate(60.0)), 60);
        assert_eq!(picture_rate(144, screen_rate(143.9)), 144);
        assert_eq!(picture_rate(60, screen_rate(240.0)), 60);
        // 0: all the screen shows, at most 240.
        assert_eq!(picture_rate(0, screen_rate(239.76)), 240);
        assert_eq!(picture_rate(0, screen_rate(360.0)), 240);
        #[cfg(unix)]
        {
            assert_eq!(picture_rate(120, screen_rate(0.0)), 120);
            assert_eq!(screen_rate(0.0).min(60), 60);
        }
        #[cfg(windows)]
        assert_eq!(screen_rate(0.0), 1);
    }

    #[cfg(windows)]
    #[test]
    fn startup_overlaps_signaling_and_display_without_moving_the_desktop() {
        use std::sync::mpsc::channel;
        let desktop = std::thread::current().id();
        let (tx, rx) = channel();
        let (done, wait) = channel();
        let (network, screen) = alongside_display(
            move || {
                assert_ne!(std::thread::current().id(), desktop);
                tx.send(()).unwrap();
                wait.recv_timeout(Duration::from_secs(3)).unwrap();
                Ok::<_, &str>("peer")
            },
            || {
                assert_eq!(std::thread::current().id(), desktop);
                rx.recv_timeout(Duration::from_secs(3)).unwrap();
                done.send(()).unwrap();
                Err::<(), _>("fall back to ordinary capture")
            },
        )
        .unwrap();
        assert_eq!(network, Ok("peer"));
        assert_eq!(screen, Err("fall back to ordinary capture"));
        assert_eq!(
            alongside_display(|| Err::<(), _>("offline"), || Ok::<_, ()>(1)).unwrap(),
            (Err("offline"), Ok(1))
        );
    }

    #[test]
    fn drag_frame_rate_changes_the_encoder_setting_but_not_the_probe_budget() {
        let now = Instant::now();
        let mut fit = RateFit::new();
        let max = 41_700_000;
        let estimate = 6_000_000;
        for fps in [30, 60, 114, 120, 144, 240] {
            fit.frames.clear();
            for i in 0..fps {
                fit.frame(now + Duration::from_micros(i * 1_000_000 / fps));
            }
            fit.update(now + Duration::from_secs(1), 60);
            let setting = fit.target(estimate, max);
            assert!(fit.effective(setting).abs_diff(5_100_000) <= 2);
            assert_eq!(fit.probe_target(estimate, max), 12_000_000, "{fps} fps");
        }
        // 240 fps at 6 Mbit/s has the same per-frame allowance as 60 fps at
        // 1.5 Mbit/s, but needs four times the probe budget.
        assert_eq!(
            fit.target(estimate, max),
            RateFit::new().target(1_500_000, max)
        );
        assert_eq!(fit.probe_target(1_500_000, max), 3_000_000);
    }

    #[test]
    fn session_probes_respect_picture_and_delivery_limits_across_screens() {
        let mut fit = RateFit::new();
        fit.share = 0.5;
        assert_eq!(fit.target(6_000_000, 20_000_000), 2_550_000);
        assert_eq!(fit.probe_target(6_000_000, 20_000_000), 12_000_000);
        assert_eq!(fit.probe_target(6_000_000, 3_400_000), 4_000_000);
        fit.delivery.limit = Some(1_200_000);
        assert_eq!(fit.probe_target(6_000_000, 20_000_000), 1_200_000);
        fit.delivery.limit = None;
        assert_eq!(fit.probe_target(1_500_000, 20_000_000), 3_000_000);
    }

    #[test]
    fn the_encoder_target_follows_the_frames_really_made() {
        let start = Instant::now();
        let mut fit = RateFit::new();
        // A still screen: the share alone.
        assert_eq!(fit.update(start, 60), 1.0);
        assert_eq!(
            fit.target(4_000_000, 20_000_000),
            adapted_bitrate(4_000_000, 20_000_000)
        );
        // A window dragged: 30 frames in the last second for an encoder made for 60 fps: twice the share, so it
        // sends what the estimate allows.
        for n in 0..30u64 {
            fit.frame(start + Duration::from_millis(n * 33));
        }
        let now = start + Duration::from_millis(1000);
        assert_eq!(fit.update(now, 60), 2.0);
        let target = fit.target(4_000_000, 20_000_000);
        assert_eq!(target, adapted_bitrate(4_000_000, 20_000_000) * 2);
        assert_eq!(
            fit.effective(target),
            adapted_bitrate(4_000_000, 20_000_000)
        );
        // Few frames: at most three times.
        let mut few = RateFit::new();
        for n in 0..5u64 {
            few.frame(start + Duration::from_millis(n * 200));
        }
        assert_eq!(few.update(start + Duration::from_millis(900), 60), 3.0);
        // The frames age out: still again.
        assert_eq!(fit.update(now + Duration::from_secs(2), 60), 1.0);
        assert_eq!(fit.highest, 2.0);
        // A 144 Hz screen sending all it shows to an encoder made for 60: each frame a smaller share, so the whole is
        // still what the estimate allows.
        let mut fast = RateFit::new();
        for n in 0..144u64 {
            fast.frame(start + Duration::from_micros(n * 6_944));
        }
        let factor = fast.update(start + Duration::from_millis(999), 60);
        assert!((factor - 60.0 / 144.0).abs() < 1e-9, "{factor}");
        let target = fast.target(4_000_000, 20_000_000);
        let sent = f64::from(target) / 60.0 * 144.0;
        let allowed = f64::from(adapted_bitrate(4_000_000, 20_000_000));
        assert!(
            (sent - allowed).abs() / allowed < 0.01,
            "{sent} for {allowed}"
        );
    }

    #[test]
    fn automatic_takes_the_best_codec_both_gpus_do() {
        use queqiao_core::protocol::VideoCodec;
        // (both do AV1, both do H.265, 4:4:4 wanted and both do it) -> the codec.
        assert_eq!(automatic_codec(true, true, false, false), VideoCodec::Av1);
        assert_eq!(automatic_codec(true, false, false, false), VideoCodec::Av1);
        // the test laptop's Iris Xe makes no AV1, but H.265: the PC controlling it gets H.265, not H.264.
        assert_eq!(automatic_codec(false, true, false, false), VideoCodec::H265);
        assert_eq!(
            automatic_codec(false, false, false, false),
            VideoCodec::H264
        );
        // 4:4:4 wanted and possible: H.265 4:4:4 before AV1 4:2:0 (sharp coloured text, no yellow ClearType).
        assert_eq!(automatic_codec(true, true, true, false), VideoCodec::H265);
        assert_eq!(automatic_codec(false, true, true, false), VideoCodec::H265);
        // AV1 on the CPU: before OpenH264, never before a GPU's H.265 (the PC whose GPUs refuse NVENC, 2026-12-02).
        assert_eq!(automatic_codec(false, false, false, true), VideoCodec::Av1);
        assert_eq!(automatic_codec(false, true, false, true), VideoCodec::H265);
        assert_eq!(automatic_codec(true, true, false, true), VideoCodec::Av1);
    }

    #[test]
    fn h265_falls_back_to_what_the_viewer_decodes() {
        use queqiao_core::protocol::{VideoCodec, hevc};
        let format = |chroma444, ten_bit| EncodeFormat {
            codec: queqiao_codec::Codec::H265,
            chroma444,
            ten_bit,
            hdr: false,
        };
        let all = hevc::MAIN | hevc::MAIN10 | hevc::CHROMA444 | hevc::CHROMA444_10;
        // 4:4:4 10-bit: then 4:4:4 at 8 bits, 4:2:0 10-bit, 4:2:0.
        assert_eq!(
            fallbacks(VideoCodec::H265, format(true, true), all),
            vec![
                format(true, true),
                format(true, false),
                format(false, true),
                format(false, false)
            ]
        );
        // Never what the viewer cannot decode (here no Main 10).
        assert_eq!(
            fallbacks(VideoCodec::H265, format(true, true), all & !hevc::MAIN10),
            vec![
                format(true, true),
                format(true, false),
                format(false, false)
            ]
        );
        assert_eq!(
            fallbacks(VideoCodec::H265, format(false, true), all),
            vec![format(false, true), format(false, false)]
        );
        assert_eq!(
            fallbacks(VideoCodec::H264, EncodeFormat::H264, 0),
            vec![EncodeFormat::H264]
        );
    }
}
