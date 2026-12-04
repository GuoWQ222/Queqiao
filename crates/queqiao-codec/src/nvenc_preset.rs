//! Which NVENC preset a picture is encoded with (the user's choice, 2026-12-05, after H.264 on an RTX 5080 was measured
//! at 1080p, 1440p and 4K from 30 to 240 fps, luma PSNR at the same data rate and encode times, P1 to P4 and Windows'
//! encoder): the sharpest of P4, P3 and P2 whose encode time (95th percentile) fits in [`BUDGET_SHARE`] of a frame's
//! time, judged from the encode times the agent measures itself. Never P1: as fast as P2 there, and it needed about
//! 10 % more data than P2 for the same picture (P2 21 %, P3 4 % more than P4).
//!
//! A session's thread says how slow its GPU measured against that card ([`want_nvenc_slowness`]) and the rate its
//! pictures go at ([`want_nvenc_frame_rate`]: an encoder is made for at most 60 while a 240 Hz screen's pictures go at
//! up to 240); each NVENC session opened on it then takes [`fitting_preset`] for its own picture size, so a new codec,
//! size or rate needs no choice of its own.

use std::cell::Cell;

/// The presets used, sharpest first.
pub const NVENC_PRESETS: [u8; 3] = [4, 3, 2];

/// The share of a frame's time its encoding may take: the rest is the capture's, the conversion's, the sending's, and
/// room for a frame slower than most.
pub const BUDGET_SHARE: f64 = 0.75;

/// The 95th percentile encode time per million pixels (ms) of P4, P3 and P2 on the RTX 5080 (H.264, a page scrolling:
/// 1080p 3.1, 2.4 and 1.6 ms; 1440p 5.1, 4.0 and 3.5; 4K 10.8, 9.4 and 6.6), a little above most of them.
fn ms_per_megapixel(preset: u8) -> f64 {
    match preset {
        4 => 1.4,
        3 => 1.1,
        _ => 0.85,
    }
}

/// The 95th percentile encode time (ms) expected of `preset` for a `width` x `height` picture on a GPU `slowness` times
/// as slow as the RTX 5080 measured (1: no measurement).
pub fn expected_encode_ms(preset: u8, width: u32, height: u32, slowness: f64) -> f64 {
    let megapixels = f64::from(width) * f64::from(height) / 1e6;
    ms_per_megapixel(preset) * megapixels * slowness
}

/// A frame's encode time budget (ms) at `fps`.
pub fn encode_budget_ms(fps: u32) -> f64 {
    BUDGET_SHARE * 1000.0 / f64::from(fps.max(1))
}

/// The sharpest preset expected to fit a `width` x `height` picture at `fps` on a GPU `slowness` times as slow as the
/// RTX 5080 (P2, the fastest used, when none does).
pub fn fitting_preset(width: u32, height: u32, fps: u32, slowness: f64) -> u8 {
    let budget = encode_budget_ms(fps);
    NVENC_PRESETS
        .into_iter()
        .find(|&preset| expected_encode_ms(preset, width, height, slowness) <= budget)
        .unwrap_or(NVENC_PRESETS[NVENC_PRESETS.len() - 1])
}

/// The preset an NVENC encoder's name says it uses ("..., preset P3"; nvenc_session.rs names it so), None for any
/// other encoder.
pub fn nvenc_preset_of(name: &str) -> Option<u8> {
    let rest = name.split(", preset P").nth(1)?;
    let digit = rest.chars().next()?.to_digit(10)?;
    u8::try_from(digit).ok()
}

thread_local! {
    static SLOWNESS: Cell<f64> = const { Cell::new(1.0) };
    /// The rate pictures go at (0: the encoder's own).
    static FRAME_RATE: Cell<u32> = const { Cell::new(0) };
}

/// The rate this thread's pictures go at (0: as the encoder is made for): NVENC sessions opened on it from now on fit
/// their preset to it.
pub fn want_nvenc_frame_rate(fps: u32) {
    FRAME_RATE.with(|cell| cell.set(fps));
}

