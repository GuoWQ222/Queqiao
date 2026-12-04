//! Which decoders take recovery frames: a stream whose encoder keeps long-term references (nvenc_session.rs), and a
//! frame made from one after frames the decoder never got. Tested 2026-12-04 with examples/recovery_probe.rs (bursts of
//! 1 to 50 frames lost; every picture of the stream as received must come out bit for bit as the whole stream gives
//! it): H.264 through Windows' decoder on an NVIDIA, an AMD and an Intel GPU, H.265 through NVDEC, AMF and oneVPL on
//! Windows. Not H.264 through NVDEC or AMF (pictures wrong after a gap in the frame numbers, from the first recovery
//! frame on, or after four frames lost), nor through oneVPL (pictures missing even from the whole stream), nor OpenH264
//! (no stream with long-term references at all): H.265 lists every reference in each frame, H.264 leaves the decoder
//! to fill a gap. Queqiao's own VA-API decoder refuses a gap (va_h264.rs); the rest are untested.

use crate::VideoCodec;

/// Whether the decoder of this name (as it says it) takes recovery frames in `codec`.
pub fn takes_recovery_frames(decoder: &str, codec: VideoCodec) -> bool {
    match codec {
        VideoCodec::H264 => decoder.starts_with("Windows H.264 decoder"),
        VideoCodec::H265 => [
            "NVIDIA NVDEC H.265 decoder (hardware)",
            "AMD AMF H.265 decoder",
            "Intel oneVPL H.265 decoder",
        ]
        .iter()
        .any(|name| decoder.starts_with(name)),
        VideoCodec::Av1 => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_decoders_tested_take_recovery_frames() {
        assert!(takes_recovery_frames(
            "Windows H.264 decoder (D3D11 video)",
            VideoCodec::H264
        ));
        for name in [
            "OpenH264 decoder (software)",
            "AMD AMF H.264 decoder (hardware)",
            "NVIDIA NVDEC H.264 decoder (hardware)",
            "Intel oneVPL H.264 decoder (hardware)",
            "VA-API H.264 decoder on /dev/dri/renderD128 (Intel)",
            "VideoToolbox H.264",
        ] {
            assert!(!takes_recovery_frames(name, VideoCodec::H264), "{name}");
        }
        for name in [
            "NVIDIA NVDEC H.265 decoder (hardware)",
            "AMD AMF H.265 decoder (hardware)",
            "Intel oneVPL H.265 decoder (hardware)",
        ] {
            assert!(takes_recovery_frames(name, VideoCodec::H265), "{name}");
        }
        // Linux's NVDEC, and Windows' own H.265 decoder: untested.
        assert!(!takes_recovery_frames(
            "NVIDIA NVDEC H.265 decoder (CUDA on NVIDIA GeForce RTX 5090)",
            VideoCodec::H265
        ));
        assert!(!takes_recovery_frames(
            "HEVCVideoExtension (D3D11 video)",
            VideoCodec::H265
        ));
        assert!(!takes_recovery_frames(
            "Windows AV1 decoder",
            VideoCodec::Av1
        ));
    }
}
