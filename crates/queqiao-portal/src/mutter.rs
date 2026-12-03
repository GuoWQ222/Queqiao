//! GNOME's own screen cast and remote desktop (mutter's org.gnome.Mutter.ScreenCast and .RemoteDesktop on the
//! session bus, the interfaces GNOME's own remote desktop service and its portal use; their description is mutter's
//! data/dbus-interfaces): the monitors' PipeWire streams and the input, without the portal's question. The way on GNOME
//! (the user's decision, 2026-12-02): who may connect is Queqiao's own decision, as on Windows and X11 where the system
//! asks nothing either (the account's own devices; someone helping from another account is asked by Queqiao's own
//! prompt unless the person there lets the help code alone in). GNOME shows its screen-sharing indicator meanwhile.
//!
//! A remote desktop session, and a screen cast session tied to it ("remote-desktop-session-id"). Each monitor the
//! session shows is recorded on a stream of its own when it is first asked for (RecordMonitor by its connector): the
//! first stream starts the remote desktop session, and with it the screen cast; each later one is started by itself on
//! the running session (the stream's Start). A stream's PipeWire node comes as its PipeWireStreamAdded signal.
//!
//! The pointer apart from the pictures (its shape, as metadata from API 2) comes on the monitor's own recording, the
//! pictures' (below) leaving it out. On a stream that carries the pointer, mutter records a buffer with the pointer
//! alone each time any monitor's frame is prepared or the pointer's shape changes (GNOME 46: whether it moved or not),
//! and such a buffer counts against the stream's frame rate as a picture does: a picture of the screen that comes right
//! after is "too early" and waits for a later frame, where the pointer goes first again. While the pointer moves or is
//! animated, or another monitor redraws, a monitor's pictures could stop for as long (seen with two monitors: none for
//! seconds). The pictures' stream, without the pointer, has nothing to take its turn.
//!
//! The pictures record the monitor's area of the stage (RecordArea at the place and size the monitor's own recording
//! gives), not the monitor. Mutter skips a change that comes too soon after its last picture and records it later by a
//! follow-up. A monitor's follow-up asks for a redraw of the monitor (one pixel) and records once it is painted: on
//! Ubuntu's GNOME 46 (its triple-buffering change to the frame clock) that redraw of a second monitor was seen never to
//! come, so the change waited for the screen's next one (a window's last paint seconds late; none lost with the triple
//! buffering off). An area's follow-up records the area as it is, without a redraw. In shared memory both draw the
//! picture for the recording (the stage painted into the buffer), so the area costs the same; into a DMA-BUF, a
//! monitor's picture is copied from the monitor's own and an area's is drawn. Where the area cannot be recorded, the
//! monitor's own recording takes the pictures. So it does for a monitor that shows more than AREA_FPS frames a second:
//! mutter (46) records an area at most 60 times a second whatever the monitors show (its area recording's frame rate),
//! a monitor at its own refresh rate.
//!
//! Super Screen opens a session of its own recording a virtual monitor (RecordVirtual: mutter makes it at the size the
//! PipeWire stream agrees on, and removes it when the stream or the session ends), pictures and pointer on the one
//! stream: it is the only monitor then, so no other one's frames come first. A session lives while this program's bus
//! connection does (mutter ends it when the connection goes) and is stopped when dropped.

use std::collections::HashMap;
use std::os::fd::OwnedFd;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, mpsc};
use std::time::Duration;

use zbus::blocking::{Connection, Proxy};
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

const RD_NAME: &str = "org.gnome.Mutter.RemoteDesktop";
const RD_PATH: &str = "/org/gnome/Mutter/RemoteDesktop";
const RD_SESSION: &str = "org.gnome.Mutter.RemoteDesktop.Session";
const SC_NAME: &str = "org.gnome.Mutter.ScreenCast";
const SC_PATH: &str = "/org/gnome/Mutter/ScreenCast";
const SC_SESSION: &str = "org.gnome.Mutter.ScreenCast.Session";
const SC_STREAM: &str = "org.gnome.Mutter.ScreenCast.Stream";

