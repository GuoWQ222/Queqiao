//! Sound for a session.
//!
//! - [`Capture`] (controlled PC): what its speakers play, through WASAPI loopback, as Opus packets of 10 ms. The
//!   Windows audio engine converts to 48 kHz stereo float; digital silence is not sent, and the packets' times
//!   follow the wall clock across silences, so the player knows a gap from a loss.
//! - [`Player`] (controlling PC): decodes and plays through WASAPI with about 30 ms queued at the device; a lost
//!   packet is concealed by Opus, a late one dropped, and the queue is cut when it grows past 200 ms.
//! - [`Tone`]: a test tone into a render device (tests capture it again from a virtual device, so nothing is
//!   heard on real speakers).
//! - The viewer's microphone beyond playing it into a [`VirtualMicrophone`] (microphone_use.rs): the virtual
//!   microphone as the default microphone for the session ([`make_default_microphone`]), and who records
//!   ([`MicrophoneWatch`]).
//!
//! Each runs on its own thread with its own COM apartment.
//!
//! The devices: WASAPI on Windows (wasapi.rs), PulseAudio on Linux (pulse.rs, docs/LINUX.md), CoreAudio on macOS
//! (coreaudio.rs, its system sound through ScreenCaptureKit in sck_sound.rs), all used as `device` with the same calls.

#[cfg(target_os = "macos")]
mod coreaudio;
mod microphone_use;
mod opus;
#[cfg(target_os = "linux")]
mod pulse;
#[cfg(any(target_os = "macos", test))]
mod ring;
#[cfg(target_os = "macos")]
mod sck_sound;
#[cfg(windows)]
mod wasapi;
#[cfg(target_os = "macos")]
use coreaudio as device;
#[cfg(target_os = "linux")]
use pulse as device;
#[cfg(windows)]
use wasapi as device;

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

#[cfg(target_os = "macos")]
pub use coreaudio::{
    MICROPHONE_FEED_UID, MICROPHONE_NAME, MICROPHONE_SETTINGS, MICROPHONE_UID, SoundRound,
    mac_default_output, mac_sound_round,
};
pub use device::{
    leave_muted, make_default_microphone, microphone_users, output_key,
    put_back_default_microphone, render_devices, restore_mute, set_mute,
};
pub use microphone_use::{DefaultMicrophone, MicrophoneUsers, MicrophoneWatch};
#[cfg(target_os = "macos")]
pub use sck_sound::SoundCounts;

pub const SAMPLE_RATE: u32 = 48_000;
pub const CHANNELS: usize = 2;
/// Samples per channel in one packet: 10 ms.
pub const FRAME: usize = 480;
/// Opus bitrate for desktop sound (music, games, calls): clear stereo.
const BITRATE: i32 = 128_000;
/// The frequency of the test tone: exactly bin 10 of a 480-sample frame, so the check is exact.
pub const TEST_TONE_HZ: f32 = 1000.0;

/// The start of the error when the system refuses this program the recording though the device and the format are
/// fine, other programs recording there meanwhile. Seen on a laptop whose Kaspersky Endpoint Security (host intrusion
/// prevention, its protection of audio devices) let only the programs it trusts record anything, loopback included:
/// every other one was refused at IAudioClient::Initialize with E_INVALIDARG, whatever the format, flags or account
/// (SYSTEM too). [`Capture::refused`] tells it; the session names the security software to the viewer.
pub const RECORDING_REFUSED: &str = "recording refused";

/// Whether the HRESULT of opening a recording stream (loopback or microphone) means that the system refused it to this
/// program (E_INVALIDARG, E_ACCESSDENIED) rather than a device or format it does not have.
pub fn refused_code(hresult: u32) -> bool {
    matches!(hresult, 0x8007_0057 | 0x8007_0005)
}

/// Captures the controlled PC's sound and hands each Opus packet to `send(packet, time in 48 kHz samples)`.
pub struct Capture {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    stats: Arc<Mutex<CaptureStats>>,
    notes: Receiver<String>,
    refused: Arc<AtomicBool>,
}

#[derive(Clone, Debug, Default)]
pub struct CaptureStats {
    pub device: String,
    pub packets: u64,
    pub bytes: u64,
    /// 10 ms frames left out because they were digital silence.
    pub silent: u64,
}

/// Where captured sound comes from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    /// What a render device plays (part of its name; None: the default speakers, followed when that changes).
    Loopback(Option<String>),
    /// A microphone (part of its name; None: the default one, followed).
    Microphone(Option<String>),
    /// The test tone (TEST_TONE_HZ), for tests.
    Tone,
}

impl Capture {
    /// `device`: part of a render device's name, or None for the default speakers or headphones (followed when
    /// the default changes).
    pub fn start(device: Option<String>, send: Box<dyn FnMut(Vec<u8>, u64) + Send>) -> Capture {
        Self::from_source(Source::Loopback(device), send)
    }

