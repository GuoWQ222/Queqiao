//! Capabilities withdrawn during a session after a decoder refused an actual stream.
//! The saved codec preference is never changed by a failure.
use queqiao_core::protocol::{CodecPreference, Command, VideoCodec, recovery};

#[derive(Default)]
pub(crate) struct RejectedCodecs {
    av1: bool,
    hevc: bool,
}

impl RejectedCodecs {
    pub(crate) fn contains(&self, codec: VideoCodec) -> bool {
        match codec {
            VideoCodec::Av1 => self.av1,
            VideoCodec::H265 => self.hevc,
            VideoCodec::H264 => false,
        }
    }

    pub(crate) fn reject(&mut self, codec: VideoCodec) -> bool {
        let slot = match codec {
            VideoCodec::Av1 => &mut self.av1,
            VideoCodec::H265 => &mut self.hevc,
            VideoCodec::H264 => return false,
        };
        !std::mem::replace(slot, true)
    }

    pub(crate) fn command(
        &self,
        prefer: CodecPreference,
        av1: (bool, bool),
        hevc: u8,
        chroma444: bool,
        ten_bit: bool,
        recovery: u8,
    ) -> Command {
        let prefer = match prefer {
            CodecPreference::H265 if self.hevc => CodecPreference::Automatic,
            CodecPreference::Av1 if self.av1 => CodecPreference::Automatic,
            choice => choice,
        };
        let can_decode_av1 = !self.av1
            && if prefer == CodecPreference::Automatic {
                av1.1
            } else {
                av1.0
            };
        Command::VideoCodec {
            prefer,
            can_decode_av1,
            can_decode_hevc: if self.hevc { 0 } else { hevc },
            chroma444: !self.hevc && chroma444,
            ten_bit: !self.hevc && ten_bit,
            recovery: if self.hevc {
                recovery & !recovery::H265
            } else {
                recovery
            },
        }
    }
}

// Opt-in first-frame failures in test builds, after ordinary transport and codec negotiation.
#[cfg(feature = "test-switches")]
pub(crate) fn forced_failure(codec: VideoCodec) -> bool {
    queqiao_core::forced("decode_fail").is_some_and(|choices| {
        choices.split('+').any(|choice| {
            matches!(
                (choice, codec),
                ("h265", VideoCodec::H265) | ("av1", VideoCodec::Av1) | ("h264", VideoCodec::H264)
            )
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use queqiao_core::protocol::hevc;

    #[test]
    fn automatic_retries_only_compatible_formats_and_never_reoffers_a_failed_one() {
        let mut failed = RejectedCodecs::default();
        assert!(failed.reject(VideoCodec::H265));
        assert!(!failed.reject(VideoCodec::H265));
        let request = |failed: &RejectedCodecs, av1_gpu| {
            failed.command(
                CodecPreference::H265,
                (true, av1_gpu),
                hevc::MAIN,
                true,
                true,
                recovery::H265 | recovery::H264,
            )
        };
        assert!(matches!(
            request(&failed, false),
            Command::VideoCodec {
                prefer: CodecPreference::Automatic,
                can_decode_av1: false,
                can_decode_hevc: 0,
                recovery: recovery::H264,
                chroma444: false,
                ten_bit: false
            }
        ));
        assert!(matches!(
            request(&failed, true),
            Command::VideoCodec {
                can_decode_av1: true,
                ..
            }
        ));
        assert!(failed.reject(VideoCodec::Av1));
        assert!(matches!(
            request(&failed, true),
            Command::VideoCodec {
                can_decode_av1: false,
                can_decode_hevc: 0,
                ..
            }
        ));
        assert!(!failed.reject(VideoCodec::H264));
    }
}