/// RemoteDesktop's device types: keyboard 1, pointer 2.
const KEYBOARD_AND_POINTER: u32 = 3;
/// ScreenCast's cursor modes: the pointer left out of the pictures, or apart from them (metadata).
const CURSOR_HIDDEN: u32 = 0;
const CURSOR_METADATA: u32 = 2;
/// How long a stream's PipeWire node may take to come once started.
const NODE_WAIT: Duration = Duration::from_secs(10);

fn error(what: &str) -> impl Fn(zbus::Error) -> String + '_ {
    move |e| format!("GNOME's remote desktop ({what}): {e}")
}

/// Whether the call failed because the object has no such method (an older or newer interface).
fn unknown_method(e: &zbus::Error) -> bool {
    match e {
        zbus::Error::MethodError(name, _, _) => {
            name.as_str() == "org.freedesktop.DBus.Error.UnknownMethod"
        }
        zbus::Error::FDO(e) => matches!(**e, zbus::fdo::Error::UnknownMethod(_)),
        _ => false,
    }
}

/// What a stream records.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Source {
    /// A monitor by its connector ("": the primary one).
    Monitor(String),
    /// A virtual monitor of this size (Super Screen).
    Virtual(u32, u32),
}

/// A recorded stream: its object path (absolute pointer moves name it: the monitor's own recording), its PipeWire node,
/// its size and place (logical pixels).
#[derive(Clone, Debug)]
pub(crate) struct Recorded {
    pub(crate) source: Source,
    pub(crate) path: String,
    pub(crate) node: u32,
    pub(crate) size: (u32, u32),
    pub(crate) position: (i32, i32),
    /// The node of the monitor's pointer, recorded apart from the pictures (which leave it out then).
    pub(crate) pointer_node: Option<u32>,
    /// The pictures recorded as the monitor's area of the stage (see the top of this file).
    pub(crate) area: bool,
    /// The screen's refresh rate where it is known.
    pub(crate) refresh: Option<u32>,
}

/// The most frames a second mutter records an area in (see the top of this file).
const AREA_FPS: u32 = 60;

/// A stream recorded, not started yet: its object path, and its node once it comes.
struct Adding {
    path: OwnedObjectPath,
    stream: Proxy<'static>,
    node_came: mpsc::Receiver<zbus::Result<u32>>,
}

impl Adding {
    fn node(&self) -> Result<u32, String> {
        self.node_came
            .recv_timeout(NODE_WAIT)
            .map_err(|_| {
                format!(
                    "GNOME's remote desktop gave no stream within {} s",
                    NODE_WAIT.as_secs()
                )
            })?
            .map_err(|e| format!("GNOME's remote desktop: its stream's node: {e}"))
    }
}

/// One mutter session: its bus connection, the remote desktop session (the input), the screen cast session tied to it
/// and the streams recorded so far.
pub(crate) struct MutterSession {
    connection: Connection,
    remote: OwnedObjectPath,
    screen: OwnedObjectPath,
    /// The pointer apart from the pictures (metadata), from version 2 of the interface on.
    pub(crate) pointer_apart: bool,
    /// ScreenCast's API version (what the report says).
    pub(crate) version: i32,
    /// The streams recorded (one at a time), and whether the session was started (by the first).
    streams: Mutex<Vec<Recorded>>,
    started: AtomicBool,
    /// Stopped already (Super Screen going off stops its session while the capture and the input still hold it).
    stopped: AtomicBool,
}

fn proxy(
    connection: &Connection,
    name: &'static str,
    path: &str,
    interface: &'static str,
) -> Result<Proxy<'static>, String> {
    Proxy::new(connection, name, path.to_string(), interface).map_err(error("connect"))
}

/// A (x, y) pair of a stream's parameters ("size", "position").
fn pair(parameters: &HashMap<String, OwnedValue>, key: &str) -> Option<(i32, i32)> {
    let value = Value::from(parameters.get(key)?.try_clone().ok()?);
    <(i32, i32)>::try_from(value).ok()
}

