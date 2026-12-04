//! Recovery from a lost frame without a keyframe (2026-12-04). A keyframe after each loss is many times a frame's size:
//! on a link losing a few percent at random it filled the send queue for hundreds of milliseconds, often arrived broken
//! itself and was asked for again. A viewer whose decoder takes recovery frames says so (`Message::Recovery(true)`): the
//! encoder, where it is NVIDIA's, is made again at the next keyframe keeping long-term references (queqiao-codec's
//! nvenc_session.rs), and says so back. After a loss that viewer tells the last frame it decoded intact
//! (`Message::Recover`); the encoder makes the next frame from what the viewer has, and the viewer is told which frame
//! that is (`Message::Recovered`) before it goes. A frame the encoder no longer has gets a keyframe as before. Long-term
//! references only for such a viewer: OpenH264's decoder could not decode a stream with them at all (2026-12-04).

use std::collections::VecDeque;

use queqiao_core::protocol::Message;

/// Frames remembered (the encoder's own history is as long).
const SENT: usize = 128;

/// What to do about a viewer's `Message::Recover`.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Ask {
    /// Answered already: the recovery frame is about to be made.
    Answered,
    /// Ask the encoder to make the next frame from the one made at this time (`ScreenEncoder::recover`).
    Recover(i64),
    /// A keyframe: the frame is not one sent since the last keyframe.
    Keyframe,
}

/// Whether the encoder is to be made again (at the next keyframe) since the viewer's decoder takes recovery frames
/// (`takes`) or no longer does: NVIDIA's encoder driven directly (NVENC, the first choice on NVIDIA GPUs) keeps
/// long-term references when asked, others cannot (Windows' encoder for an NVIDIA GPU, when a test forces it); AV1 is
/// left as it is.
pub(crate) fn remake(
    takes: bool,
    recovers: bool,
    codec: queqiao_core::protocol::VideoCodec,
    encoder: &str,
) -> bool {
    match (takes, recovers) {
        (true, false) => {
            codec != queqiao_core::protocol::VideoCodec::Av1 && encoder.contains("NVENC")
        }
        (false, true) => true,
        _ => false,
    }
}

#[derive(Default)]
pub(crate) struct Recovery {
    /// The frames sent since the last keyframe: (RTP time, the encoder's time), the latest last.
    sent: VecDeque<(u64, i64)>,
    /// A recovery frame is to be made next, from the frame sent at this RTP time.
    pending: Option<u64>,
    /// Recovery frames made, requests answered by one about to be made, and requests answered with a keyframe (the
    /// report). The viewer asks once a loss, and again only when the recovery frame was lost too.
    pub(crate) made: u32,
    pub(crate) repeated: u32,
    pub(crate) keyframes: u32,
}

impl Recovery {
    /// A frame went out at `rtp` (its RTP time), made at `time` (the encoder's): a keyframe starts afresh.
    pub(crate) fn sent(&mut self, rtp: u64, time: i64, keyframe: bool) {
        if keyframe {
            self.sent.clear();
        }
        self.sent.push_back((rtp, time));
        while self.sent.len() > SENT {
            self.sent.pop_front();
        }
    }

    /// The viewer lost a frame after the one at `good` (RTP time).
    pub(crate) fn request(&mut self, good: u64) -> Ask {
        if self.pending == Some(good) {
            self.repeated += 1;
            return Ask::Answered;
        }
        match self.sent.iter().find(|(rtp, _)| *rtp == good) {
            Some(&(_, time)) => Ask::Recover(time),
            None => {
                self.keyframes += 1;
                Ask::Keyframe
            }
        }
    }

    /// The encoder will make the next frame from the one at `good` (RTP time).
    pub(crate) fn recovering(&mut self, good: u64) {
        self.pending = Some(good);
    }

    /// The encoder refused (a keyframe goes instead).
    pub(crate) fn refused(&mut self) {
        self.keyframes += 1;
    }

    /// A frame was made at `rtp`: the message telling the viewer it is the recovery frame, to go before it (none when it
    /// is a keyframe, which needs no telling).
    pub(crate) fn made(&mut self, rtp: u64, keyframe: bool) -> Option<Message> {
        let good = self.pending.take()?;
        if keyframe || rtp <= good {
            return None;
        }
        self.made += 1;
        Some(Message::Recovered {
            good_90khz: good,
            at_90khz: rtp,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn after_frames() -> Recovery {
        let mut recovery = Recovery::default();
        for frame in 0..10u64 {
            recovery.sent(frame * 1_500, frame as i64 * 166_666, frame == 0);
        }
        recovery
    }

    #[test]
    fn a_lost_frame_is_answered_by_a_frame_made_from_the_last_good_one() {
        let mut recovery = after_frames();
        assert_eq!(recovery.request(6_000), Ask::Recover(666_664));
        recovery.recovering(6_000);
        // Asked again before the frame was made: it is about to be.
        assert_eq!(recovery.request(6_000), Ask::Answered);
        assert_eq!(
            recovery.made(15_000, false),
            Some(Message::Recovered {
                good_90khz: 6_000,
                at_90khz: 15_000
            })
        );
        recovery.sent(15_000, 10 * 166_666, false);
        // Asked again once made: that recovery frame was lost too.
        assert_eq!(recovery.request(6_000), Ask::Recover(666_664));
        assert_eq!((recovery.made, recovery.repeated), (1, 1));
    }

    #[test]
    fn only_nvidia_encoders_are_made_again_for_recovery_frames() {
        use queqiao_core::protocol::VideoCodec;
        assert!(remake(
            true,
            false,
            VideoCodec::H264,
            "NVIDIA NVENC H.264 4:2:0 (direct, API 12.0), preset P1"
        ));
        // Windows' encoder for an NVIDIA GPU, forced by a test: made again it would be the same.
        assert!(!remake(
            true,
            false,
            VideoCodec::H264,
            "NVIDIA H.264 Encoder MFT"
        ));
        assert!(remake(
            true,
            false,
            VideoCodec::H265,
            "NVIDIA NVENC H.265 4:2:0 (direct, API 12.0), preset P1"
        ));
        assert!(!remake(
            true,
            false,
            VideoCodec::Av1,
            "NVIDIA NVENC AV1 (direct, API 12.0)"
        ));
        assert!(!remake(
            true,
            false,
            VideoCodec::H264,
            "Intel oneVPL H.264 (hardware)"
        ));
        assert!(!remake(
            true,
            true,
            VideoCodec::H264,
            "NVIDIA NVENC H.264, recovery frames"
        ));
        // A decoder that no longer takes them: the long-term references go.
        assert!(remake(
            false,
            true,
            VideoCodec::H264,
            "NVIDIA NVENC H.264, recovery frames"
        ));
        assert!(!remake(
            false,
            false,
            VideoCodec::H264,
            "NVIDIA H.264 Encoder MFT"
        ));
    }

    #[test]
    fn a_frame_before_the_last_keyframe_or_a_keyframe_made_meanwhile_needs_no_telling() {
        let mut recovery = after_frames();
        recovery.sent(15_000, 10 * 166_666, true);
        assert_eq!(recovery.request(6_000), Ask::Keyframe);
        assert_eq!(recovery.keyframes, 1);
        let mut recovery = after_frames();
        recovery.recovering(6_000);
        assert_eq!(recovery.made(15_000, true), None);
        assert_eq!(recovery.made, 0);
    }
}
