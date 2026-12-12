//! More of this PC's screens shown at once, each in a window of its own on the controlling side (2026-12-03: a screen's
//! tab dragged off the session window's title bar, the user's request for several windows, step 2).
//!
//! Each such screen goes on a video track of its own (`Command::StreamScreen`), captured and encoded on a thread of
//! its own: the session's loop keeps the picture of the session window as before. The bandwidth estimate is shared
//! evenly between the picture and these screens (`Streams::share`). A screen whose capture stops (another desktop took
//! input: sign-in, lock, UAC) waits and goes on once it can be captured again; one that is gone (taken away) ends its
//! track (`Message::StreamEnded`), and the viewer puts its tab back into the session window.
//!
//! The pointer's shape (one for the whole desktop) is told by whichever capture sees it change: the session's own, or
//! a screen's here while the pointer is on that screen (`Streams::take_pointer_shape`), so the windows on the viewer's
//! side show the shape it has wherever it is (the user, 2026-12-03: "a separate window's pointer shape is just the
//! same as the main screen").

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
#[cfg(windows)]
use std::sync::mpsc::TryRecvError;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
#[cfg(windows)]
use std::time::{Duration, Instant};

use queqiao_codec::EncodeFormat;
use queqiao_core::protocol::VideoCodec;
use queqiao_input::{Injector, ScreenRect};
use queqiao_transport::TrackSender;

#[cfg(windows)]
use crate::platform::{describe, keep_frame};
#[cfg(windows)]
use crate::session::{RateFit, open_screen, refresh_affordable};

/// How long a screen that cannot be captured (another desktop) is tried again between tries.
#[cfg(windows)]
const RETRY: Duration = Duration::from_millis(1000);
/// How often the encoder follows the estimate.
#[cfg(windows)]
const BITRATE_EVERY: Duration = Duration::from_secs(1);

enum Control {
    Keyframe,
    /// The picture's choices changed: the screen opened again with these.
    #[cfg_attr(not(windows), allow(dead_code))]
    Restyle(StreamStart),
    Stop,
}

/// What the session's loop shares with the screens' threads.
#[derive(Default)]
struct Shared {
    /// The bandwidth estimate (bits per second) and the session's bitrate ceiling.
    estimate: AtomicU64,
    max: AtomicU32,
    /// How many screens are shown besides the picture.
    streams: AtomicUsize,
    /// Nothing is captured or sent (this PC locked, waiting for its password: the picture waits too).
    held: AtomicBool,
    /// The pointer's shape as a screen's capture last saw it change, not taken by the session yet.
    pointer: Mutex<Option<queqiao_capture::PointerShapeRaw>>,
}

struct Worker {
    track: u8,
    /// Windows' name for the screen (`\\.\DISPLAY3`), and its place on the desktop once captured.
    screen: Arc<Mutex<(usize, String, Option<ScreenRect>)>>,
    injector: Option<(ScreenRect, Injector)>,
    control: Sender<Control>,
    thread: Option<JoinHandle<Result<String, String>>>,
}

/// The screens shown on video tracks of their own (track 1, 2, ...).
pub(crate) struct Streams {
    workers: Vec<Worker>,
    shared: Arc<Shared>,
}

/// What a stream's thread starts from (the picture's own choices, so every window looks alike).
#[cfg_attr(not(windows), allow(dead_code))]
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct StreamStart {
    pub(crate) fps: u32,
    pub(crate) limit: Option<(u32, u32)>,
    pub(crate) codec: VideoCodec,
    pub(crate) format: EncodeFormat,
}

impl Streams {
    pub(crate) fn new() -> Streams {
        Streams {
            workers: Vec::new(),
            shared: Arc::new(Shared::default()),
        }
    }

    /// How many screens are shown besides the picture.
    pub(crate) fn count(&self) -> usize {
        self.workers.len()
    }

    /// The picture's share of the bandwidth estimate (each screen shown besides it has as much).
    pub(crate) fn share(&self) -> f64 {
        1.0 / (1 + self.workers.len()) as f64
    }