/// A stream's parameters (a monitor's: its "position" and "size" in the layout, logical pixels; set when recorded).
fn parameters(stream: &Proxy) -> HashMap<String, OwnedValue> {
    stream.get_property("Parameters").unwrap_or_default()
}

impl MutterSession {
    /// The sessions, nothing recorded yet ([`MutterSession::record`]).
    pub(crate) fn open() -> Result<MutterSession, String> {
        let connection = Connection::session().map_err(error("the session bus"))?;
        let desktop = proxy(&connection, RD_NAME, RD_PATH, RD_NAME)?;
        let devices: u32 = desktop
            .get_property("SupportedDeviceTypes")
            .map_err(error("its devices"))?;
        if devices & KEYBOARD_AND_POINTER != KEYBOARD_AND_POINTER {
            return Err(format!(
                "GNOME's remote desktop offers no keyboard and pointer (device types {devices})"
            ));
        }
        let remote: OwnedObjectPath = desktop
            .call("CreateSession", &())
            .map_err(error("CreateSession"))?;
        let session = proxy(&connection, RD_NAME, remote.as_str(), RD_SESSION)?;
        let linked = (|| {
            let id: String = session
                .get_property("SessionId")
                .map_err(error("SessionId"))?;
            let cast = proxy(&connection, SC_NAME, SC_PATH, SC_NAME)?;
            let version: i32 = cast.get_property("Version").unwrap_or(1);
            let mut properties: HashMap<&str, Value> = HashMap::new();
            properties.insert("remote-desktop-session-id", Value::from(id.as_str()));
            let screen: OwnedObjectPath = cast
                .call("CreateSession", &(properties,))
                .map_err(error("ScreenCast CreateSession"))?;
            Ok::<_, String>((screen, version))
        })();
        match linked {
            Ok((screen, version)) => Ok(MutterSession {
                connection,
                remote,
                screen,
                pointer_apart: version >= 2,
                version,
                streams: Mutex::new(Vec::new()),
                started: AtomicBool::new(false),
                stopped: AtomicBool::new(false),
            }),
            Err(e) => {
                let _ = session.call_method("Stop", &());
                Err(e)
            }
        }
    }

    /// The stream of `source`: the one recorded already, else recorded now and started (the first starts the
    /// session; a later one is started on the running session by itself), once its PipeWire node is there. A monitor's
    /// pointer apart comes on a recording of its own, started with it (see the top of this file). `refresh`: the
    /// screen's refresh rate where it is known.
    pub(crate) fn record(&self, source: &Source, refresh: Option<u32>) -> Result<Recorded, String> {
        let mut streams = self
            .streams
            .lock()
            .map_err(|_| "GNOME's remote desktop: its streams' lock broke".to_string())?;
        if let Some(recorded) = streams.iter().find(|one| one.source == *source) {
            return Ok(recorded.clone());
        }
        if self.stopped.load(Ordering::SeqCst) {
            return Err("GNOME's remote desktop session was stopped".into());
        }
        let screen = proxy(&self.connection, SC_NAME, self.screen.as_str(), SC_SESSION)?;
        // The pointer apart (metadata) from version 2 of the interface on; drawn into the pictures before (no mode).
        let apart = self.pointer_apart && matches!(source, Source::Monitor(_));
        let (pictures, monitor, area) = if apart {
            // The monitor's own recording carries the pointer, and gives the place and size of the pictures' area.
            let monitor = self.add(&screen, source, Some(CURSOR_METADATA))?;
            let parameters = parameters(&monitor.stream);
            let area_keeps_up = refresh.is_none_or(|hz| hz <= AREA_FPS);
            let area = match (pair(&parameters, "position"), pair(&parameters, "size")) {
                (Some(position), Some(size)) if area_keeps_up => {
                    self.add_area(&screen, position, size).ok()
                }
                _ => None,
            };
            match area {
                Some(area) => (area, Some(monitor), true),
                None => (
                    self.add(&screen, source, Some(CURSOR_HIDDEN))?,
                    Some(monitor),
                    false,
                ),
            }
        } else {
            let mode = self.pointer_apart.then_some(CURSOR_METADATA);
            (self.add(&screen, source, mode)?, None, false)
        };
        // Absolute pointer moves name the monitor's own recording, whose place and size are the monitor's.
        let own = monitor.as_ref().unwrap_or(&pictures);
        let path = own.path.as_str().to_string();
        let parameters = parameters(&own.stream);
        // Without the pointer's own stream (not expected where the pictures' was recorded): no pointer shapes.
        let mut pointer = monitor;
        if self.started.load(Ordering::SeqCst) {
            // Streams recorded in a session that runs: mutter versions without the stream's own Start start them by
            // themselves (their nodes come all the same).
            let start = |adding: &Adding| match adding.stream.call_method("Start", &()) {
                Err(e) if !unknown_method(&e) => Err(error("the stream's Start")(e)),
                _ => Ok(()),
            };
            start(&pictures)?;
            pointer = pointer.filter(|adding| start(adding).is_ok());
        } else {
            self.session()?
                .call_method("Start", &())
                .map_err(error("Start"))?;
            self.started.store(true, Ordering::SeqCst);
        }
        let node = pictures.node()?;
        let pointer_node = pointer.and_then(|pointer| pointer.node().ok());
        // A virtual monitor has the size asked for (it is made once the stream agrees on it); where it goes in the
        // layout is mutter's (the stream's positions are the monitor's own).
        let size = match source {
            Source::Monitor(_) => pair(&parameters, "size")
                .map_or((1920, 1080), |(w, h)| (w.max(1) as u32, h.max(1) as u32)),
            Source::Virtual(width, height) => ((*width).max(1), (*height).max(1)),
        };
        let recorded = Recorded {
            source: source.clone(),
            path,
            node,
            size,
            position: pair(&parameters, "position").unwrap_or((0, 0)),
            pointer_node,
            area,
            refresh,
        };
        streams.push(recorded.clone());
        Ok(recorded)
    }

