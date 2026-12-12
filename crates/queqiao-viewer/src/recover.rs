//! Recovery from a lost frame without a keyframe (2026-12-04; the agent's recover.rs). After a loss the frames that
//! follow are made from a picture this side does not have, and the last good picture stays until the picture can go on.
//! The codecs in which this PC's decoders take recovery frames go to the agent with the codec asked for
//! (`Command::VideoCodec`; queqiao-codec's recovery.rs says which decoders do), corrected by `Message::Recovery(false)`
//! when the decoder made does not. With an agent whose encoder then makes them (its `Message::Recovery(true)`), this
//! side tells the last frame it decoded intact (`Message::Recover`) instead of asking for a keyframe; the agent answers
//! with the time of a frame made from what this side has (`Message::Recovered`), and decoding goes on from that frame.
//! The frames that came meanwhile are kept, since the answer and the frame travel apart (the answer on the control
//! channel, the frame as RTP): whichever comes first, the frame is found. A recovery frame lost too is asked for again;
//! no answer within `WAIT`, a keyframe is asked for, as before.

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::{Duration, Instant};

use queqiao_core::protocol::{Message, VideoCodec, recovery};

/// No answer this long after asking (the control channel delivers it; a link this slow does better with a keyframe).
const WAIT: Duration = Duration::from_millis(800);
/// Frames kept at most while waiting for the answer (four seconds at 60 frames a second).
const KEPT: usize = 240;
/// A decoding error this soon after a recovery frame asks for a keyframe instead of ending the session.
const FORGIVE: Duration = Duration::from_secs(3);

/// One frame of the picture, as it came (`PeerEvent::Video`).
pub(crate) struct Frame {
    pub(crate) data: Arc<[u8]>,
    pub(crate) time_90khz: u64,
    pub(crate) received: Instant,
    pub(crate) codec: VideoCodec,
}

/// What to do with a frame that came while the picture is held.
#[derive(Debug, PartialEq)]
pub(crate) enum Held {
    /// Kept for the answer.
    Kept,
    /// Made before the recovery frame: not decoded.
    Dropped,
    /// The recovery frame was lost too: ask again.
    AskAgain(Message),
    /// Ask for a keyframe (no recovery here, or no answer in time).
    Keyframe,
}

#[derive(Default)]
pub(crate) struct Recovery {
    /// The agent's encoder makes recovery frames, and the decoder in use takes them.
    agent: bool,
    decoder: bool,
    /// The codecs the agent was told the decoders take recovery frames in (`protocol::recovery` bits), and the codec of
    /// the decoder in use.
    told: u8,
    codec: Option<VideoCodec>,
    /// The last frame decoded intact since the last keyframe (RTP time).
    good: Option<u64>,
    /// After a loss: the frame asked from, and when.
    asked: Option<(u64, Instant)>,
    /// The agent's answer: the recovery frame's time.
    at: Option<u64>,
    /// The frames that came since the loss.
    kept: VecDeque<Frame>,
    /// When the last recovery frame was let through.
    last_recovered: Option<Instant>,
    /// Losses recovered from, asked again (a recovery frame lost), and given up for a keyframe (the report).
    pub(crate) recovered: u32,
    pub(crate) asked_again: u32,
    pub(crate) gave_up: u32,
}

impl Recovery {
    /// Whether losses are recovered from now (else keyframes, as before).
    pub(crate) fn on(&self) -> bool {
        self.agent && self.decoder
    }

    /// The agent said whether its encoder makes recovery frames.
    pub(crate) fn agent_makes(&mut self, on: bool) {
        self.agent = on;
        if !on {
            self.forget();
        }
    }

    /// The agent is told (with the codec asked for) that the decoders take recovery frames in these codecs
    /// (`protocol::recovery` bits).
    pub(crate) fn telling(told: u8) -> Self {
        Self {
            told,
            ..Self::default()
        }
    }

    /// What the agent was told, for the codec asked for again.
    pub(crate) fn told(&self) -> u8 {
        self.told
    }

    /// Reset local prediction state while the new decoder opens. Its advertised
    /// capabilities can be reconciled once the worker identifies the backend.
    pub(crate) fn awaiting_decoder(&mut self, codec: VideoCodec) {
        self.codec = Some(codec);
        self.decoder = false;
        self.forget();
    }

    /// The decoder in use now (for `codec`) takes recovery frames, or not: the message telling the agent, when that is
    /// not what it was told.
    pub(crate) fn decoder_takes(&mut self, codec: VideoCodec, on: bool) -> Option<Message> {
        self.codec = Some(codec);
        self.decoder = on;
        if !on {
            self.forget();
        }
        let bit = recovery::bit(codec);
        let told = self.told & bit != 0;
        if on {
            self.told |= bit;
        } else {
            self.told &= !bit;
        }
        (bit != 0 && told != on).then_some(Message::Recovery(on))
    }

    fn forget(&mut self) {
        self.good = None;
        self.asked = None;
        self.at = None;
        self.kept.clear();
    }