    /// The session's estimate and bitrate ceiling now, and whether the screens are held back (this PC locked, its
    /// password not given yet: as the picture is). Each loop of the session: three stores.
    pub(crate) fn update(&self, estimate: u64, max: u32, held: bool) {
        self.shared.estimate.store(estimate, Ordering::Relaxed);
        self.shared.max.store(max, Ordering::Relaxed);
        self.shared.held.store(held, Ordering::Relaxed);
    }

    /// Shows screen `index` on track `track` (the screen it showed before stops). The thread opens the screen; an
    /// error comes later as an ended track (`take_ended`).
    pub(crate) fn start(
        &mut self,
        track: u8,
        index: usize,
        start: StreamStart,
        sender: TrackSender,
    ) -> Option<String> {
        let before = self.stop(track);
        let output = screen_name(index).unwrap_or_default();
        let screen = Arc::new(Mutex::new((index, output, None)));
        let (control, commands) = mpsc::channel();
        let shared = self.shared.clone();
        let place = screen.clone();
        let thread = std::thread::Builder::new()
            .name(format!("queqiao-track{track}"))
            .spawn(move || run(track, place, start, sender, commands, shared))
            .ok();
        if thread.is_none() {
            return Some(format!("track {track}: no thread for screen {}", index + 1));
        }
        self.workers.push(Worker {
            track,
            screen,
            injector: None,
            control,
            thread,
        });
        self.shared
            .streams
            .store(self.workers.len(), Ordering::Relaxed);
        before
    }

    /// Track `track` shows no screen any more: the line its thread ended with.
    pub(crate) fn stop(&mut self, track: u8) -> Option<String> {
        let at = self
            .workers
            .iter()
            .position(|worker| worker.track == track)?;
        let mut worker = self.workers.remove(at);
        self.shared
            .streams
            .store(self.workers.len(), Ordering::Relaxed);
        let _ = worker.control.send(Control::Stop);
        let ended = worker.thread.take().map(|thread| thread.join());
        Some(match ended {
            Some(Ok(Ok(line))) => line,
            Some(Ok(Err(error))) => format!("track {track}: {error}"),
            _ => format!("track {track}: its thread failed"),
        })
    }

    /// Every track stops (the lines their threads ended with).
    pub(crate) fn stop_all(&mut self) -> Vec<(u8, String)> {
        let tracks: Vec<u8> = self.workers.iter().map(|worker| worker.track).collect();
        tracks
            .into_iter()
            .filter_map(|track| self.stop(track).map(|line| (track, line)))
            .collect()
    }

    /// The picture's choices changed (frame rate, size, codec, colour): every screen is opened again with them.
    pub(crate) fn restyle(&self, start: &StreamStart) {
        for worker in &self.workers {
            let _ = worker.control.send(Control::Restyle(start.clone()));
        }
    }

    /// Whether track `track` shows a screen.
    pub(crate) fn has(&self, track: u8) -> bool {
        self.workers.iter().any(|worker| worker.track == track)
    }

    /// The screen track `track` shows (its index as `Message::Screens` counts them now).
    pub(crate) fn screen_of(&self, track: u8) -> Option<usize> {
        self.screens()
            .into_iter()
            .find(|(shown, _)| *shown == track)
            .map(|(_, index)| index)
    }

    /// The viewer lost a frame of track `track`.
    pub(crate) fn keyframe(&self, track: u8) {
        if let Some(worker) = self.workers.iter().find(|worker| worker.track == track) {
            let _ = worker.control.send(Control::Keyframe);
        }
    }

    /// The tracks whose thread ended by itself (its screen is gone, or could not be captured or encoded): why, and the
    /// line for the report.
    pub(crate) fn take_ended(&mut self) -> Vec<(u8, String, String)> {
        let finished: Vec<u8> = self
            .workers
            .iter()
            .filter(|worker| worker.thread.as_ref().is_none_or(JoinHandle::is_finished))
            .map(|worker| worker.track)
            .collect();
        let mut ended = Vec::new();
        for track in finished {
            let Some(at) = self.workers.iter().position(|worker| worker.track == track) else {
                continue;
            };
            let mut worker = self.workers.remove(at);
            ended.push(match worker.thread.take().map(|thread| thread.join()) {
                Some(Ok(Ok(line))) => (track, String::new(), line),
                Some(Ok(Err(reason))) => {
                    let line = format!("track {track}: {reason}");
                    (track, reason, line)
                }
                _ => (
                    track,
                    "its capture failed".into(),
                    format!("track {track}: its thread failed"),
                ),
            });
        }
        self.shared
            .streams
            .store(self.workers.len(), Ordering::Relaxed);
        ended
    }

