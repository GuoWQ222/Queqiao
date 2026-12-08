//! PulseAudio (and PipeWire's PulseAudio server) at 48 kHz stereo float, with the API of wasapi.rs (docs/LINUX.md).
//! libpulse-simple is loaded at run time (no sound server: no sound, and the programs still start). Its reads and
//! writes block, so each stream has a thread of its own doing them against a ring: `read` drains what came, `write`
//! queues up to 100 ms, and `padding` counts what is queued here and in the server, as WASAPI's calls do. Devices are
//! named as `pactl list short sinks|sources` lists them; the default output's monitor is what loopback captures.

use std::collections::VecDeque;
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use crate::{CHANNELS, DefaultMicrophone, FRAME, MicrophoneUsers, SAMPLE_RATE, VirtualMicrophone};

/// No COM on Linux: kept so the shared code reads the same.
pub struct Com;

impl Com {
    pub fn init() -> Com {
        Com
    }
}

/// pa_sample_spec.
#[repr(C)]
struct SampleSpec {
    format: c_int,
    rate: u32,
    channels: u8,
}

/// pa_buffer_attr (u32::MAX: the server's default).
#[repr(C)]
struct BufferAttr {
    maxlength: u32,
    tlength: u32,
    prebuf: u32,
    minreq: u32,
    fragsize: u32,
}

const SAMPLE_FLOAT32LE: c_int = 5;
const DIRECTION_PLAYBACK: c_int = 1;
const DIRECTION_RECORD: c_int = 2;
/// What a stream keeps queued here at most: 100 ms, as WASAPI's buffer.
const BUFFER_FRAMES: u32 = SAMPLE_RATE / 10;
/// The server's own playback buffer: 30 ms, so the sound is not late.
const SERVER_PLAYBACK_MS: u32 = 30;
/// Captured sound kept for `read` at most (1 s): older is dropped when nobody reads.
const MOST_KEPT: usize = SAMPLE_RATE as usize * CHANNELS;

type New = unsafe extern "C" fn(
    *const c_char,
    *const c_char,
    c_int,
    *const c_char,
    *const c_char,
    *const SampleSpec,
    *const c_void,
    *const BufferAttr,
    *mut c_int,
) -> *mut c_void;
type Read = unsafe extern "C" fn(*mut c_void, *mut c_void, usize, *mut c_int) -> c_int;
type Write = unsafe extern "C" fn(*mut c_void, *const c_void, usize, *mut c_int) -> c_int;
type Latency = unsafe extern "C" fn(*mut c_void, *mut c_int) -> u64;
type Free = unsafe extern "C" fn(*mut c_void);
type Strerror = unsafe extern "C" fn(c_int) -> *const c_char;

struct Api {
    new: New,
    read: Read,
    write: Write,
    latency: Latency,
    free: Free,
    strerror: Strerror,
}

/// libpulse-simple, loaded once and kept.
fn api() -> Result<&'static Api, String> {
    static API: OnceLock<Result<Api, String>> = OnceLock::new();
    API.get_or_init(|| {
        let handle = unsafe {
            libc::dlopen(
                c"libpulse-simple.so.0".as_ptr(),
                libc::RTLD_NOW | libc::RTLD_LOCAL,
            )
        };
        if handle.is_null() {
            return Err("no PulseAudio library (libpulse-simple.so.0)".into());
        }
        let function = |name: &CStr| {
            let address = unsafe { libc::dlsym(handle, name.as_ptr()) };
            if address.is_null() {
                Err(format!("{} missing", name.to_string_lossy()))
            } else {
                Ok(address)
            }
        };
        // dlsym on the handle also finds pa_strerror in libpulse, which libpulse-simple links.
        unsafe {
            Ok(Api {
                new: std::mem::transmute::<*mut c_void, New>(function(c"pa_simple_new")?),
                read: std::mem::transmute::<*mut c_void, Read>(function(c"pa_simple_read")?),
                write: std::mem::transmute::<*mut c_void, Write>(function(c"pa_simple_write")?),
                latency: std::mem::transmute::<*mut c_void, Latency>(function(
                    c"pa_simple_get_latency",
                )?),
                free: std::mem::transmute::<*mut c_void, Free>(function(c"pa_simple_free")?),
                strerror: std::mem::transmute::<*mut c_void, Strerror>(function(c"pa_strerror")?),
            })
        }
    })
    .as_ref()
    .map_err(Clone::clone)
}

