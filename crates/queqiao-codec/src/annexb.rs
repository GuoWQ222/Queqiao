//! H.264 and H.265 framing between Annex B (a start code before each NAL unit: what Queqiao's encoders send and its
//! decoders take) and the length-prefixed form of MP4 samples (each NAL unit after its length in bytes, as in AVCC and
//! HVCC), which VideoToolbox makes and takes on macOS; and the parameter sets a decoder is described by. Pure logic,
//! tested on every system.

use crate::format::Codec;
use crate::sps::nal_units;

/// The start code put before each NAL unit.
pub(crate) const START_CODE: [u8; 4] = [0, 0, 0, 1];

/// The length size Queqiao's length-prefixed pictures use (VideoToolbox's own encoders use it too).
pub(crate) const LENGTH_SIZE: usize = 4;

/// The NAL unit's type: H.264's five bits, H.265's six.
pub(crate) fn nal_type(codec: Codec, nal: &[u8]) -> Option<u8> {
    let first = *nal.first()?;
    Some(match codec {
        Codec::H264 => first & 0x1F,
        Codec::H265 => (first >> 1) & 0x3F,
    })
}

/// The parameter set kinds in the order a format description takes them: H.264 SPS (7) and PPS (8); H.265 VPS (32),
/// SPS (33) and PPS (34).
fn parameter_set_kinds(codec: Codec) -> &'static [u8] {
    match codec {
        Codec::H264 => &[7, 8],
        Codec::H265 => &[32, 33, 34],
    }
}

/// An access unit delimiter (H.264 9, H.265 35): it carries nothing a decoder given whole pictures needs.
fn is_delimiter(codec: Codec, kind: u8) -> bool {
    match codec {
        Codec::H264 => kind == 9,
        Codec::H265 => kind == 35,
    }
}

/// Appends the NAL units of length-prefixed `data` (each after a big-endian length of `length_size` bytes) to `out`,
/// each after a start code. An error if a length runs past the end or the length size is not 1, 2 or 4.
pub(crate) fn length_prefixed_to_annex_b(
    data: &[u8],
    length_size: usize,
    out: &mut Vec<u8>,
) -> Result<(), String> {
    if !matches!(length_size, 1 | 2 | 4) {
        return Err(format!("a NAL length of {length_size} bytes"));
    }
    let mut at = 0usize;
    while at < data.len() {
        let Some(prefix) = data.get(at..at + length_size) else {
            return Err(format!("a NAL length cut short at byte {at}"));
        };
        let length = prefix
            .iter()
            .fold(0usize, |value, &byte| (value << 8) | usize::from(byte));
        at += length_size;
        let Some(nal) = data.get(at..at + length) else {
            return Err(format!(
                "a NAL unit of {length} bytes at byte {at} of {}",
                data.len()
            ));
        };
        out.extend_from_slice(&START_CODE);
        out.extend_from_slice(nal);
        at += length;
    }
    Ok(())
}

/// Whether length-prefixed `sample` holds a picture a decoder can start from: an IDR slice (H.264 type 5) or an IRAP
/// picture (H.265 types 16 to 23: BLA, IDR, CRA). What the encoder's sample says of itself is not relied on.
pub(crate) fn sample_has_keyframe(codec: Codec, sample: &[u8], length_size: usize) -> bool {
    let mut at = 0usize;
    while at + length_size < sample.len() {
        let length = sample[at..at + length_size]
            .iter()
            .fold(0usize, |value, &byte| (value << 8) | usize::from(byte));
        at += length_size;
        let keyframe = match nal_type(codec, &sample[at..]) {
            Some(kind) => match codec {
                Codec::H264 => kind == 5,
                Codec::H265 => (16..=23).contains(&kind),
            },
            None => false,
        };
        if keyframe {
            return true;
        }
        at = at.saturating_add(length);
    }
    false
}

/// One encoded picture as Annex B: `parameter_sets` first (given with keyframes, so a decoder can start there), then
/// the sample's length-prefixed NAL units.
pub(crate) fn annex_b_picture(
    parameter_sets: &[&[u8]],
    sample: &[u8],
    length_size: usize,
) -> Result<Vec<u8>, String> {
    let sets: usize = parameter_sets.iter().map(|set| set.len() + 4).sum();
    let mut out = Vec::with_capacity(sets + sample.len() + 16);
    for set in parameter_sets {
        out.extend_from_slice(&START_CODE);
        out.extend_from_slice(set);
    }
    length_prefixed_to_annex_b(sample, length_size, &mut out)?;
    Ok(out)
}