    /// The injector for input on track `track`'s screen (mapped to its place on the desktop), once it is captured.
    pub(crate) fn injector(&mut self, track: u8) -> Option<&Injector> {
        let worker = self
            .workers
            .iter_mut()
            .find(|worker| worker.track == track)?;
        let rect = worker.screen.lock().ok()?.2?;
        let same = worker.injector.as_ref().is_some_and(|(at, _)| {
            (at.left, at.top, at.width, at.height) == (rect.left, rect.top, rect.width, rect.height)
        });
        if !same {
            worker.injector = Some((rect, Injector::new(rect)));
        }
        worker.injector.as_ref().map(|(_, injector)| injector)
    }

    /// The pointer's shape, when a screen's capture saw it change since the last call (the newest).
    pub(crate) fn take_pointer_shape(&self) -> Option<queqiao_capture::PointerShapeRaw> {
        self.shared.pointer.lock().ok()?.take()
    }

    /// The screens shown on tracks (their indices as `Message::Screens` counts them now: found by name).
    pub(crate) fn screens(&self) -> Vec<(u8, usize)> {
        self.workers
            .iter()
            .filter_map(|worker| {
                let place = worker.screen.lock().ok()?;
                Some((worker.track, index_named(&place.1, place.0)?))
            })
            .collect()
    }
}

impl Drop for Streams {
    fn drop(&mut self) {
        let _ = self.stop_all();
    }
}

/// Windows' name for screen `index` (to find it again after screens were added or taken away).
fn screen_name(index: usize) -> Option<String> {
    #[cfg(windows)]
    {
        queqiao_capture::screen_names().ok()?.get(index).cloned()
    }
    #[cfg(not(windows))]
    {
        let _ = index;
        None
    }
}

/// Where the screen named `output` is among the screens now (None: gone).
fn index_named(output: &str, fallback: usize) -> Option<usize> {
    #[cfg(windows)]
    {
        if output.is_empty() {
            return Some(fallback);
        }
        queqiao_capture::screen_index_named(output)
    }
    #[cfg(not(windows))]
    {
        let _ = output;
        Some(fallback)
    }
}

/// Other systems show one screen at a time for now (the session refuses `Command::StreamScreen` there).
#[cfg(not(windows))]
fn run(
    _track: u8,
    _screen: Arc<Mutex<(usize, String, Option<ScreenRect>)>>,
    _start: StreamStart,
    _sender: TrackSender,
    _commands: Receiver<Control>,
    _shared: Arc<Shared>,
) -> Result<String, String> {
    Err("screens in windows of their own are shown from Windows only for now".into())
}