    /// Records `source` (the pointer in cursor `mode`, where the interface has modes), listening for its node.
    fn add(&self, screen: &Proxy, source: &Source, mode: Option<u32>) -> Result<Adding, String> {
        let mut record: HashMap<&str, Value> = HashMap::new();
        if let Some(mode) = mode {
            record.insert("cursor-mode", Value::U32(mode));
        }
        let path: OwnedObjectPath = match source {
            Source::Monitor(connector) => screen
                .call("RecordMonitor", &(connector.as_str(), record))
                .map_err(error("RecordMonitor"))?,
            Source::Virtual(..) => {
                // A monitor of the platform from version 3 on: GNOME treats it as a real one, not as a screen being
                // shared.
                if self.version >= 3 {
                    record.insert("is-platform", Value::Bool(true));
                }
                screen
                    .call("RecordVirtual", &(record,))
                    .map_err(error("RecordVirtual"))?
            }
        };
        self.adding(path)
    }

    /// Records the stage's area at `position` of `size` (logical pixels: a monitor's), the pointer left out.
    fn add_area(
        &self,
        screen: &Proxy,
        (x, y): (i32, i32),
        (width, height): (i32, i32),
    ) -> Result<Adding, String> {
        let mut record: HashMap<&str, Value> = HashMap::new();
        record.insert("cursor-mode", Value::U32(CURSOR_HIDDEN));
        let path: OwnedObjectPath = screen
            .call("RecordArea", &(x, y, width, height, record))
            .map_err(error("RecordArea"))?;
        self.adding(path)
    }

