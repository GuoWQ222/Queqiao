//! The desktop portal session of a Wayland desktop (docs/LINUX.md), shared by the capture (its PipeWire stream) and the
//! input (its RemoteDesktop calls): one session for one Queqiao session, closed when both let go of it.
//!
//! - Where the desktop offers the RemoteDesktop portal (GNOME, KDE): a RemoteDesktop session with the keyboard and the
//!   pointer, carrying the ScreenCast stream of one monitor. Input goes through it (`NotifyPointerMotionAbsolute` on the
//!   stream, buttons and keys as Linux input codes).
//! - Elsewhere (the wlroots desktops, whose portal has no RemoteDesktop): a ScreenCast session; input goes through the
//!   compositor's virtual pointer and keyboard (queqiao-input).
//!
//! The desktop asks the person at the PC once (its own dialog: Queqiao never goes round it). Where the portal can keep
//! that answer, the session asks to (persist mode "until revoked") and its restore token is kept in
//! `$XDG_CONFIG_HOME/queqiao/` (0600): later sessions start without asking until the person revokes it in the
//! desktop's settings. xdg-desktop-portal keeps RemoteDesktop answers from version 2 of that interface (1.17 and later);
//! earlier, GNOME and KDE ask each session.
//!
//! GNOME's own interfaces come first (mutter.rs; the user's decision, 2026-12-03, as the way on GNOME: who may connect
//! is Queqiao's own decision, as on Windows and X11): no question, and each of the PC's screens on a stream of its own,
//! recorded when the session first shows it ([`PortalSession::monitor`]), so the session can show any of them. Where
//! they are not there (another desktop) or refuse, the portal as above, with the one screen the person chose. Super
//! Screen (a virtual monitor shown instead of the PC's own) goes only through GNOME's own interfaces (super_screen.rs):
//! while it is on, [`session`] gives its session.

#![cfg(target_os = "linux")]

/// GNOME on Wayland: the screen's resolution for a session (mutter's DisplayConfig).
pub mod display_config;
mod mutter;
/// Super Screen on GNOME: a virtual monitor of mutter's for the session.
pub mod super_screen;

use std::os::fd::OwnedFd;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};

use ashpd::desktop::remote_desktop::{
    Axis, DeviceType, KeyState, RemoteDesktop, SelectDevicesOptions,
};
use ashpd::desktop::screencast::{CursorMode, Screencast, SelectSourcesOptions, SourceType};
use ashpd::desktop::{PersistMode, Session};
use enumflags2::BitFlags;

/// How the session was made.
enum Kind {
    RemoteDesktop {
        proxy: RemoteDesktop,
        session: Session<RemoteDesktop>,
    },
    ScreenCast {
        session: Session<Screencast>,
    },
    /// GNOME's own interfaces, without the portal (and its question).
    Mutter(mutter::MutterSession),
}

/// A screen's stream: its PipeWire node, its size and place in the desktop (logical pixels).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StreamInfo {
    pub node: u32,
    pub size: (u32, u32),
    pub position: (i32, i32),
    /// The screen's connector ("" where not known: the portal's).
    pub connector: String,
    /// GNOME's own stream's object path (absolute pointer moves name it); empty for the portal's.
    path: String,
    /// The pointer apart on a stream of its own (GNOME's own screen cast, a monitor's): its node. None where the
    /// pictures' stream carries it (or no stream does).
    pub pointer_node: Option<u32>,
    /// The pictures recorded as the monitor's area of the stage (GNOME's own screen cast; see mutter.rs).
    pub area: bool,
    /// The screen's refresh rate where it is known: a monitor's (GNOME's own screen cast), Super Screen's virtual one.
    pub refresh: Option<u32>,
}

impl StreamInfo {
    fn of(recorded: &mutter::Recorded) -> StreamInfo {
        StreamInfo {
            node: recorded.node,
            size: recorded.size,
            position: recorded.position,
            connector: match &recorded.source {
                mutter::Source::Monitor(connector) => connector.clone(),
                mutter::Source::Virtual(..) => String::new(),
            },
            path: recorded.path.clone(),
            pointer_node: recorded.pointer_node,
            area: recorded.area,
            refresh: recorded.refresh,
        }
    }
}