    /// A frame at `time` was decoded (none held): the viewer has it.
    pub(crate) fn decoded(&mut self, time: u64) {
        self.good = Some(time);
    }

    /// A keyframe came: the picture goes on from it.
    pub(crate) fn keyframe(&mut self) {
        self.asked = None;
        self.at = None;
        self.kept.clear();
    }

    /// The picture is held after a loss: the request to send, when a recovery frame can be asked for.
    pub(crate) fn lost(&mut self, now: Instant) -> Option<Message> {
        let good = self.good.filter(|_| self.on())?;
        self.asked = Some((good, now));
        self.at = None;
        self.kept.clear();
        Some(Message::Recover { good_90khz: good })
    }

    /// Whether the frame at `time` is the recovery frame: the picture goes on from it.
    pub(crate) fn releases(&mut self, now: Instant, time: u64) -> bool {
        if self.at != Some(time) {
            return false;
        }
        self.asked = None;
        self.at = None;
        self.kept.clear();
        self.recovered += 1;
        self.last_recovered = Some(now);
        true
    }

    /// A frame came while the picture is held.
    pub(crate) fn hold(&mut self, now: Instant, frame: Frame) -> Held {
        let Some((good, asked_at)) = self.asked else {
            return Held::Keyframe;
        };
        if let Some(at) = self.at {
            if frame.time_90khz < at {
                return Held::Dropped;
            }
            // Past the recovery frame without it: lost.
            return self.ask_again(now, good);
        }
        if now.saturating_duration_since(asked_at) > WAIT || self.kept.len() >= KEPT {
            self.gave_up += 1;
            self.asked = None;
            self.kept.clear();
            return Held::Keyframe;
        }
        self.kept.push_back(frame);
        Held::Kept
    }

    /// The timeout also runs when packets arrive but the recovery picture never assembles.
    pub(crate) fn keyframe_due(&mut self, now: Instant) -> bool {
        if let Some((_, since)) = self.asked {
            if now.saturating_duration_since(since) < WAIT {
                return false;
            }
            self.gave_up += 1;
            self.keyframe();
        }
        true
    }

    fn ask_again(&mut self, now: Instant, good: u64) -> Held {
        self.asked_again += 1;
        self.asked = Some((good, now));
        self.at = None;
        self.kept.clear();
        Held::AskAgain(Message::Recover { good_90khz: good })
    }

    /// The agent's answer: the recovery frame and those after it, if they came already (to go through as if they came
    /// now); or the request to send again, the recovery frame having been lost.
    pub(crate) fn answered(
        &mut self,
        now: Instant,
        good: u64,
        at: u64,
    ) -> (Vec<Frame>, Option<Message>) {
        if self.asked.map(|(asked, _)| asked) != Some(good) {
            return (Vec::new(), None);
        }
        self.at = Some(at);
        let kept: Vec<Frame> = self
            .kept
            .drain(..)
            .filter(|frame| frame.time_90khz >= at)
            .collect();
        match kept.first() {
            Some(first) if first.time_90khz == at => (kept, None),
            // Later frames came, not it.
            Some(_) => match self.ask_again(now, good) {
                Held::AskAgain(message) => (Vec::new(), Some(message)),
                _ => (Vec::new(), None),
            },
            None => (Vec::new(), None),
        }
    }