/// The frame rate an NVENC session made for `configured` frames a second fits its preset to ([`want_nvenc_frame_rate`]).
#[cfg_attr(target_os = "macos", allow(dead_code))]
pub(crate) fn nvenc_frame_rate(configured: u32) -> u32 {
    match FRAME_RATE.with(Cell::get) {
        0 => configured,
        fps => fps,
    }
    .max(1)
}

/// How slow this PC's GPU measured against the RTX 5080 (encode time over [`expected_encode_ms`]'s): NVENC sessions
/// opened on this thread from now on take [`fitting_preset`] with it. 1 until a session measured otherwise.
pub fn want_nvenc_slowness(slowness: f64) {
    if slowness.is_finite() && slowness > 0.0 {
        SLOWNESS.with(|cell| cell.set(slowness));
    }
}

/// The slowness NVENC sessions opened on this thread take ([`want_nvenc_slowness`]).
pub fn nvenc_slowness() -> f64 {
    SLOWNESS.with(Cell::get)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sharpest_preset_that_fits_is_taken_and_never_p1() {
        // The RTX 5080 as measured: 1080p takes P4 up to 240 fps.
        for fps in [30, 60, 120, 144, 165, 240] {
            assert_eq!(fitting_preset(1920, 1080, fps, 1.0), 4, "1080p at {fps}");
        }
        // 1440p: P4 up to 144, P3 at 165, P2 at 240.
        assert_eq!(fitting_preset(2560, 1440, 120, 1.0), 4);
        assert_eq!(fitting_preset(2560, 1440, 144, 1.0), 4);
        assert_eq!(fitting_preset(2560, 1440, 165, 1.0), 3);
        assert_eq!(fitting_preset(2560, 1440, 240, 1.0), 2);
        // 4K: P4 at 60, P2 from 90 (nothing fits above 120: still P2, never P1).
        assert_eq!(fitting_preset(3840, 2160, 60, 1.0), 4);
        assert_eq!(fitting_preset(3840, 2160, 90, 1.0), 2);
        assert_eq!(fitting_preset(3840, 2160, 240, 1.0), 2);
        // A GPU twice as slow: 1080p P4 up to 120, P3 at 144, P2 from 165.
        assert_eq!(fitting_preset(1920, 1080, 120, 2.0), 4);
        assert_eq!(fitting_preset(1920, 1080, 144, 2.0), 3);
        assert_eq!(fitting_preset(1920, 1080, 165, 2.0), 2);
        // A frame of 30 fps leaves 25 ms.
        assert!((encode_budget_ms(30) - 25.0).abs() < 1e-9);
        assert!(expected_encode_ms(2, 3840, 2160, 1.0) < expected_encode_ms(3, 3840, 2160, 1.0));
    }

    #[test]
    fn the_preset_is_read_from_an_nvenc_encoders_name() {
        assert_eq!(
            nvenc_preset_of("NVIDIA NVENC H.265 4:2:0 (direct, API 12.0), preset P3"),
            Some(3)
        );
        assert_eq!(
            nvenc_preset_of(
                "NVIDIA NVENC H.264 (CUDA, API 12.0), preset P4 on NVIDIA GeForce RTX 4090"
            ),
            Some(4)
        );
        assert_eq!(nvenc_preset_of("NVIDIA H.264 Encoder MFT"), None);
    }

    #[test]
    fn a_threads_slowness_is_its_own() {
        assert_eq!(nvenc_slowness(), 1.0);
        want_nvenc_slowness(1.8);
        assert_eq!(nvenc_slowness(), 1.8);
        // Nonsense is not taken.
        want_nvenc_slowness(f64::NAN);
        want_nvenc_slowness(0.0);
        assert_eq!(nvenc_slowness(), 1.8);
        std::thread::spawn(|| assert_eq!(nvenc_slowness(), 1.0))
            .join()
            .unwrap();
        // The pictures' rate: the encoder's own until one is said.
        assert_eq!(nvenc_frame_rate(60), 60);
        want_nvenc_frame_rate(240);
        assert_eq!(nvenc_frame_rate(60), 240);
        want_nvenc_frame_rate(0);
        assert_eq!(nvenc_frame_rate(60), 60);
    }
}