/// One session: its screens' PipeWire streams, and on RemoteDesktop desktops the input.
pub struct PortalSession {
    /// The portal's ScreenCast (None for GNOME's own interfaces).
    screencast: Option<Screencast>,
    kind: Kind,
    /// The one stream of the portal's session (the screen the person chose) and of Super Screen's (its virtual
    /// monitor). None: GNOME's own interfaces, which record the screens as the session asks for them.
    single: Option<StreamInfo>,
    /// The connection to PipeWire, taken once by the capture.
    pipewire: Mutex<Option<OwnedFd>>,
    /// Whether the session went to the desktop without an earlier answer (the person is asked). False: the kept
    /// answer was offered; the desktop asks again only where it no longer applies, and the portal does not say which
    /// (each start answers with a new token, as tokens are good once).
    pub asked: bool,
    /// The pointer apart from the pictures, as metadata of the stream (where the portal offers that mode), as on
    /// Windows and X11: the viewer draws it. Else the portal draws it into the pictures.
    pub pointer_apart: bool,
    /// Why GNOME's own interfaces were not used on GNOME (the portal was), for the report.
    pub mutter_note: String,
    /// Super Screen's virtual monitor, where this session records one.
    virtual_monitor: Option<super_screen::Virtual>,
}

static SHARED: Mutex<Weak<PortalSession>> = Mutex::new(Weak::new());

/// The session of this Queqiao session: Super Screen's while it is on, else the one open, or a new one (the desktop
/// may ask the person first).
pub fn session() -> Result<Arc<PortalSession>, String> {
    if let Some(on) = super_screen::current() {
        return Ok(on);
    }
    let mut shared = SHARED
        .lock()
        .map_err(|_| "the portal session broke".to_string())?;
    if let Some(session) = shared.upgrade() {
        return Ok(session);
    }
    let session = Arc::new(PortalSession::open()?);
    *shared = Arc::downgrade(&session);
    Ok(session)
}

/// Where a kept answer's restore token lives.
fn token_file(kind: &str) -> Option<PathBuf> {
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))?;
    Some(config.join("queqiao").join(format!("portal-{kind}.token")))
}

fn read_token(kind: &str) -> Option<String> {
    let text = std::fs::read_to_string(token_file(kind)?).ok()?;
    let token = text.trim().to_string();
    (!token.is_empty() && token.len() < 256).then_some(token)
}

