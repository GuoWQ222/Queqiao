//! The PC's sound on the phone: a jitter buffer between the network and the speaker, for both apps. Opus packets go
//! in as they arrive (`Playout::push`), keyed by their times in 48 kHz samples; the app's sound thread takes samples
//! out (`Playout::pull`) and always gets as many as it asks for. In between:
//!
//! - packets are put back in order; one that comes after its time has been played is dropped;
//! - a missing packet is made up by libopus: from the next packet's in-band FEC when it carries some, otherwise by its
//!   packet loss concealment, fading into silence over a few frames when nothing follows;
//! - the delay kept follows the arrival jitter measured: how much later than the fastest packet of the last two
//!   seconds each packet came, of which a high quantile (between a floor and a ceiling) is the target;
//! - the delay is brought to the target, and held there against the drift between the PC's sound clock and the
//!   phone's, by taking out or repeating one pitch period of a decoded frame in a crossfade (time-scale changes as
//!   WebRTC's NetEQ makes them), in frames where the sound repeats itself or is nearly silent; in silence the
//!   timeline jumps instead, which nobody hears;
//! - when packets stop coming (a delay spike, or the PC's sound fell silent: it sends nothing then), the timeline
//!   waits, up to the ceiling, while the loss is concealed and then while silence plays, so late packets still play
//!   when they come: the delay grows by the spike and comes back down afterwards. A packet that comes after silence
//!   with a later time (the PC's silence ended) moves the timeline straight to it, at the target delay.
//!
//! The picture is never held back for the sound: frames go to the screen as they come, and the sound is kept short
//! instead. Times are 48 kHz samples throughout (`i64`; the phone's clock converted), samples interleaved stereo.

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use crate::pcm::{self, CHANNELS, MOST_SAMPLES};

/// 48 kHz samples in a millisecond.
const MS: i64 = 48;
/// The PC's packets: 10 ms.
const FRAME: i64 = 10 * MS;
/// The shortest piece libopus conceals: 2.5 ms.
const CONCEAL_STEP: i64 = 120;
/// The least delay kept: room for a little jitter on the best networks without waiting on every packet.
const FLOOR: i64 = 30 * MS;
/// The most delay kept: beyond it, late packets are given up rather than waited for (a call-like 150 ms).
const CEILING: i64 = 150 * MS;
/// Kept above the jitter quantile: the app takes a few milliseconds at a time (a packet is needed that much before
/// it plays), and the delay is measured smoothed.
const MARGIN: i64 = 10 * MS;
/// The arrivals the fastest packet is found among: two seconds, short enough that the clocks' drift does not count
/// as jitter.
const WINDOW: i64 = 2000 * MS;
/// The histogram of how late packets come (behind the fastest): 2.5 ms buckets up to the ceiling.
const BUCKET: i64 = 120;
const BUCKETS: usize = (CEILING / BUCKET) as usize + 1;
/// The share of packets the target delay is to cover (the rest are waited for, or concealed past the ceiling).
const QUANTILE: f64 = 0.97;
/// How fast old arrivals are forgotten, per packet: a time constant of two seconds at 100 packets a second, so a
/// short jittery spell stops counting about a second after it ends, a long one after about seven.
const FORGET: f64 = 0.995;
/// Frames concealed in a row before silence: the first as libopus makes it, the next three fading out.
const CONCEAL_FRAMES: u32 = 4;
/// The delay is shortened once it is this much above the target, until it is within `SETTLED` of it; it is
/// lengthened once it is `SETTLED` below the target, until it is that much above (being short costs concealment,
/// being long only delay). The periods taken out or repeated are at most twice `SETTLED`, so one change never
/// starts the opposite one.
const TOO_LONG: i64 = 10 * MS;
const SETTLED: i64 = 5 * MS / 2;
/// Further than this from the target, a period is taken out or repeated in any frame, not only where it fits.
const URGENT: i64 = 40 * MS;
/// The lengths taken out or repeated: 1 to 5 ms (one pitch period of most voices and instruments, or a few).
const LAG_MIN: usize = 48;
const LAG_MAX: usize = 240;
/// A lag fits when the two periods it joins differ by at most this (their squared difference over their energy).
const FIT: f32 = 0.15;
/// A frame this quiet (mean square, about -50 dBFS) takes a change anywhere.
const QUIET: f32 = 1e-5;
/// Further behind than the ceiling and this (the app stopped taking samples for a while): cut back to the target.
const CUT: i64 = 100 * MS;
/// A packet whose arrival is a second off the others' (the PC's sound started again from zero) starts a new
/// timeline.
const RESTART: i64 = 1000 * MS;
/// Without packets for this long the sound is idle: the app may stop its output (it also is right after a clear).
const IDLE: i64 = 2000 * MS;
/// The delay's smoothing, in samples taken: it is measured as the app takes samples, which come in bursts as the
/// output's buffer empties.
const SMOOTH: f64 = (100 * MS) as f64;
/// Packets kept at most (nobody taking samples).
const MOST_PACKETS: usize = 500;
/// The fade put on the last samples given before a jump of the timeline: 2.5 ms.
const TAIL_FADE: usize = 120;

/// What the jitter buffer did since it was made: packets, and samples (per channel) by where they came from.
#[derive(Clone, Copy, Debug, Default)]
pub struct Stats {
    /// Packets that came; of them, those that came after their time, twice, or not as Opus.
    pub received: u64,
    pub late: u64,
    pub duplicate: u64,
    pub invalid: u64,
    /// Packets decoded.
    pub decoded: u64,
    /// Samples given out: decoded, made up for missing packets, silence (before the first packet, after concealment
    /// ran out, while the PC sent none).
    pub played: u64,
    pub concealed: u64,
    pub silence: u64,
    /// Samples repeated and taken out to bring the delay to the target, and of the PC's timeline jumped over in
    /// silence or in a cut.
    pub stretched: u64,
    pub shrunk: u64,
    pub skipped: u64,
    /// New timelines (the PC's sound started again), and cuts back to the target (samples not taken for a while).
    pub restarts: u64,
    pub cuts: u64,
}

