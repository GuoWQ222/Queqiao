//! The bandwidth estimate while the screen sends little (the user, 2026-11-29: a window dragged over a phone's 5G
//! hotspot stopped for half a second to a second right when the drag began, though that link carries a moving
//! picture without a stop).
//!
//! str0m (Google's congestion control) answers an overuse by setting its estimate to 0.85 of what was acknowledged
//! lately, at once when that is under half the estimate. On a still screen almost nothing is acknowledged. One delay
//! spike, its own probe bursts on that uplink (13.5 and 15.7 Mbit/s), took the estimate from 15.7 to 0.3 Mbit/s in
//! 0.1 s. It then climbed 8 % a second, and only while frames filled it, so the drag started on 0.3-0.7 Mbit/s and its
//! first frames queued (248 ms, 32 frames held back).
//!
//! Two parts here, from outside str0m, so that a fall while little is sent costs a share of the estimate, not nearly
//! all of it:
//! - [`Guard`]: an estimate that falls below half the highest of the last second (or the last one before, however
//!   old: str0m reports only changes), while less than half of that and of the encoder's bitrate was sent and the
//!   send queue is short, starts again from 0.85 of that highest (`Peer::reset_bitrate`), at most once a second. A
//!   busy drag (sending its encoder's bitrate) or a full queue is a real overuse, left to str0m. A link that really
//!   narrowed while the screen was still (emulated: 8 to 1.5 Mbit/s) shows when frames come again: the video waits in
//!   the send queue. When it waits over UNDO_QUEUE within UNDO_WITHIN of a start again, the guard was wrong: the
//!   estimate goes back to what str0m had found, and the guard does nothing for SUPPRESS. Without that, the emulated
//!   link froze for 2.5 s.
//! - [`Guard::path_changed`]: a session whose path changed (an ICE restart: another relay, or direct again) had its
//!   estimate measured on the old path, and the switch itself (packets in flight there, little sent while ICE
//!   checked) looks like congestion to str0m. A session moved from a direct path (3 ms) to a relay in Hong Kong
//!   (90 ms) fell from 29.4 to 0.4 Mbit/s, its frames waiting up to 762 ms, and took 10 s to come back (2026-12-01).
//!   At a change of path str0m's estimator is made anew (its delay trend and losses), from the higher of its estimate
//!   and 0.85 of the highest of the PATH_LOOKBACK before; within PATH_SETTLE a fall to under half of that starts it
//!   again once more (the old path's packets are still being reported then). A new path that really is narrower
//!   shows as the video waiting in the send queue: the undo above puts back what str0m had found.
//! - [`Guard::carried`]: str0m's estimate is the lower of a delay-based one and a loss-based one (WebRTC's, which
//!   cannot be tuned from outside), and both fall to near what was acknowledged lately. After 15 s of a still screen
//!   the estimate went from 26.6 to 0.4 Mbit/s in the second the picture moved again, while 10.9 Mbit/s went out with
//!   a few percent lost on a direct path (2026-12-04): the video then waited 2-3.8 s in the send queue for 10 s, and
//!   each keyframe asked for after a loss waited behind the others. An estimate under a third of what went out in the
//!   last second, with under 20 % lost and the round trip near its lowest (a queue on the path would lengthen it:
//!   congestion stays str0m's), starts again from 0.85 of what went out. Undone as the others when the video then
//!   waits in the send queue, beyond what the keyframe being sent takes there, or when the loss grows (a carrier's
//!   policer drops without queueing): the link really was narrower.
//! - [`desired`]: str0m probes toward the "desired" bitrate, on a still screen in bursts of up to twice it. That was
//!   the ceiling for the picture's size (18.8 Mbit/s at 2240x1400). Now it is twice the encoder's bitrate, between the
//!   start and that ceiling. Probes find more as the picture needs it, without bursts many times what the link has
//!   carried.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// How far back the highest estimate and what was sent are looked at, and how often the guard acts at most.
const WINDOW: Duration = Duration::from_secs(1);
/// A start again was wrong when the video waits this long in the send queue within this long of it...
const UNDO_QUEUE: Duration = Duration::from_millis(200);
const UNDO_WITHIN: Duration = Duration::from_secs(3);
/// ...from this long after it: the transport times the queue at its pacing rate, which takes the start again only on
/// its next pass (25 ms after one, the hotspot's queue still read 3.3 s, timed at the collapsed 0.5 Mbit/s).
const UNDO_GRACE: Duration = Duration::from_millis(150);
/// ...and the guard then does nothing this long.
const SUPPRESS: Duration = Duration::from_secs(12);
/// The video waiting this long in the send queue already: the link is full, no start again.
const QUIET_QUEUE: Duration = Duration::from_millis(100);
/// A fall while sending: under 1/CARRIED_FALL of what went out in the last WINDOW (when that was at least CARRIED_MIN:
/// a still screen's trickle says nothing), with the other side's last loss report under CARRIED_LOSS and the round trip
/// at most RTT_GROWTH (or half its lowest) over its lowest in RTT_LOOKBACK, at most once a CARRIED_SPACING.
const CARRIED_FALL: u64 = 3;
const CARRIED_MIN: u64 = 1_000_000;
const CARRIED_LOSS: f32 = 0.2;
const RTT_GROWTH: Duration = Duration::from_millis(30);
const RTT_LOOKBACK: Duration = Duration::from_secs(20);
const CARRIED_SPACING: Duration = Duration::from_secs(2);
/// A start again from what went out is undone when the loss reported then grows by this much (and at least doubles).
const LOSS_GROWTH: f32 = 0.05;
/// At a change of path: the estimates looked back on (an ICE restart takes a few hundred ms, during which the
/// estimate may fall already), and how long after it a fall still counts as the switch's.
const PATH_LOOKBACK: Duration = Duration::from_secs(3);
const PATH_SETTLE: Duration = Duration::from_secs(2);

