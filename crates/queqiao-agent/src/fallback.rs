//! A picture that fails to encode on this PC goes on with the next way that works, and the session with it: the session
//! ends only when nothing is left (the user, 2026-12-07, after an AMD laptop's H.265 10-bit failed at its first frame,
//! "0x80070057", and ended every session the viewer started with it, as the viewer kept 10-bit for that PC: "if a
//! feature fails, first check whether there's a fallback path available. Only report the error and terminate the
//! session if no fallback is available").
//!
//! The ways, best first ([`steps_down`]): the same encoder made again (only when it had encoded: a passing fault, a
//! driver's hiccup); the size before a size the viewer asked for that is still on trial; the same codec with less
//! (H.265 at 8 bits, then 4:2:0, as the viewer decodes them); the setup before a codec or format still on trial (as
//! each session's codec is: it starts in H.264); H.264 (the GPU's encoder, else the CPU's); H.264 on the CPU. What failed at once (never encoded a frame: this PC cannot do it, not a
//! passing fault) is noted ([`note_failed`]) and not tried again until Queqiao starts again, by this session or a later
//! one: the next viewer asking for it gets the next way at once.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use queqiao_codec::EncodeFormat;
use queqiao_core::protocol::VideoCodec;

/// How a session encodes its picture: the codec, its format, the picture's size limit (long side, short side; None:
/// the screen's own) and whether on the CPU only.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Setup {
    pub(crate) codec: VideoCodec,
    pub(crate) format: EncodeFormat,
    pub(crate) limit: Option<(u32, u32)>,
    pub(crate) software: bool,
}

impl Setup {
    /// H.264 (the GPU's encoder, else the CPU's: `software` false) or on the CPU only.
    pub(crate) fn h264(limit: Option<(u32, u32)>, software: bool) -> Setup {
        Setup {
            codec: VideoCodec::H264,
            format: EncodeFormat::H264,
            limit,
            software,
        }
    }

    /// "H.265 4:2:0 10-bit", "AV1", "H.264 on the CPU".
    pub(crate) fn name(&self) -> String {
        let name = crate::session::picture_name(self.codec, self.format);
        if self.software {
            format!("{name} on the CPU")
        } else {
            name
        }
    }

    /// The same encoder (codec, format, GPU or CPU), whatever the size.
    fn kind(&self) -> Kind {
        (self.codec, self.format, self.software)
    }
}

/// What to make after `failed` failed to encode, best first, each once and never `failed` itself unless it had
/// encoded (`worked`: then it is made again first). `proven`: the setup before a change still on trial. `can_decode`:
/// the viewer's H.265 (`protocol::hevc` bits).
pub(crate) fn steps_down(
    failed: Setup,
    worked: bool,
    proven: Option<Setup>,
    can_decode: u8,
) -> Vec<Setup> {
    let mut steps = Vec::new();
    let mut add = |step: Setup| {
        if !steps.contains(&step) {
            steps.push(step);
        }
    };
    if worked {
        add(failed);
    }
    let mut add = |step: Setup| {
        if step != failed {
            add(step);
        }
    };
    // A size on trial: the size before, with the same encoder, first (the size is what changed). A codec or format on
    // trial (each session's codec is one: it starts in H.264): less of what was asked for first, then what was before
    // (the test laptop, 2026-12-07: H.265 4:4:4 10-bit failing went back to H.264 instead of on to H.265 at 8 bits).
    if let Some(proven) = proven.filter(|proven| proven.kind() == failed.kind()) {
        add(proven);
    }
    for format in crate::session::fallbacks(failed.codec, failed.format, can_decode) {
        add(Setup { format, ..failed });
    }
    if let Some(proven) = proven {
        add(proven);
    }
    // The GPU's H.264 is no step down from the CPU's.
    if !failed.software {
        add(Setup::h264(failed.limit, false));
    }
    add(Setup::h264(failed.limit, true));
    steps
}

/// An encoder whatever its size: codec, format, on the CPU only.
type Kind = (VideoCodec, EncodeFormat, bool);

/// What failed at once on this PC since Queqiao started, and why.
static FAILED: Mutex<Vec<(Kind, String)>> = Mutex::new(Vec::new());

/// Notes that `setup`'s encoder failed at once (`why`) here: not tried again until Queqiao starts again (any size).
pub(crate) fn note_failed(setup: Setup, why: &str) {
    let mut failed = FAILED
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if !failed.iter().any(|(kind, _)| *kind == setup.kind()) {
        failed.push((setup.kind(), why.to_string()));
    }
}

/// Why `setup`'s encoder failed at once here earlier, if it did.
pub(crate) fn failed_before(setup: Setup) -> Option<String> {
    let failed = FAILED
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    failed
        .iter()
        .find(|(kind, _)| *kind == setup.kind())
        .map(|(_, why)| why.clone())
}

/// The frames asked about by [`forced_failure`] in this process (its `frame<n>`).
static FORCED_FRAMES: AtomicU64 = AtomicU64::new(0);

/// Test switch `QUEQIAO_FORCE=encode_fail:<what>`: every frame of these setups fails to encode, as on a PC that cannot
/// make them. `<what>`: `10bit`, `444`, `h265`, `av1`, `h264` (the GPU's H.264), `cpu` or `all`, several joined by `+`;
/// or `frame<n>`: the n-th frame of this process only, whatever made it (a passing fault).
pub(crate) fn forced_failure(setup: Setup) -> bool {
    let Some(what) = queqiao_core::forced("encode_fail") else {
        return false;
    };
    let frame = FORCED_FRAMES.fetch_add(1, Ordering::Relaxed) + 1;
    what.split('+').any(|what| match what.trim() {
        "all" => true,
        "10bit" => setup.format.ten_bit,
        "444" => setup.format.chroma444,
        "h265" => setup.codec == VideoCodec::H265,
        "av1" => setup.codec == VideoCodec::Av1,
        "h264" => setup.codec == VideoCodec::H264 && !setup.software,
        "cpu" => setup.software,
        other => other
            .strip_prefix("frame")
            .and_then(|n| n.parse::<u64>().ok())
            .is_some_and(|n| n == frame),
    })
}

