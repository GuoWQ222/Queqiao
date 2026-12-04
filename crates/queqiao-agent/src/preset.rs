//! The NVIDIA encoder's preset from the encode times this session measures (queqiao_codec's nvenc_preset.rs; the user's
//! choice, 2026-12-05): the sharpest of P4, P3 and P2 whose encode time (95th percentile) fits in 75 % of a frame's
//! time. The session thread says how slow this PC's GPU is against the card the presets were measured on
//! (`queqiao_codec::want_nvenc_slowness`), and every NVENC encoder opened on it takes the preset that fits its own
//! picture and rate. A span over the budget twice in a row: a faster preset at once. Room for a sharper one for a
//! while: that one, at most once a minute. Each step is a new encoder and a keyframe. The slowness found is kept for the
//! next session (nvenc_speed.txt).

use std::time::{Duration, Instant};

/// One span of encode times: at least this long, and this many frames (a still screen sends few).
const SPAN: Duration = Duration::from_secs(2);
const SPAN_FRAMES: usize = 30;
/// Spans over the budget in a row before a faster preset.
const OVER_SPANS: u32 = 2;
/// Spans in a row with room for a sharper preset before it is taken, and the least time between two steps up.
const ROOM_SPANS: u32 = 5;
const STEP_UP_GAP: Duration = Duration::from_secs(60);
/// A sharper preset needs its expected time within this share of the budget (it may come out slower than expected).
const ROOM: f64 = 0.85;
/// A new span's slowness counts this much in the one kept (the rest is the earlier spans').
const NEW_WEIGHT: f64 = 0.3;

/// Watches the encode times of a session whose encoder is NVIDIA's and says when its preset should change.
pub(crate) struct PresetWatch {
    samples: Vec<f64>,
    span_started: Instant,
    over: u32,
    room: u32,
    last_step: Option<Instant>,
    /// This GPU's encode time over the expected one (1: the measured card), as kept and measured.
    slowness: f64,
    measured: bool,
}

/// A change of preset: the slowness for the next encoder (it then takes the preset that fits), and why.
pub(crate) struct Step {
    pub(crate) slowness: f64,
    pub(crate) from: u8,
    pub(crate) to: u8,
    pub(crate) why: String,
}

impl PresetWatch {
    /// Starting from the slowness kept from earlier sessions (1 if none), which the session thread then uses.
    pub(crate) fn start(now: Instant) -> Self {
        let slowness = kept_slowness().unwrap_or(1.0);
        queqiao_codec::want_nvenc_slowness(slowness);
        queqiao_codec::want_nvenc_frame_rate(0);
        Self {
            samples: Vec::new(),
            span_started: now,
            over: 0,
            room: 0,
            last_step: None,
            slowness,
            measured: false,
        }
    }

    /// An encode time (ms) of a frame that is not a keyframe (keyframes take longer and are rare).
    pub(crate) fn sample(&mut self, ms: f64) {
        if self.samples.len() < 4096 {
            self.samples.push(ms);
        }
    }

    /// A new encoder (another codec, size or rate, or a step): its times start a new span.
    pub(crate) fn restart(&mut self, now: Instant) {
        self.samples.clear();
        self.span_started = now;
        self.over = 0;
        self.room = 0;
    }

    /// The slowness measured in this session, if a span was measured.
    pub(crate) fn measured(&self) -> Option<f64> {
        self.measured.then_some(self.slowness)
    }