struct Packet {
    data: Arc<[u8]>,
    /// Its length in samples.
    length: i64,
}

/// The jitter buffer itself, on a clock given with each call (tests run it on a simulated one).
struct JitterBuffer {
    decoder: Option<pcm::Decoder>,
    packets: BTreeMap<i64, Packet>,
    /// The PC's time of the next sample to decode (the end of `ready`); None before the first packet.
    cursor: Option<i64>,
    /// Samples decoded and not given out yet.
    ready: VecDeque<f32>,
    /// One packet's samples, decoded or made up.
    frame: Vec<f32>,
    /// For `pull_i16`.
    wide: Vec<f32>,
    /// Frames concealed in a row, and whether concealment has run out (silence: the timeline moves freely).
    concealed: u32,
    silent: bool,
    /// The gain the last sample was given (fading out a concealment, fading in after one).
    gain: f32,
    /// Arrivals over the last `WINDOW`: (when, when minus the packet's time), and the least of the latter.
    arrivals: VecDeque<(i64, i64)>,
    base: Option<i64>,
    last_arrival: Option<i64>,
    histogram: [f64; BUCKETS],
    measured: u64,
    target: i64,
    /// The delay (behind the fastest packet), smoothed.
    delay: f64,
    /// Shortening (1), lengthening (-1) or keeping (0) the delay.
    adjusting: i8,
    stats: Stats,
}

impl JitterBuffer {
    fn new() -> JitterBuffer {
        JitterBuffer {
            decoder: pcm::Decoder::new().ok(),
            packets: BTreeMap::new(),
            cursor: None,
            ready: VecDeque::new(),
            frame: vec![0.0; MOST_SAMPLES * CHANNELS],
            wide: Vec::new(),
            concealed: CONCEAL_FRAMES,
            silent: true,
            gain: 0.0,
            arrivals: VecDeque::new(),
            base: None,
            last_arrival: None,
            histogram: [0.0; BUCKETS],
            measured: 0,
            target: FLOOR,
            delay: 0.0,
            adjusting: 0,
            stats: Stats::default(),
        }
    }

    /// Forgets the packets and the timeline (a new session, the app away), and starts a fresh decoder; what was
    /// learnt of the jitter stays (the same phone on the same network, most of the time).
    fn clear(&mut self) {
        self.timeline_ends();
        self.ready.clear();
        self.last_arrival = None;
        self.decoder = pcm::Decoder::new().ok();
    }

    /// A packet that came `now`, of the PC's `time`.
    fn push(&mut self, time: u64, data: Arc<[u8]>, now: i64) {
        self.stats.received += 1;
        let length = pcm::packet_samples(&data) as i64;
        if length == 0 {
            self.stats.invalid += 1;
            return;
        }
        let time = time as i64;
        if self.packets.contains_key(&time) {
            self.stats.duplicate += 1;
            return;
        }
        let transit = now - time;
        if self
            .base
            .is_some_and(|base| (transit - base).abs() > RESTART)
        {
            self.stats.restarts += 1;
            self.fade_tail();
            self.timeline_ends();
        }
        self.measure(now, transit);
        if self.cursor.is_some_and(|cursor| time + length <= cursor) {
            self.stats.late += 1;
            return;
        }
        self.packets.insert(time, Packet { data, length });
        while self.packets.len() > MOST_PACKETS {
            self.packets.pop_first();
        }
    }

    /// Learns from an arrival: how late it came behind the fastest of the window, into the histogram, whose
    /// quantile sets the target.
    fn measure(&mut self, now: i64, transit: i64) {
        self.last_arrival = Some(now);
        self.arrivals.push_back((now, transit));
        while self
            .arrivals
            .front()
            .is_some_and(|&(at, _)| now - at > WINDOW)
        {
            self.arrivals.pop_front();
        }
        let base = self
            .arrivals
            .iter()
            .map(|&(_, transit)| transit)
            .min()
            .unwrap_or(transit);
        self.base = Some(base);
        // The first packets weigh alike (a plain average), then old ones fade.
        let forget = FORGET.min(self.measured as f64 / (self.measured as f64 + 1.0));
        self.histogram.iter_mut().for_each(|share| *share *= forget);
        let bucket = (((transit - base) / BUCKET) as usize).min(BUCKETS - 1);
        self.histogram[bucket] += 1.0 - forget;
        self.measured += 1;
        let mut sum = 0.0;
        let mut quantile = CEILING;
        for (bucket, share) in self.histogram.iter().enumerate() {
            sum += share;
            if sum >= QUANTILE {
                quantile = (bucket as i64 + 1) * BUCKET;
                break;
            }
        }
        self.target = (quantile + MARGIN).clamp(FLOOR, CEILING);
    }

    /// Fills `out` (interleaved stereo); whether sound plays (false: idle, nothing came for a while).
    fn pull(&mut self, out: &mut [f32], now: i64) -> bool {
        let whole = out.len() - out.len() % CHANNELS;
        out[whole..].fill(0.0);
        let out = &mut out[..whole];
        if let Some(delay) = self.delay_now(now) {
            if delay > CEILING + CUT {
                self.cut(now);
            } else {
                let weight = ((out.len() / CHANNELS) as f64 / SMOOTH).min(1.0);
                self.delay += (delay as f64 - self.delay) * weight;
            }
        }
        while self.ready.len() < out.len() {
            self.produce(now);
        }
        let wanted = out.len();
        for (sample, ready) in out.iter_mut().zip(self.ready.drain(..wanted)) {
            *sample = ready;
        }
        !self.idle(now)
    }