    /// Sound from `source`, as Opus packets to `send`.
    pub fn from_source(source: Source, send: Box<dyn FnMut(Vec<u8>, u64) + Send>) -> Capture {
        let stop = Arc::new(AtomicBool::new(false));
        let stats = Arc::new(Mutex::new(CaptureStats::default()));
        let refused = Arc::new(AtomicBool::new(false));
        let (note_sender, notes) = mpsc::channel();
        let thread = {
            let (stop, stats, refused) = (stop.clone(), stats.clone(), refused.clone());
            std::thread::Builder::new()
                .name("queqiao-sound-capture".into())
                .spawn(move || capture_thread(source, send, &stop, &stats, &note_sender, &refused))
                .ok()
        };
        Capture {
            stop,
            thread,
            stats,
            notes,
            refused,
        }
    }

    /// The system refuses this program the recording now (its last try failed with [`RECORDING_REFUSED`]): in
    /// practice security software that lets only the programs it trusts record. Clears once a stream opens.
    pub fn refused(&self) -> bool {
        self.refused.load(Ordering::Relaxed)
    }

    pub fn stats(&self) -> CaptureStats {
        self.stats
            .lock()
            .map(|stats| stats.clone())
            .unwrap_or_default()
    }

    /// Things worth a report line (device opened, lost, errors).
    pub fn notes(&self) -> Vec<String> {
        self.notes.try_iter().collect()
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn capture_thread(
    source: Source,
    mut send: Box<dyn FnMut(Vec<u8>, u64) + Send>,
    stop: &AtomicBool,
    stats: &Mutex<CaptureStats>,
    notes: &Sender<String>,
    refused: &AtomicBool,
) {
    let device = match &source {
        Source::Loopback(device) | Source::Microphone(device) => device.clone(),
        Source::Tone => None,
    };
    let _com = device::Com::init();
    let mut encoder = match opus::Encoder::new(BITRATE) {
        Ok(encoder) => encoder,
        Err(error) => {
            let _ = notes.send(format!("sound: no encoder ({error})"));
            return;
        }
    };
    let started = Instant::now();
    // Stream time in 48 kHz samples, kept on the wall clock across silences.
    let mut position = 0u64;
    let mut pending: Vec<f32> = Vec::new();
    let mut fresh: Vec<f32> = Vec::new();
    if source == Source::Tone {
        tone_source(&mut encoder, &mut send, stop, stats, notes);
        return;
    }
    // The last reason a stream did not open and how many tries it has failed: said when it changes, not every 2 s (a
    // session on a PC whose security software refused it had 140 lines of the same).
    let mut last_error: Option<String> = None;
    let mut tries = 0u32;
    while !stop.load(Ordering::Relaxed) {
        let opened = match &source {
            Source::Microphone(_) => device::Stream::microphone(device.as_deref()),
            _ => device::Stream::loopback(device.as_deref()),
        };
        let stream = match opened {
            Ok(stream) => stream,
            Err(error) => {
                refused.store(error.starts_with(RECORDING_REFUSED), Ordering::Relaxed);
                if last_error.as_deref() != Some(error.as_str()) {
                    let _ = notes.send(format!(
                        "sound: not captured ({error}); trying again every 2 s"
                    ));
                    last_error = Some(error);
                }
                tries += 1;
                sleep_unless(stop, Duration::from_secs(2));
                continue;
            }
        };
        refused.store(false, Ordering::Relaxed);
        if tries > 0 {
            let _ = notes.send(format!("sound: captured after {tries} tries"));
            tries = 0;
            last_error = None;
        }
        let _ = notes.send(format!("sound from: {}", stream.name));
        if let Ok(mut stats) = stats.lock() {
            stats.device = stream.name.clone();
        }
        let mut default_checked = Instant::now();
        pending.clear();
        loop {
            if stop.load(Ordering::Relaxed) {
                return;
            }
            if let Err(error) = stream.read(&mut fresh) {
                let _ = notes.send(format!("sound: device lost ({error}); opening again"));
                break;
            }
            if fresh.is_empty() {
                // Follow the default device (headphones plugged in, another output chosen).
                if device.is_none() && default_checked.elapsed() > Duration::from_secs(2) {
                    default_checked = Instant::now();
                    if !stream.is_default() {
                        let _ = notes.send("sound: the default device changed".to_string());
                        break;
                    }
                }
                std::thread::sleep(Duration::from_millis(3));
                continue;
            }
            // WASAPI delivers nothing while nothing plays: after such a gap, the stream time jumps to now.
            let wall = started.elapsed().as_micros() as u64 * u64::from(SAMPLE_RATE) / 1_000_000;
            if pending.is_empty() && wall > position + 4 * FRAME as u64 {
                position = wall - wall % FRAME as u64;
            }
            pending.extend_from_slice(&fresh);
            while pending.len() >= FRAME * CHANNELS {
                let frame: Vec<f32> = pending.drain(..FRAME * CHANNELS).collect();
                if frame.iter().all(|sample| *sample == 0.0) {
                    if let Ok(mut stats) = stats.lock() {
                        stats.silent += 1;
                    }
                } else {
                    match encoder.encode(&frame) {
                        Ok(packet) => {
                            if let Ok(mut stats) = stats.lock() {
                                stats.packets += 1;
                                stats.bytes += packet.len() as u64;
                            }
                            send(packet, position);
                        }
                        Err(error) => {
                            let _ = notes.send(format!("sound: encoding failed ({error})"));
                        }
                    }
                }
                position += FRAME as u64;
            }
        }
    }
}

/// The test tone as the sound source: 10 ms frames on the wall clock, encoded and sent.
fn tone_source(
    encoder: &mut opus::Encoder,
    send: &mut Box<dyn FnMut(Vec<u8>, u64) + Send>,
    stop: &AtomicBool,
    stats: &Mutex<CaptureStats>,
    notes: &Sender<String>,
) {
    let _ = notes.send(format!("sound from: a {TEST_TONE_HZ} Hz test tone"));
    if let Ok(mut stats) = stats.lock() {
        stats.device = "test tone".into();
    }
    let step = 2.0 * std::f32::consts::PI * TEST_TONE_HZ / SAMPLE_RATE as f32;
    let started = Instant::now();
    let mut position = 0u64;
    while !stop.load(Ordering::Relaxed) {
        let due = Duration::from_micros(position * 1_000_000 / u64::from(SAMPLE_RATE));
        if started.elapsed() < due {
            std::thread::sleep(Duration::from_millis(2));
            continue;
        }
        let mut frame = Vec::with_capacity(FRAME * CHANNELS);
        for at in 0..FRAME as u64 {
            let value = 0.25 * ((position + at) as f32 * step).sin();
            frame.extend([value; CHANNELS]);
        }
        if let Ok(packet) = encoder.encode(&frame) {
            if let Ok(mut stats) = stats.lock() {
                stats.packets += 1;
                stats.bytes += packet.len() as u64;
            }
            send(packet, position);
        }
        position += FRAME as u64;
    }
}

/// A virtual cable on this PC: what is played into `speaker` comes out of `microphone`, which programs can use as
/// their microphone. VB-Audio's VB-CABLE (its speaker "CABLE Input", or "Speakers (VB-Audio Virtual Cable)" in the
/// display language, its microphone "CABLE Output"), VoiceMeeter's, or Virtual Audio Cable's. Not Steam Streaming
/// Microphone: measured 2026-11-22, what is played into its speaker comes out of its microphone at another rate and in
/// another sample format (a 1 kHz tone as 450 Hz noise), as Steam feeds it its own way. Queqiao's Windows installer
/// puts VB-CABLE in where none of these is (since 2026-12-08; its licence allows its package in an installer:
/// queqiao-setup's virtual_cable.rs, which looks for these same pairs).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VirtualMicrophone {
    pub speaker: String,
    pub microphone: String,
}

#[cfg(windows)]
pub fn virtual_microphone() -> Option<VirtualMicrophone> {
    pair_virtual_microphone(&device::render_devices(), &device::capture_devices())
}

/// Linux: PulseAudio's own null sink, made when first needed (pulse.rs). macOS: Queqiao's own virtual microphone
/// driver when installed (coreaudio.rs, drivers/queqiao-mac-mic).
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub fn virtual_microphone() -> Option<VirtualMicrophone> {
    device::virtual_microphone()
}

#[cfg_attr(not(windows), allow(dead_code))]
fn pair_virtual_microphone(
    speakers: &[String],
    microphones: &[String],
) -> Option<VirtualMicrophone> {
    let has = |name: &str, part: &str| name.to_lowercase().contains(&part.to_lowercase());
    // (speaker names, microphone name), first match wins; among speakers, an ordinary one before VB-CABLE's
    // 16-channel one.
    let pairs: [(&[&str], &str); 3] = [
        (&["CABLE Input", "VB-Audio Virtual Cable"], "CABLE Output"),
        (&["VoiceMeeter Input"], "VoiceMeeter Output"),
        (&["Virtual Audio Cable"], "Virtual Audio Cable"),
    ];
    pairs.iter().find_map(|(speaker_parts, microphone_part)| {
        let speaker = speakers
            .iter()
            .filter(|name| speaker_parts.iter().any(|part| has(name, part)))
            // "CABLE In 16 Ch" in the device list, "CABLE In 16ch" as an endpoint.
            .min_by_key(|name| name.to_lowercase().replace(' ', "").contains("16ch"))?;
        let microphone = microphones.iter().find(|name| has(name, microphone_part))?;
        Some(VirtualMicrophone {
            speaker: speaker.clone(),
            microphone: microphone.clone(),
        })
    })
}

/// What a microphone hears for `duration` (48 kHz, interleaved stereo), for checks.
pub fn record(microphone: &str, duration: Duration) -> Result<Vec<f32>, String> {
    let _com = device::Com::init();
    let stream = device::Stream::microphone(Some(microphone))?;
    let until = Instant::now() + duration;
    let (mut all, mut fresh) = (Vec::new(), Vec::new());
    while Instant::now() < until {
        stream.read(&mut fresh)?;
        all.extend_from_slice(&fresh);
        std::thread::sleep(Duration::from_millis(5));
    }
    Ok(all)
}

/// Listens to a microphone for `duration`: (10 ms frames with sound, frames that were mostly the test tone).
pub fn listen_for_tone(microphone: &str, duration: Duration) -> Result<(u32, u32), String> {
    let _com = device::Com::init();
    let stream = device::Stream::microphone(Some(microphone))?;
    let until = Instant::now() + duration;
    let (mut heard, mut tone) = (0u32, 0u32);
    let (mut pending, mut fresh) = (Vec::new(), Vec::new());
    while Instant::now() < until {
        stream.read(&mut fresh)?;
        pending.extend_from_slice(&fresh);
        while pending.len() >= FRAME * CHANNELS {
            let frame: Vec<f32> = pending.drain(..FRAME * CHANNELS).collect();
            let (sound, is_tone) = tone_check(&frame);
            heard += u32::from(sound);
            tone += u32::from(is_tone);
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    Ok((heard, tone))
}

fn sleep_unless(stop: &AtomicBool, duration: Duration) {
    let until = Instant::now() + duration;
    while !stop.load(Ordering::Relaxed) && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// What the person set for the sound played here: muted, and the volume in percent.
struct Level {
    muted: AtomicBool,
    volume: AtomicU8,
}

/// Plays the other PC's sound.
pub struct Player {
    packets: Sender<(Arc<[u8]>, u64)>,
    stop: Arc<AtomicBool>,
    level: Arc<Level>,
    thread: Option<JoinHandle<()>>,
    stats: Arc<Mutex<PlayerStats>>,
    notes: Receiver<String>,
}

#[derive(Clone, Debug, Default)]
pub struct PlayerStats {
    pub device: String,
    pub received: u64,
    pub bytes: u64,
    pub played: u64,
    /// Frames Opus made up for packets that did not arrive in time.
    pub concealed: u64,
    /// Packets that came after their time, or were cut to keep the delay short.
    pub dropped: u64,
    /// Times playing started again from packets that kept coming far behind (a stream that started again from an
    /// earlier time).
    pub started_again: u64,
    /// With the tone check on: frames with sound, and how many of them were mostly the test tone.
    pub loud_frames: u64,
    pub tone_frames: u64,
}

/// Frames kept queued at the device: the margin for network jitter.
const DEVICE_TARGET: u32 = 3 * FRAME as u32;
/// Silence written before sound starts (after a gap), so the device queue starts at its target.
const PREROLL: usize = 2 * FRAME;
/// A gap longer than this in the packet times is silence on the other side: playing resumes from the new time.
const RESYNC_GAP: u64 = 10 * FRAME as u64;
/// More than this waiting (200 ms): the oldest packets are dropped down to `CATCH_UP`.
const MAX_WAITING: u64 = 20 * FRAME as u64;
const CATCH_UP: u64 = 6 * FRAME as u64;
/// Packets this many in a row, each over `RESYNC_GAP` before the next frame to play, are a stream that started again
/// from an earlier time: playing starts again from them. Fewer, or nearer, are late packets: left out. A sender before
/// 2026-12-08 started its time again from 0 when its microphone was turned off and on, and str0m put the first packet
/// after such a pause a half cycle of the RTP time ahead: playing went on from that one and every later packet was
/// left out as late, the virtual microphone silent for the rest of the session.
const RESTART_AFTER: u32 = 3;

/// What becomes of a packet that arrives: kept to play, left out as late, or played from (all before it forgotten).
#[derive(Debug, PartialEq, Eq)]
enum Arrival {
    Keep,
    Late,
    StartAgain,
}

/// A packet of time `time` arriving, `next` the next frame to play (None: none played yet, or starting again), and
/// `behind` the packets far behind in a row so far.
fn arrival(next: Option<u64>, time: u64, behind: &mut u32) -> Arrival {
    match next {
        Some(next) if time < next => {
            if time.saturating_add(RESYNC_GAP) < next {
                *behind += 1;
                if *behind >= RESTART_AFTER {
                    *behind = 0;
                    return Arrival::StartAgain;
                }
            } else {
                *behind = 0;
            }
            Arrival::Late
        }
        _ => {
            *behind = 0;
            Arrival::Keep
        }
    }
}

impl Player {
    /// `device`: part of a render device's name, or None for the default. With `check_tone`, each decoded
    /// frame is checked for the test tone (see [`PlayerStats`]).
    pub fn start(device: Option<String>, check_tone: bool) -> Player {
        let (packets, incoming) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let level = Arc::new(Level {
            muted: AtomicBool::new(false),
            volume: AtomicU8::new(100),
        });
        let stats = Arc::new(Mutex::new(PlayerStats::default()));
        let (note_sender, notes) = mpsc::channel();
        let thread = {
            let (stop, level, stats) = (stop.clone(), level.clone(), stats.clone());
            std::thread::Builder::new()
                .name("queqiao-sound-play".into())
                .spawn(move || {
                    play_thread(
                        device,
                        check_tone,
                        &incoming,
                        &stop,
                        &level,
                        &stats,
                        &note_sender,
                    )
                })
                .ok()
        };
        Player {
            packets,
            stop,
            level,
            thread,
            stats,
            notes,
        }
    }

    pub fn push(&self, packet: Arc<[u8]>, time_48khz: u64) {
        let _ = self.packets.send((packet, time_48khz));
    }

    pub fn set_muted(&self, muted: bool) {
        self.level.muted.store(muted, Ordering::Relaxed);
    }

    /// The volume of the other PC's sound here, 0 to 100 percent (the control center's slider).
    pub fn set_volume(&self, percent: u8) {
        self.level.volume.store(percent.min(100), Ordering::Relaxed);
    }

    pub fn stats(&self) -> PlayerStats {
        self.stats
            .lock()
            .map(|stats| stats.clone())
            .unwrap_or_default()
    }

    pub fn notes(&self) -> Vec<String> {
        self.notes.try_iter().collect()
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn play_thread(
    device: Option<String>,
    check_tone: bool,
    incoming: &Receiver<(Arc<[u8]>, u64)>,
    stop: &AtomicBool,
    level: &Level,
    stats: &Mutex<PlayerStats>,
    notes: &Sender<String>,
) {
    let _com = device::Com::init();
    let mut decoder = match opus::Decoder::new() {
        Ok(decoder) => decoder,
        Err(error) => {
            let _ = notes.send(format!("sound: no decoder ({error})"));
            return;
        }
    };
    let mut waiting: BTreeMap<u64, Arc<[u8]>> = BTreeMap::new();
    let mut pcm = vec![0f32; FRAME * CHANNELS];
    // Packets far behind in a row (see `arrival`).
    let mut behind = 0u32;
    while !stop.load(Ordering::Relaxed) {
        let stream = match device::Stream::render(device.as_deref()) {
            Ok(stream) => stream,
            Err(error) => {
                let _ = notes.send(format!("sound: not played ({error}); trying again"));
                // Packets from before a speaker became available are no longer timely.
                waiting.clear();
                for _ in incoming.try_iter() {}
                sleep_unless(stop, Duration::from_secs(2));
                continue;
            }
        };
        let _ = notes.send(format!("sound to: {}", stream.name));
        if let Ok(mut stats) = stats.lock() {
            stats.device = stream.name.clone();
        }
        // Sound starts again from the first packet on a new device.
        let mut next: Option<u64> = None;
        #[cfg(windows)]
        let mut default_checked = Instant::now();
        'device: loop {
            if stop.load(Ordering::Relaxed) {
                return;
            }
            // A WASAPI client can remain valid after Windows chooses a different output.
            // A named device is intentional, including the agent's microphone injection.
            #[cfg(windows)]
            if device.is_none() && default_checked.elapsed() >= Duration::from_secs(1) {
                default_checked = Instant::now();
                if !stream.is_default() {
                    let _ = notes
                        .send("sound: Windows changed the default output; opening again".into());
                    break 'device;
                }
            }
            for (packet, time) in incoming.try_iter() {
                let arrived = arrival(next, time, &mut behind);
                if let Ok(mut stats) = stats.lock() {
                    stats.received += 1;
                    stats.bytes += packet.len() as u64;
                    match arrived {
                        Arrival::Late => stats.dropped += 1,
                        Arrival::StartAgain => stats.started_again += 1,
                        Arrival::Keep => {}
                    }
                }
                match arrived {
                    Arrival::Late => continue,
                    Arrival::StartAgain => {
                        waiting.clear();
                        next = None;
                    }
                    Arrival::Keep => {}
                }
                waiting.insert(time, packet);
            }
            // Keep the delay short: cut the oldest when too much waits.
            if let (Some(&first), Some(&last)) = (waiting.keys().next(), waiting.keys().next_back())
                && last - first > MAX_WAITING
            {
                let keep_from = last - CATCH_UP;
                let before = waiting.len();
                waiting.retain(|time, _| *time >= keep_from);
                if let Ok(mut stats) = stats.lock() {
                    stats.dropped += (before - waiting.len()) as u64;
                }
                next = Some(keep_from.max(next.unwrap_or(0)));
            }
            let queued = match stream.padding() {
                Ok(queued) => queued,
                Err(error) => {
                    let _ = notes.send(format!("sound: device lost ({error}); opening again"));
                    break 'device;
                }
            };
            let mut room = DEVICE_TARGET.saturating_sub(queued);
            while room >= FRAME as u32 {
                let Some(&first) = waiting.keys().next() else {
                    break;
                };
                let current = match next {
                    Some(current) if first <= current + RESYNC_GAP => current,
                    // The first sound, or sound again after a silence: start a little behind.
                    _ => {
                        if stream.write(&vec![0f32; PREROLL * CHANNELS]).is_err() {
                            break 'device;
                        }
                        room = room.saturating_sub(PREROLL as u32);
                        first
                    }
                };
                let decoded = match waiting.remove(&current) {
                    Some(packet) => decoder.decode(Some(&packet), &mut pcm),
                    None => {
                        if let Ok(mut stats) = stats.lock() {
                            stats.concealed += 1;
                        }
                        decoder.decode(None, &mut pcm)
                    }
                };
                if decoded.is_err() {
                    pcm.fill(0.0);
                }
                if check_tone {
                    let (loud, tone) = tone_check(&pcm);
                    if let Ok(mut stats) = stats.lock() {
                        stats.loud_frames += u64::from(loud);
                        stats.tone_frames += u64::from(tone);
                    }
                }
                let volume = level.volume.load(Ordering::Relaxed);
                if level.muted.load(Ordering::Relaxed) || volume == 0 {
                    pcm.fill(0.0);
                } else if volume < 100 {
                    // The slider follows hearing, not amplitude: its square.
                    let gain = (f32::from(volume) / 100.0).powi(2);
                    pcm.iter_mut().for_each(|sample| *sample *= gain);
                }
                if stream.write(&pcm).is_err() {
                    break 'device;
                }
                if let Ok(mut stats) = stats.lock() {
                    stats.played += 1;
                }
                next = Some(current + FRAME as u64);
                room = room.saturating_sub(FRAME as u32);
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }
}

/// (the frame has sound, most of its energy is the test tone), on the left channel.
fn tone_check(pcm: &[f32]) -> (bool, bool) {
    let left: Vec<f32> = pcm.iter().step_by(CHANNELS).copied().collect();
    let energy: f32 = left.iter().map(|sample| sample * sample).sum();
    if energy / (left.len() as f32) < 1e-5 {
        return (false, false);
    }
    // Goertzel at the tone's frequency: for a pure tone, power = (N/2) * energy.
    let omega = 2.0 * std::f32::consts::PI * TEST_TONE_HZ / SAMPLE_RATE as f32;
    let coefficient = 2.0 * omega.cos();
    let (mut previous, mut before) = (0f32, 0f32);
    for sample in &left {
        let current = sample + coefficient * previous - before;
        before = previous;
        previous = current;
    }
    let power = previous * previous + before * before - coefficient * previous * before;
    let share = power / (left.len() as f32 / 2.0 * energy);
    (true, share > 0.5)
}

/// Plays a sine tone into a render device until dropped (tests).
pub struct Tone {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Tone {
    pub fn start(device: Option<String>, frequency: f32) -> Result<Tone, String> {
        let stop = Arc::new(AtomicBool::new(false));
        let (ready_sender, ready) = mpsc::channel();
        let thread = {
            let stop = stop.clone();
            std::thread::Builder::new()
                .name("queqiao-test-tone".into())
                .spawn(move || {
                    let _com = device::Com::init();
                    // macOS leaves this process's own sound out of what it captures, but not the test tone's.
                    #[cfg(target_os = "macos")]
                    let _own = device::OwnSound::wanted();
                    let stream = match device::Stream::render(device.as_deref()) {
                        Ok(stream) => {
                            let _ = ready_sender.send(Ok(stream.name.clone()));
                            stream
                        }
                        Err(error) => {
                            let _ = ready_sender.send(Err(error));
                            return;
                        }
                    };
                    let step = 2.0 * std::f32::consts::PI * frequency / SAMPLE_RATE as f32;
                    let mut phase = 0f32;
                    let mut buffer = vec![0f32; FRAME * CHANNELS];
                    while !stop.load(Ordering::Relaxed) {
                        while stream.padding().is_ok_and(|queued| queued < DEVICE_TARGET) {
                            for pair in buffer.chunks_mut(CHANNELS) {
                                pair.fill(0.25 * phase.sin());
                                phase = (phase + step) % (2.0 * std::f32::consts::PI);
                            }
                            if stream.write(&buffer).is_err() {
                                return;
                            }
                        }
                        std::thread::sleep(Duration::from_millis(3));
                    }
                })
                .map_err(|e| e.to_string())?
        };
        ready
            .recv()
            .map_err(|_| "the tone thread ended".to_string())?
            .map(|_| Tone {
                stop,
                thread: Some(thread),
            })
    }
}

impl Drop for Tone {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod microphone_tests {
    use super::*;

    #[test]
    fn virtual_cables_are_paired_by_their_names() {
        let names = |list: &[&str]| list.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        // As on the test PC (Chinese Windows): Steam's pair, a headset.
        let speakers = names(&[
            "\u{626c}\u{58f0}\u{5668} (Steam Streaming Speakers)",
            "\u{626c}\u{58f0}\u{5668} (Steam Streaming Microphone)",
            "Headphones (Feaulle SHINE)",
        ]);
        let microphones = names(&[
            "\u{9ea6}\u{514b}\u{98ce} (Steam Streaming Microphone)",
            "Microphone (Feaulle SHINE)",
        ]);
        // Steam's pair is not a cable (it changes the sound): not taken.
        assert_eq!(pair_virtual_microphone(&speakers, &microphones), None);
        // VB-CABLE as installed on the test PC (2026-11-22, pack 46): its speaker in the display language and a
        // 16-channel one; the ordinary one is taken.
        let mut with_cable = speakers.clone();
        with_cable.push("CABLE In 16ch (VB-Audio Virtual Cable)".into());
        with_cable.push("CABLE In 16 Ch (VB-Audio Virtual Cable)".into());
        with_cable.push("\u{626c}\u{58f0}\u{5668} (VB-Audio Virtual Cable)".into());
        let mut cable_mics = microphones.clone();
        cable_mics.push("CABLE Output (VB-Audio Virtual Cable)".into());
        let found = pair_virtual_microphone(&with_cable, &cable_mics).unwrap();
        assert!(
            found.speaker.starts_with('\u{626c}') && found.microphone.starts_with("CABLE Output")
        );
        // An older VB-CABLE: "CABLE Input".
        let older = names(&["CABLE Input (VB-Audio Virtual Cable)"]);
        let found = pair_virtual_microphone(&older, &cable_mics).unwrap();
        assert!(found.speaker.starts_with("CABLE Input"));
        // A speaker without its microphone side: none.
        let headset = names(&["Microphone (Feaulle SHINE)"]);
        assert_eq!(pair_virtual_microphone(&with_cable, &headset), None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Packets in order are kept; a late one is left out; three in a row far behind start playing again from the third
    /// (the stream started again from an earlier time), and one far behind among packets in order does not.
    #[test]
    fn a_stream_that_starts_again_earlier_is_played_again() {
        let frame = FRAME as u64;
        let mut behind = 0;
        assert_eq!(arrival(None, 5 * frame, &mut behind), Arrival::Keep);
        assert_eq!(
            arrival(Some(6 * frame), 6 * frame, &mut behind),
            Arrival::Keep
        );
        assert_eq!(
            arrival(Some(6 * frame), 8 * frame, &mut behind),
            Arrival::Keep
        );
        // Late, but near: left out, and no start again however many.
        for _ in 0..5 {
            assert_eq!(
                arrival(Some(9 * frame), 4 * frame, &mut behind),
                Arrival::Late
            );
        }
        // The first packet after a pause put a half cycle ahead, the next ones back at the sender's time.
        let ahead = (1u64 << 31) + 7 * frame;
        let mut next = Some(ahead + frame);
        assert_eq!(arrival(next, 8 * frame, &mut behind), Arrival::Late);
        assert_eq!(arrival(next, 9 * frame, &mut behind), Arrival::Late);
        assert_eq!(arrival(next, 10 * frame, &mut behind), Arrival::StartAgain);
        next = None;
        assert_eq!(arrival(next, 11 * frame, &mut behind), Arrival::Keep);
        // One straggler far behind, then packets in order: it is left out and counts for nothing later.
        next = Some(100 * frame);
        assert_eq!(arrival(next, 20 * frame, &mut behind), Arrival::Late);
        assert_eq!(arrival(next, 100 * frame, &mut behind), Arrival::Keep);
        assert_eq!(
            arrival(Some(101 * frame), 21 * frame, &mut behind),
            Arrival::Late
        );
        assert_eq!(
            arrival(Some(101 * frame), 22 * frame, &mut behind),
            Arrival::Late
        );
        assert_eq!(
            arrival(Some(101 * frame), 101 * frame, &mut behind),
            Arrival::Keep
        );
    }

    /// A recording refused to this program (E_INVALIDARG, E_ACCESSDENIED: Kaspersky's audio device protection gave the
    /// first) is told apart from a device or a format it does not have.
    #[test]
    fn a_refused_recording_is_told_apart() {
        assert!(refused_code(0x8007_0057));
        assert!(refused_code(0x8007_0005));
        // AUDCLNT_E_DEVICE_INVALIDATED, AUDCLNT_E_UNSUPPORTED_FORMAT, E_NOTFOUND (no such device).
        assert!(!refused_code(0x8889_0004));
        assert!(!refused_code(0x8889_0008));
        assert!(!refused_code(0x8007_0490));
    }

    #[test]
    fn opus_round_trip_keeps_the_tone() {
        let mut encoder = opus::Encoder::new(BITRATE).unwrap();
        let mut decoder = opus::Decoder::new().unwrap();
        let step = 2.0 * std::f32::consts::PI * TEST_TONE_HZ / SAMPLE_RATE as f32;
        let mut pcm = vec![0f32; FRAME * CHANNELS];
        let (mut loud, mut tone) = (0, 0);
        for index in 0..50 {
            let frame: Vec<f32> = (0..FRAME * CHANNELS)
                .map(|sample| 0.25 * (((index * FRAME + sample / CHANNELS) as f32) * step).sin())
                .collect();
            let packet = encoder.encode(&frame).unwrap();
            assert!(
                packet.len() < 400,
                "a 10 ms packet at 128 kbit/s is about 160 bytes"
            );
            decoder.decode(Some(&packet), &mut pcm).unwrap();
            let (is_loud, is_tone) = tone_check(&pcm);
            loud += u32::from(is_loud);
            tone += u32::from(is_tone);
        }
        // The codec's first frames ramp up; nearly all the rest must be the tone.
        assert!(loud >= 45 && tone >= loud - 3, "loud {loud}, tone {tone}");
        // Concealment gives a frame of the right size too.
        decoder.decode(None, &mut pcm).unwrap();
    }

    #[test]
    fn the_tone_check_tells_a_tone_from_noise() {
        let step = 2.0 * std::f32::consts::PI * TEST_TONE_HZ / SAMPLE_RATE as f32;
        let tone: Vec<f32> = (0..FRAME * CHANNELS)
            .map(|sample| 0.25 * ((sample / CHANNELS) as f32 * step).sin())
            .collect();
        assert_eq!(tone_check(&tone), (true, true));
        // A different pitch (1.5 kHz) is sound, but not the tone.
        let other: Vec<f32> = (0..FRAME * CHANNELS)
            .map(|sample| 0.25 * ((sample / CHANNELS) as f32 * step * 1.5).sin())
            .collect();
        assert_eq!(tone_check(&other), (true, false));
        assert_eq!(tone_check(&vec![0.0; FRAME * CHANNELS]), (false, false));
    }
}

/// Measurement (run by hand: `cargo test -p queqiao-audio -- --ignored --nocapture loopback_while_muted`):
/// does loopback still capture a device's sound while its endpoint is muted? Uses the virtual device named in
/// QUEQIAO_TEST_DEVICE (nothing is heard).
#[cfg(test)]
mod mute_measurement {
    use super::*;

    fn loudness(device: &str, seconds: f32) -> f32 {
        let stream = device::Stream::loopback(Some(device)).expect("loopback");
        let (mut sum, mut count) = (0f64, 0usize);
        let mut fresh = Vec::new();
        let until = Instant::now() + Duration::from_secs_f32(seconds);
        while Instant::now() < until {
            stream.read(&mut fresh).expect("read");
            for sample in &fresh {
                sum += f64::from(*sample) * f64::from(*sample);
            }
            count += fresh.len();
            std::thread::sleep(Duration::from_millis(5));
        }
        if count == 0 {
            0.0
        } else {
            (sum / count as f64).sqrt() as f32
        }
    }

    #[test]
    #[ignore]
    fn loopback_while_muted() {
        let device = std::env::var("QUEQIAO_TEST_DEVICE")
            .unwrap_or_else(|_| "Steam Streaming Speakers".into());
        let _com = device::Com::init();
        let _tone = Tone::start(Some(device.clone()), TEST_TONE_HZ).expect("tone");
        std::thread::sleep(Duration::from_millis(300));
        let before = loudness(&device, 1.0);
        device::set_mute(Some(&device), true).expect("mute");
        let muted = loudness(&device, 1.0);
        device::set_mute(Some(&device), false).expect("unmute");
        let after = loudness(&device, 1.0);
        println!("MUTE_MEASUREMENT before {before:.4} muted {muted:.4} after {after:.4}");
    }

    /// The level (RMS) of what `stream` captures for `seconds`, and how many samples came.
    #[cfg(windows)]
    fn level(stream: &device::Stream, seconds: f32) -> (f32, usize) {
        let (mut sum, mut count) = (0f64, 0usize);
        let mut fresh = Vec::new();
        let until = Instant::now() + Duration::from_secs_f32(seconds);
        while Instant::now() < until {
            stream.read(&mut fresh).expect("read");
            for sample in &fresh {
                sum += f64::from(*sample) * f64::from(*sample);
            }
            count += fresh.len();
            std::thread::sleep(Duration::from_millis(5));
        }
        let rms = if count == 0 {
            0.0
        } else {
            (sum / count as f64).sqrt() as f32
        };
        (rms, count)
    }

    /// Measurement on a real PC, run by hand in its person's session (`cargo test -p queqiao-audio --release --
    /// --ignored --nocapture programs_while_muted`; nothing is heard): the default output muted, the test tone
    /// played into it, what its own loopback and the programs' sound (process loopback) get, and what a capture of
    /// the default output takes while muted here (all but this process: no tone). The mute is put back however it
    /// ends. 2026-12-07 on a laptop's Realtek speakers: output loopback 0.0000, programs 0.17 (the tone's level).
    #[cfg(windows)]
    #[test]
    #[ignore]
    fn programs_while_muted() {
        struct PutBack(bool);
        impl Drop for PutBack {
            fn drop(&mut self) {
                let _ = device::restore_mute(None, self.0);
            }
        }
        let _com = device::Com::init();
        let before = device::set_mute(None, true).expect("mute");
        let _put_back = PutBack(before);
        let tone = Tone::start(None, TEST_TONE_HZ).expect("tone");
        std::thread::sleep(Duration::from_millis(300));
        let output = device::Stream::output_loopback(None).expect("output loopback");
        let (own, own_count) = level(&output, 1.0);
        drop(output);
        let only_me =
            device::Stream::programs(std::process::id(), true).map(|stream| level(&stream, 1.0));
        let mut other = std::process::Command::new("cmd")
            .args(["/c", "ping -n 6 127.0.0.1 > nul"])
            .spawn()
            .expect("a process that plays nothing");
        let all_but = device::Stream::programs(other.id(), false).map(|stream| level(&stream, 1.0));
        let _ = other.kill();
        let _ = other.wait();
        let capture = device::Stream::loopback(None).expect("capture");
        let (taken, taken_count) = level(&capture, 1.0);
        let name = capture.name.clone();
        drop(capture);
        drop(tone);
        println!("PROBE muted before: {before}");
        println!("PROBE output loopback: {own:.4} ({own_count} samples)");
        println!("PROBE programs, this process only: {only_me:?}");
        println!("PROBE programs, all but another process: {all_but:?}");
        println!(
            "PROBE capture while muted here: {taken:.4} ({taken_count} samples) from '{name}'"
        );
    }

    /// Run by hand on a real PC as `programs_while_muted` is: the default output muted the person's way (its switch,
    /// not a session's mute here); a capture of it takes the programs' sound (2026-12-08; before, the output's
    /// loopback, silence on a laptop's Realtek speakers), and the output's key. The switch is put back.
    #[cfg(windows)]
    #[test]
    #[ignore]
    fn programs_while_muted_by_the_person() {
        struct PutBack(bool);
        impl Drop for PutBack {
            fn drop(&mut self) {
                let _ = device::endpoint_mute(None, self.0);
            }
        }
        let _com = device::Com::init();
        let key = device::output_key(None).expect("the output's key");
        let before = device::endpoint_mute(None, true).expect("mute");
        let _put_back = PutBack(before);
        let capture = device::Stream::loopback(None).expect("capture");
        let name = capture.name.clone();
        drop(capture);
        println!("PROBE output key: {key}");
        println!("PROBE muted before: {before}");
        println!("PROBE capture of the output the person muted: '{name}'");
        assert!(name.starts_with("the programs' own sound"), "{name}");
    }
}