    /// After each frame: a step when the encoder (`encoder`'s name, its `width` x `height` picture at `fps`) should be
    /// made again with another preset. Nothing for an encoder other than NVIDIA's, or one whose preset was forced.
    pub(crate) fn check(
        &mut self,
        now: Instant,
        encoder: &str,
        width: u32,
        height: u32,
        fps: u32,
    ) -> Option<Step> {
        if now.duration_since(self.span_started) < SPAN || self.samples.len() < SPAN_FRAMES {
            return None;
        }
        let p95 = percentile_95(&mut self.samples);
        self.samples.clear();
        self.span_started = now;
        let current = queqiao_codec::nvenc_preset_of(encoder)?;
        if std::env::var_os("QUEQIAO_NVENC_PRESET").is_some()
            || !queqiao_codec::NVENC_PRESETS.contains(&current)
        {
            return None;
        }
        let expected = queqiao_codec::expected_encode_ms(current, width, height, 1.0);
        if expected <= 0.0 {
            return None;
        }
        let now_slowness = p95 / expected;
        self.slowness = if self.measured {
            self.slowness * (1.0 - NEW_WEIGHT) + now_slowness * NEW_WEIGHT
        } else {
            now_slowness
        };
        self.measured = true;
        let budget = queqiao_codec::encode_budget_ms(fps);
        let fastest = queqiao_codec::NVENC_PRESETS[queqiao_codec::NVENC_PRESETS.len() - 1];
        if p95 > budget {
            self.room = 0;
            self.over += 1;
            if self.over < OVER_SPANS || current == fastest {
                return None;
            }
            self.over = 0;
            // At least as slow as this span says, so this preset no longer fits: a faster one.
            let slowness = self.slowness.max(now_slowness);
            let to = queqiao_codec::fitting_preset(width, height, fps, slowness);
            if to >= current {
                return None;
            }
            self.slowness = slowness;
            self.last_step = Some(now);
            return Some(Step {
                slowness,
                from: current,
                to,
                why: format!(
                    "the encoding took {p95:.1} ms (p95) of the {budget:.1} ms it may take at {fps} fps"
                ),
            });
        }
        self.over = 0;
        // The sharpest preset expected within ROOM of the budget (as slow again by 1 / ROOM): the encoder opened next
        // takes it with this slowness.
        let slowness = self.slowness / ROOM;
        let to = queqiao_codec::fitting_preset(width, height, fps, slowness);
        if to <= current {
            self.room = 0;
            return None;
        }
        self.room += 1;
        if self.room < ROOM_SPANS
            || self
                .last_step
                .is_some_and(|last| now.duration_since(last) < STEP_UP_GAP)
        {
            return None;
        }
        self.room = 0;
        self.last_step = Some(now);
        let wanted = queqiao_codec::expected_encode_ms(to, width, height, self.slowness);
        Some(Step {
            slowness,
            from: current,
            to,
            why: format!(
                "the encoding took {p95:.1} ms (p95) of the {budget:.1} ms it may take at {fps} fps: P{to} is \
                 expected to take {wanted:.1}"
            ),
        })
    }
}

/// The 95th percentile of `values` (sorted in place).
fn percentile_95(values: &mut [f64]) -> f64 {
    values.sort_by(f64::total_cmp);
    let at = ((values.len() as f64 * 0.95).ceil() as usize).clamp(1, values.len()) - 1;
    values[at]
}

/// The file that keeps this PC's GPU slowness between sessions: one number.
fn speed_file() -> Option<std::path::PathBuf> {
    queqiao_core::config_folder()
        .ok()
        .map(|folder| folder.join("nvenc_speed.txt"))
}

fn kept_slowness() -> Option<f64> {
    let text = std::fs::read_to_string(speed_file()?).ok()?;
    text.trim()
        .parse::<f64>()
        .ok()
        .filter(|s| s.is_finite() && (0.1..=20.0).contains(s))
}