    /// As `pull`, in 16-bit samples.
    fn pull_i16(&mut self, out: &mut [i16], now: i64) -> bool {
        let mut wide = std::mem::take(&mut self.wide);
        wide.resize(out.len(), 0.0);
        let playing = self.pull(&mut wide, now);
        for (sample, &value) in out.iter_mut().zip(&wide) {
            *sample = (value * 32767.0).round().clamp(-32768.0, 32767.0) as i16;
        }
        self.wide = wide;
        playing
    }

    fn idle(&self, now: i64) -> bool {
        self.packets.is_empty()
            && (self.silent || self.cursor.is_none())
            && self.last_arrival.is_none_or(|at| now - at > IDLE)
    }

    /// How far the sample about to be given out is behind the newest the network could have brought by `now` (a
    /// packet on the fastest path of the window).
    fn delay_now(&self, now: i64) -> Option<i64> {
        Some(now - self.base? - (self.cursor? - self.ready_samples()))
    }

    fn ready_samples(&self) -> i64 {
        (self.ready.len() / CHANNELS) as i64
    }

    /// Where the end of `ready` belongs `now` for a delay of `delay`.
    fn place(&self, now: i64, delay: i64) -> Option<i64> {
        Some(now - self.base? - delay + self.ready_samples())
    }

    /// Adds samples to `ready`: a packet decoded, a missing one made up, or silence.
    fn produce(&mut self, now: i64) {
        let cursor = match self.cursor {
            Some(cursor) => cursor,
            None => match self.start(now) {
                Some(cursor) => cursor,
                None => {
                    // Nothing came yet: silence, outside any timeline.
                    self.silence(FRAME);
                    return;
                }
            },
        };
        // Packets the timeline passed (it jumped over them).
        while self
            .packets
            .first_key_value()
            .is_some_and(|(&time, packet)| time + packet.length <= cursor)
        {
            self.packets.pop_first();
        }
        // The packet that holds the cursor: normally one starting at it; one starting before it after a jump.
        let holding = self
            .packets
            .range(..=cursor)
            .next_back()
            .map(|(&time, _)| time);
        if let Some(time) = holding
            && let Some(packet) = self.packets.remove(&time)
        {
            self.decode(time, packet, cursor);
            return;
        }
        let next = self
            .packets
            .range(cursor + 1..)
            .next()
            .map(|(&time, _)| time);
        if self.silent {
            self.wait(now, cursor, next);
        } else {
            self.conceal(now, cursor, next);
        }
    }

    /// The first packet (or the first since the timeline ended): the timeline starts in silence, the target delay
    /// behind the network, or at the packet if that is later.
    fn start(&mut self, now: i64) -> Option<i64> {
        let (&first, _) = self.packets.first_key_value()?;
        let cursor = first.min(self.place(now, self.target)?);
        self.cursor = Some(cursor);
        self.silent = true;
        self.concealed = CONCEAL_FRAMES;
        self.adjusting = 0;
        self.delay = self.delay_now(now).unwrap_or(0) as f64;
        Some(cursor)
    }

    fn decode(&mut self, time: i64, packet: Packet, cursor: i64) {
        self.cursor = Some(time + packet.length);
        let decoded = self
            .decoder
            .as_mut()
            .map(|decoder| decoder.decode(&packet.data, &mut self.frame));
        let Some(Ok(samples)) = decoded else {
            // A packet libopus refuses: made up as if it never came.
            self.conceal_frame(packet.length, None);
            return;
        };
        self.stats.decoded += 1;
        // After a jump into the middle of the packet, the part before the cursor is not played.
        let skip = (cursor - time).max(0) as usize;
        if skip >= samples {
            return;
        }
        let length = samples - skip;
        self.stats.played += length as u64;
        let faded = self.gain < 1.0;
        fade(
            &mut self.frame[skip * CHANNELS..samples * CHANNELS],
            self.gain,
            1.0,
        );
        self.gain = 1.0;
        self.concealed = 0;
        self.silent = false;
        let lag = if faded || skip > 0 {
            0
        } else {
            self.time_scale(length)
        };
        let pcm = &self.frame[skip * CHANNELS..samples * CHANNELS];
        if lag > 0 {
            stretch(pcm, lag as usize, &mut self.ready);
            self.stats.stretched += lag as u64;
        } else if lag < 0 {
            shrink(pcm, lag.unsigned_abs() as usize, &mut self.ready);
            self.stats.shrunk += lag.unsigned_abs();
        } else {
            self.ready.extend(pcm);
        }
        self.delay += lag as f64;
    }

    /// Whether to repeat (a positive lag) or take out (a negative one) a period of the decoded frame of `length`
    /// samples (in `frame`) to bring the delay to the target; 0 to leave it as it is.
    fn time_scale(&mut self, length: usize) -> i64 {
        let excess = self.delay as i64 - self.target;
        self.adjusting = match self.adjusting {
            0 if excess > TOO_LONG => 1,
            0 if excess < -SETTLED => -1,
            1 if excess <= SETTLED => 0,
            -1 if excess >= SETTLED => 0,
            other => other,
        };
        if self.adjusting == 0 || length < 2 * LAG_MIN {
            return 0;
        }
        let pcm = &self.frame[..length * CHANNELS];
        let (lag, misfit) = best_lag(pcm, LAG_MAX.min(length / 2));
        let quiet = pcm.iter().map(|s| s * s).sum::<f32>() / (pcm.len() as f32) < QUIET;
        if misfit > FIT && !quiet && excess.abs() <= URGENT {
            return 0;
        }
        if self.adjusting > 0 {
            -(lag as i64)
        } else {
            lag as i64
        }
    }