/// A track's thread: the screen captured and encoded until told to stop. Ok: the line for the report; Err: why it
/// ended by itself.
#[cfg(windows)]
fn run(
    track: u8,
    screen: Arc<Mutex<(usize, String, Option<ScreenRect>)>>,
    mut start: StreamStart,
    sender: TrackSender,
    commands: Receiver<Control>,
    shared: Arc<Shared>,
) -> Result<String, String> {
    let (first_index, output) = {
        let place = screen.lock().map_err(|_| "its lock broke".to_string())?;
        (place.0, place.1.clone())
    };
    let mut interval = Duration::from_secs_f64(1.0 / f64::from(start.fps.max(1)));
    let (mut frames, mut bytes, mut keyframes, mut reopened) = (0u32, 0usize, 0u32, 0u32);
    let mut started = Instant::now();
    let mut opened = None;
    let mut force = true;
    // A keyframe asked for within KEYFRAME_GAP of the last waits for it (narrow.rs).
    let mut last_keyframe: Option<Instant> = None;
    let mut keyframe_asked = false;
    let mut changed = true;
    let mut due = Instant::now();
    let mut rate_fit = RateFit::new();
    let mut motion = crate::hold::Motion::default();
    let mut refresh = crate::hold::Refresh::default();
    let mut refine = crate::hold::Refine::default();
    let mut held = crate::narrow::Held::default();
    let mut captured = 0u32;
    let mut keyframe_bytes = 0;
    let mut estimate = 0;
    let mut next_try = Instant::now();
    let mut next_bitrate = Instant::now();
    let mut size = (0, 0);
    let mut encoder_name = String::new();
    let stop_line = |frames: u32,
                     bytes: usize,
                     keyframes: u32,
                     reopened: u32,
                     size: (u32, u32),
                     name: &str| {
        format!(
            "track {track}: screen {} ({}x{}) on {name}: {frames} frames, {:.1} MB, {keyframes} keyframes, captured again {reopened} times",
            first_index + 1,
            size.0,
            size.1,
            bytes as f64 / 1e6
        )
    };
    loop {
        match commands.try_recv() {
            Ok(Control::Stop) | Err(TryRecvError::Disconnected) => {
                return Ok(stop_line(
                    frames,
                    bytes,
                    keyframes,
                    reopened,
                    size,
                    &encoder_name,
                ));
            }
            Ok(Control::Keyframe) => keyframe_asked = true,
            // Opened again with the picture's new choices (a keyframe first, at its new size or codec).
            Ok(Control::Restyle(new)) => {
                if new.fps != start.fps {
                    start.fps = new.fps;
                    interval = Duration::from_secs_f64(1.0 / f64::from(new.fps.max(1)));
                    due = Instant::now();
                }
                if new != start {
                    start = new;
                    opened = None;
                    next_try = Instant::now();
                }
            }
            Err(TryRecvError::Empty) => {}
        }
        // Held back (this PC locked): nothing captured or sent; a keyframe first once it goes on.
        if shared.held.load(Ordering::Relaxed) {
            force = true;
            started = Instant::now();
            std::thread::sleep(Duration::from_millis(20));
            continue;
        }
        // The screen opened (again): found by its name, as screens may have been added or taken away meanwhile.
        if opened.is_none() {
            if Instant::now() < next_try {
                std::thread::sleep(Duration::from_millis(20));
                continue;
            }
            next_try = Instant::now() + RETRY;
            let Some(index) = index_named(&output, first_index) else {
                return Err("its screen was taken away".into());
            };
            match open_screen(
                index,
                start.fps,
                false,
                start.limit,
                start.codec,
                // Detached tracks have their own viewing windows. Only the primary track negotiates HDR.
                EncodeFormat { hdr: false, ..start.format },
            ) {
                Ok(screen_now) => {
                    if let Ok(mut place) = screen.lock() {
                        place.0 = index;
                        place.2 = Some(ScreenRect {
                            left: screen_now.info.left,
                            top: screen_now.info.top,
                            width: screen_now.info.width,
                            height: screen_now.info.height,
                        });
                    }
                    size = screen_now.screen;
                    encoder_name = screen_now.encoder.encoder().name().to_string();
                    if frames > 0 {
                        reopened += 1;
                    }
                    opened = Some(screen_now);
                    force = true;
                    changed = true;
                    rate_fit = RateFit::new();
                    motion = Default::default();
                    refresh = Default::default();
                    refine = Default::default();
                    keyframe_bytes = 0;
                    next_bitrate = Instant::now();
                }
                // Not yet (another desktop takes input): tried again. Never captured at all: it cannot be.
                Err(error) if frames == 0 && started.elapsed() > Duration::from_secs(5) => {
                    return Err(format!("its screen cannot be captured ({error})"));
                }
                Err(_) => continue,
            }
        }
        let Some(screen_now) = opened.as_mut() else {
            continue;
        };
        #[cfg(target_os = "macos")]
        {
            let fps = start.fps.min(crate::session::screen_rate(screen_now.info.refresh_hz));
            let _ = screen_now.duplicator.set_frame_rate(fps);
            let _ = screen_now.encoder.set_frame_rate(fps);
        }
        // The encoder follows the estimate: an even share of it, as the picture has.
        if Instant::now() >= next_bitrate {
            next_bitrate = Instant::now() + BITRATE_EVERY;
            let streams = shared.streams.load(Ordering::Relaxed).max(1);
            estimate = shared.estimate.load(Ordering::Relaxed) / (1 + streams as u64);
            let max = shared.max.load(Ordering::Relaxed);
            if estimate > 0 && max > 0 {
                rate_fit.update(Instant::now(), screen_now.encoder.config().fps);
                let target = rate_fit.target(estimate, max);
                if target != screen_now.encoder.bitrate() {
                    let _ = screen_now.encoder.set_bitrate(target);
                }
            }
        }
        let now = Instant::now();
        let wait = due.saturating_duration_since(now).as_millis().clamp(1, 20) as u32;
        match screen_now.duplicator.acquire(wait) {
            Ok(Some(frame)) if frame.present_qpc != 0 => {
                keep_frame(&screen_now.context, &mut screen_now.latest, &frame);
                changed = true;
                captured += 1;
            }
            Ok(_) => {}
            Err(error) if queqiao_capture::needs_restart(&error) => {
                // Another desktop, or the display changed: opened again when it can be.
                opened = None;
                next_try = Instant::now();
                continue;
            }
            Err(error) => return Err(format!("its capture failed: {}", describe(error))),
        }
        // The pointer changed its shape on this screen: the session tells it (one shape for every window).
        if let Some(shape) = screen_now.duplicator.take_pointer_shape()
            && let Ok(mut kept) = shared.pointer.lock()
        {
            *kept = Some(shape);
        }
        if keyframe_asked
            && last_keyframe.is_none_or(|at| at.elapsed() >= crate::narrow::KEYFRAME_GAP)
        {
            keyframe_asked = false;
            force = true;
        }
        let link_full = sender.video_backlog() > crate::narrow::SEND_BACKLOG_LIMIT;
        let now = Instant::now();
        if now < due {
            continue;
        }
        if link_full {
            if changed && held.held(now, captured, interval) {
                rate_fit.frame(now);
            }
            continue;
        }
        let budget = rate_fit.effective(screen_now.encoder.bitrate());
        if !changed && !force && refresh_affordable(keyframe_bytes, estimate) {
            force = refresh.due(now, motion.still(now, budget));
        }
        // Re-encode the still texture at the frame cadence until its fine detail has arrived.
        let refining = !changed && !force && refine.due(now);
        if changed || force || refining {
            let encoded = screen_now
                .encoder
                .encode(&screen_now.latest, force)
                .map_err(|error| format!("its encoder failed: {}", describe(error)))?;
            let screen_changed = changed;
            force = false;
            changed = false;
            due = Instant::now() + interval;
            for frame in encoded {
                let sent = Instant::now();
                let frame_bytes = frame.data.len();
                let time_90khz = (frame.time.max(0) as u64) * 9 / 1000;
                frames += 1;
                bytes += frame_bytes;
                rate_fit.frame(sent);
                keyframes += u32::from(frame.keyframe);
                if frame.keyframe {
                    last_keyframe = Some(sent);
                    keyframe_bytes = frame_bytes;
                    keyframe_asked = false;
                    refresh.keyframe();
                } else if screen_changed {
                    motion.record(sent, frame_bytes);
                    if motion.moving(sent, budget) {
                        refresh.changed(sent);
                    }
                }
                if screen_changed || frame.keyframe {
                    refine.changed(sent);
                } else if refining {
                    let fps = screen_now.encoder.config().fps.max(1);
                    refine.sent(frame_bytes, f64::from(budget) / 8.0 / f64::from(fps));
                }
                sender.send_video(
                    track,
                    frame.data,
                    time_90khz,
                    screen_now.encoder.codec(),
                    frame.keyframe,
                );
            }
        }
    }
}