/// The "desired" bitrate for str0m's probes: twice the encoder's bitrate, at least `start`, at most `ceiling`.
pub(crate) fn desired(encoder_bitrate: u32, start: u64, ceiling: u32) -> u64 {
    (u64::from(encoder_bitrate) * 2)
        .max(start)
        .min(u64::from(ceiling).max(start))
}

#[derive(Default)]
pub(crate) struct Guard {
    /// The estimates of the last WINDOW.
    estimates: VecDeque<(Instant, u64)>,
    /// What was sent in the last WINDOW (bytes, frames and parity alike as the session counts them).
    sent: VecDeque<(Instant, usize)>,
    last_restart: Option<Instant>,
    /// The last start again and the estimate str0m had then, until UNDO_WITHIN has passed.
    undo: Option<(Instant, u64)>,
    suppressed_until: Option<Instant>,
    /// The estimates of the last PATH_LOOKBACK, the session's changes of path seen, and the last one's start again
    /// (when, from what, whether it was started again once more within PATH_SETTLE).
    recent: VecDeque<(Instant, u64)>,
    paths: u32,
    path_start: Option<(Instant, u64, bool)>,
    /// The path's round trips of the last RTT_LOOKBACK, and the loss reported when the estimate last started again
    /// from what went out (until UNDO_WITHIN has passed).
    rtts: VecDeque<(Instant, Duration)>,
    undo_loss: Option<f32>,
    /// Times the estimate was started again, and times that was undone (the report); of them at a change of path, and
    /// after a fall while sending.
    pub(crate) restarts: u32,
    pub(crate) undone: u32,
    pub(crate) path_restarts: u32,
    pub(crate) carried_restarts: u32,
}

impl Guard {
    /// Bytes sent now.
    pub(crate) fn sent(&mut self, now: Instant, bytes: usize) {
        self.sent.push_back((now, bytes));
        self.prune(now);
    }