    /// The stream recorded at `path`, its node listened for.
    fn adding(&self, path: OwnedObjectPath) -> Result<Adding, String> {
        let stream = proxy(&self.connection, SC_NAME, path.as_str(), SC_STREAM)?;
        // The stream's PipeWire node comes as a signal once started: listened for first.
        let mut added = stream
            .receive_signal("PipeWireStreamAdded")
            .map_err(error("PipeWireStreamAdded"))?;
        let (node_sent, node_came) = mpsc::channel();
        std::thread::Builder::new()
            .name("queqiao-mutter-node".into())
            .spawn(move || {
                if let Some(message) = added.next() {
                    let _ = node_sent.send(message.body().deserialize::<u32>());
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(Adding {
            path,
            stream,
            node_came,
        })
    }

    /// The streams recorded so far.
    pub(crate) fn recorded(&self) -> Vec<Recorded> {
        self.streams
            .lock()
            .map(|streams| streams.clone())
            .unwrap_or_default()
    }

    /// The stream of the screen whose top left is `place`, else the one recorded last.
    pub(crate) fn recorded_at(&self, place: (i32, i32)) -> Option<Recorded> {
        let streams = self.streams.lock().ok()?;
        streams
            .iter()
            .find(|one| one.position == place)
            .or(streams.last())
            .cloned()
    }

    fn session(&self) -> Result<Proxy<'_>, String> {
        proxy(&self.connection, RD_NAME, self.remote.as_str(), RD_SESSION)
    }

    /// The pointer to (`x`, `y`) of the stream `stream` (its path; logical pixels).
    pub(crate) fn pointer_to(&self, stream: &str, x: f64, y: f64) -> Result<(), String> {
        const METHOD: &str = "NotifyPointerMotionAbsolute";
        let body = (stream, x, y);
        self.session()?
            .call_method(METHOD, &body)
            .map(|_| ())
            .map_err(error(METHOD))
    }

    pub(crate) fn pointer_by(&self, dx: f64, dy: f64) -> Result<(), String> {
        const METHOD: &str = "NotifyPointerMotionRelative";
        self.session()?
            .call_method(METHOD, &(dx, dy))
            .map(|_| ())
            .map_err(error(METHOD))
    }

    pub(crate) fn button(&self, code: i32, down: bool) -> Result<(), String> {
        const METHOD: &str = "NotifyPointerButton";
        self.session()?
            .call_method(METHOD, &(code, down))
            .map(|_| ())
            .map_err(error(METHOD))
    }

    /// Axis 0 vertical, 1 horizontal (as the portal's).
    pub(crate) fn scroll(&self, vertical: bool, steps: i32) -> Result<(), String> {
        const METHOD: &str = "NotifyPointerAxisDiscrete";
        let body = (u32::from(!vertical), steps);
        self.session()?
            .call_method(METHOD, &body)
            .map(|_| ())
            .map_err(error(METHOD))
    }

    pub(crate) fn key(&self, code: i32, down: bool) -> Result<(), String> {
        const METHOD: &str = "NotifyKeyboardKeycode";
        let body = (code.max(0) as u32, down);
        self.session()?
            .call_method(METHOD, &body)
            .map(|_| ())
            .map_err(error(METHOD))
    }

    pub(crate) fn key_symbol(&self, keysym: i32, down: bool) -> Result<(), String> {
        const METHOD: &str = "NotifyKeyboardKeysym";
        let body = (keysym as u32, down);
        self.session()?
            .call_method(METHOD, &body)
            .map(|_| ())
            .map_err(error(METHOD))
    }

    /// A connection to the person's PipeWire (the stream's node is there; the portal would hand one over instead).
    pub(crate) fn pipewire(&self) -> Result<OwnedFd, String> {
        let runtime =
            std::env::var_os("XDG_RUNTIME_DIR").ok_or("no XDG_RUNTIME_DIR for PipeWire")?;
        let name = std::env::var_os("PIPEWIRE_REMOTE").unwrap_or_else(|| "pipewire-0".into());
        let path = std::path::Path::new(&runtime).join(name);
        let socket = std::os::unix::net::UnixStream::connect(&path)
            .map_err(|e| format!("PipeWire ({}): {e}", path.display()))?;
        Ok(OwnedFd::from(socket))
    }

    /// Stops the session now (its streams end; a virtual monitor goes); once.
    pub(crate) fn stop(&self) {
        if !self.stopped.swap(true, Ordering::SeqCst)
            && let Ok(session) = self.session()
        {
            let _ = session.call_method("Stop", &());
        }
    }
}

impl Drop for MutterSession {
    fn drop(&mut self) {
        self.stop();
    }
}
