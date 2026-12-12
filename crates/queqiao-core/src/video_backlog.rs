//! Limits for low-latency viewers and a gradual sender rate reduction under load.

use std::time::{Duration, Instant};

pub const TRANSPORT_FRAMES: usize = 24;
pub const DECODER_FRAMES: usize = 12;
pub const MAX_FRAME_AGE: Duration = Duration::from_millis(150);

#[derive(Default)]
pub struct VideoProtection {
    cap: Option<u8>,
    next_reduction: Option<Instant>,
    next_raise: Option<Instant>,
    // Previous working rate and time of the last upward probe.
    raised_from: Option<(u8, Instant)>,
    // If that probe quickly fell behind, continue at its previous rate before retrying.
    probe_ceiling: Option<(u8, Instant)>,
    decode_us: [u32; 8],
    samples: usize,
    sample_start: Option<Instant>,
    measured: Option<(Instant, u8)>,
    shown: usize,
    skipped: usize,
}

const RATES: [u8; 8] = [30, 45, 60, 90, 120, 144, 165, 240];
const SAMPLE_WINDOW: Duration = Duration::from_millis(500);
const RAISE_INTERVAL: Duration = Duration::from_millis(250);
// Queue depth and decoder timings can both report the same frames still in flight.
const REDUCTION_INTERVAL: Duration = Duration::from_millis(500);

fn ceiling(requested: u8) -> u8 {
    if requested == 0 { 240 } else { requested }
}

impl VideoProtection {
    pub fn cap(&self) -> Option<u8> {
        self.cap
    }

    fn recent_rate(&self, now: Instant) -> Option<u8> {
        self.measured
            .filter(|(at, _)| now.saturating_duration_since(*at) <= SAMPLE_WINDOW)
            .map(|(_, rate)| rate)
    }

    fn probe_ceiling(&self, now: Instant) -> u8 {
        self.probe_ceiling
            .filter(|(_, until)| now < *until)
            .map_or(240, |(rate, _)| rate)
    }

    fn raised(&mut self, now: Instant, from: u8) {
        self.raised_from = Some((from, now));
        self.next_raise = Some(now + RAISE_INTERVAL);
    }

    fn reduced(&mut self, now: Instant) {
        if let Some((previous, started)) = self.raised_from.take()
            && now.saturating_duration_since(started) <= Duration::from_secs(1)
        {
            self.probe_ceiling = Some((previous, now + Duration::from_secs(10)));
        }
        self.next_reduction = Some(now + REDUCTION_INTERVAL);
        self.next_raise = Some(now + Duration::from_secs(2));
    }

    /// The first fast drag can be much more expensive than the still desktop.
    /// Start at most one step above the working rate, then measure the new motion.
    pub fn select(&mut self, now: Instant, previous: u8, requested: u8) -> u8 {
        let previous = self.cap.unwrap_or(ceiling(previous));
        let wanted = ceiling(requested);
        let mut sustainable = self.recent_rate(now).unwrap_or(previous);
        self.raised_from = None;
        if wanted > previous {
            self.samples = 0;
            let step = RATES
                .into_iter()
                .find(|&rate| rate > previous)
                .unwrap_or(wanted);
            sustainable = sustainable.min(step).min(self.probe_ceiling(now));
            if self.next_raise.is_some_and(|until| now < until) {
                sustainable = sustainable.min(previous);
            }
            if sustainable > previous {
                self.raised(now, previous);
            }
        }
        self.cap = (sustainable < wanted).then_some(sustainable);
        self.cap.unwrap_or(requested)
    }

