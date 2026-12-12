//! The viewer's settings file, `%APPDATA%\Queqiao\viewer_settings.json` (Linux: `~/.config/queqiao`): the session
//! window's keys ([`crate::hotkeys::Keys`]) and how its sessions reach the other PC ([`RelayChoice`]). Each part is
//! changed on its own: the rest of the file stays as it was, fields of a later version too.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// How the viewer's sessions reach the other PC (the user, 2026-11-29: "I suggest add a relay server toggle and a
/// server option in the control panel"). The session window's control center (its Network group) changes it for the
/// session at once and keeps it for the next ones. The test switches `network:relay` and `relay:<name or IP>`
/// (QUEQIAO_FORCE, `--force`) go over it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RelayChoice {
    /// Always through a relay server: this PC offers no direct path. Off: direct when possible, a relay when not.
    #[serde(default)]
    pub always: bool,
    /// The relay server asked for first, by the name the account server gives it ("los-angeles-1"). Empty:
    /// automatic, the account server's choice (the one nearest to both PCs with room).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub server: String,
}

impl RelayChoice {
    /// As kept (automatic, without a settings file).
    pub fn load() -> RelayChoice {
        load().relay
    }

    pub fn save(&self) -> Result<(), String> {
        change(|stored| stored.relay = self.clone())
    }
}

/// A Mac viewer's keyboard (used on macOS only; Settings > Keyboard there changes it, a session window reads it as it
/// opens). The keys themselves go by their place (Command is the Windows key, Option Alt); these change that.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MacKeyboard {
    /// The system's shortcuts (Cmd+Tab, Cmd+Space, Mission Control's keys) go to the other PC while the session window
    /// is in front, through an event tap (Accessibility and Input Monitoring). Off: they work on the Mac.
    #[serde(default)]
    pub system_shortcuts: bool,
    /// Cmd+C, V, X, Z, A and F are Ctrl+C... on the other PC; Command with other keys, or alone, the Windows key.
    #[serde(default = "mac_shortcuts_default")]
    pub mac_shortcuts: bool,
    /// The Command key is Ctrl on the other PC, always.
    #[serde(default)]
    pub command_as_ctrl: bool,
}

fn mac_shortcuts_default() -> bool {
    true
}

impl Default for MacKeyboard {
    fn default() -> MacKeyboard {
        MacKeyboard {
            system_shortcuts: false,
            mac_shortcuts: mac_shortcuts_default(),
            command_as_ctrl: false,
        }
    }
}

impl MacKeyboard {
    pub fn load() -> MacKeyboard {
        load().mac_keyboard
    }

    pub fn save(&self) -> Result<(), String> {
        change(|stored| stored.mac_keyboard = *self)
    }

    fn is_default(&self) -> bool {
        *self == MacKeyboard::default()
    }
}

/// The session window's choices, kept for the next sessions (the user, 2026-12-02: "Saved settings instead of reset.
/// Queqiao should retain the values the user selected next time when they connect"; 2026-12-03: "fully check if every
/// options user choosed in the control panel is noted and restored when reconnected"): every choice of the control
/// center, and the window as it was left. Not the modes that end by themselves (the game mouse, off whenever the window
/// loses the keyboard; drawing, which Esc ends with its drawings), nor what is done once (lock that PC now, restart,
/// Ctrl+Alt+Del). Super Screen is kept too, by device ([`SuperScreenChoice`]). Each is none until the person chose it
/// once: the defaults then.
///
/// Kept by device (the user, 2026-12-03: "the settings should be device by device", for each controlling and
/// controlled PC: this file is the controlling PC's): each of the account's PCs has its own, from its first session
/// on. A PC without its own yet starts from the choices last made on this PC with any other ([`Stored::session`]),
/// except those that act on that PC ([`SessionChoices::for_another_pc`]); a session helping someone starts from them
/// too and keeps only those. Sessions a person starts (the main window, a help link) read and keep them; tests run by
/// hand do neither.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionChoices {
    /// Frames per second at most (0: as many as that screen shows).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fps: Option<u8>,
    /// "smooth", "balanced" or "sharp" ([`SessionChoices::quality`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quality: Option<String>,
    /// The bitrate's ceiling in kbit/s ("Custom bitrate..."; 0: as the quality says).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_bitrate: Option<u32>,
    /// "auto", "h264", "av1" or "h265" ([`SessionChoices::codec`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codec: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chroma444: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ten_bit: Option<bool>,
    /// Prefer native HDR when the current source and viewing displays support it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hdr: Option<bool>,
    /// Use desktop composition for full-screen output on Windows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compatible_fullscreen: Option<bool>,
    /// The picture's short side at most this (0: the screen's own).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolution: Option<u16>,
    /// That PC's sound played here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sound: Option<bool>,
    /// Its volume here, in percent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub volume: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mute_speakers: Option<bool>,
    /// When the session ends, that PC's speakers go back to how they were before it muted them (None: yes); false:
    /// they stay muted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restore_speakers: Option<bool>,
    /// Lock that PC when the session ends.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lock_after: Option<bool>,
    /// The window's opacity in percent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opacity: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_top: Option<bool>,
    /// The picture at its own size (scroll bars where it is larger than the window), not fitted to the window.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actual_size: Option<bool>,
    /// That PC's pointer shape as this window's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pointer_shape: Option<bool>,
    /// The game mouse's speed in percent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mouse_speed: Option<u32>,
    /// The system's shortcuts sent to that PC while the window is in front.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shortcuts: Option<bool>,
    /// The card of figures shown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub figures: Option<bool>,
    /// The window as it was left ([`SessionChoices::window`]): "maximized" or its drawing area's size ("1600x900"),
    /// after "full screen; " while in full screen.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window: Option<String>,
    /// That PC's screen darkened, its keyboard and mouse doing nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub privacy: Option<bool>,
    /// While this PC's microphone is sent, that PC's default microphone is the one it comes out of (None: yes);
    /// false: only programs there set to that microphone hear it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub microphone_default: Option<bool>,
    /// This PC's microphone sent to that PC.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub microphone: Option<bool>,
    /// Which of that PC's screens is shown (0: the first).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub screen: Option<u8>,
    /// That PC's resolution ([`SessionChoices::display`]): "own", "fit" (the size nearest to this window) or a size
    /// ("1920x1080").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display: Option<String>,
    /// The drawing pen's colour, 0xRRGGBB.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pen: Option<u32>,

}

