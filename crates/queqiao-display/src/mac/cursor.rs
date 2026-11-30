//! That PC's pointer shape as the session window's cursor on macOS (Windows: cursor.rs): the shape as premultiplied
//! ARGB (crate::remote_cursor) made an NSCursor, a point per pixel of the shape (a Windows pointer's 32 pixels are
//! about a Mac pointer's size in points). Also how Queqiao's pictures become NSImages (the status item's icon).

use objc2::AllocAnyThread;
use objc2::rc::Retained;
use objc2_app_kit::{NSBitmapImageRep, NSCursor, NSDeviceRGBColorSpace, NSImage};
use objc2_foundation::{NSPoint, NSSize};

pub use crate::remote_cursor::RemoteCursor;

/// An image of `width` x `height` pixels (RGBA, rows from the top; `premultiplied` or not), shown at `size` points.
pub(super) fn image(
    width: u32,
    height: u32,
    rgba: &[u8],
    premultiplied: bool,
    size: NSSize,
) -> Option<Retained<NSImage>> {
    let (w, h) = (width as usize, height as usize);
    if w == 0 || h == 0 || rgba.len() < w * h * 4 {
        return None;
    }
    // SAFETY: no planes given, so the representation allocates its own buffer of `bytesPerRow * height` bytes, which
    // is written below within those bounds; the colour space name is AppKit's constant.
    let rep = unsafe {
        NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
            NSBitmapImageRep::alloc(),
            std::ptr::null_mut(),
            w as isize,
            h as isize,
            8,
            4,
            true,
            false,
            NSDeviceRGBColorSpace,
            (w * 4) as isize,
            32,
        )
    }?;
    let data = rep.bitmapData();
    if data.is_null() {
        return None;
    }
    // SAFETY: the buffer holds w * h * 4 bytes (made above with that row length).
    let pixels = unsafe { std::slice::from_raw_parts_mut(data, w * h * 4) };
    // AppKit's default layout: R, G, B, A, the colour premultiplied by alpha.
    for (out, pixel) in pixels
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(rgba.as_chunks::<4>().0.iter().take(w * h))
    {
        let alpha = u32::from(pixel[3]);
        for channel in 0..3 {
            out[channel] = if premultiplied {
                pixel[channel]
            } else {
                ((u32::from(pixel[channel]) * alpha + 127) / 255) as u8
            };
        }
        out[3] = pixel[3];
    }
    let image = NSImage::initWithSize(NSImage::alloc(), size);
    image.addRepresentation(&rep);
    Some(image)
}

/// The NSCursor for `cursor` (on the main thread, where cursors are made and set).
pub(super) fn ns_cursor(cursor: &RemoteCursor) -> Option<Retained<NSCursor>> {
    let rgba: Vec<u8> = cursor
        .argb
        .iter()
        .flat_map(|argb| {
            let [b, g, r, a] = argb.to_le_bytes();
            [r, g, b, a]
        })
        .collect();
    let size = NSSize::new(f64::from(cursor.width), f64::from(cursor.height));
    let picture = image(
        u32::from(cursor.width),
        u32::from(cursor.height),
        &rgba,
        true,
        size,
    )?;
    let hot = NSPoint::new(f64::from(cursor.hot_x), f64::from(cursor.hot_y));
    Some(NSCursor::initWithImage_hotSpot(
        NSCursor::alloc(),
        &picture,
        hot,
    ))
}