    /// No packet holds the cursor, while sound plays: one is lost (a later one is here), or late, or the sound ended
    /// (none is). Made up, fading out after the first frame.
    fn conceal(&mut self, now: i64, cursor: i64, next: Option<i64>) {
        match next {
            Some(next) => {
                // A gap before the next packet: lost packets, or silence the PC did not send.
                let span = next - cursor;
                let length = span.min(FRAME) / CONCEAL_STEP * CONCEAL_STEP;
                if length == 0 {
                    self.cursor = Some(next);
                    return;
                }
                // In-band FEC carries the audio just before its packet.
                let fec = (span == length)
                    .then(|| self.packets.get(&next).map(|packet| packet.data.clone()))
                    .flatten();
                self.conceal_frame(length, fec.as_deref());
                self.cursor = Some(cursor + length);
            }
            None => {
                self.conceal_frame(FRAME, None);
                self.hold(now, cursor, FRAME);
            }
        }
    }

    /// The timeline waits at `cursor` while `length` samples were made up or silent (late packets then play when
    /// they come), unless that would take the delay past the ceiling.
    fn hold(&mut self, now: i64, cursor: i64, length: i64) {
        let Some(latest) = self.place(now, CEILING) else {
            return;
        };
        let moved = cursor.max(latest);
        self.stats.skipped += (moved - cursor - length).max(0) as u64;
        self.cursor = Some(moved);
        // The delay grew by what was given while the timeline stood: counted at once, as a change of the time scale
        // is, rather than left for the smoothing to find.
        self.delay += (length - (moved - cursor)) as f64;
    }

    fn conceal_frame(&mut self, length: i64, fec: Option<&[u8]>) {
        let length = length as usize;
        let made = self
            .decoder
            .as_mut()
            .and_then(|decoder| decoder.conceal(fec, &mut self.frame, length).ok())
            .unwrap_or(0)
            .min(length);
        self.frame[made * CHANNELS..length * CHANNELS].fill(0.0);
        let end = (1.0 - self.concealed as f32 / (CONCEAL_FRAMES - 1) as f32)
            .max(0.0)
            .min(self.gain);
        fade(&mut self.frame[..length * CHANNELS], self.gain, end);
        self.gain = end;
        self.ready.extend(&self.frame[..length * CHANNELS]);
        self.stats.concealed += length as u64;
        self.concealed += 1;
        if self.concealed >= CONCEAL_FRAMES {
            self.silent = true;
        }
    }

    /// Silence while no packet holds the cursor. With no packet after it, the timeline waits (for late packets) up
    /// to the ceiling; with one, it moves freely to where the target delay puts it, never back and never past that
    /// packet (which plays at once if it is already due).
    fn wait(&mut self, now: i64, cursor: i64, next: Option<i64>) {
        let Some(next) = next else {
            self.silence(FRAME);
            self.hold(now, cursor, FRAME);
            return;
        };
        let ideal = self.place(now, self.target).unwrap_or(cursor);
        if next <= ideal {
            self.stats.skipped += (next - cursor) as u64;
            self.cursor = Some(next);
            self.delay = self.delay_now(now).unwrap_or(0) as f64;
            return;
        }
        let length = (next - cursor).min(FRAME);
        self.silence(length);
        let moved = (ideal + length).max(cursor).min(next);
        self.stats.skipped += (moved - cursor - length).max(0) as u64;
        self.cursor = Some(moved);
        self.delay = self.delay_now(now).unwrap_or(0) as f64;
    }

    fn silence(&mut self, length: i64) {
        let length = length.max(0) as usize;
        self.ready
            .extend(std::iter::repeat_n(0.0, length * CHANNELS));
        self.stats.silence += length as u64;
        self.gain = 0.0;
    }

    /// The app took no samples for a while: the timeline jumps forward to the target, in silence.
    fn cut(&mut self, now: i64) {
        let (Some(cursor), Some(ideal)) = (self.cursor, self.place(now, self.target)) else {
            return;
        };
        self.fade_tail();
        self.stats.cuts += 1;
        self.stats.skipped += (ideal - cursor).max(0) as u64;
        self.cursor = Some(ideal.max(cursor));
        self.silent = true;
        self.concealed = CONCEAL_FRAMES;
        self.adjusting = 0;
        self.delay = self.delay_now(now).unwrap_or(0) as f64;
    }

    /// The timeline ends (cleared, or the PC's sound started again): the next packet starts a new one.
    fn timeline_ends(&mut self) {
        self.packets.clear();
        self.cursor = None;
        self.arrivals.clear();
        self.base = None;
        self.silent = true;
        self.concealed = CONCEAL_FRAMES;
        self.adjusting = 0;
    }

    /// Fades out the last samples waiting to be given, before a jump (no click); the next sound fades in.
    fn fade_tail(&mut self) {
        let samples = (self.ready.len() / CHANNELS).min(TAIL_FADE);
        let start = self.ready.len() - samples * CHANNELS;
        for (i, value) in self.ready.range_mut(start..).enumerate() {
            *value *= 1.0 - (i / CHANNELS + 1) as f32 / samples as f32;
        }
        self.gain = 0.0;
    }
}

/// Ramps the gain of `pcm` (interleaved) from `from` to `to`.
fn fade(pcm: &mut [f32], from: f32, to: f32) {
    if from == 1.0 && to == 1.0 {
        return;
    }
    let samples = (pcm.len() / CHANNELS).max(1);
    for (i, sample) in pcm.as_chunks_mut::<CHANNELS>().0.iter_mut().enumerate() {
        let gain = from + (to - from) * (i + 1) as f32 / samples as f32;
        sample.iter_mut().for_each(|value| *value *= gain);
    }
}