/// How long a change to the picture's choices brings pictures before it is kept for later sessions ([`PictureTrial`]).
pub const PICTURE_PROVEN_AFTER: std::time::Duration = std::time::Duration::from_secs(5);

/// The choices that make that PC's picture: its codec and colour, the picture's size, that PC's resolution and which of
/// its screens.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct PictureChoices {
    codec: Option<String>,
    chroma444: Option<bool>,
    ten_bit: Option<bool>,
    hdr: Option<bool>,
    resolution: Option<u16>,
    display: Option<String>,
    screen: Option<u8>,
}

impl PictureChoices {
    fn of(choices: &SessionChoices) -> PictureChoices {
        PictureChoices {
            codec: choices.codec.clone(),
            chroma444: choices.chroma444,
            ten_bit: choices.ten_bit,
            hdr: choices.hdr,
            resolution: choices.resolution,
            display: choices.display.clone(),
            screen: choices.screen,
        }
    }

    fn put_into(&self, choices: &mut SessionChoices) {
        choices.codec = self.codec.clone();
        choices.chroma444 = self.chroma444;
        choices.ten_bit = self.ten_bit;
        choices.hdr = self.hdr;
        choices.resolution = self.resolution;
        choices.display = self.display.clone();
        choices.screen = self.screen;
    }
}

/// A change to the picture's choices is kept for later sessions only once pictures came with it, for
/// [`PICTURE_PROVEN_AFTER`] (or until the person here ended the session): kept at once, a choice that PC could not make
/// ended every later session at its start, the viewer asking for it again each time (2026-12-07: 10-bit H.265 on an
/// AMD laptop, its first frame failed; 2026-12-05: 1080p on a tablet). The choices a session starts with count as
/// proven, and so do those proven in it when they come back.
pub struct PictureTrial {
    proven: PictureChoices,
    known: Vec<PictureChoices>,
    /// The change being tried: its choices, since when, and the pictures shown by then.
    trying: Option<(PictureChoices, std::time::Instant, u64)>,
}

impl PictureTrial {
    pub fn new(start: &SessionChoices) -> PictureTrial {
        let start = PictureChoices::of(start);
        PictureTrial {
            proven: start.clone(),
            known: vec![start],
            trying: None,
        }
    }

    /// `now` as it may be kept at `at`: its picture choices as they are once proven, else those proven before (a change
    /// is proven when pictures came after it and it has lasted PICTURE_PROVEN_AFTER, or the person here ended the
    /// session: `ended_here`). `shown`: the pictures shown in the session so far.
    pub fn hold(
        &mut self,
        now: &mut SessionChoices,
        at: std::time::Instant,
        shown: u64,
        ended_here: bool,
    ) {
        let current = PictureChoices::of(now);
        if self.known.contains(&current) {
            self.proven = current;
            self.trying = None;
            return;
        }
        let (since, shown_then) = match &self.trying {
            Some((trying, since, shown_then)) if *trying == current => (*since, *shown_then),
            _ => {
                self.trying = Some((current.clone(), at, shown));
                (at, shown)
            }
        };
        let lasted = at.saturating_duration_since(since) >= PICTURE_PROVEN_AFTER;
        if shown > shown_then && (lasted || ended_here) {
            self.known.push(current.clone());
            self.proven = current;
            self.trying = None;
        } else {
            self.proven.put_into(now);
        }
    }
}

/// The session window as it was left: maximized or with a drawing area of `size` pixels, and in full screen over that
/// or not.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WindowChoice {
    pub full_screen: bool,
    pub maximized: bool,
    /// The drawing area (not maximized).
    pub size: (u32, u32),
}

/// That PC's resolution as chosen: its own, the size nearest to this window's (kept by earlier versions: the viewer
/// no longer offers it, Super Screen's "Fit this window" does that), or a size.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DisplayChoice {
    Own,
    Fit,
    Size(u16, u16),
}

impl SessionChoices {
    /// As kept (none chosen, without a settings file).
    /// The choices a session starts with ([`Stored::session_for`]), and whether they are that PC's own.
    pub fn load_for(device: Option<&str>) -> (SessionChoices, bool) {
        load().session_for(device)
    }