fn save_token(kind: &str, token: Option<&str>) {
    let Some(path) = token_file(kind) else {
        return;
    };
    match token {
        Some(token) => {
            use std::io::Write;
            use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
            if let Some(folder) = path.parent() {
                let _ = std::fs::DirBuilder::new()
                    .recursive(true)
                    .mode(0o700)
                    .create(folder);
            }
            if let Ok(mut file) = std::fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .mode(0o600)
                .open(&path)
            {
                let _ = file.write_all(token.as_bytes());
            }
        }
        None => {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// Tests only (the agent's `--portal-only`, in builds with its test switches): sessions through the portal on GNOME
/// too, the way they go where mutter's own interfaces are missing.
static PORTAL_ONLY: AtomicBool = AtomicBool::new(false);

pub fn portal_only_for_tests() {
    PORTAL_ONLY.store(true, Ordering::Relaxed);
}

fn portal_error(error: ashpd::Error) -> String {
    format!("the desktop portal: {error}")
}

/// Whether this is GNOME ("GNOME", "ubuntu:GNOME", "GNOME-Classic:GNOME").
fn gnome() -> bool {
    std::env::var("XDG_CURRENT_DESKTOP").is_ok_and(|names| {
        names
            .split(':')
            .any(|name| name.eq_ignore_ascii_case("GNOME"))
    })
}

impl PortalSession {
    fn open() -> Result<PortalSession, String> {
        let mutter_note = if PORTAL_ONLY.load(Ordering::Relaxed) {
            "the test asked for the portal".to_string()
        } else {
            match mutter::MutterSession::open() {
                Ok(session) => return Ok(PortalSession::of_mutter(session, None)),
                // Said in the report on GNOME only (elsewhere GNOME's interfaces are not expected).
                Err(error) if gnome() => error,
                Err(_) => String::new(),
            }
        };
        let mut session = PortalSession::open_portal()?;
        session.mutter_note = mutter_note;
        Ok(session)
    }

    /// A session of GNOME's own interfaces; Super Screen's records its virtual monitor (`virtual_monitor`, on that
    /// stream).
    fn of_mutter(
        session: mutter::MutterSession,
        virtual_monitor: Option<(super_screen::Virtual, mutter::Recorded)>,
    ) -> PortalSession {
        let (virtual_monitor, single) = match virtual_monitor {
            Some((monitor, recorded)) => (Some(monitor), Some(StreamInfo::of(&recorded))),
            None => (None, None),
        };
        PortalSession {
            screencast: None,
            single,
            pipewire: Mutex::new(None),
            asked: false,
            pointer_apart: session.pointer_apart,
            mutter_note: String::new(),
            virtual_monitor,
            kind: Kind::Mutter(session),
        }
    }

    fn open_portal() -> Result<PortalSession, String> {
        async_io::block_on(async {
            let screencast = Screencast::new().await.map_err(portal_error)?;
            // The pointer apart where the portal offers it (GNOME, KDE); drawn into the pictures elsewhere.
            let pointer_apart = screencast
                .available_cursor_modes()
                .await
                .is_ok_and(|modes| modes.contains(CursorMode::Metadata));
            let cursor_mode = if pointer_apart {
                CursorMode::Metadata
            } else {
                CursorMode::Embedded
            };
            let sources = || {
                SelectSourcesOptions::default()
                    .set_cursor_mode(cursor_mode)
                    .set_sources(BitFlags::from(SourceType::Monitor))
                    .set_multiple(false)
            };
            // RemoteDesktop where the desktop offers it (with the keyboard and the pointer).
            let remote = match RemoteDesktop::new().await {
                Ok(proxy) => match proxy.available_device_types().await {
                    Ok(types)
                        if types.contains(DeviceType::Keyboard)
                            && types.contains(DeviceType::Pointer) =>
                    {
                        Some(proxy)
                    }
                    _ => None,
                },
                Err(_) => None,
            };
            let (kind, response) = match remote {
                Some(proxy) => {
                    let session = proxy
                        .create_session(Default::default())
                        .await
                        .map_err(portal_error)?;
                    let token = read_token("remote-desktop");
                    let mut devices = SelectDevicesOptions::default()
                        .set_devices(DeviceType::Keyboard | DeviceType::Pointer);
                    // Answers are kept from version 2 of RemoteDesktop.
                    if proxy.version() >= 2 {
                        devices = devices
                            .set_persist_mode(PersistMode::ExplicitlyRevoked)
                            .set_restore_token(token.as_deref());
                    }
                    proxy
                        .select_devices(&session, devices)
                        .await
                        .map_err(portal_error)?;
                    screencast
                        .select_sources(&session, sources())
                        .await
                        .map_err(portal_error)?;
                    let started = proxy
                        .start(&session, None, Default::default())
                        .await
                        .map_err(portal_error)?
                        .response()
                        .map_err(portal_error)?;
                    let devices = started.devices();
                    if !devices.contains(DeviceType::Pointer)
                        || !devices.contains(DeviceType::Keyboard)
                    {
                        return Err(format!(
                            "the person did not allow the keyboard and the pointer (devices granted: {devices:?})"
                        ));
                    }
                    if proxy.version() >= 2 {
                        save_token("remote-desktop", started.restore_token());
                    }
                    let stream = started
                        .streams()
                        .first()
                        .cloned()
                        .ok_or("the portal shared no screen")?;
                    let asked = token.is_none() || proxy.version() < 2;
                    (Kind::RemoteDesktop { proxy, session }, (stream, asked))
                }
                None => {
                    let session = screencast
                        .create_session(Default::default())
                        .await
                        .map_err(portal_error)?;
                    let token = read_token("screencast");
                    let options = if screencast.version() >= 4 {
                        sources()
                            .set_persist_mode(PersistMode::ExplicitlyRevoked)
                            .set_restore_token(token.as_deref())
                    } else {
                        sources()
                    };
                    screencast
                        .select_sources(&session, options)
                        .await
                        .map_err(portal_error)?;
                    let started = screencast
                        .start(&session, None, Default::default())
                        .await
                        .map_err(portal_error)?
                        .response()
                        .map_err(portal_error)?;
                    if screencast.version() >= 4 {
                        save_token("screencast", started.restore_token());
                    }
                    let stream = started
                        .streams()
                        .first()
                        .cloned()
                        .ok_or("the portal shared no screen")?;
                    let asked = token.is_none() || screencast.version() < 4;
                    (Kind::ScreenCast { session }, (stream, asked))
                }
            };
            let (stream, asked) = response;
            let pipewire = match &kind {
                Kind::RemoteDesktop { session, .. } => {
                    screencast
                        .open_pipe_wire_remote(session, Default::default())
                        .await
                }
                Kind::ScreenCast { session } => {
                    screencast
                        .open_pipe_wire_remote(session, Default::default())
                        .await
                }
                Kind::Mutter(_) => unreachable!("the portal's sessions only here"),
            }
            .map_err(portal_error)?;
            let size = stream
                .size()
                .map_or((1920, 1080), |(w, h)| (w.max(1) as u32, h.max(1) as u32));
            Ok(PortalSession {
                screencast: Some(screencast),
                kind,
                single: Some(StreamInfo {
                    node: stream.pipe_wire_node_id(),
                    size,
                    position: stream.position().unwrap_or((0, 0)),
                    connector: String::new(),
                    path: String::new(),
                    pointer_node: None,
                    area: false,
                    refresh: None,
                }),
                pipewire: Mutex::new(Some(pipewire)),
                asked,
                pointer_apart,
                mutter_note: String::new(),
                virtual_monitor: None,
            })
        })
    }

    /// Super Screen's virtual monitor: its refresh rate (the stream asks for exactly its size and that rate, which
    /// mutter makes the monitor at). None for a monitor's stream.
    pub fn virtual_refresh(&self) -> Option<u32> {
        self.virtual_monitor
            .as_ref()
            .map(super_screen::Virtual::refresh)
    }

    /// The stream of screen `index` as [`display_config::screens`] counts them (`usize::MAX`: the primary one).
    /// GNOME's own interfaces record it now if they have not yet (the first starts the session); the portal's session
    /// has the one screen the person chose, and Super Screen's its virtual monitor, whatever the index.
    pub fn monitor(&self, index: usize) -> Result<StreamInfo, String> {
        if let Some(single) = &self.single {
            return Ok(single.clone());
        }
        let Kind::Mutter(session) = &self.kind else {
            return Err("the session has no stream".into());
        };
        // By its connector; mutter's own primary ("") where the layout cannot be read.
        let screen = display_config::screens().ok().and_then(|screens| {
            screens
                .get(index)
                .or_else(|| screens.iter().find(|screen| screen.primary))
                .cloned()
        });
        let connector = screen
            .as_ref()
            .map(|screen| screen.connector.clone())
            .unwrap_or_default();
        session
            .record(
                &mutter::Source::Monitor(connector),
                screen.map(|screen| screen.refresh),
            )
            .map(|recorded| StreamInfo::of(&recorded))
    }

    /// The capture's stream agreed on its format. For Super Screen the virtual monitor exists from then on: it is
    /// made the only one (see super_screen.rs). Nothing to do for a monitor's stream.
    pub fn stream_ready(&self) {
        if let (Some(virtual_monitor), Some(single)) = (&self.virtual_monitor, &self.single) {
            virtual_monitor.settle(single.size);
        }
    }

    /// A connection to PipeWire for the stream: the one opened with the session, then a new one each time (a capture
    /// that starts again).
    pub fn pipewire(&self) -> Result<OwnedFd, String> {
        if let Some(fd) = self.pipewire.lock().ok().and_then(|mut fd| fd.take()) {
            return Ok(fd);
        }
        let screencast = match (&self.kind, &self.screencast) {
            (Kind::Mutter(session), _) => return session.pipewire(),
            (_, Some(screencast)) => screencast,
            (_, None) => return Err("no screen cast".into()),
        };
        async_io::block_on(match &self.kind {
            Kind::RemoteDesktop { session, .. } => {
                Box::pin(screencast.open_pipe_wire_remote(session, Default::default()))
                    as std::pin::Pin<
                        Box<dyn std::future::Future<Output = Result<OwnedFd, ashpd::Error>>>,
                    >
            }
            Kind::ScreenCast { session } => {
                Box::pin(screencast.open_pipe_wire_remote(session, Default::default()))
            }
            Kind::Mutter(_) => unreachable!("answered above"),
        })
        .map_err(portal_error)
    }

    /// Whether input goes through this session (RemoteDesktop, the portal's or GNOME's own).
    pub fn has_input(&self) -> bool {
        matches!(self.kind, Kind::RemoteDesktop { .. } | Kind::Mutter(_))
    }

    /// What the session is, for the reports: its kind and the streams it has.
    pub fn describe(&self) -> String {
        let stream = |info: &StreamInfo| {
            format!(
                "{}{}x{} stream (node {}{}{})",
                if info.connector.is_empty() {
                    String::new()
                } else {
                    format!("{} ", info.connector)
                },
                info.size.0,
                info.size.1,
                info.node,
                if info.area { ", its area" } else { "" },
                info.pointer_node
                    .map(|node| format!(", the pointer's {node}"))
                    .unwrap_or_default()
            )
        };
        let streams: Vec<String> = match (&self.kind, &self.single) {
            (_, Some(single)) => vec![stream(single)],
            (Kind::Mutter(session), None) => session
                .recorded()
                .iter()
                .map(|recorded| stream(&StreamInfo::of(recorded)))
                .collect(),
            _ => Vec::new(),
        };
        format!(
            "{}, {}{}{}{}{}",
            match (&self.kind, &self.virtual_monitor) {
                (Kind::RemoteDesktop { .. }, _) => "RemoteDesktop portal",
                (Kind::ScreenCast { .. }, _) => "ScreenCast portal",
                (Kind::Mutter(_), None) => "Mutter remote desktop (GNOME's own, no question asked)",
                (Kind::Mutter(_), Some(_)) =>
                    "Mutter remote desktop (GNOME's own, no question asked) on Super Screen's virtual monitor",
            },
            if streams.is_empty() {
                "no screen recorded yet".to_string()
            } else {
                streams.join(", ")
            },
            if self.pointer_apart {
                ", the pointer apart"
            } else {
                ", the pointer in the pictures"
            },
            if self.asked || matches!(self.kind, Kind::Mutter(_)) {
                ""
            } else {
                ", the person's earlier answer offered"
            },
            if self.mutter_note.is_empty() {
                String::new()
            } else {
                format!(
                    " (GNOME's own remote desktop not used: {})",
                    self.mutter_note
                )
            },
            self.virtual_monitor
                .as_ref()
                .map(super_screen::Virtual::describe)
                .unwrap_or_default()
        )
    }

    /// Stops a session of GNOME's own interfaces now, while others still hold it (Super Screen going off).
    fn stop(&self) {
        if let Kind::Mutter(session) = &self.kind {
            session.stop();
        }
    }

    fn remote(&self) -> Result<(&RemoteDesktop, &Session<RemoteDesktop>), String> {
        match &self.kind {
            Kind::RemoteDesktop { proxy, session } => Ok((proxy, session)),
            Kind::ScreenCast { .. } | Kind::Mutter(_) => {
                Err("no input through this portal session".into())
            }
        }
    }

    fn mutter(&self) -> Option<&mutter::MutterSession> {
        match &self.kind {
            Kind::Mutter(session) => Some(session),
            _ => None,
        }
    }

    /// Makes the session's pointer and keyboard part of the desktop's seat now, before the person's input. GNOME
    /// adds them only with their first event, and on a PC with no keyboard or mouse of its own (a server, a virtual
    /// machine) programs learn of them after that event: the first key pressed or the first click would reach no
    /// program. A move by nothing brings in the pointer; the keyboard needs a key pressed: KEY_UNKNOWN, which has no
    /// meaning in the keymaps (no symbol), so neither the desktop nor a program acts on it.
    pub fn bring_in_devices(&self) {
        const KEY_UNKNOWN: i32 = 240;
        let _ = self.pointer_by(0.0, 0.0);
        let _ = self.key(KEY_UNKNOWN, true);
        let _ = self.key(KEY_UNKNOWN, false);
    }

    /// The pointer to `x`, `y` (0 to 65535 across each side) of the screen whose top left is `screen` in the desktop,
    /// on that screen's stream (in its logical pixels): GNOME's own interfaces have one for each screen recorded (else
    /// the one recorded last); the portal's session and Super Screen's have one.
    pub fn pointer_to(&self, screen: (i32, i32), x: u16, y: u16) -> Result<(), String> {
        let stream = match (&self.kind, &self.single) {
            (_, Some(single)) => single.clone(),
            (Kind::Mutter(session), None) => session
                .recorded_at(screen)
                .map(|recorded| StreamInfo::of(&recorded))
                .ok_or("GNOME's remote desktop records no screen yet")?,
            _ => return Err("the session has no stream".into()),
        };
        let place =
            |size: u32, value: u16| f64::from(size.saturating_sub(1)) * f64::from(value) / 65535.0;
        let (x, y) = (place(stream.size.0, x), place(stream.size.1, y));
        if let Some(mutter) = self.mutter() {
            return mutter.pointer_to(&stream.path, x, y);
        }
        let (proxy, session) = self.remote()?;
        async_io::block_on(proxy.notify_pointer_motion_absolute(
            session,
            stream.node,
            x,
            y,
            Default::default(),
        ))
        .map_err(portal_error)
    }

    pub fn pointer_by(&self, dx: f64, dy: f64) -> Result<(), String> {
        if let Some(mutter) = self.mutter() {
            return mutter.pointer_by(dx, dy);
        }
        let (proxy, session) = self.remote()?;
        async_io::block_on(proxy.notify_pointer_motion(session, dx, dy, Default::default()))
            .map_err(portal_error)
    }

    /// A button (a Linux input code, BTN_LEFT ...).
    pub fn button(&self, code: i32, down: bool) -> Result<(), String> {
        if let Some(mutter) = self.mutter() {
            return mutter.button(code, down);
        }
        let (proxy, session) = self.remote()?;
        let state = if down {
            KeyState::Pressed
        } else {
            KeyState::Released
        };
        async_io::block_on(proxy.notify_pointer_button(session, code, state, Default::default()))
            .map_err(portal_error)
    }

    /// Wheel notches: positive is down (vertical) or right (horizontal).
    pub fn scroll(&self, vertical: bool, steps: i32) -> Result<(), String> {
        if let Some(mutter) = self.mutter() {
            return mutter.scroll(vertical, steps);
        }
        let (proxy, session) = self.remote()?;
        let axis = if vertical {
            Axis::Vertical
        } else {
            Axis::Horizontal
        };
        async_io::block_on(proxy.notify_pointer_axis_discrete(
            session,
            axis,
            steps,
            Default::default(),
        ))
        .map_err(portal_error)
    }

    /// A key (a Linux input code, evdev).
    pub fn key(&self, code: i32, down: bool) -> Result<(), String> {
        if let Some(mutter) = self.mutter() {
            return mutter.key(code, down);
        }
        let (proxy, session) = self.remote()?;
        let state = if down {
            KeyState::Pressed
        } else {
            KeyState::Released
        };
        async_io::block_on(proxy.notify_keyboard_keycode(session, code, state, Default::default()))
            .map_err(portal_error)
    }

    /// A key by its X keysym (Unicode characters as 0x01000000 + code point): typing text whatever the layout.
    pub fn key_symbol(&self, keysym: i32, down: bool) -> Result<(), String> {
        if let Some(mutter) = self.mutter() {
            return mutter.key_symbol(keysym, down);
        }
        let (proxy, session) = self.remote()?;
        let state = if down {
            KeyState::Pressed
        } else {
            KeyState::Released
        };
        async_io::block_on(proxy.notify_keyboard_keysym(session, keysym, state, Default::default()))
            .map_err(portal_error)
    }
}

impl Drop for PortalSession {
    fn drop(&mut self) {
        let _ = async_io::block_on(async {
            match &self.kind {
                Kind::RemoteDesktop { session, .. } => session.close().await,
                Kind::ScreenCast { session } => session.close().await,
                // Stopped by its own drop.
                Kind::Mutter(_) => Ok(()),
            }
        });
    }
}
