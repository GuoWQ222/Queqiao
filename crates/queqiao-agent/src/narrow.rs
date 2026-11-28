//! The picture on a link narrower than it (the user, 2026-11-28: on the laptop's mobile data the first 10-15 s showed
//! a frozen picture and a drag far behind the pointer; "the fix should generalize to the bad network when bandwidth is
//! the limit").
//!
//! Measured on emulated links (scripts/run_narrow_linux.sh, 2026-11-28): whenever the encoder made more than the link
//! carried (at the start, before the estimate had found the link; after a keyframe; after the estimate fell), the
//! frames queued up in str0m's pacer behind each other: 0.8-1.6 s of queue for seconds on 2.5 Mbit/s, 1.7 s for a whole
//! session on 1 Mbit/s, each frame shown that much after its screen change. The viewer then asked for keyframes it
//! waited too long for, and each one answered made the queue longer.
//!
//! [`SEND_BACKLOG_LIMIT`]: no frame is made while one made now would wait longer than this behind the frames before it
//! (the session's encode); the newest picture is encoded once the queue has room. [`Held`] counts the frames held
//! back, [`KeyframeWay`] answers a keyframe request with the keyframe still on its way, [`start_waits`] holds the first
//! picture until it can be made right.

use std::time::{Duration, Instant};

/// No frame is made while one made now would wait in the send queue longer than this (`Peer::video_backlog`). Above
/// str0m's own bursts (it sends up to 40 ms of the pacing rate at once), below what a person notices as lag.
pub(crate) const SEND_BACKLOG_LIMIT: Duration = Duration::from_millis(60);

/// A keyframe request is answered by the keyframe still on its way when it comes within a round trip and this long
/// after that keyframe left the send queue.
const KEYFRAME_ANSWER_MARGIN: Duration = Duration::from_millis(100);
/// The round trip taken until ICE's checks measured one.
pub(crate) const ASSUMED_ROUND_TRIP: Duration = Duration::from_millis(200);
/// The network thread has a frame handed to it in its send queue within this long (it wakes for each).
const TAKEN_WITHIN: Duration = Duration::from_millis(20);

/// The first picture waits at most this long after connecting for the viewer's codec choice (it promised to send it:
/// over a mobile network it came 1.4 s after connecting, 2026-11-28, with the link overloaded then)...
const CODEC_WAIT: Duration = Duration::from_millis(1500);
/// ...and at most this long for the bandwidth estimate's first measurement (str0m's start-up probes come back within a
/// round trip or two).
const ESTIMATE_WAIT: Duration = Duration::from_millis(600);

/// Frames held back while the link was full: a screen change was due to be encoded and was not.
#[derive(Default)]
pub(crate) struct Held {
    /// The screen changes counted up to the last one held (each counts once).
    captured: u32,
    /// The next frame held counts from then (one a frame interval at most).
    next: Option<Instant>,
    pub(crate) count: u32,
}

impl Held {
    /// A frame is due and held back now; `captured`: the screen changes so far. True (and counted) for a change not
    /// counted before, once a frame interval at most: a frame the encoder would have made. RateFit counts it as one
    /// (made for 60 fps, it gives each frame more when fewer come): the frames that go keep their usual share instead
    /// of growing to make up for the held ones, which would fill the queue again.
    pub(crate) fn held(&mut self, now: Instant, captured: u32, interval: Duration) -> bool {
        if captured == self.captured || self.next.is_some_and(|next| now < next) {
            return false;
        }
        self.captured = captured;
        self.next = Some(now + interval);
        self.count += 1;
        true
    }
}

/// The last keyframe on its way to the viewer. On a narrow link a keyframe takes longer to arrive than the viewer waits
/// between its keyframe requests (600 ms), and each request answered with another keyframe held the picture back
/// further (1 Mbit/s, 2026-11-28: 30 requests and 31 keyframes in 25 s, the first picture after 11 s).
#[derive(Default)]
pub(crate) struct KeyframeWay {
    /// When it was handed over, and when the send queue had let it go (all but SEND_BACKLOG_LIMIT of it).
    last: Option<(Instant, Option<Instant>)>,
    /// Requests it answered.
    pub(crate) answered: u32,
}

impl KeyframeWay {
    /// A keyframe was handed over to be sent.
    pub(crate) fn sent(&mut self, now: Instant) {
        self.last = Some((now, None));
    }

    /// On every pass, with the video's backlog in the send queue now.
    pub(crate) fn tick(&mut self, now: Instant, backlog: Duration) {
        if let Some((sent, left @ None)) = self.last.as_mut()
            && now.saturating_duration_since(*sent) >= TAKEN_WITHIN
            && backlog <= SEND_BACKLOG_LIMIT
        {
            *left = Some(now);
        }
    }

