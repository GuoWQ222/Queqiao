//! Media probe for macOS: captures the main screen for a few seconds as the agent does (ScreenCaptureKit, else
//! CGDisplayStream; NV12 surfaces), encodes the newest picture at the session's rate with the encoder Queqiao picks
//! (VideoToolbox's hardware first; `QUEQIAO_FORCE=encode:software` forces OpenH264), decodes each frame again
//! (VideoToolbox; `decode:software`: OpenH264) and reports frames, rates, sizes and times. Halfway it halves the bitrate
//! and asks for a keyframe on the running encoder. A still screen gives few captured pictures: the newest is encoded
//! again at the frame rate, as the agent does for a still screen's keyframes, so the encode and decode rates still
//! show.
//!
//! Needs the Screen Recording permission for the program that runs it (on a CI runner: the runner's shell must be
//! allowed in the TCC database, else the capture reports the permission missing). With `synthetic`, or when capture
//! is refused and `capture=auto` (the default), a moving test picture of 1920x1080 is encoded instead (BGRA surfaces:
//! the VideoToolbox conversion), so the codecs are checked anyway.
//!   mac_media_probe [seconds=5] [codec=h264|h265] [fps=60] [limit=WxH] [capture=auto|required|synthetic]
//! Prints PROBE_PASS when frames were encoded and every one decoded, the first and the asked-for one are keyframes
//! carrying parameter sets and no other is (one more where the encoder holds frames back and completing one made it),
//! the pictures come back at the encoded size and (unscaled) luma PSNR averages at least 30 dB; PROBE_SKIP when H.265
//! is asked of a Mac without a hardware H.265 encoder; else PROBE_FAIL <why>.

#[cfg(target_os = "macos")]
fn main() {
    let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let worker_done = done.clone();
    // The work on a thread of its own, as in the agent: the main thread keeps running its run loop.
    let worker = std::thread::spawn(move || {
        let passed = mac::run();
        worker_done.store(true, std::sync::atomic::Ordering::SeqCst);
        passed
    });
    while !done.load(std::sync::atomic::Ordering::SeqCst) {
        unsafe {
            objc2_core_foundation::CFRunLoop::run_in_mode(
                objc2_core_foundation::kCFRunLoopDefaultMode,
                0.1,
                false,
            );
        }
    }
    let passed = worker.join().unwrap_or(false);
    std::process::exit(if passed { 0 } else { 1 });
}

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!(
        "mac_media_probe is for macOS; on Windows run codec_probe, on Linux linux_encode_probe"
    );
}

#[cfg(target_os = "macos")]
mod mac {
    use std::collections::HashMap;
    use std::time::{Duration, Instant};

    use queqiao_capture::{BgraImage, Context, Device, Duplicator, Surface};
    use queqiao_codec::{DecodedFrame, DecoderChoice, H264Decoder, ScreenEncoder, VideoCodec};

    const MIN_PSNR_DB: f64 = 30.0;

    /// A test picture: a gradient with text-like marks and a box that moves with `step`.
    fn test_picture(width: u32, height: u32, step: u32) -> BgraImage {
        let (w, h) = (width as usize, height as usize);
        let mut pixels = vec![0u8; w * h * 4];
        let left = (step as usize * 24) % w.saturating_sub(200).max(1);
        for y in 0..h {
            for x in 0..w {
                let mark = y % 18 < 11 && (x * 7 + y * 13) % 11 < 3 && x > w / 2;
                let inside = (left..left + 200).contains(&x) && (200..400).contains(&y);
                let bgr: [u8; 3] = if inside {
                    [40, 40, 220]
                } else if mark {
                    [20, 20, 20]
                } else {
                    [(x * 255 / w) as u8, (y * 255 / h) as u8, 160]
                };
                pixels[(y * w + x) * 4..(y * w + x) * 4 + 4]
                    .copy_from_slice(&[bgr[0], bgr[1], bgr[2], 255]);
            }
        }
        BgraImage {
            width,
            height,
            pixels,
        }
    }