    /// A decoding error, forgiven when it came soon after a recovery frame (a decoder that took it badly) or while the
    /// agent's stream has long-term references this decoder does not take (the agent told otherwise, or not told yet):
    /// a keyframe is asked for instead of ending the session, and the agent is told, when that is news, that this
    /// decoder takes no recovery frames (the message). None: the error ends the session as before.
    pub(crate) fn forgives(&mut self, now: Instant) -> Option<Option<Message>> {
        let soon = self
            .last_recovered
            .is_some_and(|at| now.saturating_duration_since(at) < FORGIVE);
        let unfit = self.agent && !self.decoder;
        if !soon && !unfit {
            return None;
        }
        self.decoder = false;
        self.forget();
        Some(
            self.codec
                .and_then(|codec| self.decoder_takes(codec, false)),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(time_90khz: u64) -> Frame {
        Frame {
            data: Arc::from(vec![0u8; 4]),
            time_90khz,
            received: Instant::now(),
            codec: VideoCodec::H264,
        }
    }

    fn recovering() -> (Recovery, Instant) {
        let mut recovery = Recovery::telling(recovery::H264);
        recovery.agent_makes(true);
        assert_eq!(recovery.decoder_takes(VideoCodec::H264, true), None);
        recovery.decoded(1_500);
        (recovery, Instant::now())
    }

    #[test]
    fn the_recovery_frame_kept_before_the_answer_goes_on_with_those_after_it() {
        let (mut recovery, now) = recovering();
        assert_eq!(
            recovery.lost(now),
            Some(Message::Recover { good_90khz: 1_500 })
        );
        for time in [4_500, 6_000, 7_500, 9_000] {
            assert_eq!(recovery.hold(now, frame(time)), Held::Kept);
        }
        let (frames, again) = recovery.answered(now, 1_500, 7_500);
        assert_eq!(again, None);
        assert_eq!(
            frames.iter().map(|f| f.time_90khz).collect::<Vec<_>>(),
            vec![7_500, 9_000]
        );
        assert!(recovery.releases(now, 7_500));
        assert_eq!(recovery.recovered, 1);
    }

    #[test]
    fn the_answer_before_the_recovery_frame_waits_for_it() {
        let (mut recovery, now) = recovering();
        recovery.lost(now);
        assert_eq!(recovery.hold(now, frame(4_500)), Held::Kept);
        let (frames, again) = recovery.answered(now, 1_500, 7_500);
        assert!(frames.is_empty() && again.is_none());
        assert_eq!(recovery.hold(now, frame(6_000)), Held::Dropped);
        assert!(recovery.releases(now, 7_500));
    }

    #[test]
    fn unanswered_recovery_times_out_even_without_another_frame() {
        let (mut recovery, now) = recovering();
        assert!(recovery.lost(now).is_some());
        assert!(!recovery.keyframe_due(now + WAIT / 2));
        assert!(recovery.keyframe_due(now + WAIT));
        assert!(recovery.keyframe_due(now + WAIT * 2));
        assert_eq!(recovery.gave_up, 1);
        assert_eq!(recovery.hold(now + WAIT * 2, frame(3000)), Held::Keyframe);
    }

    #[test]
    fn a_lost_recovery_frame_is_asked_for_again() {
        let (mut recovery, now) = recovering();
        recovery.lost(now);
        let (frames, again) = recovery.answered(now, 1_500, 7_500);
        assert!(frames.is_empty() && again.is_none());
        assert_eq!(
            recovery.hold(now, frame(9_000)),
            Held::AskAgain(Message::Recover { good_90khz: 1_500 })
        );
        // The answer after frames past it: asked again at once.
        let (mut recovery, now) = recovering();
        recovery.lost(now);
        recovery.hold(now, frame(9_000));
        let (frames, again) = recovery.answered(now, 1_500, 7_500);
        assert!(frames.is_empty());
        assert_eq!(again, Some(Message::Recover { good_90khz: 1_500 }));
        assert_eq!(recovery.asked_again, 1);
    }

    #[test]
    fn without_recovery_or_an_answer_a_keyframe_is_asked_for() {
        // The agent's encoder cannot.
        let mut recovery = Recovery::telling(recovery::H264);
        recovery.decoder_takes(VideoCodec::H264, true);
        recovery.decoded(1_500);
        let now = Instant::now();
        assert_eq!(recovery.lost(now), None);
        assert_eq!(recovery.hold(now, frame(3_000)), Held::Keyframe);
        // No answer in time.
        let (mut recovery, now) = recovering();
        recovery.lost(now);
        assert_eq!(
            recovery.hold(now + WAIT + Duration::from_millis(1), frame(3_000)),
            Held::Keyframe
        );
        assert_eq!(recovery.gave_up, 1);
        // A decoding error soon after a recovery frame: keyframes from then on.
        let (mut recovery, now) = recovering();
        recovery.lost(now);
        recovery.answered(now, 1_500, 3_000);
        recovery.releases(now, 3_000);
        assert_eq!(
            recovery.forgives(now + Duration::from_secs(1)),
            Some(Some(Message::Recovery(false)))
        );
        assert!(!recovery.on());
        assert_eq!(recovery.told(), 0);
        // Until the agent's stream has no more long-term references, errors are forgiven (the agent told once).
        assert_eq!(recovery.forgives(now + Duration::from_secs(10)), Some(None));
        recovery.agent_makes(false);
        // An error long after one ends the session as before.
        assert_eq!(recovery.forgives(now + Duration::from_secs(10)), None);
    }

    #[test]
    fn the_agent_is_told_when_a_decoder_made_takes_less_than_it_was_told() {
        let mut recovery = Recovery::telling(recovery::H264 | recovery::H265);
        assert_eq!(recovery.decoder_takes(VideoCodec::H264, true), None);
        assert_eq!(
            recovery.decoder_takes(VideoCodec::H265, false),
            Some(Message::Recovery(false))
        );
        assert_eq!(recovery.decoder_takes(VideoCodec::H265, false), None);
        assert_eq!(recovery.told(), recovery::H264);
        assert_eq!(recovery.decoder_takes(VideoCodec::Av1, false), None);
        // Told none: a decoder that takes them says so.
        let mut recovery = Recovery::telling(0);
        assert_eq!(
            recovery.decoder_takes(VideoCodec::H264, true),
            Some(Message::Recovery(true))
        );
        // The agent's stream keeps long-term references this decoder does not take: its errors are forgiven.
        let mut recovery = Recovery::telling(0);
        recovery.agent_makes(true);
        assert_eq!(recovery.decoder_takes(VideoCodec::H264, false), None);
        assert_eq!(recovery.forgives(Instant::now()), Some(None));
    }
}