    /// Keeps a session's choices ([`Stored::keep_session`]).
    pub fn keep(
        device: Option<&str>,
        own: &SessionChoices,
        chosen: &SessionChoices,
    ) -> Result<(), String> {
        change(|stored| stored.keep_session(device, own, chosen))
    }

    /// Without the choices that act on the other PC (its speakers muted and left so after the session, locked when
    /// the session ends, its screen darkened, which of its screens, its resolution) or reach it (this PC's
    /// microphone): those never go to a PC they were not made for.
    pub fn for_another_pc(mut self) -> SessionChoices {
        self.mute_speakers = None;
        self.restore_speakers = None;
        self.lock_after = None;
        self.privacy = None;
        self.microphone = None;
        self.microphone_default = None;
        self.screen = None;
        self.display = None;
        self
    }

    /// These choices, and `under`'s where these have none.
    pub fn over(&self, under: &SessionChoices) -> SessionChoices {
        SessionChoices {
            fps: self.fps.or(under.fps),
            quality: self.quality.clone().or_else(|| under.quality.clone()),
            max_bitrate: self.max_bitrate.or(under.max_bitrate),
            codec: self.codec.clone().or_else(|| under.codec.clone()),
            chroma444: self.chroma444.or(under.chroma444),
            ten_bit: self.ten_bit.or(under.ten_bit),
            hdr: self.hdr.or(under.hdr),
            compatible_fullscreen: self.compatible_fullscreen.or(under.compatible_fullscreen),
            resolution: self.resolution.or(under.resolution),
            sound: self.sound.or(under.sound),
            volume: self.volume.or(under.volume),
            mute_speakers: self.mute_speakers.or(under.mute_speakers),
            restore_speakers: self.restore_speakers.or(under.restore_speakers),
            lock_after: self.lock_after.or(under.lock_after),
            opacity: self.opacity.or(under.opacity),
            on_top: self.on_top.or(under.on_top),
            actual_size: self.actual_size.or(under.actual_size),
            pointer_shape: self.pointer_shape.or(under.pointer_shape),
            mouse_speed: self.mouse_speed.or(under.mouse_speed),
            shortcuts: self.shortcuts.or(under.shortcuts),
            figures: self.figures.or(under.figures),
            window: self.window.clone().or_else(|| under.window.clone()),
            privacy: self.privacy.or(under.privacy),
            microphone: self.microphone.or(under.microphone),
            microphone_default: self.microphone_default.or(under.microphone_default),
            screen: self.screen.or(under.screen),
            display: self.display.clone().or_else(|| under.display.clone()),
            pen: self.pen.or(under.pen),
        }
    }

    /// What to keep after a session: each choice the person made (it differs from what the session started with, or
    /// was kept already) at its value `now`; the others stay unchosen, so a later version's defaults still reach them.
    /// `kept`: what was kept so far, `start`: the choices the session started with, `now`: as they are.
    pub fn merged(
        kept: &SessionChoices,
        start: &SessionChoices,
        now: &SessionChoices,
    ) -> SessionChoices {
        fn pick<T: PartialEq + Clone>(
            kept: &Option<T>,
            start: &Option<T>,
            now: &Option<T>,
        ) -> Option<T> {
            if kept.is_some() || now != start {
                now.clone()
            } else {
                None
            }
        }
        SessionChoices {
            fps: pick(&kept.fps, &start.fps, &now.fps),
            quality: pick(&kept.quality, &start.quality, &now.quality),
            max_bitrate: pick(&kept.max_bitrate, &start.max_bitrate, &now.max_bitrate),
            codec: pick(&kept.codec, &start.codec, &now.codec),
            chroma444: pick(&kept.chroma444, &start.chroma444, &now.chroma444),
            ten_bit: pick(&kept.ten_bit, &start.ten_bit, &now.ten_bit),
            hdr: pick(&kept.hdr, &start.hdr, &now.hdr),
            compatible_fullscreen: pick(&kept.compatible_fullscreen, &start.compatible_fullscreen, &now.compatible_fullscreen),
            resolution: pick(&kept.resolution, &start.resolution, &now.resolution),
            sound: pick(&kept.sound, &start.sound, &now.sound),
            volume: pick(&kept.volume, &start.volume, &now.volume),
            mute_speakers: pick(
                &kept.mute_speakers,
                &start.mute_speakers,
                &now.mute_speakers,
            ),
            restore_speakers: pick(
                &kept.restore_speakers,
                &start.restore_speakers,
                &now.restore_speakers,
            ),
            lock_after: pick(&kept.lock_after, &start.lock_after, &now.lock_after),
            opacity: pick(&kept.opacity, &start.opacity, &now.opacity),
            on_top: pick(&kept.on_top, &start.on_top, &now.on_top),
            actual_size: pick(&kept.actual_size, &start.actual_size, &now.actual_size),
            pointer_shape: pick(
                &kept.pointer_shape,
                &start.pointer_shape,
                &now.pointer_shape,
            ),
            mouse_speed: pick(&kept.mouse_speed, &start.mouse_speed, &now.mouse_speed),
            shortcuts: pick(&kept.shortcuts, &start.shortcuts, &now.shortcuts),
            figures: pick(&kept.figures, &start.figures, &now.figures),
            window: pick(&kept.window, &start.window, &now.window),
            privacy: pick(&kept.privacy, &start.privacy, &now.privacy),
            microphone: pick(&kept.microphone, &start.microphone, &now.microphone),
            microphone_default: pick(
                &kept.microphone_default,
                &start.microphone_default,
                &now.microphone_default,
            ),
            screen: pick(&kept.screen, &start.screen, &now.screen),
            display: pick(&kept.display, &start.display, &now.display),
            pen: pick(&kept.pen, &start.pen, &now.pen),
        }
    }