/// What the viewer is told when `failed` failed to encode here (`why`) and the picture goes on as `now` (made by
/// `encoder`).
pub(crate) fn notice(failed: Setup, now: Setup, encoder: &str, why: &str) -> String {
    format!(
        "picture: {} ({encoder}): {} failed on this PC ({why})",
        now.name(),
        failed.name()
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use queqiao_codec::Codec;
    use queqiao_core::protocol::hevc;

    fn h265(chroma444: bool, ten_bit: bool) -> Setup {
        Setup {
            codec: VideoCodec::H265,
            format: EncodeFormat {
                codec: Codec::H265,
                chroma444,
                ten_bit,
                hdr: false,
            },
            limit: None,
            software: false,
        }
    }

    const ALL_HEVC: u8 = hevc::MAIN | hevc::MAIN10 | hevc::CHROMA444 | hevc::CHROMA444_10;

    #[test]
    fn ten_bit_failing_at_once_goes_to_eight_bits_then_h264() {
        // The AMD laptop of 2026-12-07: 10-bit asked for, the first frame failed; as at every session's start, the
        // codec asked for is on trial, H.264 before it.
        for proven in [Some(Setup::h264(None, false)), None] {
            let steps = steps_down(h265(false, true), false, proven, ALL_HEVC);
            assert_eq!(
                steps,
                vec![
                    h265(false, false),
                    Setup::h264(None, false),
                    Setup::h264(None, true)
                ]
            );
        }
    }

    #[test]
    fn a_size_on_trial_goes_back_first_a_codec_after_less_of_itself() {
        // A size on trial: the size before, with the same encoder.
        let small = Setup {
            limit: Some((1920, 1080)),
            ..h265(false, false)
        };
        let steps = steps_down(small, false, Some(h265(false, false)), ALL_HEVC);
        assert_eq!(steps[0], h265(false, false));
        // A codec on trial (the test laptop, 2026-12-07: H.265 4:4:4 10-bit asked for, H.264 before it): H.265 with less
        // first, then H.264 as before, each once.
        let before = Setup::h264(None, false);
        let steps = steps_down(h265(true, true), false, Some(before), ALL_HEVC);
        assert_eq!(steps[0].codec, VideoCodec::H265);
        assert!(!steps[0].format.ten_bit);
        let back = steps.iter().position(|step| *step == before).unwrap();
        assert!(
            steps[..back]
                .iter()
                .all(|step| step.codec == VideoCodec::H265)
        );
        assert_eq!(steps.iter().filter(|step| **step == before).count(), 1);
        assert_eq!(steps.last(), Some(&Setup::h264(None, true)));
        // A format on trial in the same codec (8 bits before, 10 asked for): the same, 8 bits once.
        let steps = steps_down(h265(false, true), false, Some(h265(false, false)), ALL_HEVC);
        assert_eq!(steps[0], h265(false, false));
        assert_eq!(
            steps
                .iter()
                .filter(|step| **step == h265(false, false))
                .count(),
            1
        );
    }

    #[test]
    fn an_encoder_that_had_worked_is_made_again_first() {
        let steps = steps_down(Setup::h264(None, false), true, None, 0);
        assert_eq!(
            steps,
            vec![Setup::h264(None, false), Setup::h264(None, true)]
        );
        // One that never worked is not.
        let steps = steps_down(Setup::h264(None, false), false, None, 0);
        assert_eq!(steps, vec![Setup::h264(None, true)]);
    }

    #[test]
    fn only_what_the_viewer_decodes() {
        // 4:4:4 10-bit; the viewer decodes 4:2:0 at 8 bits only besides it.
        let steps = steps_down(
            h265(true, true),
            false,
            None,
            hevc::MAIN | hevc::CHROMA444_10,
        );
        assert_eq!(steps[0], h265(false, false));
    }

    #[test]
    fn nothing_below_the_cpus_h264() {
        assert!(steps_down(Setup::h264(None, true), false, None, ALL_HEVC).is_empty());
        // The CPU's AV1 (SVT-AV1): the CPU's H.264, not the GPU's.
        let av1 = Setup {
            codec: VideoCodec::Av1,
            software: true,
            ..Setup::h264(None, true)
        };
        assert_eq!(
            steps_down(av1, false, None, 0),
            vec![Setup::h264(None, true)]
        );
    }

    #[test]
    fn a_failure_is_kept_for_its_kind_at_any_size() {
        let ten_bit = Setup {
            limit: Some((1280, 720)),
            ..h265(true, true)
        };
        assert_eq!(failed_before(ten_bit), None);
        note_failed(ten_bit, "0x80070057");
        assert_eq!(
            failed_before(h265(true, true)).as_deref(),
            Some("0x80070057")
        );
        assert_eq!(failed_before(h265(true, false)), None);
    }

    #[test]
    fn the_notice_names_both() {
        assert_eq!(
            notice(
                h265(false, true),
                h265(false, false),
                "AMD AMF H.265 4:2:0 (hardware)",
                "0x80070057"
            ),
            "picture: H.265 4:2:0 (AMD AMF H.265 4:2:0 (hardware)): H.265 4:2:0 10-bit failed on this PC (0x80070057)"
        );
    }
}