    /// Inter-frame service time includes the GPU handoff. Use the upper quartile
    /// and leave headroom for the window and the transport. Revisit a cap while
    /// pictures are coming through so a short overload doesn't last all session.
    pub fn decoded(
        &mut self,
        now: Instant,
        requested: u8,
        elapsed: Duration,
        drained: bool,
    ) -> Option<u8> {
        if self.samples == 0
            || self
                .sample_start
                .is_some_and(|at| now.saturating_duration_since(at) > SAMPLE_WINDOW)
        {
            self.sample_start = Some(now);
            self.samples = 0;
        }
        self.decode_us[self.samples] = elapsed.as_micros().clamp(1, u32::MAX as u128) as u32;
        self.samples += 1;
        if !drained {
            self.next_raise = Some(now + Duration::from_secs(2));
        }
        if self.samples < self.decode_us.len() {
            return None;
        }
        self.samples = 0;
        self.decode_us.sort_unstable();
        let budget = 850_000 / self.decode_us[5];
        let measured = RATES
            .into_iter()
            .rev()
            .find(|&f| u32::from(f) <= budget)
            .unwrap_or(30);
        self.measured = Some((now, measured));
        let wanted = ceiling(requested);
        let current = self.cap.unwrap_or(wanted);
        let safe = measured.min(wanted);
        let next = if safe < current {
            // With no queue, a source delivering fewer pictures than requested
            // is already within capacity. Apply this estimate on the next click.
            if drained || self.next_reduction.is_some_and(|until| now < until) {
                return None;
            }
            self.reduced(now);
            safe
        } else {
            let safe = safe.min(self.probe_ceiling(now));
            if safe <= current || self.next_raise.is_some_and(|until| now < until) {
                return None;
            }
            self.raised(now, current);
            RATES
                .into_iter()
                .find(|&f| f > current)
                .unwrap_or(safe)
                .min(safe)
        };
        self.cap = (next < wanted).then_some(next);
        Some(self.cap.unwrap_or(requested))
    }

    /// Presentation reports are drained every UI iteration, often one at a time.
    pub fn presentation_drops(&mut self, shown: usize, skipped: usize) -> bool {
        self.shown += shown;
        self.skipped += skipped;
        let total = self.shown + self.skipped;
        if total < 16 {
            return false;
        }
        let overloaded = self.skipped * 4 >= total;
        self.shown = 0;
        self.skipped = 0;
        overloaded
    }

