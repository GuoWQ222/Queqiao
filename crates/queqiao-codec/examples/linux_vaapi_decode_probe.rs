//! The VA-API decoder (va_decode.rs) checked against another decoder: decodes an H.264 or H.265 Annex B file through
//! VA-API one access unit at a time, as the viewer gets them, and writes each picture's shown part as raw NV12 (P010 at
//! 10 bits), for a comparison with a reference decoder's (`ffmpeg -i <in> -f rawvideo -pix_fmt nv12|p010le`).
//! `QUEQIAO_VAAPI_DEVICE` names the render node (any driver's: NVIDIA's VA-API driver too, which Queqiao leaves out
//! otherwise).
//!   linux_vaapi_decode_probe <h264|h265> <in> <out.yuv>
//! Prints VAAPI_DECODE <frames> <width>x<height> <stream> <decoder>, then VAAPI_DECODE_PASS; or VAAPI_DECODE_FAIL with
//! the frame and the reason (an error, or another decoder taking over).

#[cfg(target_os = "linux")]
fn main() {
    use std::io::Write;

    use queqiao_capture::{Context, Device};
    use queqiao_codec::{DecoderChoice, H264Decoder, PictureFormat, VideoCodec};

    let fail = |why: &str| -> ! {
        println!("VAAPI_DECODE_FAIL {why}");
        std::process::exit(1)
    };
    let args: Vec<String> = std::env::args().collect();
    let [_, codec, input, output] = args.as_slice() else {
        fail("usage: linux_vaapi_decode_probe <h264|h265> <in> <out.yuv>");
    };
    let codec = match codec.as_str() {
        "h264" => VideoCodec::H264,
        "h265" => VideoCodec::H265,
        other => fail(&format!("codec {other}: h264 or h265")),
    };
    let data = std::fs::read(input).unwrap_or_else(|e| fail(&format!("{input}: {e}")));
    let units = access_units(&data, codec == VideoCodec::H265);
    let mut decoder =
        H264Decoder::with_codec(codec, &Device::default(), &Context, DecoderChoice::Vaapi)
            .unwrap_or_else(|e| fail(&format!("no VA-API decoder: {}", e.message())));
    let mut file = std::io::BufWriter::new(
        std::fs::File::create(output).unwrap_or_else(|e| fail(&format!("{output}: {e}"))),
    );
    let (mut frames, mut size) = (0usize, (0, 0));
    let mut out = Vec::new();
    for (index, unit) in units.iter().enumerate() {
        if let Err(error) = decoder.decode(unit, index as i64, &mut out) {
            fail(&format!("access unit {index}: {}", error.message()));
        }
        if !decoder.is_hardware() {
            fail(&format!(
                "access unit {index}: {} took over ({})",
                decoder.name(),
                decoder.skipped().join("; ")
            ));
        }
        for frame in out.drain(..) {
            let picture = &frame.texture;
            let sample = match picture.format {
                PictureFormat::Nv12 => 1,
                PictureFormat::P016 => 2,
                _ => fail(&format!("frame {frames}: not NV12 or P010")),
            };
            let row = frame.width as usize * sample;
            // The luma rows, then the interleaved chroma rows (half as many).
            let mut write = |plane_start: usize, rows: usize| {
                for line in 0..rows {
                    let at = plane_start + line * picture.pitch;
                    let bytes = picture
                        .data
                        .get(at..at + row)
                        .unwrap_or_else(|| fail(&format!("frame {frames}: picture too small")));
                    file.write_all(bytes)
                        .unwrap_or_else(|e| fail(&format!("{output}: {e}")));
                }
            };
            write(0, frame.height as usize);
            write(picture.pitch * picture.rows, frame.height as usize / 2);
            size = (frame.width, frame.height);
            frames += 1;
        }
    }
    file.flush()
        .unwrap_or_else(|e| fail(&format!("{output}: {e}")));
    println!(
        "VAAPI_DECODE {frames} of {} access units, {}x{} {} by {}",
        units.len(),
        size.0,
        size.1,
        decoder.stream(),
        decoder.name()
    );
    if frames != units.len() {
        fail("a picture missing");
    }
    println!("VAAPI_DECODE_PASS");
}

/// The stream's access units (a picture with the parameter sets and other units before it), as the viewer gets them:
/// a unit starts at an access unit delimiter, at parameter sets or SEI after a picture's slices, or at a picture's first
/// slice.
#[cfg(target_os = "linux")]
fn access_units(data: &[u8], hevc: bool) -> Vec<&[u8]> {
    // Where each NAL unit's start code begins, and its header.
    let mut nals = Vec::new();
    let mut i = 0;
    while i + 3 <= data.len() {
        if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1 {
            let start = if i > 0 && data[i - 1] == 0 { i - 1 } else { i };
            nals.push((start, i + 3));
            i += 3;
        } else {
            i += 1;
        }
    }
    let mut units = Vec::new();
    let (mut unit_start, mut has_picture) = (0, false);
    for &(start, header) in &nals {
        let byte = |offset: usize| data.get(header + offset).copied().unwrap_or(0);
        let (picture, first, delimiter, before_picture) = if hevc {
            let kind = byte(0) >> 1 & 63;
            (
                kind < 32,
                byte(2) & 0x80 != 0,
                kind == 35,
                matches!(kind, 32..=34 | 39 | 41..=44 | 48..=55),
            )
        } else {
            let kind = byte(0) & 31;
            (
                matches!(kind, 1 | 5),
                byte(1) & 0x80 != 0,
                kind == 9,
                matches!(kind, 6..=8 | 13..=18),
            )
        };
        let begins = delimiter || (has_picture && (before_picture || (picture && first)));
        if begins && start > unit_start {
            units.push(&data[unit_start..start]);
            unit_start = start;
            has_picture = false;
        }
        has_picture |= picture;
    }
    if unit_start < data.len() {
        units.push(&data[unit_start..]);
    }
    units
}

#[cfg(not(target_os = "linux"))]
fn main() {
    println!("VAAPI_DECODE_FAIL Linux only");
}