fn error_text(api: &Api, code: c_int) -> String {
    let text = unsafe { (api.strerror)(code) };
    if text.is_null() {
        format!("error {code}")
    } else {
        unsafe { CStr::from_ptr(text) }
            .to_string_lossy()
            .into_owned()
    }
}

/// A pa_simple connection, used by its stream's thread only.
struct Simple(*mut c_void);

unsafe impl Send for Simple {}

struct Shared {
    /// Interleaved samples: captured and not read yet, or written and not sent to the server yet.
    ring: Mutex<VecDeque<f32>>,
    stop: AtomicBool,
    failed: Mutex<Option<String>>,
    /// Playback: frames in the server not played yet.
    server_frames: AtomicU32,
}

pub struct Stream {
    pub name: String,
    default: bool,
    record: bool,
    /// A capture of an output: the mute generation it was opened at (it follows the sound when that changes).
    follows: Option<u32>,
    shared: Arc<Shared>,
    /// Closed by the thread when it ends.
    ended: Option<mpsc::Receiver<()>>,
}

impl Stream {
    /// What the output plays (`device`: a sink's name; None: the default output).
    pub fn loopback(device: Option<&str>) -> Result<Stream, String> {
        let generation = MUTE_GENERATION.load(Ordering::Relaxed);
        let sink = device.map(|wanted| find("sinks", wanted)).transpose()?;
        // While this output's speakers are muted, its sound is in the null sink.
        let muted = MUTED
            .lock()
            .ok()
            .and_then(|muted| muted.as_ref().map(|m| m.sink.clone()));
        let source = match (&sink, muted) {
            (Some(sink), Some(real)) if *sink == real => format!("{MUTED_SINK}.monitor"),
            (None, Some(_)) => format!("{MUTED_SINK}.monitor"),
            (Some(sink), _) => format!("{sink}.monitor"),
            (None, None) => "@DEFAULT_MONITOR@".to_string(),
        };
        let mut stream = Stream::open(Some(&source), device.is_none(), true)?;
        stream.follows = Some(generation);
        if let Some(sink) = sink {
            stream.name = format!("{sink}.monitor");
        }
        Ok(stream)
    }

    pub fn render(device: Option<&str>) -> Result<Stream, String> {
        let sink = device.map(|wanted| find("sinks", wanted)).transpose()?;
        Stream::open(sink.as_deref(), device.is_none(), false)
    }

    pub fn microphone(device: Option<&str>) -> Result<Stream, String> {
        let source = device.map(|wanted| find("sources", wanted)).transpose()?;
        Stream::open(source.as_deref(), device.is_none(), true)
    }

    fn open(device: Option<&str>, default: bool, record: bool) -> Result<Stream, String> {
        let api = api()?;
        let spec = SampleSpec {
            format: SAMPLE_FLOAT32LE,
            rate: SAMPLE_RATE,
            channels: CHANNELS as u8,
        };
        let frame_bytes = (CHANNELS * 4) as u32;
        let attr = if record {
            // The server hands over 10 ms at a time.
            BufferAttr {
                maxlength: u32::MAX,
                tlength: u32::MAX,
                prebuf: u32::MAX,
                minreq: u32::MAX,
                fragsize: FRAME as u32 * frame_bytes,
            }
        } else {
            BufferAttr {
                maxlength: u32::MAX,
                tlength: SAMPLE_RATE * SERVER_PLAYBACK_MS / 1000 * frame_bytes,
                prebuf: u32::MAX,
                minreq: u32::MAX,
                fragsize: u32::MAX,
            }
        };
        let device_c = device
            .map(|d| CString::new(d).map_err(|_| "a device name with a NUL".to_string()))
            .transpose()?;
        let mut code = 0;
        let simple = unsafe {
            (api.new)(
                std::ptr::null(),
                c"Queqiao".as_ptr(),
                if record {
                    DIRECTION_RECORD
                } else {
                    DIRECTION_PLAYBACK
                },
                device_c.as_ref().map_or(std::ptr::null(), |d| d.as_ptr()),
                if record {
                    c"capture".as_ptr()
                } else {
                    c"playback".as_ptr()
                },
                &spec,
                std::ptr::null(),
                &attr,
                &mut code,
            )
        };
        let name = device.unwrap_or(if record {
            "the default input"
        } else {
            "the default output"
        });
        if simple.is_null() {
            return Err(format!("{name}: {}", error_text(api, code)));
        }
        let shared = Arc::new(Shared {
            ring: Mutex::new(VecDeque::new()),
            stop: AtomicBool::new(false),
            failed: Mutex::new(None),
            server_frames: AtomicU32::new(0),
        });
        let (done, ended) = mpsc::channel();
        let simple = Simple(simple);
        let thread_shared = shared.clone();
        std::thread::Builder::new()
            .name("queqiao-pulse".into())
            .spawn(move || {
                let simple = simple;
                if record {
                    record_loop(api, &simple, &thread_shared);
                } else {
                    playback_loop(api, &simple, &thread_shared);
                }
                unsafe { (api.free)(simple.0) };
                drop(done);
            })
            .map_err(|e| e.to_string())?;
        Ok(Stream {
            name: if name == "@DEFAULT_MONITOR@" {
                "the default output".into()
            } else {
                name.to_string()
            },
            default,
            record,
            follows: None,
            shared,
            ended: Some(ended),
        })
    }