/// The lag (`LAG_MIN` to `most` samples) at which the frame's first period best matches the next one, and how badly
/// (0: alike; 1: unrelated). Taking out or repeating a period of that length then joins sound to like sound.
fn best_lag(pcm: &[f32], most: usize) -> (usize, f32) {
    let mut best = (LAG_MIN, f32::INFINITY);
    for lag in LAG_MIN..=most {
        let span = lag * CHANNELS;
        let (mut differ, mut energy) = (0f32, 0f32);
        for (a, b) in pcm[..span].iter().zip(&pcm[span..2 * span]) {
            differ += (a - b) * (a - b);
            energy += a * a + b * b;
        }
        let misfit = if energy > 0.0 { differ / energy } else { 0.0 };
        if misfit < best.1 {
            best = (lag, misfit);
        }
    }
    best
}

/// The first two periods of `lag` samples crossfaded, from `from` into `into`, onto `out`.
fn crossfade(from: &[f32], into: &[f32], lag: usize, out: &mut VecDeque<f32>) {
    for (i, (a, b)) in from
        .as_chunks::<CHANNELS>()
        .0
        .iter()
        .zip(into.as_chunks::<CHANNELS>().0)
        .enumerate()
    {
        let w = (i + 1) as f32 / (lag + 1) as f32;
        for (a, b) in a.iter().zip(b) {
            out.push_back(a * (1.0 - w) + b * w);
        }
    }
}

/// The frame with its first period taken out: the first two periods crossfaded into one, then the rest.
fn shrink(pcm: &[f32], lag: usize, out: &mut VecDeque<f32>) {
    let span = lag * CHANNELS;
    crossfade(&pcm[..span], &pcm[span..2 * span], lag, out);
    out.extend(&pcm[2 * span..]);
}

/// The frame with its first period repeated: the first period, the second crossfaded into the first, then the
/// frame from its second period on.
fn stretch(pcm: &[f32], lag: usize, out: &mut VecDeque<f32>) {
    let span = lag * CHANNELS;
    out.extend(&pcm[..span]);
    crossfade(&pcm[span..2 * span], &pcm[..span], lag, out);
    out.extend(&pcm[span..]);
}

/// The jitter buffer shared by the engine (which pushes packets as they come) and the app's sound thread (which
/// pulls samples), on the phone's monotonic clock.
pub struct Playout {
    buffer: Mutex<JitterBuffer>,
    epoch: Instant,
}

impl Default for Playout {
    fn default() -> Self {
        Playout::new()
    }
}

impl Playout {
    pub fn new() -> Playout {
        Playout {
            buffer: Mutex::new(JitterBuffer::new()),
            epoch: Instant::now(),
        }
    }

    /// Now in 48 kHz samples.
    fn now(&self) -> i64 {
        self.epoch.elapsed().as_micros() as i64 * 6 / 125
    }

    /// An Opus packet as it came, of the PC's `time_48khz`.
    pub fn push(&self, data: Arc<[u8]>, time_48khz: u64) {
        let now = self.now();
        if let Ok(mut buffer) = self.buffer.lock() {
            buffer.push(time_48khz, data, now);
        }
    }

    /// The next samples (48 kHz stereo float, interleaved) into all of `out`: the PC's sound, made up where packets
    /// are missing, silence where none came. Whether sound plays: false when it has been idle a while (nothing came,
    /// or the session paused), when the app may pause its output and ask again a little later.
    pub fn pull(&self, out: &mut [f32]) -> bool {
        let now = self.now();
        match self.buffer.lock() {
            Ok(mut buffer) => buffer.pull(out, now),
            Err(_) => {
                out.fill(0.0);
                false
            }
        }
    }

    /// As `pull`, in 16-bit samples.
    pub fn pull_i16(&self, out: &mut [i16]) -> bool {
        let now = self.now();
        match self.buffer.lock() {
            Ok(mut buffer) => buffer.pull_i16(out, now),
            Err(_) => {
                out.fill(0);
                false
            }
        }
    }

    /// Forgets the packets (a new session, the app away): the next one starts the sound again.
    pub fn clear(&self) {
        if let Ok(mut buffer) = self.buffer.lock() {
            buffer.clear();
        }
    }

    pub fn stats(&self) -> Stats {
        self.buffer
            .lock()
            .map(|buffer| buffer.stats)
            .unwrap_or_default()
    }