    /// The window as it was left; None when nothing (or nothing readable) is kept.
    pub fn window(&self) -> Option<WindowChoice> {
        let text = self.window.as_deref()?;
        let (full_screen, rest) = match text.strip_prefix("full screen; ") {
            Some(rest) => (true, rest),
            None => (false, text),
        };
        if rest == "maximized" {
            return Some(WindowChoice {
                full_screen,
                maximized: true,
                size: (0, 0),
            });
        }
        let (width, height) = rest.split_once('x')?;
        let size: (u32, u32) = (width.parse().ok()?, height.parse().ok()?);
        ((320..=16384).contains(&size.0) && (200..=16384).contains(&size.1)).then_some(
            WindowChoice {
                full_screen,
                maximized: false,
                size,
            },
        )
    }

    pub fn set_window(&mut self, choice: WindowChoice) {
        let under = if choice.maximized {
            "maximized".to_string()
        } else {
            format!("{}x{}", choice.size.0, choice.size.1)
        };
        self.window = Some(if choice.full_screen {
            format!("full screen; {under}")
        } else {
            under
        });
    }

    /// That PC's resolution as chosen; None when nothing (or nothing readable) is kept.
    pub fn display(&self) -> Option<DisplayChoice> {
        match self.display.as_deref()? {
            "own" => Some(DisplayChoice::Own),
            "fit" => Some(DisplayChoice::Fit),
            size => {
                let (width, height) = size.split_once('x')?;
                let size: (u16, u16) = (width.parse().ok()?, height.parse().ok()?);
                (size.0 >= 320 && size.1 >= 200).then_some(DisplayChoice::Size(size.0, size.1))
            }
        }
    }

    pub fn set_display(&mut self, choice: DisplayChoice) {
        self.display = Some(match choice {
            DisplayChoice::Own => "own".to_string(),
            DisplayChoice::Fit => "fit".to_string(),
            DisplayChoice::Size(width, height) => format!("{width}x{height}"),
        });
    }

    pub fn quality(&self) -> Option<crate::protocol::Quality> {
        use crate::protocol::Quality;
        match self.quality.as_deref()? {
            "smooth" => Some(Quality::Smooth),
            "balanced" => Some(Quality::Balanced),
            "sharp" => Some(Quality::Sharp),
            _ => None,
        }
    }

    pub fn set_quality(&mut self, quality: crate::protocol::Quality) {
        use crate::protocol::Quality;
        self.quality = Some(
            match quality {
                Quality::Smooth => "smooth",
                Quality::Balanced => "balanced",
                Quality::Sharp => "sharp",
            }
            .into(),
        );
    }

    pub fn codec(&self) -> Option<crate::protocol::CodecPreference> {
        use crate::protocol::CodecPreference;
        match self.codec.as_deref()? {
            "auto" => Some(CodecPreference::Automatic),
            "h264" => Some(CodecPreference::H264),
            "av1" => Some(CodecPreference::Av1),
            "h265" => Some(CodecPreference::H265),
            _ => None,
        }
    }

    pub fn set_codec(&mut self, codec: crate::protocol::CodecPreference) {
        use crate::protocol::CodecPreference;
        self.codec = Some(
            match codec {
                CodecPreference::Automatic => "auto",
                CodecPreference::H264 => "h264",
                CodecPreference::Av1 => "av1",
                CodecPreference::H265 => "h265",
            }
            .into(),
        );
    }
}

/// Super Screen as the person last left it with one of the account's PCs (the user, 2026-12-02: "I turned super-screen
/// on, close the remote window and reopen it. It's not super-screen?"), asked for again when the next session with
/// that PC opens from the main window. Kept by device (its id), not for all: Super Screen turns that PC's own screens
/// off, which another PC's session never asked for. Written on its own as the person chooses, so sessions with two PCs
/// at once keep each.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SuperScreenChoice {
    /// Its size as "1920x1080" ([`SuperScreenChoice::size`]); empty: off.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub size: String,
    /// Its scale in percent; 0: automatic.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub scale: u16,
    /// "Fit this window": the next one is the size of the window as it is then (`size`: the size it had).
    #[serde(default, skip_serializing_if = "is_false")]
    pub fit: bool,
}

fn is_zero(value: &u16) -> bool {
    *value == 0
}

fn is_false(value: &bool) -> bool {
    !*value
}

impl SuperScreenChoice {
    /// As kept for `device` (off and automatic, if nothing is).
    pub fn load(device: &str) -> SuperScreenChoice {
        load().super_screens.remove(device).unwrap_or_default()
    }

    /// Kept for `device`; off with the automatic scale is not written (none kept).
    pub fn save(&self, device: &str) -> Result<(), String> {
        change(|stored| {
            if *self == SuperScreenChoice::default() {
                stored.super_screens.remove(device);
            } else {
                stored
                    .super_screens
                    .insert(device.to_string(), self.clone());
            }
        })
    }