    /// Reduce only the frame rate, keeping the picture size and quality selection.
    pub fn overrun(&mut self, now: Instant, requested: u8) -> Option<u8> {
        if self.next_reduction.is_some_and(|deadline| now < deadline) {
            return None;
        }
        self.next_raise = Some(now + Duration::from_secs(2));
        let requested = ceiling(requested);
        let current = self.cap.map_or(requested, |cap| cap.min(requested));
        let fps = [120, 90, 60, 30].into_iter().find(|&fps| fps < current)?;
        let fps = self
            .recent_rate(now)
            .filter(|&measured| measured < current)
            .map_or(fps, |measured| measured.min(120));
        self.cap = Some(fps);
        self.reduced(now);
        Some(fps)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frames(rate: &mut VideoProtection, now: Instant, requested: u8, ms: u64) -> Option<u8> {
        (0..8)
            .filter_map(|_| rate.decoded(now, requested, Duration::from_millis(ms), true))
            .last()
    }

    #[test]
    fn fast_drag_starts_with_the_rate_the_decoder_can_sustain() {
        let now = Instant::now();
        let mut rate = VideoProtection::default();
        assert_eq!(frames(&mut rate, now, 60, 9), None);
        assert_eq!(rate.select(now, 60, 240), 90);
        assert_eq!(rate.select(now, 240, 30), 30);
        assert_eq!(rate.cap(), None);
    }

    #[test]
    fn idle_desktop_timings_cannot_raise_the_rate_for_a_new_drag() {
        let now = Instant::now();
        let mut rate = VideoProtection::default();
        frames(&mut rate, now, 60, 2);
        let click = now + Duration::from_secs(3);
        assert_eq!(rate.select(click, 60, 240), 60);
        for i in 0..7 {
            assert_eq!(
                rate.decoded(
                    click + Duration::from_millis(i * 10),
                    240,
                    Duration::from_millis(10),
                    true
                ),
                None
            );
        }
        assert_eq!(
            rate.decoded(
                click + Duration::from_millis(70),
                240,
                Duration::from_millis(10),
                true
            ),
            None
        );
        assert_eq!(rate.cap(), Some(60));
    }

    #[test]
    fn a_fast_sample_on_click_probes_one_step_and_recovers_the_full_request() {
        let now = Instant::now();
        let mut rate = VideoProtection::default();
        frames(&mut rate, now, 60, 2);
        assert_eq!(rate.select(now, 60, 240), 90);
        assert_eq!(frames(&mut rate, now, 240, 2), None);
        for (i, expected) in [120, 144, 165, 240].into_iter().enumerate() {
            assert_eq!(
                frames(&mut rate, now + RAISE_INTERVAL * (i as u32 + 1), 240, 2),
                Some(expected)
            );
        }
        assert_eq!(rate.cap(), None);
    }

    #[test]
    fn a_reduction_from_decode_timings_keeps_the_queue_cooldown() {
        let now = Instant::now();
        let mut rate = VideoProtection::default();
        let cut = (0..8)
            .filter_map(|_| rate.decoded(now, 240, Duration::from_millis(9), false))
            .last();
        assert_eq!(cut, Some(90));
        assert_eq!(
            frames(&mut rate, now + Duration::from_secs(1), 240, 2),
            None
        );
        assert_eq!(
            frames(&mut rate, now + Duration::from_secs(2), 240, 2),
            Some(120)
        );
    }

    #[test]
    fn frames_in_flight_do_not_reduce_the_rate_twice() {
        let now = Instant::now();
        let mut rate = VideoProtection::default();
        assert_eq!(rate.overrun(now, 90), Some(60));
        let slow = |rate: &mut VideoProtection, at| {
            (0..8)
                .filter_map(|_| rate.decoded(at, 90, Duration::from_millis(16), false))
                .last()
        };
        assert_eq!(slow(&mut rate, now + Duration::from_millis(20)), None);
        assert_eq!(slow(&mut rate, now + REDUCTION_INTERVAL), Some(45));
        assert_eq!(rate.overrun(now + REDUCTION_INTERVAL, 90), None);
    }

    #[test]
    fn quickly_failed_probe_keeps_the_working_rate_before_retrying() {
        let now = Instant::now();
        let mut rate = VideoProtection::default();
        frames(&mut rate, now, 60, 2);
        assert_eq!(rate.select(now, 60, 240), 90);
        let pressure = now + Duration::from_millis(200);
        assert_eq!(rate.overrun(pressure, 240), Some(60));
        let calm = pressure + Duration::from_secs(3);
        assert_eq!(frames(&mut rate, calm, 240, 2), None);
        assert_eq!(rate.select(calm, 240, 240), 60);
        assert_eq!(
            frames(&mut rate, pressure + Duration::from_secs(10), 240, 2),
            Some(90)
        );
    }

    #[test]
    fn unknown_capacity_starts_at_the_working_rate_and_recovers_to_automatic() {
        let now = Instant::now();
        let mut rate = VideoProtection::default();
        assert_eq!(rate.select(now, 60, 0), 60);
        for (second, expected) in [90, 120, 144, 165, 0].into_iter().enumerate() {
            assert_eq!(
                frames(&mut rate, now + Duration::from_secs(second as u64), 0, 2),
                Some(expected)
            );
        }
        assert_eq!(rate.cap(), None);
        let pressure = now + Duration::from_secs(10);
        assert_eq!(rate.overrun(pressure, 240), Some(120));
        assert_eq!(rate.select(pressure, 240, 240), 120);
        assert_eq!(frames(&mut rate, pressure, 240, 2), None);
        assert_eq!(
            frames(&mut rate, pressure + Duration::from_secs(3), 240, 2),
            Some(144)
        );
    }

    #[test]
    fn individual_mailbox_drops_count_across_ui_iterations() {
        let mut rate = VideoProtection::default();
        for _ in 0..3 {
            assert!(!rate.presentation_drops(3, 1));
        }
        assert!(rate.presentation_drops(3, 1));
        assert!(!rate.presentation_drops(15, 1));
    }
}
