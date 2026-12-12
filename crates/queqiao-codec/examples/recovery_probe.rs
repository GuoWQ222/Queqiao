//! Recovery frames, end to end on Windows: NVIDIA's encoder keeping long-term references (`EncoderConfig::recover`)
//! makes a picture in which bursts of frames are lost (1 to 50 in a row); after each, the encoder is told the last frame
//! the viewer had (`H264Encoder::recover`) and makes the next frame from what that viewer has. Then any decoder is
//! checked on the result: the stream as received (the lost frames left out) must decode to exactly the pictures the
//! whole stream decodes to (H.264 and H.265 decode bit for bit), each picture out as soon as its frame went in.
//!
//! Usage:
//!   recovery_probe encode out=DIR [width=1920] [height=1080] [frames=600] [fps=60] [codec=h264|h265] [step=ROWS]
//!     on a PC with an NVIDIA GPU: writes DIR\full.bin (every frame) and DIR\received.bin (the lost ones left out)
//!   recovery_probe decode in=DIR [gpu=nvidia|amd|intel] [force=decode:nvdec|hardware|software|amf|vpl]
//!     on any PC: decodes both with that decoder on that GPU and compares
//! Prints the report; exit code 0 = PASS.

#[cfg(windows)]
fn main() {
    let code = probe::main();
    std::process::exit(code);
}

#[cfg(not(windows))]
fn main() {
    eprintln!("recovery_probe runs on Windows");
    std::process::exit(2);
}

#[cfg(windows)]
mod probe {
    use std::collections::HashMap;
    use std::io::{Read, Write};
    use std::path::{Path, PathBuf};
    use std::time::{Duration, Instant};