    /// The size to ask for; None when it is off, or not a size a Super Screen can have.
    pub fn size(&self) -> Option<(u16, u16)> {
        let (width, height) = self.size.split_once('x')?;
        let size: (u16, u16) = (width.parse().ok()?, height.parse().ok()?);
        ((640..=7680).contains(&size.0) && (480..=4320).contains(&size.1)).then_some(size)
    }

    /// On at `size`, or off (None); not fitting the window.
    pub fn set_size(&mut self, size: Option<(u16, u16)>) {
        self.size = size.map_or_else(String::new, |(width, height)| format!("{width}x{height}"));
        self.fit = false;
    }

    /// On at the window's size (`size` now).
    pub fn set_fit(&mut self, size: (u16, u16)) {
        self.set_size(Some(size));
        self.fit = true;
    }
}

/// The file's parts. What this version does not know is kept as it was (a later version's settings).
#[derive(Default, Serialize, Deserialize)]
pub(crate) struct Stored {
    #[serde(default)]
    pub(crate) keys: crate::hotkeys::Keys,
    #[serde(default)]
    pub(crate) relay: RelayChoice,
    /// Written only once changed: the file of a Windows or Linux viewer stays as it was.
    #[serde(default, skip_serializing_if = "MacKeyboard::is_default")]
    pub(crate) mac_keyboard: MacKeyboard,
    /// The session window's choices last made on this PC, with any other (written once one was made): where a PC
    /// without its own starts, and a session helping someone. Before 2026-12-03 the only ones, for every PC: they are
    /// where each starts now.
    #[serde(default, skip_serializing_if = "is_none_chosen")]
    pub(crate) session: SessionChoices,
    /// Each of the account's PCs' own choices, by device id (written from its first session on).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) devices: BTreeMap<String, SessionChoices>,
    /// Super Screen by device id (written once one was turned on).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) super_screens: BTreeMap<String, SuperScreenChoice>,
    #[serde(flatten)]
    others: serde_json::Map<String, serde_json::Value>,
}

fn is_none_chosen(choices: &SessionChoices) -> bool {
    *choices == SessionChoices::default()
}

impl Stored {
    /// The choices a session with `device` (one of the account's PCs; None: helping someone) starts with, and whether
    /// they are that PC's own: its own once it has some, else those last made on this PC without the ones that act on
    /// that PC.
    pub(crate) fn session_for(&self, device: Option<&str>) -> (SessionChoices, bool) {
        match device.and_then(|device| self.devices.get(device)) {
            Some(own) => (own.clone(), true),
            None => (self.session.clone().for_another_pc(), false),
        }
    }

    /// Keeps a session's choices: `own` as `device`'s (one of the account's PCs), and `chosen` (those made in this
    /// session) over the ones last made on this PC, without those that act on that PC.
    pub(crate) fn keep_session(
        &mut self,
        device: Option<&str>,
        own: &SessionChoices,
        chosen: &SessionChoices,
    ) {
        if let Some(device) = device {
            self.devices.insert(device.to_string(), own.clone());
        }
        self.session = chosen.over(&self.session).for_another_pc();
    }
}

fn file() -> Option<PathBuf> {
    crate::config_folder()
        .ok()
        .map(|folder| folder.join("viewer_settings.json"))
}

/// The settings as kept; the defaults where there is no file or it cannot be read.
pub(crate) fn load() -> Stored {
    let mut stored: Stored = file()
        .and_then(|path| std::fs::read_to_string(path).ok())
        .and_then(|text| serde_json::from_str::<Stored>(&text).ok())
        .unwrap_or_default();
    stored.keys.migrate();
    stored
}

