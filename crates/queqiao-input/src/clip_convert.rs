//! The clipboard's formats shared by Linux (clipboard_x11.rs) and macOS (clipboard_mac.rs): file lists as file URLs,
//! images between PNG and the device-independent bitmaps (CF_DIB) the two sides exchange.

use std::path::PathBuf;

use crate::clip::MAX_IMAGE;

/// The local paths in a text/uri-list ("file:///home/a/b%20c.txt" lines; "#" lines are comments).
pub(crate) fn files_from_uris(text: &str) -> Option<Vec<PathBuf>> {
    let paths: Vec<PathBuf> = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .filter_map(|uri| {
            let rest = uri.strip_prefix("file://")?;
            // file:///path or file://localhost/path; another host's files are not this PC's.
            let path = if rest.starts_with('/') {
                rest
            } else {
                rest.strip_prefix("localhost")?
            };
            percent_decode(path).map(PathBuf::from)
        })
        .collect();
    (!paths.is_empty()).then_some(paths)
}

fn percent_decode(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] == b'%' {
            let hex = std::str::from_utf8(bytes.get(at + 1..at + 3)?).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            at += 3;
        } else {
            out.push(bytes[at]);
            at += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// A text/uri-list of `paths` ("file:///home/a/b%20c.txt" lines, each ending in CR LF). macOS writes file URLs
/// through the system instead.
#[cfg_attr(target_os = "macos", allow(dead_code))]
pub(crate) fn uri_list(paths: &[PathBuf]) -> String {
    paths
        .iter()
        .map(|path| {
            let encoded: String = path
                .to_string_lossy()
                .bytes()
                .map(|b| {
                    if b.is_ascii_alphanumeric() || b"/-._~".contains(&b) {
                        char::from(b).to_string()
                    } else {
                        format!("%{b:02X}")
                    }
                })
                .collect();
            format!("file://{encoded}\r\n")
        })
        .collect()
}

/// A bitmap file: the 14-byte BITMAPFILEHEADER, then the device-independent bitmap.
pub(crate) fn bmp_file(dib: &[u8]) -> Vec<u8> {
    let header = u32::from_le_bytes(dib[0..4].try_into().unwrap_or_default());
    let bits = u16::from_le_bytes(dib[14..16].try_into().unwrap_or_default());
    let compression = u32::from_le_bytes(dib[16..20].try_into().unwrap_or_default());
    let used = u32::from_le_bytes(dib[32..36].try_into().unwrap_or_default());
    let palette = if bits <= 8 {
        (if used == 0 { 1u32 << bits } else { used }) * 4
    } else {
        0
    };
    let masks = if compression == 3 && header == 40 {
        12
    } else {
        0
    };
    let offset = 14 + header + palette + masks;
    let mut file = Vec::with_capacity(14 + dib.len());
    file.extend_from_slice(b"BM");
    file.extend_from_slice(&((14 + dib.len()) as u32).to_le_bytes());
    file.extend_from_slice(&[0; 4]);
    file.extend_from_slice(&offset.to_le_bytes());
    file.extend_from_slice(dib);
    file
}

/// A PNG as a 32-bit device-independent bitmap (bottom-up, B, G, R, A).
pub(crate) fn dib_from_png(bytes: &[u8]) -> Option<Vec<u8>> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    decoder.set_limits(png::Limits { bytes: MAX_IMAGE });
    let mut reader = decoder.read_info().ok()?;
    let mut buffer = vec![0u8; reader.output_buffer_size()];
    let frame = reader.next_frame(&mut buffer).ok()?;
    let (width, height) = (frame.width as usize, frame.height as usize);
    if !(1..=16384).contains(&width) || !(1..=16384).contains(&height) {
        return None;
    }
    let channels = match frame.color_type {
        png::ColorType::Grayscale => 1,
        png::ColorType::GrayscaleAlpha => 2,
        png::ColorType::Rgb => 3,
        png::ColorType::Rgba => 4,
        png::ColorType::Indexed => return None,
    };
    let mut dib = Vec::with_capacity(40 + width * height * 4);
    for value in [40u32, width as u32, height as u32] {
        dib.extend_from_slice(&value.to_le_bytes());
    }
    dib.extend_from_slice(&1u16.to_le_bytes());
    dib.extend_from_slice(&32u16.to_le_bytes());
    for value in [0u32, (width * height * 4) as u32, 0, 0, 0, 0] {
        dib.extend_from_slice(&value.to_le_bytes());
    }
    for row in (0..height).rev() {
        let line = &buffer[row * frame.line_size..row * frame.line_size + width * channels];
        for pixel in line.chunks_exact(channels) {
            let (r, g, b, alpha) = match *pixel {
                [gray] => (gray, gray, gray, 255),
                [gray, alpha] => (gray, gray, gray, alpha),
                [r, g, b] => (r, g, b, 255),
                [r, g, b, alpha] => (r, g, b, alpha),
                _ => return None,
            };
            dib.extend_from_slice(&[b, g, r, alpha]);
        }
    }
    Some(dib)
}