    use queqiao_codec::{
        Codec, DecodedFrame, DecoderChoice, EncodeFormat, EncodedFrame, EncoderChoice,
        EncoderConfig, H264Decoder, H264Encoder, Nv12Converter, VideoCodec,
    };
    use windows::Win32::Foundation::HMODULE;
    use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_UNKNOWN};
    use windows::Win32::Graphics::Direct3D11::*;
    use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
    use windows::Win32::Graphics::Dxgi::{
        CreateDXGIFactory1, IDXGIAdapter, IDXGIAdapter1, IDXGIDevice, IDXGIFactory1,
    };
    use windows::core::Interface;

    /// Lost bursts, in turn: a frame alone, a few, about a round trip's worth, longer than the long-term references'
    /// spacing (an older one, or a keyframe).
    const BURSTS: [u32; 6] = [1, 4, 10, 25, 50, 8];
    /// Frames between the end of one burst and the start of the next.
    const BETWEEN: u32 = 40;

    pub(super) fn main() -> i32 {
        let mut args = std::env::args().skip(1);
        let mode = args.next().unwrap_or_default();
        let options: HashMap<String, String> = args
            .filter_map(|a| {
                a.split_once('=')
                    .map(|(k, v)| (k.to_string(), v.to_string()))
            })
            .collect();
        if let Some(spec) = options.get("force") {
            unsafe { std::env::set_var("QUEQIAO_FORCE", spec) };
        }
        let mut lines = Vec::new();
        let result = match mode.as_str() {
            "encode" => encode(&options, &mut lines),
            "decode" => decode(&options, &mut lines),
            _ => Err("usage: recovery_probe encode out=DIR ... | decode in=DIR ...".to_string()),
        };
        let passed = match result {
            Ok(passed) => passed,
            Err(error) => {
                lines.push(format!("ERROR {error}"));
                false
            }
        };
        lines.push(format!("RESULT {}", if passed { "PASS" } else { "FAIL" }));
        for line in &lines {
            println!("{line}");
        }
        if passed { 0 } else { 1 }
    }

    fn number(options: &HashMap<String, String>, key: &str, default: u32) -> u32 {
        options
            .get(key)
            .and_then(|v| v.parse::<u32>().ok())
            .unwrap_or(default)
    }

    fn codec_of(name: Option<&String>) -> VideoCodec {
        match name.map(String::as_str) {
            Some("h265") => VideoCodec::H265,
            _ => VideoCodec::H264,
        }
    }

    /// One frame in a stream file: time, keyframe, recovery frame, length, data.
    struct Stored {
        time: i64,
        keyframe: bool,
        recovery: bool,
        data: Vec<u8>,
    }

    fn write_stream(path: &Path, codec: VideoCodec, frames: &[Stored]) -> Result<(), String> {
        let mut out = Vec::new();
        out.push(match codec {
            VideoCodec::H265 => 2u8,
            _ => 1,
        });
        for frame in frames {
            out.extend_from_slice(&frame.time.to_le_bytes());
            out.push(u8::from(frame.keyframe));
            out.push(u8::from(frame.recovery));
            out.extend_from_slice(&(frame.data.len() as u32).to_le_bytes());
            out.extend_from_slice(&frame.data);
        }
        std::fs::File::create(path)
            .and_then(|mut file| file.write_all(&out))
            .map_err(|e| format!("{}: {e}", path.display()))
    }

    fn read_stream(path: &Path) -> Result<(VideoCodec, Vec<Stored>), String> {
        let mut bytes = Vec::new();
        std::fs::File::open(path)
            .and_then(|mut file| file.read_to_end(&mut bytes))
            .map_err(|e| format!("{}: {e}", path.display()))?;
        let codec = match bytes.first() {
            Some(2) => VideoCodec::H265,
            Some(1) => VideoCodec::H264,
            _ => return Err(format!("{}: not a stream file", path.display())),
        };
        let mut frames = Vec::new();
        let mut at = 1;
        while at + 14 <= bytes.len() {
            let time = i64::from_le_bytes(bytes[at..at + 8].try_into().unwrap());
            let (keyframe, recovery) = (bytes[at + 8] == 1, bytes[at + 9] == 1);
            let len = u32::from_le_bytes(bytes[at + 10..at + 14].try_into().unwrap()) as usize;
            at += 14;
            let data = bytes.get(at..at + len).ok_or("a cut stream file")?.to_vec();
            at += len;
            frames.push(Stored {
                time,
                keyframe,
                recovery,
                data,
            });
        }
        Ok((codec, frames))
    }

    fn encode(options: &HashMap<String, String>, lines: &mut Vec<String>) -> Result<bool, String> {
        let out = PathBuf::from(options.get("out").ok_or("out=DIR is needed")?);
        std::fs::create_dir_all(&out).map_err(|e| format!("{}: {e}", out.display()))?;
        let (width, height) = (
            number(options, "width", 1920) & !1,
            number(options, "height", 1080) & !1,
        );
        let (frames, fps) = (
            number(options, "frames", 600),
            number(options, "fps", 60).max(1),
        );
        let codec = codec_of(options.get("codec"));
        let (device, context, gpu) = create_device(None)?;
        lines.push(format!(
            "encode: {} {width}x{height}, {frames} frames at {fps} fps on {gpu}",
            codec.name()
        ));
        let (w, h) = (width as usize, height as usize);
        let canvas = page(w, h * 2);
        let bgra = bgra_texture(&device, width, height)?;
        let mut converter =
            Nv12Converter::new(&device, &context, (width, height), (width, height), fps)
                .map_err(|e| format!("converter: {}", describe(e)))?;
        let ring = (0..4)
            .map(|_| converter.create_output(&device))
            .collect::<windows::core::Result<Vec<_>>>()
            .map_err(|e| format!("NV12 textures: {}", describe(e)))?;
        queqiao_codec::want_recovery(true);
        let mut config = EncoderConfig {
            codec,
            ..EncoderConfig::for_screen(width, height, fps)
        };
        if codec == VideoCodec::H265 {
            config = config.with_format(EncodeFormat {
                codec: Codec::H265,
                chroma444: false,
                ten_bit: false,
                hdr: false,
            });
        }
        let mut encoder = H264Encoder::new(&device, &context, &config, EncoderChoice::from_env())
            .map_err(|e| format!("encoder: {}", describe(e)))?;
        lines.push(format!(
            "encoder: {}, {:.1} Mbit/s; recovers: {}",
            encoder.name(),
            f64::from(config.bitrate) / 1e6,
            encoder.recovers()
        ));
        for reason in encoder.skipped() {
            lines.push(format!("skipped: {reason}"));
        }
        if !encoder.recovers() {
            return Err("this encoder makes no recovery frames".into());
        }
        let step = options
            .get("step")
            .and_then(|v| v.parse::<usize>().ok())
            .unwrap_or((h / 180).max(2))
            .max(1);
        let duration = 10_000_000 / i64::from(fps);
        let mut all: Vec<Stored> = Vec::new();
        let mut received: Vec<Stored> = Vec::new();
        // The burst under way: its last lost frame's index, and the last good frame's time.
        let mut next_loss = 30u32;
        let mut burst = 0usize;
        let mut lost_until: Option<(u32, i64)> = None;
        let mut force_keyframe = true;
        let mut recovery_next = false;
        let (mut recoveries, mut keyframes_instead) = (0u32, 0u32);
        let mut recovery_sizes = Vec::new();
        let mut frame_sizes = Vec::new();
        let mut keyframe_sizes = Vec::new();
        let mut pending: Vec<EncodedFrame> = Vec::new();
        for i in 0..frames {
            let offset = (i as usize * step) % h;
            let rows = &canvas[offset * w * 4..];
            unsafe {
                context.UpdateSubresource(&bgra, 0, None, rows.as_ptr().cast(), width * 4, 0)
            };
            let nv12 = &ring[i as usize % ring.len()];
            converter.convert(&bgra, nv12).map_err(describe)?;
            let time = i64::from(i) * duration;
            // The bitrate changes as a session's estimate does: the long-term references must outlast it.
            if i % 7 == 0 {
                let bitrate = if i % 14 == 0 {
                    config.bitrate
                } else {
                    config.bitrate / 10 * 7
                };
                encoder.set_bitrate(bitrate).map_err(describe)?;
            }
            let deadline = Instant::now() + Duration::from_secs(1);
            while !encoder.wants_input() {
                encoder.poll(&mut pending).map_err(describe)?;
                if Instant::now() > deadline {
                    return Err(format!(
                        "the encoder asked for no input for 1 s (frame {i})"
                    ));
                }
                std::thread::yield_now();
            }
            encoder
                .encode(nv12, time, std::mem::take(&mut force_keyframe))
                .map_err(describe)?;
            encoder.poll(&mut pending).map_err(describe)?;
            let lost = lost_until.is_some();
            for frame in pending.drain(..) {
                let recovery = std::mem::take(&mut recovery_next) && !frame.keyframe;
                if recovery {
                    recoveries += 1;
                    recovery_sizes.push(frame.data.len());
                } else if frame.keyframe {
                    keyframe_sizes.push(frame.data.len());
                } else {
                    frame_sizes.push(frame.data.len());
                }
                let stored = Stored {
                    time: frame.time,
                    keyframe: frame.keyframe,
                    recovery,
                    data: frame.data,
                };
                if !lost {
                    received.push(Stored {
                        time: stored.time,
                        keyframe: stored.keyframe,
                        recovery: stored.recovery,
                        data: stored.data.clone(),
                    });
                }
                all.push(stored);
            }
            // A burst starts: this frame and the next ones are lost; the frame before it the last good one.
            if lost_until.is_none() && i + 1 == next_loss {
                let length = BURSTS[burst % BURSTS.len()];
                burst += 1;
                lost_until = Some((i + length, time));
            }
            // Its last lost frame made: the viewer's request comes, the next frame recovers.
            if let Some((last, good)) = lost_until
                && i == last
            {
                lost_until = None;
                next_loss = i + BETWEEN;
                if encoder.recover(good) {
                    recovery_next = true;
                } else {
                    keyframes_instead += 1;
                    force_keyframe = true;
                }
            }
        }
        let average = |sizes: &[usize]| {
            if sizes.is_empty() {
                0.0
            } else {
                sizes.iter().sum::<usize>() as f64 / sizes.len() as f64 / 1000.0
            }
        };
        lines.push(format!(
            "{} frames made, {} received; {} bursts lost ({:?} in turn); {} recovery frames, {} keyframes instead",
            all.len(),
            received.len(),
            burst,
            BURSTS,
            recoveries,
            keyframes_instead
        ));
        lines.push(format!(
            "sizes, kB on average: frames {:.1}, recovery frames {:.1} (each: {}), keyframes {:.1}",
            average(&frame_sizes),
            average(&recovery_sizes),
            recovery_sizes
                .iter()
                .map(|bytes| format!("{:.0}", *bytes as f64 / 1000.0))
                .collect::<Vec<_>>()
                .join(" "),
            average(&keyframe_sizes)
        ));
        write_stream(&out.join("full.bin"), codec, &all)?;
        write_stream(&out.join("received.bin"), codec, &received)?;
        lines.push(format!("written: {}", out.display()));
        Ok(recoveries > 0)
    }

    /// What decoding a stream gave: each picture's luma fingerprint by time, and how it went.
    #[derive(Default)]
    struct Decoded {
        prints: HashMap<i64, u64>,
        out: usize,
        /// Pictures that came out later than their own frame's decode call (held for reordering).
        late: usize,
        errors: Vec<String>,
        unknown: usize,
    }

    fn decode_stream(
        decoder: &mut H264Decoder,
        frames: &[Stored],
        reader: &mut LumaReader,
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
    ) -> Decoded {
        let mut result = Decoded::default();
        let known: std::collections::HashSet<i64> = frames.iter().map(|f| f.time).collect();
        for frame in frames {
            let mut decoded: Vec<DecodedFrame> = Vec::new();
            if let Err(error) = decoder.decode(&frame.data, frame.time, &mut decoded) {
                result.errors.push(format!(
                    "at {} ms{}: {}",
                    frame.time / 10_000,
                    if frame.recovery {
                        " (a recovery frame)"
                    } else {
                        ""
                    },
                    describe(error)
                ));
                continue;
            }
            for picture in decoded {
                result.out += 1;
                if !known.contains(&picture.time) {
                    result.unknown += 1;
                    continue;
                }
                if picture.time != frame.time {
                    result.late += 1;
                }
                let size = (picture.width, picture.height);
                match reader.read(device, context, &picture.texture, size) {
                    Ok(luma) => {
                        result.prints.insert(picture.time, fingerprint(&luma));
                    }
                    Err(error) => result.errors.push(format!("read back: {error}")),
                }
            }
        }
        result
    }

    fn decode(options: &HashMap<String, String>, lines: &mut Vec<String>) -> Result<bool, String> {
        let dir = PathBuf::from(options.get("in").ok_or("in=DIR is needed")?);
        let (codec, full) = read_stream(&dir.join("full.bin"))?;
        let (_, received) = read_stream(&dir.join("received.bin"))?;
        let vendor = match options.get("gpu").map(String::as_str) {
            Some("nvidia") => Some(0x10DE),
            Some("amd") => Some(0x1002),
            Some("intel") => Some(0x8086),
            _ => None,
        };
        let (device, context, gpu) = create_device(vendor)?;
        lines.push(format!(
            "decode: {} on {gpu}; {} frames, {} received ({} recovery frames)",
            codec.name(),
            full.len(),
            received.len(),
            received.iter().filter(|f| f.recovery).count()
        ));
        let mut reader = LumaReader::default();
        let mut decoder =
            H264Decoder::with_codec(codec, &device, &context, DecoderChoice::from_env())
                .map_err(|e| format!("decoder: {}", describe(e)))?;
        lines.push(format!("decoder: {}", decoder.name()));
        let whole = decode_stream(&mut decoder, &full, &mut reader, &device, &context);
        drop(decoder);
        let mut decoder =
            H264Decoder::with_codec(codec, &device, &context, DecoderChoice::from_env())
                .map_err(|e| format!("decoder: {}", describe(e)))?;
        let started = Instant::now();
        let got = decode_stream(&mut decoder, &received, &mut reader, &device, &context);
        let elapsed = started.elapsed();
        lines.push(format!(
            "whole stream: {} pictures out of {} frames, {} late, {} errors",
            whole.out,
            full.len(),
            whole.late,
            whole.errors.len()
        ));
        lines.push(format!(
            "as received: {} pictures out of {} frames, {} late, {} of unknown frames, {} errors, {:.1} s",
            got.out,
            received.len(),
            got.late,
            got.unknown,
            got.errors.len(),
            elapsed.as_secs_f64()
        ));
        for error in whole.errors.iter().chain(&got.errors).take(8) {
            lines.push(format!("error: {error}"));
        }
        let mut differ = Vec::new();
        let mut missing = Vec::new();
        let mut recovery_ok = 0;
        for frame in &received {
            match (got.prints.get(&frame.time), whole.prints.get(&frame.time)) {
                (Some(a), Some(b)) if a == b => recovery_ok += usize::from(frame.recovery),
                (Some(_), Some(_)) => differ.push((frame.time, frame.recovery)),
                _ => missing.push(frame.time),
            }
        }
        lines.push(format!(
            "pictures as the whole stream gives them: {} of {}; {} recovery frames exact; differing: {}; missing: {}",
            received.len() - differ.len() - missing.len(),
            received.len(),
            recovery_ok,
            describe_times(&differ),
            missing.len()
        ));
        let passed = whole.errors.is_empty()
            && got.errors.is_empty()
            && differ.is_empty()
            && missing.is_empty()
            && got.unknown == 0
            && got.late == 0
            && whole.out == full.len();
        Ok(passed)
    }

    fn describe_times(times: &[(i64, bool)]) -> String {
        if times.is_empty() {
            return "none".into();
        }
        let shown: Vec<String> = times
            .iter()
            .take(12)
            .map(|(time, recovery)| {
                format!(
                    "{} ms{}",
                    time / 10_000,
                    if *recovery { " (R)" } else { "" }
                )
            })
            .collect();
        format!("{} ({})", times.len(), shown.join(", "))
    }

    /// FNV-1a over the bytes.
    fn fingerprint(bytes: &[u8]) -> u64 {
        bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, &byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x100_0000_01b3)
        })
    }

    /// Reads the Y plane of NV12 textures back to memory (rows packed, `size` of it).
    #[derive(Default)]
    struct LumaReader {
        staging: Option<(ID3D11Texture2D, (u32, u32), ID3D11Device)>,
    }

    impl LumaReader {
        fn read(
            &mut self,
            device: &ID3D11Device,
            context: &ID3D11DeviceContext,
            nv12: &ID3D11Texture2D,
            size: (u32, u32),
        ) -> Result<Vec<u8>, String> {
            let mut desc = D3D11_TEXTURE2D_DESC::default();
            unsafe { nv12.GetDesc(&mut desc) };
            let full = (desc.Width, desc.Height);
            if self
                .staging
                .as_ref()
                .is_none_or(|(_, s, d)| *s != full || d != device)
            {
                desc.Usage = D3D11_USAGE_STAGING;
                desc.BindFlags = 0;
                desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
                desc.MiscFlags = 0;
                let mut out = None;
                unsafe { device.CreateTexture2D(&desc, None, Some(&mut out)) }.map_err(describe)?;
                self.staging = out.map(|t| (t, full, device.clone()));
            }
            let staging = &self.staging.as_ref().ok_or("no staging texture")?.0;
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            unsafe {
                context.CopyResource(staging, nv12);
                context
                    .Map(staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                    .map_err(describe)?;
            }
            let (width, height) = (size.0.min(full.0) as usize, size.1.min(full.1) as usize);
            let pitch = mapped.RowPitch as usize;
            let data =
                unsafe { std::slice::from_raw_parts(mapped.pData.cast::<u8>(), pitch * height) };
            let mut luma = Vec::with_capacity(width * height);
            for row in data.chunks(pitch).take(height) {
                luma.extend_from_slice(&row[..width]);
            }
            unsafe { context.Unmap(staging, 0) };
            Ok(luma)
        }
    }

    /// A light "web page" as BGRA (codec_probe's): lines of dark word-like blocks and coloured boxes.
    fn page(width: usize, height: usize) -> Vec<u8> {
        let mut pixels = [248u8, 248, 248, 255].repeat(width * height);
        let mut seed = 0x2545_F491_4F6C_DD1D_u64;
        let mut random = move |limit: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % limit as u64) as usize
        };
        let mut fill = |x: usize, y: usize, w: usize, h: usize, colour: [u8; 4], stripes: bool| {
            for row in y..(y + h).min(height) {
                for column in x..(x + w).min(width) {
                    if stripes && (column - x) % 3 == 2 {
                        continue;
                    }
                    let i = (row * width + column) * 4;
                    pixels[i..i + 4].copy_from_slice(&colour);
                }
            }
        };
        for top in (16..height.saturating_sub(24)).step_by(22) {
            let mut x = 24;
            loop {
                let word = 12 + random(60);
                if x + word + 24 >= width {
                    break;
                }
                let colour = if random(4) == 0 {
                    [190, 90, 30, 255]
                } else {
                    [40, 40, 40, 255]
                };
                fill(x, top, word, 12, colour, true);
                x += word + 6 + random(6);
            }
        }
        for _ in 0..(width * height / 150_000).max(4) {
            let (w, h) = (80 + random(220), 60 + random(160));
            let (x, y) = (
                random(width.saturating_sub(w).max(1)),
                random(height.saturating_sub(h).max(1)),
            );
            let colour = [random(256) as u8, random(256) as u8, random(256) as u8, 255];
            fill(x, y, w, h, colour, false);
        }
        pixels
    }

    /// A Direct3D 11 device: on the first GPU of `vendor` (PCI vendor id), else the default one.
    fn create_device(
        vendor: Option<u32>,
    ) -> Result<(ID3D11Device, ID3D11DeviceContext, String), String> {
        let adapter: Option<IDXGIAdapter> = match vendor {
            Some(vendor) => {
                let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1() }.map_err(describe)?;
                let mut found = None;
                for index in 0.. {
                    let Ok(adapter) = (unsafe { factory.EnumAdapters1(index) }) else {
                        break;
                    };
                    let adapter: IDXGIAdapter1 = adapter;
                    if unsafe { adapter.GetDesc1() }.is_ok_and(|desc| desc.VendorId == vendor) {
                        found = Some(adapter.cast::<IDXGIAdapter>().map_err(describe)?);
                        break;
                    }
                }
                Some(found.ok_or_else(|| format!("no GPU of vendor {vendor:04X}"))?)
            }
            None => None,
        };
        let driver = if adapter.is_some() {
            D3D_DRIVER_TYPE_UNKNOWN
        } else {
            D3D_DRIVER_TYPE_HARDWARE
        };
        let flags = D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT;
        let mut device = None;
        let mut context = None;
        unsafe {
            D3D11CreateDevice(
                adapter.as_ref(),
                driver,
                HMODULE::default(),
                flags,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )
        }
        .map_err(|e| format!("D3D11 device: {}", describe(e)))?;
        let (Some(device), Some(context)) = (device, context) else {
            return Err("D3D11 device not created".into());
        };
        let name = device
            .cast::<IDXGIDevice>()
            .and_then(|d| unsafe { d.GetAdapter() })
            .and_then(|a| unsafe { a.GetDesc() })
            .map(|desc| {
                let text = &desc.Description;
                let len = text.iter().position(|&c| c == 0).unwrap_or(text.len());
                String::from_utf16_lossy(&text[..len])
            })
            .unwrap_or_else(|_| "unknown".into());
        Ok((device, context, name))
    }

    fn bgra_texture(
        device: &ID3D11Device,
        width: u32,
        height: u32,
    ) -> Result<ID3D11Texture2D, String> {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let mut out = None;
        unsafe { device.CreateTexture2D(&desc, None, Some(&mut out)) }.map_err(describe)?;
        out.ok_or_else(|| "CreateTexture2D returned nothing".to_string())
    }

    fn describe(error: windows::core::Error) -> String {
        format!("0x{:08X} {}", error.code().0, error.message())
    }
}
