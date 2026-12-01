//! AV1 on the CPU, measured on a real screen (svt.rs; 2026-12-02: a PC whose GPUs refuse NVENC): captures the X display
//! ($DISPLAY) as the agent does, encodes each change in AV1 with the encoder Queqiao picks for it (SVT-AV1 where no
//! GPU encoder works) at the screen's own size, and writes the stream to an IVF file for a decoder to check (ffmpeg,
//! dav1d). Reports the encoder, its size and rate, each frame's encode time (median, 95th percentile, most), the bits
//! a frame, and the key frames.
//!   linux_av1_probe <frames> <out.ivf>
//! Prints AV1_PROBE_PASS when every frame came out, the first is a key frame and the encoder took the screen's own
//! size; else AV1_PROBE_FAIL <why>. Frames come only when the screen changes: run something that draws.

#[cfg(target_os = "linux")]
fn main() {
    use std::io::Write;
    use std::time::{Duration, Instant};

    use queqiao_capture::Duplicator;
    use queqiao_codec::{ScreenEncoder, VideoCodec};

    let fail = |why: &str| -> ! {
        println!("AV1_PROBE_FAIL {why}");
        std::process::exit(1)
    };
    let wanted: usize = std::env::args()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(120);
    let out = std::env::args()
        .nth(2)
        .unwrap_or_else(|| "av1_probe.ivf".into());
    let mut duplicator =
        Duplicator::primary().unwrap_or_else(|e| fail(&format!("capture: {}", e.message())));
    let (width, height) = (duplicator.info().width, duplicator.info().height);
    let mut encoder = ScreenEncoder::with_codec(
        duplicator.device(),
        duplicator.context(),
        (width, height),
        60,
        false,
        None,
        VideoCodec::Av1,
    )
    .unwrap_or_else(|e| fail(&format!("encoder: {}", e.message())));
    let config = encoder.config().clone();
    println!(
        "screen   {width}x{height}\nencoder  {} at {}x{}, {} fps, {} kbit/s\nconvert  {}\nskipped  {:?}",
        encoder.encoder().name(),
        config.width,
        config.height,
        config.fps,
        config.bitrate / 1000,
        encoder.converter_description(),
        encoder.encoder().skipped()
    );
    let mut file = std::fs::File::create(&out).unwrap_or_else(|e| fail(&format!("{out}: {e}")));
    // IVF: a 32-byte file header, then each frame's size (4 bytes), time (8) and bytes.
    let mut header = Vec::with_capacity(32);
    header.extend_from_slice(b"DKIF");
    header.extend_from_slice(&0u16.to_le_bytes());
    header.extend_from_slice(&32u16.to_le_bytes());
    header.extend_from_slice(b"AV01");
    header.extend_from_slice(&(config.width as u16).to_le_bytes());
    header.extend_from_slice(&(config.height as u16).to_le_bytes());
    header.extend_from_slice(&(config.fps).to_le_bytes());
    header.extend_from_slice(&1u32.to_le_bytes());
    header.extend_from_slice(&(wanted as u32).to_le_bytes());
    header.extend_from_slice(&0u32.to_le_bytes());
    file.write_all(&header)
        .unwrap_or_else(|e| fail(&format!("{out}: {e}")));

    let (mut times, mut sizes, mut keyframes) = (Vec::new(), Vec::new(), Vec::new());
    let started = Instant::now();
    let mut index = 0usize;
    while index < wanted && started.elapsed() < Duration::from_secs(120) {
        let frame = match duplicator.acquire(200) {
            Ok(Some(frame)) => frame,
            Ok(None) => continue,
            Err(e) => fail(&format!("acquire: {}", e.message())),
        };
        encoder.keep(&frame);
        let encoding = Instant::now();
        let frames = encoder
            .encode_kept(index == 0)
            .unwrap_or_else(|e| fail(&format!("encode: {}", e.message())));
        times.push(encoding.elapsed().as_secs_f64() * 1e3);
        for encoded in frames {
            if encoded.keyframe {
                keyframes.push(index);
            }
            sizes.push(encoded.data.len());
            let mut record = Vec::with_capacity(12 + encoded.data.len());
            record.extend_from_slice(&(encoded.data.len() as u32).to_le_bytes());
            record.extend_from_slice(&(index as u64).to_le_bytes());
            record.extend_from_slice(&encoded.data);
            file.write_all(&record)
                .unwrap_or_else(|e| fail(&format!("{out}: {e}")));
        }
        index += 1;
    }
    let mut sorted = times.clone();
    sorted.sort_by(f64::total_cmp);
    let at = |q: f64| sorted[((sorted.len() as f64 * q) as usize).min(sorted.len() - 1)];
    let average_kb = sizes.iter().sum::<usize>() as f64 / sizes.len().max(1) as f64 / 1e3;
    println!(
        "frames   {} encoded, {} out; encode ms: median {:.1}, p95 {:.1}, most {:.1}; {:.1} kB a frame; key frames {:?}",
        times.len(),
        sizes.len(),
        at(0.5),
        at(0.95),
        sorted[sorted.len() - 1],
        average_kb,
        keyframes
    );
    if let Some(timing) = encoder.encoder().software_timing() {
        println!(
            "timing   {} frames: {:.1} ms a frame copying and splitting, {:.1} ms encoding",
            timing.frames,
            timing.copy_ms / f64::from(timing.frames.max(1)),
            timing.encode_ms / f64::from(timing.frames.max(1))
        );
    }
    if (config.width, config.height) != (width, height) {
        fail("the encoder scaled the screen");
    }
    if sizes.len() != times.len() || times.len() < wanted {
        fail(&format!("{} frames out of {} wanted", sizes.len(), wanted));
    }
    if keyframes.first() != Some(&0) {
        fail("the first frame is not a key frame");
    }
    println!("AV1_PROBE_PASS");
}

#[cfg(not(target_os = "linux"))]
fn main() {
    println!("AV1_PROBE_FAIL Linux only");
}