    fn failure(&self) -> Result<(), String> {
        match self
            .shared
            .failed
            .lock()
            .ok()
            .and_then(|failed| failed.clone())
        {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    /// What came since the last call (interleaved stereo), at once.
    pub fn read(&self, out: &mut Vec<f32>) -> Result<(), String> {
        out.clear();
        if !self.record {
            return Err("not a capture stream".into());
        }
        self.failure()?;
        if self
            .follows
            .is_some_and(|at| at != MUTE_GENERATION.load(Ordering::Relaxed))
        {
            return Err("the sound moved (this PC's speakers muted or back)".into());
        }
        if let Ok(mut ring) = self.shared.ring.lock() {
            out.extend(ring.drain(..));
        }
        Ok(())
    }

    /// Frames queued and not played yet (here and in the server).
    pub fn padding(&self) -> Result<u32, String> {
        self.failure()?;
        let here = self
            .shared
            .ring
            .lock()
            .map_or(0, |ring| ring.len() / CHANNELS) as u32;
        Ok(here + self.shared.server_frames.load(Ordering::Relaxed))
    }

    /// Queues as much of `samples` as fits in the 100 ms buffer, at once.
    pub fn write(&self, samples: &[f32]) -> Result<(), String> {
        if self.record {
            return Err("not a render stream".into());
        }
        let free = BUFFER_FRAMES.saturating_sub(self.padding()?) as usize;
        let frames = (samples.len() / CHANNELS).min(free);
        if let Ok(mut ring) = self.shared.ring.lock() {
            ring.extend(&samples[..frames * CHANNELS]);
        }
        Ok(())
    }

    /// Opened on the default device (the server moves such a stream when the default changes).
    pub fn is_default(&self) -> bool {
        self.default
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        // A read ends within 10 ms while sound (or silence) flows; the thread is left to end by itself otherwise.
        if let Some(ended) = self.ended.take() {
            let _ = ended.recv_timeout(Duration::from_millis(300));
        }
    }
}

fn fail(shared: &Shared, error: String) {
    if let Ok(mut failed) = shared.failed.lock() {
        *failed = Some(error);
    }
}

fn record_loop(api: &Api, simple: &Simple, shared: &Shared) {
    let mut buffer = vec![0f32; FRAME * CHANNELS];
    while !shared.stop.load(Ordering::Relaxed) {
        let mut code = 0;
        let bytes = buffer.len() * 4;
        let result = unsafe { (api.read)(simple.0, buffer.as_mut_ptr().cast(), bytes, &mut code) };
        if result < 0 {
            fail(shared, error_text(api, code));
            return;
        }
        if let Ok(mut ring) = shared.ring.lock() {
            ring.extend(&buffer);
            let extra = ring.len().saturating_sub(MOST_KEPT);
            ring.drain(..extra);
        }
    }
}

fn playback_loop(api: &Api, simple: &Simple, shared: &Shared) {
    let mut chunk = Vec::with_capacity(FRAME * CHANNELS);
    while !shared.stop.load(Ordering::Relaxed) {
        let mut code = 0;
        let latency = unsafe { (api.latency)(simple.0, &mut code) };
        if latency != u64::MAX {
            let frames = latency * u64::from(SAMPLE_RATE) / 1_000_000;
            shared
                .server_frames
                .store(frames.min(u64::from(u32::MAX)) as u32, Ordering::Relaxed);
        }
        chunk.clear();
        if let Ok(mut ring) = shared.ring.lock() {
            let take = ring.len().min(FRAME * CHANNELS);
            chunk.extend(ring.drain(..take));
        }
        if chunk.is_empty() {
            std::thread::sleep(Duration::from_millis(2));
            continue;
        }
        let result =
            unsafe { (api.write)(simple.0, chunk.as_ptr().cast(), chunk.len() * 4, &mut code) };
        if result < 0 {
            fail(shared, error_text(api, code));
            return;
        }
    }
}

/// Where the sound goes while this PC's speakers are muted: a null sink of PulseAudio's own.
const MUTED_SINK: &str = "queqiao_muted";

/// The muted output: its sink, the default output before, the null sink's module, and whether the sink's own mute
/// switch was on already.
struct Muted {
    sink: String,
    default: String,
    module: String,
    switched: bool,
}

static MUTED: Mutex<Option<Muted>> = Mutex::new(None);
/// Changes each time the sound moves (captures of an output open again).
static MUTE_GENERATION: AtomicU32 = AtomicU32::new(0);

/// Mutes or unmutes an output's speakers (`device`: a sink by name or part of it; None: the default), as Windows
/// does: silent here, still captured. Returns whether it was muted before.
pub fn set_mute(device: Option<&str>, mute: bool) -> Result<bool, String> {
    let mut muted = MUTED
        .lock()
        .map_err(|_| "the mute state is poisoned".to_string())?;
    if !mute {
        let Some(state) = muted.take() else {
            return Ok(false);
        };
        let moved = move_inputs(MUTED_SINK, &state.sink);
        let _ = pactl(&["set-default-sink", &state.default]);
        let _ = pactl(&["unload-module", &state.module]);
        MUTE_GENERATION.fetch_add(1, Ordering::Relaxed);
        moved?;
        return Ok(true);
    }
    if muted.is_some() {
        return Ok(true);
    }
    let default = default_sink()?;
    let sink = match device {
        Some(wanted) => find("sinks", wanted)?,
        None => default.clone(),
    };
    // Its own switch on already (the person's mute, or one Queqiao left): routed all the same, so that the sound still
    // comes to the viewer (a monitor follows its sink's mute: silence); the switch stays as it is. Before 2026-12-08
    // nothing was done, and the viewer heard nothing.
    let switched =
        pactl(&["get-sink-mute", &sink]).is_ok_and(|state| state.trim().ends_with("yes"));
    let module = pactl(&[
        "load-module",
        "module-null-sink",
        &format!("sink_name={MUTED_SINK}"),
        "sink_properties=device.description=Queqiao-speakers-muted",
    ])?
    .trim()
    .to_string();
    let moved = move_inputs(&sink, MUTED_SINK);
    if sink == default {
        let _ = pactl(&["set-default-sink", MUTED_SINK]);
    }
    *muted = Some(Muted {
        sink,
        default,
        module,
        switched,
    });
    MUTE_GENERATION.fetch_add(1, Ordering::Relaxed);
    moved.map(|()| switched)
}

/// Ends a session's mute: the output back to `muted`, how it was before the session muted it. The routing is undone;
/// back to unmuted, the sink's own switch goes off too when it was on: a mute Queqiao left before ([`leave_muted`]),
/// which the session counted as its own (the person's own mute is put back as muted).
pub fn restore_mute(device: Option<&str>, muted: bool) -> Result<(), String> {
    let switched = MUTED
        .lock()
        .map_err(|_| "the mute state is poisoned".to_string())?
        .as_ref()
        .map(|state| state.switched);
    match (switched, muted) {
        (Some(switched), _) => {
            let sink = output_key(device)?;
            set_mute(device, false)?;
            if switched && !muted {
                pactl(&["set-sink-mute", &sink, "0"])?;
            }
            Ok(())
        }
        // No routing (another session's end undid it): the switch alone.
        (None, false) => pactl(&["set-sink-mute", &output_key(device)?, "0"]).map(|_| ()),
        (None, true) => Ok(()),
    }
}

/// Which output `device` is (the default one with None), the same in every session: its sink's name (while a
/// session's mute routes the sound away, the sink it muted).
pub fn output_key(device: Option<&str>) -> Result<String, String> {
    let routed = MUTED
        .lock()
        .map_err(|_| "the mute state is poisoned".to_string())?
        .as_ref()
        .map(|state| state.sink.clone());
    match (routed, device) {
        (Some(sink), None) => Ok(sink),
        (_, Some(wanted)) => find("sinks", wanted),
        (None, None) => default_sink(),
    }
}

/// Ends a session's mute but leaves the speakers muted the person's own way (`set-sink-mute`, which their volume
/// control undoes): while muted from a session the sound only went to a null sink, for its capture, and that sink,
/// the moved streams and the changed default output must not outlive the session. The real sink is muted first, so
/// nothing is heard while the streams move back.
pub fn leave_muted(device: Option<&str>) -> Result<(), String> {
    let muted = pactl(&["set-sink-mute", &output_key(device)?, "1"]).map(|_| ());
    set_mute(device, false)?;
    muted
}

/// The default output's name (`pactl info`: every PulseAudio and PipeWire version has it).
fn default_sink() -> Result<String, String> {
    default_of("Default Sink: ").ok_or_else(|| "no default output".to_string())
}

/// The default microphone's name (a source; `pactl info`, as the default output).
fn default_source() -> Option<String> {
    default_of("Default Source: ")
}

fn default_of(label: &str) -> Option<String> {
    pactl(&["info"])
        .ok()?
        .lines()
        .find_map(|line| line.strip_prefix(label))
        .map(|name| name.trim().to_string())
        .filter(|name| !name.is_empty())
}

/// Makes the source named like `name` (the virtual microphone, the monitor of our null sink) the default microphone;
/// returns what it changed (one role, 0). PulseAudio moves the recording streams that follow the default along with it.
pub fn make_default_microphone(name: &str) -> Result<DefaultMicrophone, String> {
    let ours = find("sources", name)?;
    let before = default_source();
    let mut made = DefaultMicrophone {
        ours: ours.clone(),
        before: Vec::new(),
    };
    if before.as_deref() == Some(ours.as_str()) {
        return Ok(made);
    }
    pactl(&["set-default-source", &ours])?;
    made.before.extend(before.map(|before| (0, before)));
    Ok(made)
}

/// Puts the default microphone back as it was before [`make_default_microphone`], if ours is still the default (one
/// the person chose since stays); returns how many roles went back (0 or 1).
pub fn put_back_default_microphone(made: &DefaultMicrophone) -> Result<usize, String> {
    let Some((_, before)) = made.before.first() else {
        return Ok(0);
    };
    if default_source().as_deref() != Some(made.ours.as_str()) {
        return Ok(0);
    }
    pactl(&["set-default-source", before]).map(|_| 1)
}

/// The programs recording now, other than this one (`pactl list source-outputs`, paused ones aside): on the source
/// named like `ours`, and on another microphone. Recordings of an output's monitor (what the speakers play, as
/// screen recorders take it) are no microphone and not counted.
pub fn microphone_users(ours: &str) -> Result<MicrophoneUsers, String> {
    let sources = parse_sources(&pactl(&["list", "sources"])?);
    let outputs = parse_source_outputs(&pactl(&["list", "source-outputs"])?);
    Ok(sort_microphone_users(
        &sources,
        &outputs,
        ours,
        std::process::id(),
    ))
}

/// A source of `pactl list sources`: its index, name and description.
#[derive(Debug, PartialEq)]
struct Source {
    index: u32,
    name: String,
    description: String,
}

/// A recording stream of `pactl list source-outputs`: the source's index, whether it is paused, and the program's
/// name and process.
#[derive(Debug, Default, PartialEq)]
struct SourceOutput {
    source: u32,
    corked: bool,
    program: String,
    binary: String,
    pid: u32,
}

/// `pactl list` blocks: a line without a tab ("Source #3") starts one; its lines are "\tLabel: value", and in
/// Properties "\t\tkey = \"value\"".
fn blocks(text: &str, starts: &str) -> Vec<Vec<(String, String)>> {
    let mut found: Vec<Vec<(String, String)>> = Vec::new();
    for line in text.lines() {
        if let Some(index) = line.strip_prefix(starts) {
            found.push(vec![("#".to_string(), index.trim().to_string())]);
            continue;
        }
        let Some(block) = found.last_mut() else {
            continue;
        };
        let line = line.trim();
        let pair = line
            .split_once(" = ")
            .map(|(key, value)| (key, value.trim_matches('"')))
            .or_else(|| line.split_once(": "))
            .or_else(|| line.strip_suffix(':').map(|label| (label, "")));
        if let Some((key, value)) = pair {
            block.push((key.trim().to_string(), value.to_string()));
        }
    }
    found
}

fn field<'a>(block: &'a [(String, String)], key: &str) -> Option<&'a str> {
    block
        .iter()
        .find(|(name, _)| name == key)
        .map(|(_, value)| value.as_str())
}

