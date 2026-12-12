//! The main screen supplies evidence of demand. TWCC counts confirmed transport bytes,
//! including other tracks and retransmissions, so compare it with the whole session budget.
use std::time::{Duration, Instant};

use crate::session::{BANDWIDTH_SHARE, MIN_BITRATE, capacity_for_picture};
use queqiao_transport::DeliverySample;

#[derive(Default)]
pub(crate) struct Delivery {
    previous: Option<DeliverySample>,
    changed: u32,
    changed_bytes: u64,
    queue: Duration,
    bad: u8,
    severe: u8,
    good: u8,
    last_report: Option<(Instant, bool)>,
    last_busy: Option<Instant>,
    pub(crate) limit: Option<u64>,
}

impl Delivery {
    pub(crate) fn frame(&mut self, bytes: usize) {
        self.changed = self.changed.saturating_add(1);
        self.changed_bytes = self.changed_bytes.saturating_add(bytes as u64);
    }

    pub(crate) fn queue(&mut self, backlog: Duration) {
        self.queue = self.queue.max(backlog);
    }

    /// A report is the required kbit/s on a constrained path or the delivered kbit/s on a
    /// healthy one. Both require consecutive moving windows. A single burst earns neither.
    pub(crate) fn sample(
        &mut self,
        sample: DeliverySample,
        picture_bps: u32,
        picture_share: f64,
        probe_ceiling: u64,
    ) -> Option<(u32, bool)> {
        let frames = std::mem::take(&mut self.changed);
        let changed_bytes = std::mem::take(&mut self.changed_bytes);
        let queue = std::mem::take(&mut self.queue);
        let before = self.previous.replace(sample)?;
        let at = sample.at;
        let seconds = at.saturating_duration_since(before.at).as_secs_f64();
        if self
            .last_busy
            .is_some_and(|last| at.saturating_duration_since(last) > Duration::from_secs(30))
        {
            self.limit = None;
        }
        if !(0.5..=2.0).contains(&seconds)
            || (sample.loss.is_none()
                && sample.receiver_loss.is_none()
                && sample.acknowledged == before.acknowledged)
            || sample.relay != before.relay
            || sample.acknowledged < before.acknowledged
            || frames < 2
            || changed_bytes == 0
        {
            self.good = 0;
            self.bad = 0;
            self.severe = 0;
            return None;
        }
        self.last_busy = Some(at);
        let confirmed = (sample.acknowledged - before.acknowledged) as f64 * 8.0 / seconds;
        let offered =
            sample.offered_video.saturating_sub(before.offered_video) as f64 * 8.0 / seconds;
        let allocated = f64::from(picture_bps) / picture_share;
        let target = allocated.min(offered);
        if target <= 0.0 {
            self.bad = 0;
            self.severe = 0;
            self.good = 0;
            return None;
        }
        // A long feedback delay can evict the TWCC records before their ACKs arrive.
        // The independent RTCP report still describes the share of video packets received.
        let loss = sample.loss_fraction();
        let received = if confirmed > 0.0 {
            confirmed
        } else if let Some(loss) = sample.receiver_loss {
            offered * (1.0 - f64::from(loss.clamp(0.0, 1.0)))
        } else {
            0.0
        };
        let short = received < target * 0.9;
        let moving_bps = changed_bytes as f64 * 8.0 / seconds;
        // Backpressure may stop the encoder before a second moving window arrives.
        // Act while the send queue, actual acknowledgements and heavy loss agree.
        let collapse = confirmed > 0.0
            && loss >= 0.20
            && confirmed < target * 0.70
            && moving_bps >= offered * 0.4
            && queue >= Duration::from_millis(100);
        let severe = received < offered * 0.45
            && moving_bps >= offered * 0.4
            && (confirmed > 0.0 || sample.receiver_loss.is_some_and(|loss| loss > 0.45));
        self.severe = if severe {
            self.severe.saturating_add(1)
        } else {
            0
        };
        // At a low pacing ceiling a single intact frame can spend >80 ms in our own
        // queue. When the peer confirms almost the full paced rate, let the cap rise.
        let at_cap = self
            .limit
            .is_some_and(|cap| confirmed >= cap as f64 * 0.8 && loss < 0.015 && !severe);
        let bad = severe
            || (loss >= 0.03 && (short || queue >= Duration::from_millis(100)))
            || (!at_cap && short && queue >= Duration::from_millis(150));
        let healthy = confirmed > 0.0
            && moving_bps >= f64::from(picture_bps) * 0.5
            && loss < 0.015
            && (at_cap || (queue < Duration::from_millis(80) && received >= target * 0.75));
        self.bad = if bad { self.bad.saturating_add(1) } else { 0 };
        self.good = if healthy {
            self.good.saturating_add(1)
        } else {
            0
        };
        if collapse || self.severe >= 2 || self.bad >= 3 {
            // Moderate losses cut at most a quarter. A sustained collapse follows delivery directly.
            let reduction = (0.9 * received / target).clamp(0.75, 0.90);
            let limit = if collapse || self.severe >= 2 {
                // Measured delivered traffic is the entire wire budget, including repairs.
                (received * 0.95) as u64
            } else {
                (allocated * reduction / BANDWIDTH_SHARE) as u64
            };
            self.limit = Some(
                self.limit
                    .unwrap_or(u64::MAX)
                    .min(limit.max(capacity_for_picture(MIN_BITRATE))),
            );
            self.bad = 0;
            self.severe = 0;
        } else if self.good >= 3 {
            if let Some(limit) = self.limit {
                let raised = limit + limit / 10;
                // The estimator can sit at our own cap. Release it in steps up to the
                // configured ceiling, independently of the currently capped estimate.
                self.limit = (raised < probe_ceiling).then_some(raised);
            }
            // Keep increasing once per sample while delivery stays healthy. A bad or
            // inconclusive interval requires three fresh healthy samples again.
        } else {
            return None;
        }
        let gap = if bad { 15 } else { 30 };
        if self.last_report.is_some_and(|(last, was_bad)| {
            bad == was_bad && at.saturating_duration_since(last) < Duration::from_secs(gap)
        }) {
            return None;
        }
        self.last_report = Some((at, bad));
        // A healthy sample proves no more than the picture actually needed.
        let bps = if bad { target } else { received.min(target) };
        Some(((bps / 1000.0).round().max(1.0) as u32, bad))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Session {
        delivery: Delivery,
        now: DeliverySample,
    }

    impl Session {
        fn new() -> Self {
            let now = DeliverySample {
                at: Instant::now(),
                acknowledged: 0,
                offered_video: 0,
                relay: None,
                loss: None,
                receiver_loss: None,
            };
            let mut delivery = Delivery::default();
            delivery.sample(now, 8_000_000, 1.0, 10_000_000);
            Self { delivery, now }
        }

        fn second(
            &mut self,
            moving: bool,
            received: u64,
            loss: Option<f32>,
            queue_ms: u64,
        ) -> Option<(u32, bool)> {
            self.now.at += Duration::from_secs(1);
            self.now.acknowledged += received;
            self.now.loss = loss;
            if moving {
                self.now.offered_video += 1_000_000;
                for _ in 0..20 {
                    self.delivery.frame(50_000);
                }
            }
            self.delivery.queue(Duration::from_millis(queue_ms));
            self.delivery.sample(self.now, 8_000_000, 1.0, 12_000_000)
        }
    }

    #[test]
    fn heavy_loss_with_a_growing_queue_cuts_before_backpressure_stops_the_encoder() {
        let mut s = Session::new();
        assert_eq!(s.second(true, 600_000, Some(0.35), 125), Some((8000, true)));
        assert_eq!(s.delivery.limit, Some(4_560_000));
        let mut quiet = Session::new();
        assert_eq!(quiet.second(true, 600_000, Some(0.35), 10), None);
        assert_eq!(quiet.delivery.limit, None);
    }

    #[test]
    fn static_pictures_missing_feedback_and_isolated_loss_do_not_reduce_bitrate() {
        let mut s = Session::new();
        for _ in 0..10 {
            assert_eq!(s.second(false, 100, Some(0.10), 200), None);
            assert_eq!(s.second(true, 500_000, Some(0.10), 200), None);
            assert_eq!(s.second(true, 0, None, 200), None);
        }
        assert!(s.delivery.limit.is_none());
    }

    #[test]
    fn severe_shortfall_uses_delivered_bytes_including_repairs() {
        let mut s = Session::new();
        assert_eq!(s.second(true, 250_000, None, 0), None);
        assert_eq!(s.delivery.limit, None);
        assert_eq!(s.second(true, 250_000, None, 0), Some((8000, true)));
        assert_eq!(s.delivery.limit, Some(1_900_000));
    }

    #[test]
    fn a_saturated_local_pacer_does_not_trap_a_recovered_link_at_the_floor() {
        let mut s = Session::new();
        for _ in 0..2 {
            s.second(true, 20_000, Some(0.95), 300);
        }
        let floor = capacity_for_picture(MIN_BITRATE);
        assert_eq!(s.delivery.limit, Some(floor));
        for i in 1..=5 {
            s.delivery.frame(32_000);
            s.delivery.frame(32_000);
            s.delivery.queue(Duration::from_millis(220));
            s.now.at += Duration::from_secs(1);
            s.now.offered_video += 64_000;
            s.now.acknowledged += 64_000;
            s.now.loss = Some(0.0);
            s.delivery.sample(s.now, MIN_BITRATE, 1.0, 12_000_000);
            if i < 3 {
                assert_eq!(s.delivery.limit, Some(floor));
            }
        }
        assert!(s.delivery.limit.unwrap() > floor);
    }

    #[test]
    fn fresh_receiver_loss_works_without_twcc_but_silence_and_path_changes_break_the_run() {
        let mut s = Session::new();
        s.now.receiver_loss = Some(0.75);
        assert_eq!(s.second(true, 0, None, 0), None);
        s.now.receiver_loss = None;
        assert_eq!(s.second(true, 0, None, 0), None);
        s.now.receiver_loss = Some(0.75);
        assert_eq!(s.second(true, 0, None, 0), None);
        s.now.relay = Some("192.0.2.1".parse().unwrap());
        assert_eq!(s.second(true, 0, None, 0), None);
        assert_eq!(s.second(true, 0, None, 0), None);
        assert_eq!(s.delivery.limit, None);
        assert_eq!(s.second(true, 0, None, 0), Some((8000, true)));
        assert_eq!(s.delivery.limit, Some(1_900_000));
    }

    #[test]
    fn sustained_shortfall_cuts_then_stable_motion_recovers_in_steps() {
        let mut s = Session::new();
        for _ in 0..2 {
            assert_eq!(s.second(true, 500_000, Some(0.08), 180), None);
        }
        assert_eq!(s.second(true, 500_000, Some(0.08), 180), Some((8000, true)));
        let limit = s.delivery.limit.unwrap();
        let encoder = (limit as f64 * BANDWIDTH_SHARE).round() as u64;
        assert!(encoder.abs_diff(6_000_000) < 2);
        assert_eq!(s.second(true, 1_000_000, Some(0.0), 5), None);
        assert_eq!(s.second(true, 1_000_000, Some(0.0), 5), None);
        assert_eq!(s.second(true, 1_000_000, Some(0.0), 5), Some((8000, false)));
        assert_eq!(s.delivery.limit, Some(limit + limit / 10));
        for _ in 0..32 {
            s.second(false, 100, Some(0.0), 0);
        }
        assert_eq!(s.delivery.limit, None);
    }

    #[test]
    fn healthy_motion_releases_the_limit_when_the_estimator_is_at_the_cap() {
        let mut s = Session::new();
        for _ in 0..3 {
            s.second(true, 500_000, Some(0.08), 180);
        }
        assert!(s.delivery.limit.is_some());
        for _ in 0..30 {
            s.second(true, 1_000_000, Some(0.0), 5);
        }
        assert!(s.delivery.limit.is_none());
    }

    #[test]
    fn idle_additional_screen_does_not_make_a_healthy_primary_look_constrained() {
        let mut s = Session::new();
        for i in 1..=3 {
            for _ in 0..20 {
                s.delivery.frame(50_000);
            }
            s.now.at += Duration::from_secs(1);
            s.now.acknowledged += 1_000_000;
            s.now.offered_video += 1_000_000;
            s.now.loss = Some(0.0);
            let report = s.delivery.sample(s.now, 8_000_000, 0.5, 20_000_000);
            assert_eq!(report, (i == 3).then_some((8000, false)));
        }
    }
}