/// A 24- or 32-bit device-independent bitmap as a PNG (other depths: none, image/bmp carries them). A 32-bit bitmap
/// whose alpha is 0 everywhere (as Windows often leaves it) is opaque.
pub(crate) fn png_from_dib(dib: &[u8]) -> Option<Vec<u8>> {
    let u32_at = |at: usize| Some(u32::from_le_bytes(dib.get(at..at + 4)?.try_into().ok()?));
    let header = u32_at(0)? as usize;
    let width = u32_at(4)? as i32;
    let height = u32_at(8)? as i32;
    let bits = u16::from_le_bytes(dib.get(14..16)?.try_into().ok()?);
    let compression = u32_at(16)?;
    if !matches!(bits, 24 | 32) || width <= 0 || height == 0 {
        return None;
    }
    if compression == 3 {
        // Bit fields: only the usual masks (red, green, blue in that order from the top).
        // Right after a 40-byte header, or inside a larger one: at the same place.
        let masks = (u32_at(40)?, u32_at(44)?, u32_at(48)?);
        if masks != (0x00FF_0000, 0x0000_FF00, 0x0000_00FF) || bits != 32 {
            return None;
        }
    } else if compression != 0 {
        return None;
    }
    let offset = header
        + if compression == 3 && header == 40 {
            12
        } else {
            0
        };
    let (width, rows) = (width as usize, height.unsigned_abs() as usize);
    let stride = (width * usize::from(bits)).div_ceil(32) * 4;
    let pixels = dib.get(offset..offset + stride * rows)?;
    let step = usize::from(bits) / 8;
    let opaque = bits == 24
        || pixels.chunks_exact(stride).all(|row| {
            row[..width * 4]
                .as_chunks::<4>()
                .0
                .iter()
                .all(|p| p[3] == 0)
        });
    let mut rgba = Vec::with_capacity(width * rows * 4);
    for y in 0..rows {
        // Bottom-up unless the height is negative.
        let row = if height > 0 { rows - 1 - y } else { y };
        let line = &pixels[row * stride..row * stride + width * step];
        for p in line.chunks_exact(step) {
            let alpha = if opaque { 255 } else { p[3] };
            rgba.extend_from_slice(&[p[2], p[1], p[0], alpha]);
        }
    }
    let mut out = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut out, width as u32, rows as u32);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(png::Compression::Fast);
        let mut writer = encoder.write_header().ok()?;
        writer.write_image_data(&rgba).ok()?;
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clip::dib_ok;

    #[test]
    fn uri_lists_give_local_paths_only() {
        let list = "# copied\r\nfile:///home/a/b%20c.txt\r\nfile://localhost/tmp/x\r\nhttps://example.com/\r\nfile://other/y\r\n";
        assert_eq!(
            files_from_uris(list),
            Some(vec![
                PathBuf::from("/home/a/b c.txt"),
                PathBuf::from("/tmp/x")
            ])
        );
        assert_eq!(files_from_uris("https://example.com/"), None);
        let back = uri_list(&[PathBuf::from("/home/a/b c.txt")]);
        assert_eq!(back, "file:///home/a/b%20c.txt\r\n");
        assert_eq!(
            files_from_uris(&back),
            Some(vec![PathBuf::from("/home/a/b c.txt")])
        );
    }

    #[test]
    fn images_go_from_png_to_a_bitmap_and_back() {
        // 2x2: red, green / blue, half-transparent white.
        let rgba = [
            255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 128,
        ];
        let mut png_bytes = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut png_bytes, 2, 2);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            encoder
                .write_header()
                .unwrap()
                .write_image_data(&rgba)
                .unwrap();
        }
        let dib = dib_from_png(&png_bytes).unwrap();
        assert!(dib_ok(&dib));
        // Bottom-up: the first row stored is the picture's last (blue, white).
        assert_eq!(&dib[40..48], &[255, 0, 0, 255, 255, 255, 255, 128]);
        let file = bmp_file(&dib);
        assert_eq!(&file[0..2], b"BM");
        assert_eq!(u32::from_le_bytes(file[10..14].try_into().unwrap()), 54);
        let again = png_from_dib(&dib).unwrap();
        assert_eq!(dib_from_png(&again).unwrap(), dib);
    }
}