    /// A keyframe request came: whether the keyframe on its way answers it (counted when so). It does while still
    /// in the send queue, and for a round trip and a margin after it left: the request may have gone before it
    /// arrived. A request after that means it was lost too.
    pub(crate) fn answers(&mut self, now: Instant, round_trip: Duration) -> bool {
        let answers = self.last.is_some_and(|(_, left)| {
            left.is_none_or(|left| {
                now.saturating_duration_since(left)
                    < SEND_BACKLOG_LIMIT + round_trip + KEYFRAME_ANSWER_MARGIN
            })
        });
        self.answered += u32::from(answers);
        answers
    }
}

/// Whether the first picture still waits, `connected_for` after connecting: for the viewer's codec choice when its
/// hello said it sends one first (a picture started in another codec costs a new encoder and a second keyframe: 143 kB
/// on the mobile link of 2026-11-28, sent while the link was overloaded already), at most CODEC_WAIT; and for the
/// bandwidth estimate's first measurement (`estimates`: those told so far; str0m's first only tells back the start),
/// so that the first keyframe is made at what the link carries, at most ESTIMATE_WAIT. The viewer sends its choice
/// before it makes its window and decoders and shows nothing before those are ready, so the wait costs the first
/// picture less than it seems: measured 2026-11-28 (Linux, the viewer's decoder probing took 0.4 s before its choice
/// could go) 0.1 s with no delay on the way, 0.4 s with an 80 ms round trip.
pub(crate) fn start_waits(connected_for: Duration, codec_awaited: bool, estimates: u32) -> bool {
    (codec_awaited && connected_for < CODEC_WAIT)
        || (estimates < 2 && connected_for < ESTIMATE_WAIT)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRAME: Duration = Duration::from_micros(16_667);

    #[test]
    fn a_held_frame_counts_once_for_each_new_change_and_frame_interval() {
        let start = Instant::now();
        let mut held = Held::default();
        // Due, held, with the 3rd screen change waiting: counted; the same change again, or a new one within the
        // frame interval: not.
        assert!(held.held(start, 3, FRAME));
        assert!(!held.held(start + Duration::from_millis(5), 3, FRAME));
        assert!(!held.held(start + Duration::from_millis(10), 4, FRAME));
        assert!(held.held(start + Duration::from_millis(17), 4, FRAME));
        // Nothing new changed (a keyframe request waits): nothing to count.
        assert!(!held.held(start + Duration::from_millis(40), 4, FRAME));
        assert_eq!(held.count, 2);
    }

    #[test]
    fn a_keyframe_on_its_way_answers_requests_until_it_can_have_arrived() {
        let start = Instant::now();
        let round_trip = Duration::from_millis(100);
        let mut way = KeyframeWay::default();
        // No keyframe sent yet: a request is answered with one.
        assert!(!way.answers(start, round_trip));
        way.sent(start);
        // Still in the send queue (900 ms of it on a narrow link): requests meanwhile are answered by it.
        way.tick(start + Duration::from_millis(10), Duration::ZERO);
        way.tick(
            start + Duration::from_millis(300),
            Duration::from_millis(600),
        );
        assert!(way.answers(start + Duration::from_millis(600), round_trip));
        // It left at 900 ms: a request until a round trip and the margins later is answered by it, a later one not
        // (the keyframe was lost too).
        way.tick(
            start + Duration::from_millis(900),
            Duration::from_millis(40),
        );
        assert!(way.answers(start + Duration::from_millis(1100), round_trip));
        assert!(!way.answers(start + Duration::from_millis(1200), round_trip));
        assert_eq!(way.answered, 2);
    }

    #[test]
    fn a_keyframe_is_not_taken_for_gone_before_the_network_thread_had_it() {
        // Handed over: the backlog read at once still shows the queue without it.
        let start = Instant::now();
        let mut way = KeyframeWay::default();
        way.sent(start);
        way.tick(start + Duration::from_millis(1), Duration::ZERO);
        assert!(way.answers(start + Duration::from_secs(5), ASSUMED_ROUND_TRIP));
    }

    #[test]
    fn the_first_picture_waits_for_the_codec_and_a_measured_estimate_each_a_while_at_most() {
        let soon = Duration::from_millis(100);
        assert!(start_waits(soon, true, 2));
        assert!(start_waits(soon, false, 1));
        assert!(!start_waits(soon, false, 2));
        // No measurement yet after ESTIMATE_WAIT: only a codec choice still awaited holds it, until CODEC_WAIT.
        assert!(!start_waits(ESTIMATE_WAIT, false, 1));
        assert!(start_waits(ESTIMATE_WAIT, true, 1));
        assert!(!start_waits(CODEC_WAIT, true, 0));
    }
}