fn parse_sources(text: &str) -> Vec<Source> {
    blocks(text, "Source #")
        .iter()
        .filter_map(|block| {
            Some(Source {
                index: field(block, "#")?.parse().ok()?,
                name: field(block, "Name")?.to_string(),
                description: field(block, "Description").unwrap_or_default().to_string(),
            })
        })
        .collect()
}

fn parse_source_outputs(text: &str) -> Vec<SourceOutput> {
    blocks(text, "Source Output #")
        .iter()
        .filter_map(|block| {
            Some(SourceOutput {
                source: field(block, "Source")?.parse().ok()?,
                corked: field(block, "Corked") == Some("yes"),
                program: field(block, "application.name")
                    .unwrap_or_default()
                    .to_string(),
                binary: field(block, "application.process.binary")
                    .unwrap_or_default()
                    .to_string(),
                pid: field(block, "application.process.id")
                    .and_then(|pid| pid.parse().ok())
                    .unwrap_or(0),
            })
        })
        .collect()
}

fn sort_microphone_users(
    sources: &[Source],
    outputs: &[SourceOutput],
    ours: &str,
    own: u32,
) -> MicrophoneUsers {
    let ours = ours.to_lowercase();
    let mut users = MicrophoneUsers::default();
    for output in outputs {
        if output.corked || (output.pid != 0 && output.pid == own) {
            continue;
        }
        let Some(source) = sources.iter().find(|source| source.index == output.source) else {
            continue;
        };
        let program = [&output.program, &output.binary]
            .into_iter()
            .find(|name| !name.is_empty())
            .cloned()
            .unwrap_or_else(|| format!("process {}", output.pid));
        if source.name.to_lowercase().contains(&ours) {
            users.listening.push(program);
        } else if !source.name.ends_with(".monitor") {
            let shown = if source.description.is_empty() {
                &source.name
            } else {
                &source.description
            };
            users.elsewhere.push((program, shown.clone()));
        }
    }
    users
}