/// Changes one part (`change`) and writes the file again with the others as they were.
pub(crate) fn change(change: impl FnOnce(&mut Stored)) -> Result<(), String> {
    let path = file().ok_or("no settings folder")?;
    let mut stored = load();
    change(&mut stored);
    let text = serde_json::to_string_pretty(&stored).map_err(|e| e.to_string())?;
    std::fs::write(&path, text).map_err(|e| format!("{}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_choice_is_kept_once_pictures_came_with_it() {
        use std::time::{Duration, Instant};
        let t0 = Instant::now();
        let start = SessionChoices {
            ten_bit: Some(false),
            fps: Some(60),
            ..Default::default()
        };
        let mut trial = PictureTrial::new(&start);
        let changed = SessionChoices {
            ten_bit: Some(true),
            fps: Some(30),
            ..start.clone()
        };
        // 10-bit asked for at 100 pictures: not kept while no picture came, nor before its time; other choices are.
        let mut now = changed.clone();
        trial.hold(&mut now, t0, 100, false);
        assert_eq!((now.ten_bit, now.fps), (Some(false), Some(30)));
        let mut now = changed.clone();
        trial.hold(&mut now, t0 + Duration::from_secs(6), 100, false);
        assert_eq!(now.ten_bit, Some(false), "no picture came with it");
        let mut now = changed.clone();
        trial.hold(&mut now, t0 + Duration::from_secs(3), 101, false);
        assert_eq!(now.ten_bit, Some(false), "not its time yet");
        let mut now = changed.clone();
        trial.hold(&mut now, t0 + PICTURE_PROVEN_AFTER, 101, false);
        assert_eq!(now.ten_bit, Some(true));
        // Proven: kept from then on.
        let mut now = changed.clone();
        trial.hold(&mut now, t0 + Duration::from_secs(7), 101, false);
        assert_eq!(now.ten_bit, Some(true));
    }

    #[test]
    fn a_picture_choice_counts_from_its_own_change() {
        use std::time::{Duration, Instant};
        let t0 = Instant::now();
        let start = SessionChoices::default();
        let mut trial = PictureTrial::new(&start);
        let h265 = SessionChoices {
            codec: Some("h265".into()),
            ..Default::default()
        };
        let mut now = h265.clone();
        trial.hold(&mut now, t0, 10, false);
        // Another change at 4 s: its own 5 s from there.
        let resized = SessionChoices {
            resolution: Some(1080),
            ..h265.clone()
        };
        let mut now = resized.clone();
        trial.hold(&mut now, t0 + Duration::from_secs(4), 50, false);
        assert_eq!(now.codec, None);
        let mut now = resized.clone();
        trial.hold(&mut now, t0 + Duration::from_secs(8), 60, false);
        assert_eq!((now.codec, now.resolution), (None, None));
        let mut now = resized.clone();
        trial.hold(&mut now, t0 + Duration::from_secs(9), 61, false);
        assert_eq!(now, resized);
        // Back as it started: nothing to try.
        let mut now = start.clone();
        trial.hold(&mut now, t0 + Duration::from_secs(10), 61, false);
        assert_eq!(now, start);
    }

    #[test]
    fn a_picture_choice_is_kept_when_the_person_ends_the_session_after_pictures() {
        use std::time::Instant;
        let t0 = Instant::now();
        let mut trial = PictureTrial::new(&SessionChoices::default());
        let chosen = SessionChoices {
            chroma444: Some(true),
            ..Default::default()
        };
        let mut now = chosen.clone();
        trial.hold(&mut now, t0, 5, false);
        // Ended at once after the change by the other side (no picture came): not kept.
        let mut ended = chosen.clone();
        trial.hold(&mut ended, t0, 5, true);
        assert_eq!(ended.chroma444, None);
        // Ended here after pictures came with it: kept.
        let mut ended = chosen.clone();
        trial.hold(&mut ended, t0, 6, true);
        assert_eq!(ended.chroma444, Some(true));
    }

    /// The session's choices: none in a file from before them, written beside the other parts and read back, names
    /// this version does not know read as none.
    #[test]
    fn session_choices_are_kept_beside_the_rest() {
        use crate::protocol::{CodecPreference, Quality};
        let earlier: Stored =
            serde_json::from_str(r#"{"keys":{"boss_key":"Ctrl+Alt+H"}}"#).unwrap();
        assert_eq!(earlier.session, SessionChoices::default());
        assert!(!serde_json::to_string(&earlier).unwrap().contains("session"));
        let mut stored = earlier;
        let mut choices = SessionChoices {
            fps: Some(0),
            sound: Some(false),
            volume: Some(40),
            figures: Some(false),
            ..Default::default()
        };
        choices.set_quality(Quality::Sharp);
        choices.set_codec(CodecPreference::Av1);
        stored.session = choices.clone();
        let text = serde_json::to_string(&stored).unwrap();
        let again: Stored = serde_json::from_str(&text).unwrap();
        assert_eq!(again.session, choices);
        assert_eq!(again.session.quality(), Some(Quality::Sharp));
        assert_eq!(again.session.codec(), Some(CodecPreference::Av1));
        assert_eq!(again.keys.boss_key, "Ctrl+Alt+H");
        // Not chosen: not written.
        assert!(!text.contains("ten_bit"), "{text}");
        let later: SessionChoices =
            serde_json::from_str(r#"{"quality":"crisp","codec":"vp9","fps":30}"#).unwrap();
        assert_eq!(
            (later.quality(), later.codec(), later.fps),
            (None, None, Some(30))
        );
    }

    /// Only what the person changed is kept; a choice kept once follows them, even back to the default.
    #[test]
    fn only_choices_made_are_kept() {
        let start = SessionChoices {
            fps: Some(60),
            sound: Some(true),
            volume: Some(100),
            ..Default::default()
        };
        let none = SessionChoices::default();
        // Nothing changed: nothing kept.
        assert_eq!(SessionChoices::merged(&none, &start, &start), none);
        // Sound turned off: only that.
        let now = SessionChoices {
            sound: Some(false),
            ..start.clone()
        };
        let kept = SessionChoices::merged(&none, &start, &now);
        assert_eq!(
            kept,
            SessionChoices {
                sound: Some(false),
                ..Default::default()
            }
        );
        // Then back on in the same session: kept as on (chosen), the others still not.
        let kept = SessionChoices::merged(&kept, &start, &start);
        assert_eq!(kept.sound, Some(true));
        assert_eq!((kept.fps, kept.volume), (None, None));
    }

    /// By device: a PC's own choices once it has them; a PC without starts from those last made with any other, without
    /// those that act on that PC; choices made with one PC change neither another's own nor what they started with.
    #[test]
    fn choices_are_kept_by_device() {
        // A file from before 2026-12-03: one set for every PC, where each starts now.
        let mut stored: Stored = serde_json::from_str(
            r#"{"session":{"quality":"sharp","fps":60,"mute_speakers":true,"lock_after":true}}"#,
        )
        .unwrap();
        let (a, own) = stored.session_for(Some("pc-a"));
        assert!(!own);
        assert_eq!((a.quality.as_deref(), a.fps), (Some("sharp"), Some(60)));
        assert_eq!((a.mute_speakers, a.lock_after), (None, None));
        // A session with PC A: its own written (what it started with, sound off chosen, lock after chosen); the
        // choices made there become the last made on this PC, those acting on A left out.
        let chosen = SessionChoices {
            sound: Some(false),
            lock_after: Some(true),
            ..Default::default()
        };
        let a_own = chosen.over(&a);
        stored.keep_session(Some("pc-a"), &a_own, &chosen);
        let (a_again, own) = stored.session_for(Some("pc-a"));
        assert!(own);
        assert_eq!(a_again, a_own);
        assert_eq!(
            (a_again.sound, a_again.lock_after),
            (Some(false), Some(true))
        );
        // PC B, never connected: what was last made here, without A's lock.
        let (b, own) = stored.session_for(Some("pc-b"));
        assert!(!own);
        assert_eq!(
            (b.quality.as_deref(), b.sound, b.lock_after),
            (Some("sharp"), Some(false), None)
        );
        // Quality smooth chosen with B: A keeps sharp; a third PC starts smooth.
        let chosen = SessionChoices {
            quality: Some("smooth".into()),
            ..Default::default()
        };
        stored.keep_session(Some("pc-b"), &chosen.over(&b), &chosen);
        assert_eq!(
            stored.session_for(Some("pc-a")).0.quality.as_deref(),
            Some("sharp")
        );
        assert_eq!(
            stored.session_for(Some("pc-b")).0.quality.as_deref(),
            Some("smooth")
        );
        assert_eq!(
            stored.session_for(Some("pc-c")).0.quality.as_deref(),
            Some("smooth")
        );
        // Helping someone: starts from the last made, keeps only those, writes no PC's own.
        let (help, own) = stored.session_for(None);
        assert!(!own && help.lock_after.is_none());
        let chosen = SessionChoices {
            volume: Some(30),
            mute_speakers: Some(true),
            restore_speakers: Some(false),
            ..Default::default()
        };
        stored.keep_session(None, &chosen.over(&help), &chosen);
        assert_eq!(stored.devices.len(), 2);
        assert_eq!(stored.session.volume, Some(30));
        assert_eq!(stored.session.mute_speakers, None);
        assert_eq!(stored.session.restore_speakers, None);
        assert_eq!(stored.session_for(Some("pc-a")).0.volume, None);
        // Written and read back with the rest.
        let text = serde_json::to_string(&stored).unwrap();
        let again: Stored = serde_json::from_str(&text).unwrap();
        assert_eq!(again.devices, stored.devices);
        assert_eq!(again.session, stored.session);
    }

    /// Super Screen: kept by device beside the other parts, read back as the size to ask for; off with the automatic
    /// scale is none kept; anything else in the file asks for nothing.
    #[test]
    fn super_screen_is_kept_by_device() {
        let earlier: Stored =
            serde_json::from_str(r#"{"keys":{"boss_key":"Ctrl+Alt+H"},"session":{"fps":30}}"#)
                .unwrap();
        assert!(earlier.super_screens.is_empty());
        assert!(
            !serde_json::to_string(&earlier)
                .unwrap()
                .contains("super_screens")
        );
        let mut stored = earlier;
        let mut choice = SuperScreenChoice::default();
        choice.set_size(Some((2560, 1440)));
        choice.scale = 150;
        stored
            .super_screens
            .insert("device-a".into(), choice.clone());
        let text = serde_json::to_string(&stored).unwrap();
        let again: Stored = serde_json::from_str(&text).unwrap();
        assert_eq!(again.super_screens.get("device-a"), Some(&choice));
        assert_eq!(again.super_screens["device-a"].size(), Some((2560, 1440)));
        assert_eq!(again.super_screens.get("device-b"), None);
        assert_eq!(
            (again.session.fps, again.keys.boss_key.as_str()),
            (Some(30), "Ctrl+Alt+H")
        );
        // Off with a scale chosen: the scale stays, nothing is asked for.
        choice.set_size(None);
        assert_eq!((choice.size(), choice.scale), (None, 150));
        assert!(!serde_json::to_string(&choice).unwrap().contains("size"));
        // Off and automatic: as never chosen.
        choice.scale = 0;
        assert_eq!(choice, SuperScreenChoice::default());
        for odd in ["", "x", "1920", "0x0", "99999x1080", "1920x1080x2", "wide"] {
            let choice = SuperScreenChoice {
                size: odd.into(),
                scale: 0,
                fit: false,
            };
            assert_eq!(choice.size(), None, "{odd}");
        }
    }

    /// The window, that PC's screen and resolution, its darkening, the microphone and the pen are kept as the
    /// others (the user, 2026-12-03: "every options user choosed in the control panel is noted and restored"); those
    /// acting on that PC or reaching it never go to another; anything odd in the file reads as nothing kept.
    #[test]
    fn every_choice_is_kept() {
        let mut chosen = SessionChoices::default();
        let window = WindowChoice {
            full_screen: true,
            maximized: true,
            size: (0, 0),
        };
        chosen.set_window(window);
        assert_eq!(chosen.window.as_deref(), Some("full screen; maximized"));
        chosen.set_display(DisplayChoice::Fit);
        chosen.privacy = Some(true);
        chosen.microphone = Some(true);
        chosen.screen = Some(1);
        chosen.pen = Some(0x43_A047);
        let text = serde_json::to_string(&chosen).unwrap();
        let again: SessionChoices = serde_json::from_str(&text).unwrap();
        assert_eq!(again, chosen);
        assert_eq!(again.window(), Some(window));
        assert_eq!(again.display(), Some(DisplayChoice::Fit));
        // Each size and state comes back as it was.
        for window in [
            WindowChoice {
                full_screen: false,
                maximized: false,
                size: (1600, 900),
            },
            WindowChoice {
                full_screen: true,
                maximized: false,
                size: (2560, 1368),
            },
            WindowChoice {
                full_screen: false,
                maximized: true,
                size: (0, 0),
            },
        ] {
            let mut choices = SessionChoices::default();
            choices.set_window(window);
            assert_eq!(choices.window(), Some(window));
        }
        for display in [DisplayChoice::Own, DisplayChoice::Size(1920, 1200)] {
            let mut choices = SessionChoices::default();
            choices.set_display(display);
            assert_eq!(choices.display(), Some(display));
        }
        for odd in [
            "",
            "maximised",
            "full screen",
            "1x1",
            "0x0",
            "99999x900",
            "1600",
            "1600x900x2",
        ] {
            let choices = SessionChoices {
                window: Some(odd.into()),
                display: Some(odd.into()),
                ..Default::default()
            };
            assert_eq!((choices.window(), choices.display()), (None, None), "{odd}");
        }
        // Another PC starts with the window and the pen, not with what acts on this one or reaches it.
        let other = chosen.clone().for_another_pc();
        assert_eq!(
            (other.window.as_deref(), other.pen),
            (Some("full screen; maximized"), Some(0x43_A047))
        );
        assert_eq!(
            (other.privacy, other.microphone, other.screen, other.display),
            (None, None, None, None)
        );
        // Kept only once chosen: as the session started, nothing.
        let start = SessionChoices {
            privacy: Some(false),
            screen: None,
            ..Default::default()
        };
        let now = SessionChoices {
            privacy: Some(false),
            screen: Some(1),
            ..Default::default()
        };
        let kept = SessionChoices::merged(&SessionChoices::default(), &start, &now);
        assert_eq!((kept.privacy, kept.screen), (None, Some(1)));
    }

    /// Super Screen fitting the window is kept as that (with the size it had), any other size not.
    #[test]
    fn super_screen_fit_is_kept() {
        let mut choice = SuperScreenChoice::default();
        choice.set_fit((2560, 1368));
        let text = serde_json::to_string(&choice).unwrap();
        let again: SuperScreenChoice = serde_json::from_str(&text).unwrap();
        assert!(again.fit);
        assert_eq!(again.size(), Some((2560, 1368)));
        choice.set_size(Some((1920, 1080)));
        assert!(!choice.fit);
        assert!(!serde_json::to_string(&choice).unwrap().contains("fit"));
        // A choice kept before "fit" was: a size.
        let earlier: SuperScreenChoice = serde_json::from_str(r#"{"size":"2560x1368"}"#).unwrap();
        assert_eq!((earlier.size(), earlier.fit), (Some((2560, 1368)), false));
    }

    /// A file from before the relay choice (keys only) reads as automatic; each part is written with the other kept,
    /// and a later version's fields survive.
    #[test]
    fn each_part_keeps_the_others() {
        let earlier: Stored = serde_json::from_str(
            r#"{"keys":{"full_screen":"Ctrl+Alt+F","game_mouse":"Ctrl+Alt+M"}}"#,
        )
        .unwrap();
        assert_eq!(earlier.relay, RelayChoice::default());
        assert_eq!(earlier.keys.full_screen, "Ctrl+Alt+F");
        let mut stored: Stored = serde_json::from_str(
            r#"{"keys":{"boss_key":"Ctrl+Alt+H"},"relay":{"always":true,"server":"los-angeles-2"},"later":{"x":1}}"#,
        )
        .unwrap();
        assert_eq!(
            stored.relay,
            RelayChoice {
                always: true,
                server: "los-angeles-2".into()
            }
        );
        stored.relay = RelayChoice::default();
        let text = serde_json::to_string(&stored).unwrap();
        let again: Stored = serde_json::from_str(&text).unwrap();
        assert_eq!(again.keys.boss_key, "Ctrl+Alt+H");
        assert_eq!(again.relay, RelayChoice::default());
        assert!(text.contains(r#""later":{"x":1}"#), "{text}");
        // Automatic is kept without a server name.
        assert!(!text.contains("server"), "{text}");
        // A Mac's keyboard options: the defaults where the file has none, and not written while they are.
        assert_eq!(again.mac_keyboard, MacKeyboard::default());
        assert!(again.mac_keyboard.mac_shortcuts && !again.mac_keyboard.system_shortcuts);
        assert!(!text.contains("mac_keyboard"), "{text}");
        let changed = Stored {
            mac_keyboard: MacKeyboard {
                system_shortcuts: true,
                ..MacKeyboard::default()
            },
            ..again
        };
        let text = serde_json::to_string(&changed).unwrap();
        let read: Stored = serde_json::from_str(&text).unwrap();
        assert!(read.mac_keyboard.system_shortcuts && read.mac_keyboard.mac_shortcuts);
    }
}