    fn prune(&mut self, now: Instant) {
        while self
            .sent
            .front()
            .is_some_and(|(at, _)| now.saturating_duration_since(*at) > WINDOW)
        {
            self.sent.pop_front();
        }
        while self.recent.len() > 1
            && self
                .recent
                .front()
                .is_some_and(|(at, _)| now.saturating_duration_since(*at) > PATH_LOOKBACK)
        {
            self.recent.pop_front();
        }
        // The last estimate stays, however old: str0m reports only changes.
        while self.estimates.len() > 1
            && self
                .estimates
                .front()
                .is_some_and(|(at, _)| now.saturating_duration_since(*at) > WINDOW)
        {
            self.estimates.pop_front();
        }
    }

    /// A new estimate, the encoder's bitrate and the send queue now: the estimate to start again from, when it
    /// collapsed while little was sent.
    pub(crate) fn estimate(
        &mut self,
        now: Instant,
        estimate: u64,
        encoder_bitrate: u32,
        backlog: Duration,
    ) -> Option<u64> {
        self.prune(now);
        let highest = self.estimates.iter().map(|(_, value)| *value).max();
        self.estimates.push_back((now, estimate));
        self.recent.push_back((now, estimate));
        let highest = highest?;
        let sent_bits: u64 = self.sent.iter().map(|(_, bytes)| *bytes as u64 * 8).sum();
        let collapsed = estimate.saturating_mul(2) < highest;
        let little_sent = sent_bits.saturating_mul(2) < highest
            && sent_bits.saturating_mul(2) < u64::from(encoder_bitrate)
            && backlog < QUIET_QUEUE;
        let spaced = self
            .last_restart
            .is_none_or(|at| now.saturating_duration_since(at) >= WINDOW);
        let suppressed = self.suppressed_until.is_some_and(|until| now < until);
        if !(collapsed && little_sent && spaced) || suppressed {
            return None;
        }
        let restart = highest / 100 * 85;
        self.last_restart = Some(now);
        self.undo = Some((now, estimate));
        self.undo_loss = None;
        self.restarts += 1;
        // The new start counts as the latest estimate (a fall from it is measured from it).
        self.estimates.clear();
        self.estimates.push_back((now, restart));
        Some(restart)
    }
}

impl Guard {
    /// The path's round trip now (each pass; ICE's checks measure it about once a second).
    pub(crate) fn round_trip(&mut self, now: Instant, rtt: Option<Duration>) {
        let Some(rtt) = rtt else { return };
        let fresh = self.rtts.back().is_some_and(|(at, value)| {
            *value == rtt && now.saturating_duration_since(*at) < Duration::from_millis(500)
        });
        if !fresh {
            self.rtts.push_back((now, rtt));
        }
        while self.rtts.len() > 1
            && self
                .rtts
                .front()
                .is_some_and(|(at, _)| now.saturating_duration_since(*at) > RTT_LOOKBACK)
        {
            self.rtts.pop_front();
        }
    }

    /// A new estimate (after [`Guard::estimate`] gave none for it) and the other side's last loss report: the estimate
    /// to start again from, when it fell to a fraction of what went out while the path showed no queue.
    pub(crate) fn carried(
        &mut self,
        now: Instant,
        estimate: u64,
        loss: Option<f32>,
    ) -> Option<u64> {
        let sent_bits: u64 = self.sent.iter().map(|(_, bytes)| *bytes as u64 * 8).sum();
        let highest = self.estimates.iter().map(|(_, value)| *value).max()?;
        let carried = sent_bits.min(highest);
        let lowest_rtt = self.rtts.iter().map(|(_, rtt)| *rtt).min()?;
        let rtt = self.rtts.back().map(|(_, rtt)| *rtt)?;
        let steady = rtt <= lowest_rtt + RTT_GROWTH.max(lowest_rtt / 2);
        let moderate = loss.is_none_or(|loss| loss < CARRIED_LOSS);
        let spaced = self
            .last_restart
            .is_none_or(|at| now.saturating_duration_since(at) >= CARRIED_SPACING);
        let suppressed = self.suppressed_until.is_some_and(|until| now < until);
        if carried < CARRIED_MIN
            || estimate.saturating_mul(CARRIED_FALL) >= carried
            || !steady
            || !moderate
            || !spaced
            || suppressed
        {
            return None;
        }
        let start = carried / 100 * 85;
        self.start_again(now, start, estimate);
        self.undo_loss = Some(loss.unwrap_or(0.0));
        self.carried_restarts += 1;
        Some(start)
    }