/// Keeps `slowness` for the next session.
pub(crate) fn keep_slowness(slowness: f64) {
    if !(slowness.is_finite() && (0.1..=20.0).contains(&slowness)) {
        return;
    }
    if let Some(path) = speed_file() {
        let _ = std::fs::write(path, format!("{slowness:.3}\n"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NVENC: &str = "NVIDIA NVENC H.264 4:2:0 (direct, API 12.0), preset P4";

    fn watch(now: Instant) -> PresetWatch {
        PresetWatch {
            samples: Vec::new(),
            span_started: now,
            over: 0,
            room: 0,
            last_step: None,
            slowness: 1.0,
            measured: false,
        }
    }

    /// One span of `frames` encodes of `ms` each, then the check.
    fn span(
        watch: &mut PresetWatch,
        now: &mut Instant,
        ms: f64,
        name: &str,
        size: (u32, u32),
        fps: u32,
    ) -> Option<Step> {
        for _ in 0..60 {
            watch.sample(ms);
        }
        *now += SPAN;
        watch.check(*now, name, size.0, size.1, fps)
    }

    #[test]
    fn a_preset_too_slow_twice_gives_way_to_a_faster_one() {
        let start = Instant::now();
        let mut now = start;
        let mut w = watch(start);
        // 1440p at 144 fps leaves 5.2 ms: 6 ms (a slower card) is over it.
        assert!(span(&mut w, &mut now, 6.0, NVENC, (2560, 1440), 144).is_none());
        let step = span(&mut w, &mut now, 6.0, NVENC, (2560, 1440), 144).expect("a step");
        assert_eq!((step.from, step.to), (4, 3));
        assert!(step.slowness > 1.1, "{}", step.slowness);
        // The next encoder takes P3 with it.
        assert_eq!(
            queqiao_codec::fitting_preset(2560, 1440, 144, step.slowness),
            3
        );
    }

    #[test]
    fn room_for_a_sharper_preset_takes_it_after_a_while_and_not_often() {
        let start = Instant::now();
        let mut now = start;
        let mut w = watch(start);
        let p2 = "NVIDIA NVENC H.264 4:2:0 (direct, API 12.0), preset P2";
        let p3 = "NVIDIA NVENC H.264 4:2:0 (direct, API 12.0), preset P3";
        // 1440p at 165 fps leaves 4.5 ms: P2 at 2.5 ms has room for P3, not for P4.
        let steps: Vec<Option<Step>> = (0..ROOM_SPANS)
            .map(|_| span(&mut w, &mut now, 2.5, p2, (2560, 1440), 165))
            .collect();
        assert!(steps[..steps.len() - 1].iter().all(Option::is_none));
        let step = steps.last().unwrap().as_ref().expect("a step up");
        assert_eq!((step.from, step.to), (2, 3));
        assert_eq!(
            queqiao_codec::fitting_preset(2560, 1440, 165, step.slowness),
            3
        );
        // P3 at 2.4 ms: room for P4, but not within a minute of the last step.
        for _ in 0..10 {
            assert!(span(&mut w, &mut now, 2.4, p3, (2560, 1440), 165).is_none());
        }
        let later = (0..30)
            .find_map(|_| span(&mut w, &mut now, 2.4, p3, (2560, 1440), 165))
            .expect("a step up after a minute");
        assert_eq!((later.from, later.to), (3, 4));
        assert!(now.duration_since(start) >= STEP_UP_GAP + SPAN * ROOM_SPANS);
        // 1080p at 60 fps with P2 at 1.6 ms: straight to P4, the sharpest that fits.
        let mut q = watch(start);
        let mut t = start;
        let jump = (0..ROOM_SPANS)
            .find_map(|_| span(&mut q, &mut t, 1.6, p2, (1920, 1080), 60))
            .expect("a step up");
        assert_eq!((jump.from, jump.to), (2, 4));
    }

    #[test]
    fn other_encoders_and_quiet_screens_are_left_alone() {
        let start = Instant::now();
        let mut now = start;
        let mut w = watch(start);
        for _ in 0..3 {
            assert!(
                span(
                    &mut w,
                    &mut now,
                    30.0,
                    "NVIDIA H.264 Encoder MFT",
                    (2560, 1440),
                    144
                )
                .is_none()
            );
        }
        // A few frames in a long time: no span yet.
        let mut q = watch(start);
        for _ in 0..5 {
            q.sample(30.0);
        }
        assert!(
            q.check(start + Duration::from_secs(60), NVENC, 2560, 1440, 144)
                .is_none()
        );
        // P2 too slow has nowhere to go.
        let p2 = "NVIDIA NVENC H.264 4:2:0 (direct, API 12.0), preset P2";
        let mut s = watch(start);
        let mut t = start;
        for _ in 0..4 {
            assert!(span(&mut s, &mut t, 30.0, p2, (3840, 2160), 240).is_none());
        }
    }

    #[test]
    fn the_95th_percentile_is_the_value_under_which_95_in_100_lie() {
        let mut values: Vec<f64> = (1..=100).map(f64::from).collect();
        values.reverse();
        assert_eq!(percentile_95(&mut values), 95.0);
        assert_eq!(percentile_95(&mut [7.0]), 7.0);
    }
}