/// Moves every stream playing into sink `from` to sink `to`.
fn move_inputs(from: &str, to: &str) -> Result<(), String> {
    let index = pactl(&["list", "short", "sinks"])?
        .lines()
        .find(|line| line.split('\t').nth(1) == Some(from))
        .and_then(|line| line.split('\t').next().map(str::to_string))
        .ok_or_else(|| format!("no output {from}"))?;
    for line in pactl(&["list", "short", "sink-inputs"])?.lines() {
        let mut fields = line.split('\t');
        if let (Some(input), Some(sink)) = (fields.next(), fields.next())
            && sink == index
        {
            pactl(&["move-sink-input", input, to])?;
        }
    }
    Ok(())
}

/// The outputs (sinks), by name.
pub fn render_devices() -> Vec<String> {
    list("sinks", |_| true)
}

/// The sink or source (`kind`: "sinks", "sources") named `wanted`, or the first whose name holds it (case aside), as
/// Windows finds a device by part of its name.
fn find(kind: &str, wanted: &str) -> Result<String, String> {
    let names = list(kind, |_| true);
    let lower = wanted.to_lowercase();
    names
        .iter()
        .find(|name| *name == wanted)
        .or_else(|| {
            names
                .iter()
                .find(|name| name.to_lowercase().contains(&lower))
        })
        .cloned()
        .ok_or_else(|| format!("no active sound device named like \"{wanted}\""))
}