    /// The session's path changed (`PeerEvent::Path`): the estimate to make str0m's estimator anew from, but not for
    /// the session's first path, nor while the guard rests.
    pub(crate) fn path_changed(&mut self, now: Instant) -> Option<u64> {
        self.paths += 1;
        self.prune(now);
        let current = self.recent.back().map(|(_, value)| *value)?;
        if self.paths == 1 || self.suppressed_until.is_some_and(|until| now < until) {
            return None;
        }
        let highest = self.recent.iter().map(|(_, value)| *value).max()?;
        let start = (highest / 100 * 85).max(current);
        self.path_start = Some((now, start, false));
        self.start_again(now, start, current);
        self.path_restarts += 1;
        Some(start)
    }

    /// A new estimate within PATH_SETTLE of a change of path, fallen to under half of where it started again then:
    /// started again once more (the old path's packets were still being reported). Before [`Guard::estimate`]; when
    /// this gives none, that one is asked.
    pub(crate) fn after_path(&mut self, now: Instant, estimate: u64) -> Option<u64> {
        let (at, start, again) = self.path_start?;
        let settling = now.saturating_duration_since(at) < PATH_SETTLE;
        let suppressed = self.suppressed_until.is_some_and(|until| now < until);
        if again || !settling || suppressed || estimate.saturating_mul(2) >= start {
            return None;
        }
        self.path_start = Some((at, start, true));
        self.start_again(now, start, estimate);
        self.path_restarts += 1;
        Some(start)
    }

    /// The estimate starts again from `start`; `fallen` is what str0m had (an undo goes back to it).
    fn start_again(&mut self, now: Instant, start: u64, fallen: u64) {
        self.last_restart = Some(now);
        self.undo = Some((now, fallen));
        self.undo_loss = None;
        self.estimates.clear();
        self.estimates.push_back((now, start));
        self.recent.push_back((now, start));
    }