    /// BT.709 luma of B, G, R, A pixels.
    fn luma(image: &BgraImage) -> Vec<u8> {
        image
            .pixels
            .as_chunks::<4>()
            .0
            .iter()
            .map(|p| {
                (0.0722 * f64::from(p[0]) + 0.7152 * f64::from(p[1]) + 0.2126 * f64::from(p[2]))
                    .round() as u8
            })
            .collect()
    }

    fn psnr(a: &[u8], b: &[u8]) -> f64 {
        let sum: f64 = a
            .iter()
            .zip(b)
            .map(|(x, y)| (f64::from(*x) - f64::from(*y)).powi(2))
            .sum();
        let mse = sum / a.len().max(1) as f64;
        if mse == 0.0 {
            99.0
        } else {
            10.0 * (255.0 * 255.0 / mse).log10()
        }
    }

    fn mean(values: &[f64]) -> f64 {
        values.iter().sum::<f64>() / values.len().max(1) as f64
    }

    struct Report {
        failures: Vec<String>,
    }

    impl Report {
        fn check(&mut self, ok: bool, what: String) {
            if !ok {
                self.failures.push(what);
            }
        }
    }

    pub fn run() -> bool {
        let options: HashMap<String, String> = std::env::args()
            .skip(1)
            .filter_map(|a| {
                a.split_once('=')
                    .map(|(k, v)| (k.to_string(), v.to_string()))
            })
            .collect();
        let seconds: f64 = options
            .get("seconds")
            .and_then(|v| v.parse().ok())
            .unwrap_or(5.0);
        let fps: u32 = options
            .get("fps")
            .and_then(|v| v.parse().ok())
            .unwrap_or(60);
        let codec = match options.get("codec").map(String::as_str) {
            Some("h265" | "hevc") => VideoCodec::H265,
            _ => VideoCodec::H264,
        };
        let limit = options.get("limit").and_then(|v| {
            let (w, h) = v.split_once('x')?;
            let (w, h): (u32, u32) = (w.parse().ok()?, h.parse().ok()?);
            Some((w.max(h), w.min(h)))
        });
        let capture = options
            .get("capture")
            .map_or("auto", String::as_str)
            .to_string();
        let mut report = Report {
            failures: Vec::new(),
        };

        println!(
            "screens: {:?}; Screen Recording allowed: {}",
            queqiao_capture::displays()
                .iter()
                .map(|d| format!(
                    "{} {}x{} px ({}x{} pt, scale {}, {} Hz){}",
                    d.name(),
                    d.width,
                    d.height,
                    d.points_width,
                    d.points_height,
                    d.scale,
                    d.refresh_hz,
                    if d.primary { " main" } else { "" }
                ))
                .collect::<Vec<_>>(),
            queqiao_capture::screen_capture_allowed()
        );
        let mut duplicator = if capture == "synthetic" {
            None
        } else {
            let opened = Instant::now();
            match Duplicator::primary() {
                Ok(duplicator) => {
                    let info = duplicator.info();
                    println!(
                        "capture: {} {}x{} at {:.0} Hz through {} (opened in {} ms; windows can be left out: {})",
                        info.output,
                        info.width,
                        info.height,
                        info.refresh_hz,
                        info.method,
                        opened.elapsed().as_millis(),
                        duplicator.can_exclude_windows()
                    );
                    Some(duplicator)
                }
                Err(error) if capture == "auto" => {
                    println!("capture: {error}; a test picture instead");
                    None
                }
                Err(error) => {
                    println!("PROBE_FAIL capture: {error}");
                    return false;
                }
            }
        };
        let screen = match &duplicator {
            Some(duplicator) => (duplicator.info().width, duplicator.info().height),
            None => (1920, 1080),
        };
        if codec == VideoCodec::H265 && !queqiao_codec::can_encode(codec, &Device) {
            println!(
                "PROBE_SKIP no H.265 encoder here (VideoToolbox has no hardware one on this Mac)"
            );
            return true;
        }
        let made = ScreenEncoder::with_codec(&Device, &Context, screen, fps, true, limit, codec);
        let mut encoder = match made {
            Ok(encoder) => encoder,
            Err(error) => {
                println!("PROBE_FAIL encoder: {error}");
                return false;
            }
        };
        let config = encoder.config().clone();
        println!(
            "encoder: {} ({}) {}x{} at {} fps, {:.1} Mbit/s; convert: {}; refused settings: {:?}; tried before: {:?}",
            encoder.encoder().name(),
            if encoder.encoder().is_hardware() {
                "hardware"
            } else {
                "software"
            },
            config.width,
            config.height,
            config.fps,
            f64::from(config.bitrate) / 1e6,
            encoder.converter_description(),
            encoder.encoder().refused_settings(),
            encoder.notes()
        );
        let mut decoder =
            match H264Decoder::with_codec(codec, &Device, &Context, DecoderChoice::from_env()) {
                Ok(decoder) => decoder,
                Err(error) => {
                    println!("PROBE_FAIL decoder: {error}");
                    return false;
                }
            };

        let interval = Duration::from_secs_f64(1.0 / f64::from(config.fps.max(1)));
        let started = Instant::now();
        let mut latest: Option<Surface> = None;
        let (mut captured, mut encoded, mut decoded, mut bytes) = (0u32, 0u32, 0usize, 0usize);
        let (mut encode_ms, mut decode_ms, mut psnrs) = (Vec::new(), Vec::new(), Vec::new());
        let mut keyframe_asked: Option<u32> = None;
        let mut keyframe_answered = false;
        let mut keyframes: Vec<u32> = Vec::new();
        let mut step = 0u32;
        let mut next = started;
        let mut out: Vec<DecodedFrame> = Vec::new();
        while started.elapsed().as_secs_f64() < seconds {
            match duplicator.as_mut() {
                Some(duplicator) => match duplicator.acquire(5) {
                    Ok(Some(frame)) => {
                        captured += 1;
                        latest = Some(frame.surface().clone());
                    }
                    Ok(None) => {}
                    Err(error) => {
                        println!("PROBE_FAIL capture stopped: {error}");
                        return false;
                    }
                },
                None => {
                    if Instant::now() >= next {
                        step += 1;
                        match Surface::from_bgra(&test_picture(screen.0, screen.1, step)) {
                            Ok(surface) => latest = Some(surface),
                            Err(error) => {
                                println!("PROBE_FAIL test picture: {error}");
                                return false;
                            }
                        }
                    } else {
                        std::thread::sleep(Duration::from_millis(1));
                    }
                }
            }
            if Instant::now() < next {
                continue;
            }
            next += interval;
            let Some(surface) = latest.clone() else {
                continue;
            };
            // Halfway: half the bitrate and a keyframe, on the running encoder.
            let halfway =
                keyframe_asked.is_none() && started.elapsed().as_secs_f64() > seconds / 2.0;
            if halfway {
                let half = encoder.bitrate() / 2;
                report.check(
                    encoder.set_bitrate(half).is_ok(),
                    "the bitrate change was refused".into(),
                );
                keyframe_asked = Some(encoded);
            }
            let at = Instant::now();
            let frames = match encoder.encode(&surface, halfway) {
                Ok(frames) => frames,
                Err(error) => {
                    println!("PROBE_FAIL encode: {error}");
                    return false;
                }
            };
            encode_ms.push(at.elapsed().as_secs_f64() * 1e3);
            for frame in frames {
                let keyframe = queqiao_codec::is_keyframe(codec, &frame.data);
                if keyframe {
                    keyframes.push(encoded);
                }
                if encoded == 0 {
                    report.check(
                        frame.keyframe && keyframe,
                        "the first frame is no keyframe".into(),
                    );
                    let types = match codec {
                        VideoCodec::H265 => queqiao_codec::hevc_nal_types(&frame.data),
                        _ => queqiao_codec::nal_types(&frame.data),
                    };
                    let sets: &[u8] = if codec == VideoCodec::H265 {
                        &[32, 33, 34]
                    } else {
                        &[7, 8]
                    };
                    println!(
                        "first frame: {} bytes, NAL types {types:?}",
                        frame.data.len()
                    );
                    report.check(
                        sets.iter().all(|kind| types.contains(kind)),
                        format!("the first frame carries no parameter sets ({types:?})"),
                    );
                }
                if keyframe_asked == Some(encoded) {
                    keyframe_answered = frame.keyframe && keyframe;
                    println!(
                        "asked-for keyframe: {} bytes, keyframe {}",
                        frame.data.len(),
                        keyframe_answered
                    );
                }
                encoded += 1;
                bytes += frame.data.len();
                let at = Instant::now();
                if let Err(error) = decoder.decode(&frame.data, frame.time, &mut out) {
                    report.check(false, format!("decode: {error}"));
                }
                decode_ms.push(at.elapsed().as_secs_f64() * 1e3);
            }
            for picture in out.drain(..) {
                decoded += 1;
                report.check(
                    (picture.width, picture.height) == (config.width, config.height),
                    format!("a {}x{} picture back", picture.width, picture.height),
                );
                // Every 15th picture against the source when unscaled.
                if decoded % 15 == 1
                    && (config.width, config.height) == screen
                    && let (Ok(source), Ok(back)) =
                        (surface.to_bgra(), picture.texture.surface().to_bgra())
                {
                    psnrs.push(psnr(&luma(&source), &luma(&back)));
                }
            }
        }
        let elapsed = started.elapsed().as_secs_f64();
        println!(
            "captured {captured} pictures ({:.1}/s); encoded {encoded} ({:.1} fps, {:.2} ms each, {:.2} Mbit/s); decoded {decoded} with {} ({}; {:.2} ms each); luma PSNR {:.1} dB over {} pictures",
            f64::from(captured) / elapsed,
            f64::from(encoded) / elapsed,
            mean(&encode_ms),
            bytes as f64 * 8.0 / elapsed / 1e6,
            decoder.name(),
            if decoder.is_hardware() {
                "hardware"
            } else {
                "software"
            },
            mean(&decode_ms),
            mean(&psnrs),
            psnrs.len()
        );
        // Keyframes only where asked: the first and the one halfway (one more allowed where the encoder holds frames
        // back and completing them made one: it then stops completing).
        let held = encoder.encoder().held_frames();
        let allowed = 2 + usize::from(held.is_some_and(|held| held.contains("next")));
        println!(
            "keyframes at frames {keyframes:?} of {encoded} ({} not asked for; frames held back: {})",
            encoder.encoder().unasked_keyframes(),
            held.unwrap_or("none")
        );
        report.check(
            keyframes.len() <= allowed,
            format!("{} keyframes in {encoded} frames", keyframes.len()),
        );
        if let Some(timing) = encoder.encoder().software_timing() {
            println!(
                "software encoder: {} frames, copy {:.2} ms, encode {:.2} ms each",
                timing.frames,
                timing.copy_ms / f64::from(timing.frames.max(1)),
                timing.encode_ms / f64::from(timing.frames.max(1))
            );
        }
        report.check(encoded > 0, "nothing was encoded".into());
        report.check(
            duplicator.is_none() || captured > 0,
            "nothing was captured".into(),
        );
        report.check(
            decoded == encoded as usize,
            format!("{encoded} frames encoded, {decoded} decoded"),
        );
        report.check(
            keyframe_asked.is_none() || keyframe_answered,
            "the asked-for keyframe did not come".into(),
        );
        report.check(
            psnrs.is_empty() || mean(&psnrs) >= MIN_PSNR_DB,
            format!("luma PSNR {:.1} dB", mean(&psnrs)),
        );
        if report.failures.is_empty() {
            println!("PROBE_PASS");
            true
        } else {
            println!("PROBE_FAIL {}", report.failures.join("; "));
            false
        }
    }
}