    /// The delay kept and its target, in milliseconds (behind the fastest packet; the output's own buffer adds to
    /// it).
    pub fn delay_ms(&self) -> (f64, f64) {
        self.buffer
            .lock()
            .map(|buffer| (buffer.delay / MS as f64, buffer.target as f64 / MS as f64))
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use opusic_sys::{
        opus_encode_float, opus_encoder_create, opus_encoder_ctl, opus_encoder_destroy,
    };
    use std::os::raw::c_int;

    /// The tone's period: 375 Hz, so a period taken out or repeated leaves it a clean tone (it is the lag found).
    const PERIOD: usize = 128;
    /// The app takes 5 ms at a time, two pulls together every 10 ms (as an output's buffer empties).
    const PULL: i64 = 5 * MS;
    const BURST: i64 = 2;
    /// The network's delay on the fastest path.
    const TRANSIT: i64 = 20 * MS;

    /// `count` packets of the tone at half scale, as the PC sends them: 10 ms, the low-delay mode, 128 kbit/s.
    fn tone(count: usize) -> Vec<Arc<[u8]>> {
        let mut error: c_int = 0;
        // OPUS_APPLICATION_RESTRICTED_LOWDELAY = 2051, OPUS_SET_BITRATE = 4002.
        let encoder = unsafe { opus_encoder_create(48_000, CHANNELS as c_int, 2051, &mut error) };
        assert!(!encoder.is_null() && error == 0);
        assert_eq!(unsafe { opus_encoder_ctl(encoder, 4002, 128_000) }, 0);
        let mut packets = Vec::with_capacity(count);
        let mut input = vec![0f32; FRAME as usize * CHANNELS];
        for index in 0..count {
            for (i, sample) in input.as_chunks_mut::<CHANNELS>().0.iter_mut().enumerate() {
                let n = index * FRAME as usize + i;
                let phase = (n % PERIOD) as f32 / PERIOD as f32;
                sample.fill(0.5 * (2.0 * std::f32::consts::PI * phase).sin());
            }
            let mut packet = [0u8; 1500];
            let length = unsafe {
                opus_encode_float(
                    encoder,
                    input.as_ptr(),
                    FRAME as c_int,
                    packet.as_mut_ptr(),
                    packet.len() as i32,
                )
            };
            assert!(length > 0);
            packets.push(Arc::from(&packet[..length as usize]));
        }
        unsafe { opus_encoder_destroy(encoder) };
        packets
    }

    /// A small deterministic random source (xorshift), for jitter and loss.
    struct Random(u64);

    impl Random {
        /// A number in 0..1.
        fn next(&mut self) -> f64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 >> 11) as f64 / (1u64 << 53) as f64
        }
    }

    /// One packet's arrival: when (the phone's samples), which packet of the tone, its time (the PC's samples).
    #[derive(Clone, Copy)]
    struct Arrival {
        at: i64,
        packet: usize,
        time: u64,
    }

    /// Packets `0..count` sent every 10 ms of the PC's clock (`rate` times as fast as the phone's), each arriving
    /// `TRANSIT` plus `extra(index, sent)` later; None from `extra`: lost.
    fn arrivals(
        count: usize,
        rate: f64,
        mut extra: impl FnMut(usize, i64) -> Option<i64>,
    ) -> Vec<Arrival> {
        (0..count)
            .filter_map(|index| {
                let sent = (index as f64 * FRAME as f64 / rate) as i64;
                extra(index, sent).map(|extra| Arrival {
                    at: sent + TRANSIT + extra,
                    packet: index,
                    time: index as u64 * FRAME as u64,
                })
            })
            .collect()
    }

    /// After a burst of pulls: when, the delay kept and the target (milliseconds), whether sound plays, the counts.
    struct Point {
        at: f64,
        delay: f64,
        target: f64,
        playing: bool,
        stats: Stats,
    }

    struct Run {
        /// Everything given out.
        sound: Vec<f32>,
        points: Vec<Point>,
    }

    impl Run {
        fn between(&self, from: f64, to: f64) -> impl Iterator<Item = &Point> {
            self.points
                .iter()
                .filter(move |point| point.at >= from * 1000.0 && point.at < to * 1000.0)
        }

        /// The least, mean and most delay from `from` to `to` seconds.
        fn delays(&self, from: f64, to: f64) -> (f64, f64, f64) {
            let delays: Vec<f64> = self.between(from, to).map(|point| point.delay).collect();
            let low = delays.iter().copied().fold(f64::MAX, f64::min);
            let high = delays.iter().copied().fold(f64::MIN, f64::max);
            (low, delays.iter().sum::<f64>() / delays.len() as f64, high)
        }

        fn at(&self, seconds: f64) -> &Point {
            self.between(seconds, f64::MAX).next().unwrap()
        }

        fn last(&self) -> Stats {
            self.points.last().unwrap().stats
        }

        /// The numbers of a run from `from` seconds on, printed (`cargo test -- --nocapture`).
        fn print(&self, name: &str, from: f64) {
            let (low, mean, high) = self.delays(from, f64::MAX);
            let stats = self.last();
            let concealed = stats.concealed - self.at(from).stats.concealed;
            println!(
                "{name}: target {} ms, delay {low:.1}/{mean:.1}/{high:.1} ms (least/mean/most from {from} s), \
                 concealed {:.2} % from {from} s, late {}, taken out {:.1} ms, repeated {:.1} ms, \
                 jumped {:.1} ms, cuts {}, restarts {}",
                self.points.last().unwrap().target,
                concealed as f64 * 100.0
                    / ((self.points.last().unwrap().at / 1000.0 - from) * 48_000.0),
                stats.late,
                stats.shrunk as f64 / MS as f64,
                stats.stretched as f64 / MS as f64,
                stats.skipped as f64 / MS as f64,
                stats.cuts,
                stats.restarts,
            );
        }

        /// Samples of the left channel, from `from` seconds of output on, that do not repeat the one a period
        /// before: where the tone was cut, doubled, made up or faded.
        fn broken(&self, from: f64) -> usize {
            let left: Vec<f32> = self.sound.iter().step_by(CHANNELS).copied().collect();
            let from = ((from * 48_000.0) as usize).max(PERIOD);
            (from..left.len())
                .filter(|&i| (left[i] - left[i - PERIOD]).abs() > 0.05)
                .count()
        }
    }

    /// Plays `arrivals` through a jitter buffer for `seconds`, pulled in bursts; `stall`: seconds without pulls.
    fn run(
        packets: &[Arc<[u8]>],
        mut arrivals: Vec<Arrival>,
        seconds: f64,
        stall: Option<(f64, f64)>,
    ) -> Run {
        arrivals.sort_by_key(|arrival| arrival.at);
        let mut buffer = JitterBuffer::new();
        let mut out = vec![0f32; PULL as usize * CHANNELS];
        let (mut sound, mut points) = (Vec::new(), Vec::new());
        let (mut next, mut now, mut pulled) = (0, 0, 0u64);
        while now < (seconds * 48_000.0) as i64 {
            while next < arrivals.len() && arrivals[next].at <= now {
                let arrival = arrivals[next];
                buffer.push(arrival.time, packets[arrival.packet].clone(), arrival.at);
                next += 1;
            }
            let at = now as f64 / MS as f64;
            if !stall.is_some_and(|(from, to)| at >= from * 1000.0 && at < to * 1000.0) {
                let mut playing = false;
                for _ in 0..BURST {
                    playing = buffer.pull(&mut out, now);
                    sound.extend_from_slice(&out);
                    pulled += PULL as u64;
                }
                points.push(Point {
                    at,
                    delay: buffer.delay / MS as f64,
                    target: buffer.target as f64 / MS as f64,
                    playing,
                    stats: buffer.stats,
                });
            }
            now += BURST * PULL;
        }
        // Every sample asked for was given, and each came from somewhere.
        let stats = buffer.stats;
        assert_eq!(sound.len() as u64, pulled * CHANNELS as u64);
        assert_eq!(
            pulled + buffer.ready_samples() as u64 + stats.shrunk,
            stats.played + stats.concealed + stats.silence + stats.stretched,
            "{stats:?}"
        );
        Run { sound, points }
    }

    #[test]
    fn steady_arrivals_keep_the_floor() {
        let packets = tone(1000);
        let run = run(&packets, arrivals(1000, 1.0, |_, _| Some(0)), 10.0, None);
        run.print("steady", 1.0);
        let stats = run.last();
        assert_eq!(
            (stats.late, stats.concealed, stats.cuts),
            (0, 0, 0),
            "{stats:?}"
        );
        assert!(stats.decoded >= 995, "{stats:?}");
        assert_eq!(run.at(5.0).target, 30.0);
        let (low, _, high) = run.delays(1.0, 10.0);
        assert!(low >= 25.0 && high <= 45.0, "delay {low}..{high} ms");
        assert_eq!(run.broken(0.5), 0);
    }

    #[test]
    fn jitter_raises_the_target_and_little_is_lost() {
        let packets = tone(3000);
        let mut random = Random(7);
        // Each packet up to 40 ms late, independently: packets also overtake each other.
        let arrivals = arrivals(3000, 1.0, |_, _| {
            Some((random.next() * 40.0 * MS as f64) as i64)
        });
        let run = run(&packets, arrivals, 30.0, None);
        run.print("jitter 0-40 ms", 5.0);
        let target = run.at(20.0).target;
        assert!((40.0..=60.0).contains(&target), "target {target} ms");
        // Once the target is learnt, hardly anything is made up or comes too late.
        let (learnt, stats) = (run.at(5.0).stats, run.last());
        let concealed = (stats.concealed - learnt.concealed) as f64 / (25.0 * 48_000.0);
        assert!(
            concealed < 0.01,
            "concealed {:.2} % ({stats:?})",
            concealed * 100.0
        );
        assert!(stats.late - learnt.late <= 2, "{stats:?}");
        let (_, mean, high) = run.delays(5.0, 30.0);
        assert!(
            mean <= 70.0 && high <= 100.0,
            "delay mean {mean}, most {high} ms"
        );
    }

    #[test]
    fn bursts_are_absorbed() {
        let packets = tone(2000);
        // As Wi-Fi power saving brings them: held, then let through every 60 ms.
        let window = 60 * MS;
        let arrivals = arrivals(2000, 1.0, |_, sent| {
            Some((sent + window) / window * window - sent)
        });
        let run = run(&packets, arrivals, 20.0, None);
        run.print("bursts every 60 ms", 5.0);
        let target = run.at(15.0).target;
        assert!((55.0..=75.0).contains(&target), "target {target} ms");
        let (learnt, stats) = (run.at(5.0).stats, run.last());
        assert!(
            stats.concealed - learnt.concealed <= 2 * FRAME as u64 && stats.late == learnt.late,
            "{stats:?}"
        );
        let (_, mean, high) = run.delays(5.0, 20.0);
        assert!(
            mean <= 85.0 && high <= 100.0,
            "delay mean {mean}, most {high} ms"
        );
    }

    #[test]
    fn losses_are_concealed_without_delay() {
        let packets = tone(2000);
        let mut random = Random(11);
        let mut lost = 0;
        let arrivals = arrivals(2000, 1.0, |index, _| {
            if index > 10 && random.next() < 0.05 {
                lost += 1;
                None
            } else {
                Some(0)
            }
        });
        let run = run(&packets, arrivals, 20.5, None);
        run.print("5 % loss", 1.0);
        let stats = run.last();
        // One frame made up for each packet lost, and the sound's end faded out over the concealed frames.
        assert_eq!(
            stats.concealed,
            (lost + CONCEAL_FRAMES as u64) * FRAME as u64,
            "{lost} lost ({stats:?})"
        );
        assert_eq!((stats.late, stats.decoded), (0, 2000 - lost), "{stats:?}");
        let (_, _, high) = run.delays(1.0, 20.0);
        assert!(high <= 45.0, "delay up to {high} ms");
    }

    #[test]
    fn reordered_packets_play_in_order() {
        let packets = tone(1000);
        let mut random = Random(5);
        // One packet in ten comes 11 ms late, after the one following it.
        let arrivals = arrivals(1000, 1.0, |index, _| {
            let late = index > 0 && index < 990 && random.next() < 0.1;
            Some(if late { FRAME + MS } else { 0 })
        });
        let run = run(&packets, arrivals, 10.0, None);
        run.print("reordering", 1.0);
        let stats = run.last();
        assert_eq!((stats.late, stats.concealed), (0, 0), "{stats:?}");
        assert!(stats.decoded >= 995, "{stats:?}");
        assert_eq!(run.broken(0.5), 0);
    }

    /// A minute with the PC's clock `rate` times as fast as the phone's: the run, and the samples it gained.
    fn drift(rate: f64) -> (Run, f64) {
        let packets = tone(6000);
        let count = ((59.5 * 100.0 * rate) as usize).min(6000);
        let run = run(&packets, arrivals(count, rate, |_, _| Some(0)), 59.0, None);
        (run, (rate - 1.0) * 59.0 * 48_000.0)
    }

    #[test]
    fn a_faster_pc_clock_is_followed() {
        let (run, gained) = drift(1.001);
        run.print("PC clock +0.1 %", 2.0);
        let stats = run.last();
        assert_eq!(
            (stats.late, stats.concealed, stats.cuts),
            (0, 0, 0),
            "{stats:?}"
        );
        let (low, _, high) = run.delays(2.0, 59.0);
        assert!(low >= 25.0 && high <= 45.0, "delay {low}..{high} ms");
        // What the PC's clock gained was taken out, a period at a time, and the tone never broke.
        let taken = stats.shrunk as f64 - stats.stretched as f64;
        assert!(
            (taken - gained).abs() < 15.0 * MS as f64,
            "{taken} for {gained} ({stats:?})"
        );
        assert_eq!(run.broken(0.5), 0);
    }

    #[test]
    fn a_slower_pc_clock_is_followed() {
        let (run, gained) = drift(0.999);
        run.print("PC clock -0.1 %", 2.0);
        let stats = run.last();
        assert_eq!(
            (stats.late, stats.concealed, stats.cuts),
            (0, 0, 0),
            "{stats:?}"
        );
        let (low, _, high) = run.delays(2.0, 59.0);
        assert!(low >= 25.0 && high <= 45.0, "delay {low}..{high} ms");
        let added = stats.stretched as f64 - stats.shrunk as f64;
        assert!(
            (added + gained).abs() < 15.0 * MS as f64,
            "{added} for {gained} ({stats:?})"
        );
        assert_eq!(run.broken(0.5), 0);
    }

    #[test]
    fn a_delay_spike_is_waited_for() {
        let packets = tone(1500);
        // The packets of 100 ms come all at once, at its end.
        let (from, to) = (500 * FRAME, 510 * FRAME);
        let arrivals = arrivals(1500, 1.0, |_, sent| {
            Some(if (from..to).contains(&sent) {
                to - sent
            } else {
                0
            })
        });
        let run = run(&packets, arrivals, 15.0, None);
        run.print("100 ms spike", 5.0);
        let stats = run.last();
        // None was given up: the timeline waited, concealing, and the delay grew by the spike...
        assert_eq!((stats.late, stats.cuts), (0, 0), "{stats:?}");
        assert!(stats.concealed > 0 && stats.decoded >= 1490, "{stats:?}");
        let (_, _, peak) = run.delays(5.0, 6.0);
        assert!((85.0..=150.0).contains(&peak), "peak {peak} ms");
        // ...and came back down.
        let (_, _, high) = run.delays(8.0, 15.0);
        assert!(high <= 45.0, "delay after the spike up to {high} ms");
    }

    #[test]
    fn silence_from_the_pc_is_jumped() {
        let packets = tone(1000);
        // Nothing sent for three seconds (the PC leaves out silent frames; its time goes on).
        let arrivals = arrivals(1000, 1.0, |index, _| {
            (!(300..600).contains(&index)).then_some(0)
        });
        let run = run(&packets, arrivals, 10.0, None);
        run.print("3 s of silence", 6.2);
        let stats = run.last();
        assert_eq!((stats.late, stats.cuts), (0, 0), "{stats:?}");
        // The sound's end faded out over the concealed frames; silence, then the sound again at the target delay.
        assert_eq!(
            stats.concealed,
            CONCEAL_FRAMES as u64 * FRAME as u64,
            "{stats:?}"
        );
        let (low, _, high) = run.delays(6.2, 10.0);
        assert!(low >= 25.0 && high <= 45.0, "delay {low}..{high} ms");
        // Idle once nothing came for two seconds, playing again with the next packet.
        assert!(run.between(5.1, 6.0).all(|point| !point.playing));
        assert!(run.between(6.1, 9.9).all(|point| point.playing));
        assert_eq!(run.broken(6.5), 0);
    }

    #[test]
    fn a_restarted_stream_starts_a_new_timeline() {
        let packets = tone(1000);
        // The PC's sound starts again from time 0 five seconds in.
        let mut arrivals = arrivals(1000, 1.0, |_, _| Some(0));
        for arrival in &mut arrivals[500..] {
            arrival.time -= 500 * FRAME as u64;
        }
        let run = run(&packets, arrivals, 10.0, None);
        run.print("restart", 6.0);
        let stats = run.last();
        assert_eq!((stats.restarts, stats.late), (1, 0), "{stats:?}");
        assert!(stats.decoded >= 990, "{stats:?}");
        let (_, _, high) = run.delays(6.0, 10.0);
        assert!(high <= 45.0, "delay up to {high} ms");
    }

    #[test]
    fn a_stalled_app_is_cut_back_to_the_target() {
        let packets = tone(1000);
        let run = run(
            &packets,
            arrivals(1000, 1.0, |_, _| Some(0)),
            10.0,
            Some((3.0, 4.0)),
        );
        run.print("app stalled 1 s", 4.5);
        let stats = run.last();
        assert_eq!(stats.cuts, 1, "{stats:?}");
        let (low, _, high) = run.delays(4.5, 10.0);
        assert!(low >= 25.0 && high <= 45.0, "delay {low}..{high} ms");
    }

    #[test]
    fn the_shared_buffer_gives_silence_before_any_sound() {
        let playout = Playout::new();
        let mut out = vec![1i16; 480];
        assert!(!playout.pull_i16(&mut out));
        assert!(out.iter().all(|&sample| sample == 0));
        playout.push(tone(1)[0].clone(), 0);
        let mut out = vec![1f32; 480];
        assert!(playout.pull(&mut out));
        playout.clear();
        assert!(!playout.pull(&mut out));
        assert_eq!(playout.stats().received, 1);
    }
}