    /// Each pass: how long the video waits in the send queue now, how long of that a keyframe being sent takes there
    /// (its own size, not the link's narrowing: a start again was undone by a 350 kB keyframe's 322 ms, 2026-12-04),
    /// and the other side's last loss report. The estimate to go back to, when a start again shortly before was wrong
    /// (the link really narrowed).
    pub(crate) fn queue(
        &mut self,
        now: Instant,
        backlog: Duration,
        keyframe_drain: Duration,
        loss: Option<f32>,
    ) -> Option<u64> {
        let (at, fallen) = self.undo?;
        let since = now.saturating_duration_since(at);
        if since > UNDO_WITHIN {
            self.undo = None;
            self.undo_loss = None;
            return None;
        }
        let lossier = self
            .undo_loss
            .zip(loss)
            .is_some_and(|(before, now)| now >= before + LOSS_GROWTH && now >= before * 2.0);
        if !lossier && (since < UNDO_GRACE || backlog < UNDO_QUEUE + keyframe_drain) {
            return None;
        }
        self.undo = None;
        self.undo_loss = None;
        self.undone += 1;
        self.suppressed_until = Some(now + SUPPRESS);
        self.estimates.clear();
        Some(fallen)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The encoder's bitrate and a short send queue, unless a test says otherwise.
    const ENCODER: u32 = 5_000_000;
    const QUIET: Duration = Duration::from_millis(10);

    #[test]
    fn a_collapse_while_little_is_sent_starts_again_from_most_of_the_estimate() {
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        let mut guard = Guard::default();
        // The run of 2026-11-29: 15.7, then 8.0, then 0.3 Mbit/s within 0.1 s, a still screen sending 0.1 Mbit/s.
        assert_eq!(guard.estimate(at(0), 15_700_000, ENCODER, QUIET), None);
        guard.sent(at(10), 12_500);
        assert_eq!(guard.estimate(at(70), 8_000_000, ENCODER, QUIET), None);
        assert_eq!(
            guard.estimate(at(110), 300_000, ENCODER, QUIET),
            Some(13_345_000)
        );
        assert_eq!(guard.restarts, 1);
        // Not again within a second.
        assert_eq!(guard.estimate(at(500), 300_000, ENCODER, QUIET), None);
        // A collapse from an estimate reported long before (str0m reports only changes) counts too.
        let mut guard = Guard::default();
        assert_eq!(guard.estimate(at(0), 9_900_000, ENCODER, QUIET), None);
        assert_eq!(
            guard.estimate(at(3_000), 300_000, ENCODER, QUIET),
            Some(8_415_000)
        );
        let mut guard = Guard::default();
        assert_eq!(guard.estimate(at(0), 15_700_000, ENCODER, QUIET), None);
        assert_eq!(
            guard.estimate(at(110), 300_000, ENCODER, QUIET),
            Some(13_345_000)
        );
        // A second later it may.
        assert_eq!(guard.estimate(at(1_200), 13_000_000, ENCODER, QUIET), None);
        assert_eq!(
            guard.estimate(at(1_300), 1_000_000, ENCODER, QUIET),
            Some(11_050_000)
        );
    }

    #[test]
    fn a_fall_while_the_link_is_full_is_left_to_the_estimate() {
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        let mut guard = Guard::default();
        assert_eq!(guard.estimate(at(0), 10_000_000, ENCODER, QUIET), None);
        // A drag sending 6 Mbit/s: a real overuse, the estimate falls to what the link carries.
        for ms in (0..1000).step_by(20) {
            guard.sent(at(ms), 15_000);
        }
        assert_eq!(guard.estimate(at(1000), 4_000_000, ENCODER, QUIET), None);
        // The hotspot's drag on a narrow link (2026-11-29): 1.9 Mbit/s sent, the encoder at 1.5, the estimate from 3.9
        // to 1.8. Under half the estimate, but the encoder used all of its bitrate: a real overuse.
        let mut guard = Guard::default();
        assert_eq!(guard.estimate(at(0), 3_900_000, 1_500_000, QUIET), None);
        for ms in (0..1000).step_by(20) {
            guard.sent(at(ms), 4_750);
        }
        assert_eq!(guard.estimate(at(1000), 1_800_000, 1_500_000, QUIET), None);
        // Frames held back because the queue is full send little too: the queue says it.
        let mut guard = Guard::default();
        assert_eq!(guard.estimate(at(0), 2_000_000, ENCODER, QUIET), None);
        assert_eq!(
            guard.estimate(at(100), 400_000, ENCODER, Duration::from_millis(445)),
            None
        );
        // A gentle fall is the estimate's own business too.
        let mut guard = Guard::default();
        assert_eq!(guard.estimate(at(0), 10_000_000, ENCODER, QUIET), None);
        assert_eq!(guard.estimate(at(100), 6_000_000, ENCODER, QUIET), None);
    }

    /// The emulated link that narrowed from 8 to 1.5 Mbit/s while the screen was still: the start again shows wrong
    /// when frames come (the queue), goes back to what str0m had found, and the guard rests for SUPPRESS.
    #[test]
    fn a_wrong_start_again_is_undone_and_the_guard_rests() {
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        let mut guard = Guard::default();
        assert_eq!(guard.estimate(at(0), 6_500_000, ENCODER, QUIET), None);
        assert_eq!(
            guard.estimate(at(100), 300_000, ENCODER, QUIET),
            Some(5_525_000)
        );
        // Right after it the queue is still timed at the old rate: no judgement yet.
        assert_eq!(
            guard.queue(at(125), Duration::from_millis(3_269), Duration::ZERO, None),
            None
        );
        // Frames again: a short queue says nothing, a long one says the link is narrower.
        assert_eq!(
            guard.queue(at(900), Duration::from_millis(80), Duration::ZERO, None),
            None
        );
        assert_eq!(
            guard.queue(at(1_000), Duration::from_millis(400), Duration::ZERO, None),
            Some(300_000)
        );
        assert_eq!(guard.undone, 1);
        // Resting: another collapse is left to str0m.
        assert_eq!(guard.estimate(at(2_000), 2_000_000, ENCODER, QUIET), None);
        assert_eq!(guard.estimate(at(2_100), 100_000, ENCODER, QUIET), None);
        // A queue long after a start again says nothing about it.
        let mut guard = Guard::default();
        assert_eq!(guard.estimate(at(0), 6_500_000, ENCODER, QUIET), None);
        assert_eq!(
            guard.estimate(at(100), 300_000, ENCODER, QUIET),
            Some(5_525_000)
        );
        assert_eq!(
            guard.queue(at(5_000), Duration::from_millis(400), Duration::ZERO, None),
            None
        );
    }

    /// The session of 2026-12-01 23:27: direct (3 ms), then the relay in Hong Kong (90 ms); the estimate fell from 29.4
    /// to 0.7 and 0.4 Mbit/s around the switch, the queue timed at that rate (434 and 762 ms).
    #[test]
    fn a_change_of_path_starts_the_estimate_again_from_before_it() {
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        let mut guard = Guard::default();
        // The session's first path: nothing to start again from.
        assert_eq!(guard.path_changed(at(300)), None);
        assert_eq!(guard.estimate(at(11_000), 27_600_000, ENCODER, QUIET), None);
        assert_eq!(guard.estimate(at(13_000), 29_400_000, ENCODER, QUIET), None);
        // ICE restarted: falling already when the new path is taken.
        assert_eq!(guard.after_path(at(14_000), 14_900_000), None);
        assert_eq!(guard.estimate(at(14_000), 14_900_000, ENCODER, QUIET), None);
        assert_eq!(guard.path_changed(at(14_247)), Some(24_990_000));
        // The old path's packets still being reported: once more.
        assert_eq!(guard.after_path(at(15_000), 700_000), Some(24_990_000));
        // Not a third time for that change, nor by the quiet-screen rule within its second.
        assert_eq!(guard.after_path(at(15_500), 400_000), None);
        assert_eq!(
            guard.estimate(at(15_500), 400_000, ENCODER, Duration::from_millis(762)),
            None
        );
        assert_eq!(guard.path_restarts, 2);
        // Past PATH_SETTLE a fall is not the switch's.
        let mut guard = Guard::default();
        guard.path_changed(at(0));
        assert_eq!(guard.estimate(at(1_000), 20_000_000, ENCODER, QUIET), None);
        assert_eq!(guard.path_changed(at(2_000)), Some(20_000_000));
        assert_eq!(guard.after_path(at(4_500), 1_000_000), None);
        // An estimate higher than 0.85 of the highest stays as it was (only str0m's state is made anew).
        let mut guard = Guard::default();
        guard.path_changed(at(0));
        assert_eq!(guard.estimate(at(1_000), 10_000_000, ENCODER, QUIET), None);
        assert_eq!(guard.estimate(at(1_500), 9_500_000, ENCODER, QUIET), None);
        assert_eq!(guard.path_changed(at(2_000)), Some(9_500_000));
    }

    /// A new path that really is narrower: the video waits in the send queue, the estimate goes back to str0m's and
    /// the guard rests (a change of path then is left to str0m too).
    #[test]
    fn a_narrower_new_path_undoes_its_start_again() {
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        let mut guard = Guard::default();
        guard.path_changed(at(0));
        assert_eq!(guard.estimate(at(1_000), 20_000_000, ENCODER, QUIET), None);
        assert_eq!(
            guard.estimate(at(2_000), 3_000_000, ENCODER, Duration::from_millis(150)),
            None
        );
        assert_eq!(guard.path_changed(at(2_100)), Some(17_000_000));
        assert_eq!(
            guard.queue(at(2_200), Duration::from_millis(50), Duration::ZERO, None),
            None
        );
        assert_eq!(
            guard.queue(at(2_600), Duration::from_millis(300), Duration::ZERO, None),
            Some(3_000_000)
        );
        assert_eq!(guard.after_path(at(2_700), 1_000_000), None);
        assert_eq!(guard.path_changed(at(5_000)), None);
    }

    #[test]
    fn the_desired_bitrate_follows_the_encoder() {
        assert_eq!(desired(1_000_000, 2_500_000, 18_800_000), 2_500_000);
        assert_eq!(desired(5_000_000, 2_500_000, 18_800_000), 10_000_000);
        assert_eq!(desired(15_000_000, 2_500_000, 18_800_000), 18_800_000);
        // A ceiling under the start (a small picture): the start.
        assert_eq!(desired(1_000_000, 2_500_000, 1_000_000), 2_500_000);
    }

    /// The session of 2026-12-04: 26.6 Mbit/s after 15 s of a still screen, then 10.9 Mbit/s went out in a second with
    /// 3 % lost and the round trip steady, and str0m's estimate fell to 0.4 Mbit/s.
    fn after_a_still_screen(rtt_now: Duration, loss: f32) -> (Guard, Instant, Option<u64>) {
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        let mut guard = Guard::default();
        assert_eq!(guard.estimate(at(0), 26_600_000, ENCODER, QUIET), None);
        for second in 0..15 {
            guard.round_trip(at(second * 1_000), Some(Duration::from_millis(30)));
        }
        guard.round_trip(at(15_500), Some(rtt_now));
        // 10.9 Mbit/s within the last second, in frames of ~45 kB.
        for frame in 0..30 {
            guard.sent(at(15_000 + frame * 33), 45_400);
        }
        // An encoder at 20 Mbit/s: over half of it went out, so the rule for little sent stays out of it.
        let busy_encoder = 20_000_000;
        assert_eq!(
            guard.estimate(at(16_000), 400_000, busy_encoder, QUIET),
            None
        );
        let restart = guard.carried(at(16_000), 400_000, Some(loss));
        (guard, at(16_000), restart)
    }

    #[test]
    fn a_fall_while_sending_with_a_steady_round_trip_starts_again_from_what_went_out() {
        let (guard, _, restart) = after_a_still_screen(Duration::from_millis(32), 0.03);
        // 0.85 of the 10.9 Mbit/s that went out.
        assert_eq!(restart, Some(10_896_000 / 100 * 85));
        assert_eq!(guard.carried_restarts, 1);
    }

    #[test]
    fn a_fall_with_a_queue_on_the_path_or_much_loss_stays_str0ms() {
        // The round trip grew from 30 to 120 ms: a queue on the path, congestion.
        assert_eq!(
            after_a_still_screen(Duration::from_millis(120), 0.03).2,
            None
        );
        // A quarter of the video lost.
        assert_eq!(
            after_a_still_screen(Duration::from_millis(30), 0.25).2,
            None
        );
    }

    #[test]
    fn a_start_again_from_what_went_out_is_undone_when_the_loss_grows() {
        let (mut guard, now, restart) = after_a_still_screen(Duration::from_millis(30), 0.03);
        assert!(restart.is_some());
        let later = |ms: u64| now + Duration::from_millis(ms);
        // The same loss and a short queue: kept.
        assert_eq!(
            guard.queue(
                later(500),
                Duration::from_millis(20),
                Duration::ZERO,
                Some(0.03)
            ),
            None
        );
        // 10 % lost now (a policer): back to what str0m had.
        assert_eq!(
            guard.queue(
                later(1_000),
                Duration::from_millis(20),
                Duration::ZERO,
                Some(0.10)
            ),
            Some(400_000)
        );
    }

    #[test]
    fn a_keyframe_in_the_send_queue_does_not_undo_a_start_again() {
        let (mut guard, now, restart) = after_a_still_screen(Duration::from_millis(30), 0.03);
        assert!(restart.is_some());
        let later = |ms: u64| now + Duration::from_millis(ms);
        let keyframe = Duration::from_millis(300);
        // 322 ms waited, 300 of them the keyframe's own.
        assert_eq!(
            guard.queue(later(400), Duration::from_millis(322), keyframe, Some(0.03)),
            None
        );
        // 600 ms: more than the keyframe explains.
        assert_eq!(
            guard.queue(later(800), Duration::from_millis(600), keyframe, Some(0.03)),
            Some(400_000)
        );
    }
}