/// An Annex-B picture as one length-prefixed sample (4-byte lengths) for a decoder that has the parameter sets in its
/// format description: the parameter sets and access unit delimiters are left out, everything else kept in order.
pub(crate) fn annex_b_to_length_prefixed(codec: Codec, data: &[u8]) -> Vec<u8> {
    let kinds = parameter_set_kinds(codec);
    let mut out = Vec::with_capacity(data.len() + 16);
    for nal in nal_units(data) {
        let Some(kind) = nal_type(codec, nal) else {
            continue;
        };
        if kinds.contains(&kind) || is_delimiter(codec, kind) {
            continue;
        }
        out.extend_from_slice(&(nal.len() as u32).to_be_bytes());
        out.extend_from_slice(nal);
    }
    out
}

/// The parameter sets of an Annex-B picture in the order a format description takes them (H.264: the SPSs, then the
/// PPSs; H.265: VPS, SPS, PPS), each without its start code. None unless every kind is there (a picture that is not a
/// keyframe carries none).
pub(crate) fn parameter_sets(codec: Codec, data: &[u8]) -> Option<Vec<&[u8]>> {
    let units = nal_units(data);
    let mut sets = Vec::new();
    for &kind in parameter_set_kinds(codec) {
        let before = sets.len();
        sets.extend(
            units
                .iter()
                .filter(|nal| nal_type(codec, nal) == Some(kind))
                .copied(),
        );
        if sets.len() == before {
            return None;
        }
    }
    Some(sets)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An H.264 keyframe as VideoToolbox gives it: SEI, IDR slice, each after a 4-byte length.
    fn avcc_sample() -> Vec<u8> {
        let mut sample = vec![0, 0, 0, 3, 0x06, 0x05, 0x01];
        sample.extend([0, 0, 0, 5, 0x65, 0x88, 0x84, 0x00, 0x21]);
        sample
    }

    #[test]
    fn length_prefixed_samples_become_annex_b_with_their_parameter_sets() {
        let sps = [0x67, 0x4D, 0x00, 0x28];
        let pps = [0x68, 0xEE, 0x3C, 0x80];
        let picture = annex_b_picture(&[&sps, &pps], &avcc_sample(), 4).unwrap();
        assert_eq!(crate::nal_types(&picture), vec![7, 8, 6, 5]);
        assert_eq!(
            picture,
            [
                &[0, 0, 0, 1, 0x67, 0x4D, 0x00, 0x28][..],
                &[0, 0, 0, 1, 0x68, 0xEE, 0x3C, 0x80],
                &[0, 0, 0, 1, 0x06, 0x05, 0x01],
                &[0, 0, 0, 1, 0x65, 0x88, 0x84, 0x00, 0x21],
            ]
            .concat()
        );
        assert!(crate::is_keyframe(crate::VideoCodec::H264, &picture));
        // A frame that is not a keyframe gets no parameter sets.
        let delta = annex_b_picture(&[], &[0, 0, 0, 2, 0x41, 0x9A], 4).unwrap();
        assert_eq!(delta, [0, 0, 0, 1, 0x41, 0x9A]);
    }

    #[test]
    fn keyframes_are_read_from_the_slices() {
        // SEI then IDR: a keyframe; a P slice alone: not.
        assert!(sample_has_keyframe(Codec::H264, &avcc_sample(), 4));
        assert!(!sample_has_keyframe(
            Codec::H264,
            &[0, 0, 0, 2, 0x41, 0x9A],
            4
        ));
        // H.265: IDR_W_RADL (19) and CRA (21) are; TRAIL_R (1) is not.
        assert!(sample_has_keyframe(
            Codec::H265,
            &[0, 0, 0, 3, 0x26, 0x01, 0xAF],
            4
        ));
        assert!(sample_has_keyframe(
            Codec::H265,
            &[0, 0, 0, 3, 0x2A, 0x01, 0xAF],
            4
        ));
        assert!(!sample_has_keyframe(
            Codec::H265,
            &[0, 0, 0, 3, 0x02, 0x01, 0xD0],
            4
        ));
        // Cut short or empty: not, and no panic.
        assert!(!sample_has_keyframe(Codec::H264, &[0, 0, 0, 9], 4));
        assert!(!sample_has_keyframe(Codec::H264, &[], 4));
    }

    #[test]
    fn other_length_sizes_and_broken_samples() {
        let mut out = Vec::new();
        length_prefixed_to_annex_b(&[0, 2, 0x41, 0x9A, 0, 1, 0x06], 2, &mut out).unwrap();
        assert_eq!(out, [0, 0, 0, 1, 0x41, 0x9A, 0, 0, 0, 1, 0x06]);
        out.clear();
        length_prefixed_to_annex_b(&[1, 0x41], 1, &mut out).unwrap();
        assert_eq!(out, [0, 0, 0, 1, 0x41]);
        // A length past the end, a length cut short, an unknown length size: errors, no panic.
        assert!(length_prefixed_to_annex_b(&[0, 0, 0, 9, 0x41], 4, &mut Vec::new()).is_err());
        assert!(length_prefixed_to_annex_b(&[0, 0], 4, &mut Vec::new()).is_err());
        assert!(length_prefixed_to_annex_b(&[0, 0, 1, 0x41], 3, &mut Vec::new()).is_err());
        // Nothing in, nothing out.
        assert!(annex_b_picture(&[], &[], 4).unwrap().is_empty());
    }

    #[test]
    fn annex_b_becomes_one_sample_without_parameter_sets_and_delimiters() {
        // AUD, SPS, PPS, IDR slice with a 3-byte start code before it.
        let picture = [
            0, 0, 0, 1, 0x09, 0xF0, 0, 0, 0, 1, 0x67, 0x4D, 0x28, 0, 0, 0, 1, 0x68, 0xEE, 0, 0, 1,
            0x65, 0x88, 0x84,
        ];
        assert_eq!(
            annex_b_to_length_prefixed(Codec::H264, &picture),
            [0, 0, 0, 3, 0x65, 0x88, 0x84]
        );
        // And back: the slice alone.
        let mut back = Vec::new();
        length_prefixed_to_annex_b(
            &annex_b_to_length_prefixed(Codec::H264, &picture),
            4,
            &mut back,
        )
        .unwrap();
        assert_eq!(back, [0, 0, 0, 1, 0x65, 0x88, 0x84]);
        // H.265: AUD (35), VPS, SPS, PPS out; the IDR slice (19) and a slice (1) stay.
        let hevc = [
            0, 0, 0, 1, 0x46, 0x01, 0x50, 0, 0, 0, 1, 0x40, 0x01, 0x0C, 0, 0, 0, 1, 0x42, 0x01,
            0x01, 0, 0, 0, 1, 0x44, 0x01, 0xC1, 0, 0, 0, 1, 0x26, 0x01, 0xAF, 0, 0, 0, 1, 0x02,
            0x01, 0xD0,
        ];
        assert_eq!(
            annex_b_to_length_prefixed(Codec::H265, &hevc),
            [0, 0, 0, 3, 0x26, 0x01, 0xAF, 0, 0, 0, 3, 0x02, 0x01, 0xD0]
        );
    }

    #[test]
    fn parameter_sets_come_in_a_format_descriptions_order() {
        // PPS before SPS in the stream: the SPS still comes first.
        let h264 = [
            0, 0, 0, 1, 0x68, 0xEE, 0x3C, 0, 0, 0, 1, 0x67, 0x4D, 0x28, 0, 0, 0, 1, 0x65, 0x88,
        ];
        assert_eq!(
            parameter_sets(Codec::H264, &h264),
            Some(vec![&[0x67, 0x4D, 0x28][..], &[0x68, 0xEE, 0x3C][..]])
        );
        // A frame without them (or with only some): none.
        assert_eq!(parameter_sets(Codec::H264, &[0, 0, 0, 1, 0x41, 0x9A]), None);
        assert_eq!(
            parameter_sets(Codec::H264, &[0, 0, 0, 1, 0x67, 0x4D, 0, 0, 0, 1, 0x65]),
            None
        );
        // H.265: SPS, PPS, VPS in the stream -> VPS, SPS, PPS.
        let hevc = [
            0, 0, 0, 1, 0x42, 0x01, 0x01, 0, 0, 0, 1, 0x44, 0x01, 0xC1, 0, 0, 0, 1, 0x40, 0x01,
            0x0C, 0, 0, 0, 1, 0x26, 0x01, 0xAF,
        ];
        assert_eq!(
            parameter_sets(Codec::H265, &hevc),
            Some(vec![
                &[0x40, 0x01, 0x0C][..],
                &[0x42, 0x01, 0x01][..],
                &[0x44, 0x01, 0xC1][..],
            ])
        );
        assert_eq!(nal_type(Codec::H265, &[0x26, 0x01]), Some(19));
        assert_eq!(nal_type(Codec::H264, &[]), None);
    }
}
