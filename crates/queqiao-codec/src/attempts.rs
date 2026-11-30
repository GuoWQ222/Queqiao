//! The order in which the screen encoder is opened on macOS: the hardware encoder (VideoToolbox) at the screen's size
//! and then at each smaller size (`candidate_sizes`), and only when none of them opens, OpenH264 within its starting
//! limits. A hardware encoder refusing one size never drops the session straight to software (as a failed 4K open did
//! on Windows, which then sent 1080p at 30 frames from OpenH264 although the GPU took 1440p): the hardware gets every
//! smaller size first. Pure logic, tested on every system.

use crate::{EncodeFormat, EncoderChoice, SOFTWARE_START, VideoCodec, candidate_sizes};

/// One encoder to try: its size and rate, and whether it is the hardware one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Attempt {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub hardware: bool,
}

/// The encoders to try for a screen of `screen` pixels, first to last, and notes on what is left out.
/// - `limit` (long side, short side): the picture size the viewer chose; software keeps it and the rate when given,
///   as on Windows and Linux, and otherwise starts within [`SOFTWARE_START`] (the rate capped too unless `fixed_fps`).
/// - 4:4:4 is tried at the screen's own size only (scaling would blur what 4:4:4 is for).
/// - Software makes H.264 4:2:0 only.
pub(crate) fn attempts(
    screen: (u32, u32),
    limit: Option<(u32, u32)>,
    fps: u32,
    fixed_fps: bool,
    choice: EncoderChoice,
    codec: VideoCodec,
    format: EncodeFormat,
) -> (Vec<Attempt>, Vec<String>) {
    let fps = fps.max(1);
    let mut list = Vec::new();
    let mut notes = Vec::new();
    let within =
        |(w, h): (u32, u32), (long, short): (u32, u32)| w.max(h) <= long && w.min(h) <= short;
    let hardware = matches!(choice, EncoderChoice::Auto | EncoderChoice::Hardware);
    if hardware {
        for (w, h) in candidate_sizes(screen.0, screen.1) {
            if !within((w, h), limit.unwrap_or((u32::MAX, u32::MAX))) {
                continue;
            }
            if format.chroma444 && (w, h) != screen {
                notes.push(format!(
                    "{w}x{h} left out: 4:4:4 is encoded at the screen's size"
                ));
                continue;
            }
            list.push(Attempt {
                width: w,
                height: h,
                fps,
                hardware: true,
            });
        }
    } else if choice != EncoderChoice::Software {
        notes.push(format!(
            "{choice:?}: not on macOS (VideoToolbox or software)"
        ));
    }
    let software = matches!(choice, EncoderChoice::Auto | EncoderChoice::Software);
    if software && codec == VideoCodec::H264 && format == EncodeFormat::H264 {
        let (box_limit, software_fps) = match limit {
            Some(limit) => (limit, fps),
            None => {
                let (long, short, max_fps) = SOFTWARE_START;
                (
                    (long, short),
                    if fixed_fps { fps } else { fps.min(max_fps) },
                )
            }
        };
        for (w, h) in candidate_sizes(screen.0, screen.1) {
            if within((w, h), box_limit) {
                list.push(Attempt {
                    width: w,
                    height: h,
                    fps: software_fps,
                    hardware: false,
                });
            }
        }
    } else if software {
        notes.push(format!(
            "software: H.264 4:2:0 only ({} asked)",
            format.name()
        ));
    }
    // A limit below every size offered (the smallest fits a 1280x720 box): said, not an empty "no encoder".
    if list.is_empty()
        && let Some((long, short)) = limit
        && let Some(&(w, h)) = candidate_sizes(screen.0, screen.1).last()
        && !within((w, h), (long, short))
    {
        notes.push(format!(
            "no size within the limit {long}x{short}: the smallest offered is {w}x{h}"
        ));
    }
    (list, notes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sizes(list: &[Attempt], hardware: bool) -> Vec<(u32, u32, u32)> {
        list.iter()
            .filter(|attempt| attempt.hardware == hardware)
            .map(|attempt| (attempt.width, attempt.height, attempt.fps))
            .collect()
    }

    #[test]
    fn hardware_gets_every_size_before_software() {
        let (list, notes) = attempts(
            (3840, 2160),
            None,
            60,
            false,
            EncoderChoice::Auto,
            VideoCodec::H264,
            EncodeFormat::H264,
        );
        assert!(notes.is_empty(), "{notes:?}");
        assert_eq!(
            sizes(&list, true),
            vec![
                (3840, 2160, 60),
                (2560, 1440, 60),
                (1920, 1080, 60),
                (1280, 720, 60)
            ]
        );
        assert_eq!(sizes(&list, false), vec![(1920, 1080, 30), (1280, 720, 30)]);
        // Every hardware attempt comes before the first software one.
        let first_software = list.iter().position(|a| !a.hardware).unwrap();
        assert!(list[..first_software].iter().all(|a| a.hardware));
        assert!(list[first_software..].iter().all(|a| !a.hardware));
    }

    #[test]
    fn a_chosen_limit_and_rate_hold_for_software_too() {
        let (list, _) = attempts(
            (2560, 1600),
            Some((1280, 720)),
            60,
            false,
            EncoderChoice::Auto,
            VideoCodec::H264,
            EncodeFormat::H264,
        );
        assert_eq!(sizes(&list, true), vec![(1152, 720, 60)]);
        assert_eq!(sizes(&list, false), vec![(1152, 720, 60)]);
        // A fixed rate (tests) is kept by software without a limit.
        let (list, _) = attempts(
            (1920, 1080),
            None,
            60,
            true,
            EncoderChoice::Software,
            VideoCodec::H264,
            EncodeFormat::H264,
        );
        assert!(sizes(&list, true).is_empty());
        assert_eq!(sizes(&list, false), vec![(1920, 1080, 60), (1280, 720, 60)]);
    }

    #[test]
    fn hevc_and_444_are_hardware_only() {
        let hevc = EncodeFormat::from_name("hevc").unwrap();
        let (list, notes) = attempts(
            (2560, 1440),
            None,
            60,
            false,
            EncoderChoice::Auto,
            VideoCodec::H265,
            hevc,
        );
        assert!(list.iter().all(|a| a.hardware));
        assert_eq!(list.len(), 3);
        assert!(notes.iter().any(|n| n.contains("H.264 4:2:0 only")));
        let hevc444 = EncodeFormat::from_name("hevc444").unwrap();
        let (list, notes) = attempts(
            (2560, 1440),
            None,
            60,
            false,
            EncoderChoice::Hardware,
            VideoCodec::H265,
            hevc444,
        );
        assert_eq!(sizes(&list, true), vec![(2560, 1440, 60)]);
        assert_eq!(notes.len(), 2, "{notes:?}");
        // Encoders of other systems: nothing to try, and said why.
        let (list, notes) = attempts(
            (1920, 1080),
            None,
            60,
            false,
            EncoderChoice::Nvenc,
            VideoCodec::H264,
            EncodeFormat::H264,
        );
        assert!(list.is_empty());
        assert!(notes[0].contains("not on macOS"), "{notes:?}");
    }

    #[test]
    fn a_limit_below_every_size_is_said() {
        let (list, notes) = attempts(
            (1280, 800),
            Some((640, 400)),
            30,
            true,
            EncoderChoice::Auto,
            VideoCodec::H264,
            EncodeFormat::H264,
        );
        assert!(list.is_empty());
        assert_eq!(
            notes,
            vec!["no size within the limit 640x400: the smallest offered is 1152x720".to_string()]
        );
    }

    #[test]
    fn portrait_and_small_screens() {
        let (list, _) = attempts(
            (1440, 2560),
            None,
            60,
            false,
            EncoderChoice::Auto,
            VideoCodec::H264,
            EncodeFormat::H264,
        );
        assert_eq!(
            list[0],
            Attempt {
                width: 1440,
                height: 2560,
                fps: 60,
                hardware: true
            }
        );
        assert_eq!(sizes(&list, false), vec![(1080, 1920, 30), (720, 1280, 30)]);
        let (list, _) = attempts(
            (1280, 800),
            None,
            120,
            false,
            EncoderChoice::Auto,
            VideoCodec::H264,
            EncodeFormat::H264,
        );
        assert_eq!(sizes(&list, true), vec![(1280, 800, 120), (1152, 720, 120)]);
        assert_eq!(sizes(&list, false), vec![(1280, 800, 30), (1152, 720, 30)]);
    }
}