fn list(kind: &str, keep: impl Fn(&str) -> bool) -> Vec<String> {
    pactl(&["list", "short", kind])
        .map(|text| {
            text.lines()
                .filter_map(|line| line.split('\t').nth(1))
                .filter(|name| keep(name))
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// The sink the viewer's microphone is played into; programs here take its monitor as their microphone.
const MICROPHONE_SINK: &str = "queqiao_microphone";

/// A virtual cable on this PC (as Windows' pairs of an installed cable's speaker and microphone): a null sink of
/// PulseAudio's own, made the first time it is needed (nothing is installed) and named "Queqiao microphone"; what is
/// played into it comes out of its monitor, which programs can use as their microphone.
pub fn virtual_microphone() -> Option<VirtualMicrophone> {
    if !render_devices().iter().any(|name| name == MICROPHONE_SINK) {
        pactl(&[
            "load-module",
            "module-null-sink",
            &format!("sink_name={MICROPHONE_SINK}"),
            "sink_properties=device.description=Queqiao-microphone",
        ])
        .ok()?;
    }
    render_devices()
        .iter()
        .any(|name| name == MICROPHONE_SINK)
        .then(|| VirtualMicrophone {
            speaker: MICROPHONE_SINK.to_string(),
            microphone: format!("{MICROPHONE_SINK}.monitor"),
        })
}

/// Runs pactl, its words in English whatever the language here (the answers are read by their labels: "Default
/// Sink:", "Source:", "Mute: yes").
fn pactl(args: &[&str]) -> Result<String, String> {
    let output = Command::new("pactl")
        .args(args)
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .output()
        .map_err(|error| format!("pactl: {error}"))?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    } else {
        Err(format!(
            "pactl {}: {}",
            args.first().unwrap_or(&""),
            String::from_utf8_lossy(&output.stderr).trim()
        ))
    }
}

#[cfg(test)]
mod microphone_use_tests {
    use super::{Source, SourceOutput, parse_source_outputs, parse_sources, sort_microphone_users};

    /// As pactl 13 (Ubuntu 20.04) and pipewire-pulse print them, with LC_ALL=C.
    const SOURCES: &str = "Source #0
\tState: SUSPENDED
\tName: alsa_output.pci-0000_00_1f.3.analog-stereo.monitor
\tDescription: Monitor of Built-in Audio Analog Stereo
\tDriver: module-alsa-card.c
Source #1
\tState: RUNNING
\tName: alsa_input.pci-0000_00_1f.3.analog-stereo
\tDescription: Built-in Audio Analog Stereo
\tProperties:
\t\tdevice.description = \"Built-in Audio Analog Stereo\"
Source #7
\tState: RUNNING
\tName: queqiao_microphone.monitor
\tDescription: Monitor of Queqiao microphone
";

    const OUTPUTS: &str = "Source Output #11
\tDriver: protocol-native.c
\tOwner Module: 9
\tClient: 30
\tSource: 1
\tCorked: no
\tProperties:
\t\tmedia.name = \"Recording\"
\t\tapplication.name = \"Zoom\"
\t\tapplication.process.id = \"4100\"
\t\tapplication.process.binary = \"zoom\"
Source Output #12
\tSource: 7
\tCorked: no
\tProperties:
\t\tapplication.process.id = \"4200\"
\t\tapplication.process.binary = \"audacity\"
Source Output #13
\tSource: 1
\tCorked: yes
\tProperties:
\t\tapplication.name = \"Paused recorder\"
Source Output #14
\tSource: 0
\tCorked: no
\tProperties:
\t\tapplication.name = \"OBS\"
Source Output #15
\tSource: 7
\tCorked: no
\tProperties:
\t\tapplication.name = \"queqiao-agent\"
\t\tapplication.process.id = \"999\"
";

    #[test]
    fn pactl_lists_are_read() {
        let sources = parse_sources(SOURCES);
        assert_eq!(sources.len(), 3);
        assert_eq!(
            sources[1],
            Source {
                index: 1,
                name: "alsa_input.pci-0000_00_1f.3.analog-stereo".into(),
                description: "Built-in Audio Analog Stereo".into(),
            }
        );
        let outputs = parse_source_outputs(OUTPUTS);
        assert_eq!(outputs.len(), 5);
        assert_eq!(
            outputs[0],
            SourceOutput {
                source: 1,
                corked: false,
                program: "Zoom".into(),
                binary: "zoom".into(),
                pid: 4100,
            }
        );
        assert!(outputs[2].corked);
    }

    /// On ours: by the program's name, else its file's; elsewhere: with the microphone's description. Paused
    /// streams, monitors of outputs and this program's own streams are not counted.
    #[test]
    fn recordings_are_sorted_by_microphone() {
        let users = sort_microphone_users(
            &parse_sources(SOURCES),
            &parse_source_outputs(OUTPUTS),
            "queqiao_microphone.monitor",
            999,
        );
        assert_eq!(users.listening, vec!["audacity"]);
        assert_eq!(
            users.elsewhere,
            vec![(
                "Zoom".to_string(),
                "Built-in Audio Analog Stereo".to_string()
            )]
        );
    }
}
