//! The main window's painting (the user's design picture, 2026-12-05: "this suits the main window GUI better"): a
//! moonlit valley, two magpies flying past the full moon over misty mountains and a golden river, at the top of the
//! Devices page with the chosen device's name and its button on it. It is cut from the user's own picture (the user
//! chose that, 2026-12-05), the words that were on it painted over (assets/main_painting.jpg, 1223 x 477).
//!
//! [`painting`] gives it at a size in pixels, for Windows (GDI) and for Linux and macOS (egui) alike: as tall as asked,
//! its right side at the right (the moon and the magpies stay in view), cut at the left when the room is narrower, and
//! where the room is wider the sky goes on to the left in the painting's own colours, with a few faint stars.

use std::sync::OnceLock;

use tiny_skia::{
    Color, FillRule, FilterQuality, IntRect, IntSize, Paint, PathBuilder, Pixmap, PixmapPaint,
    Transform,
};
use zune_jpeg::JpegDecoder;
use zune_jpeg::zune_core::bytestream::ZCursor;
use zune_jpeg::zune_core::colorspace::ColorSpace;
use zune_jpeg::zune_core::options::DecoderOptions;

static PAINTING: &[u8] = include_bytes!("../../../assets/main_painting.jpg");

/// The painting, decoded once.
fn source() -> Option<&'static Pixmap> {
    static DECODED: OnceLock<Option<Pixmap>> = OnceLock::new();
    DECODED
        .get_or_init(|| {
            let options = DecoderOptions::default().jpeg_set_out_colorspace(ColorSpace::RGBA);
            let mut decoder = JpegDecoder::new_with_options(ZCursor::new(PAINTING), options);
            let pixels = decoder.decode().ok()?;
            let info = decoder.info()?;
            // Opaque: its RGBA is already premultiplied.
            Pixmap::from_vec(
                pixels,
                IntSize::from_wh(u32::from(info.width), u32::from(info.height))?,
            )
        })
        .as_ref()
}

/// The painting `width` x `height` pixels (RGBA, premultiplied, opaque); None if it cannot be made.
pub fn painting(width: u32, height: u32) -> Option<Pixmap> {
    let source = source()?;
    let mut out = Pixmap::new(width.max(1), height.max(1))?;
    let scale = height.max(1) as f32 / source.height() as f32;
    let left = width as f32 - source.width() as f32 * scale;
    if left > 0.0 {
        // The room on the left: the painting's left edge drawn out (a smooth gradient of the sky there), and stars.
        let edge = source.clone_rect(IntRect::from_xywh(0, 0, 2, source.height())?)?;
        out.draw_pixmap(
            0,
            0,
            edge.as_ref(),
            &PixmapPaint {
                quality: FilterQuality::Bilinear,
                ..PixmapPaint::default()
            },
            Transform::from_scale((left + 2.0) / 2.0, scale),
            None,
        );
        stars(&mut out, left, height as f32);
    }
    out.draw_pixmap(
        0,
        0,
        source.as_ref(),
        &PixmapPaint {
            quality: FilterQuality::Bicubic,
            ..PixmapPaint::default()
        },
        Transform::from_row(scale, 0.0, 0.0, scale, left, 0.0),
        None,
    );
    Some(out)
}

/// Faint stars, as scattered as the painting's, over the top two thirds of the room `width` wide on the left.
fn stars(out: &mut Pixmap, width: f32, height: f32) {
    let unit = height / 477.0;
    let count = (width * height * 0.66 / (2600.0 * unit * unit)) as u32;
    let mut seed: u32 = 0x51A7_5EED;
    let mut next = move || {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed >> 8) as f32 / (1u32 << 24) as f32
    };
    for _ in 0..count {
        let (x, y) = (next() * width, next() * height * 0.66);
        let radius = (0.6 + next() * 0.7) * unit.max(0.5);
        let alpha = 0.18 + next() * 0.35;
        let paint = Paint {
            shader: tiny_skia::Shader::SolidColor(
                Color::from_rgba(0.92, 0.93, 1.0, alpha).unwrap_or(Color::WHITE),
            ),
            anti_alias: true,
            ..Paint::default()
        };
        if let Some(dot) = PathBuilder::from_circle(x, y, radius) {
            out.fill_path(&dot, &paint, FillRule::Winding, Transform::identity(), None);
        }
    }
}

/// Tests: the main window for a made-up account (no real PC's name).
#[allow(dead_code)]
pub(crate) struct Sample {
    /// The picture's name.
    pub name: &'static str,
    /// The page shown.
    pub page: crate::model::Page,
    pub user: &'static str,
    pub account: crate::model::AccountState,
    /// This PC first; the page shows the first device that is not this PC.
    pub devices: Vec<crate::model::MainDevice>,
    /// This PC's sessions.
    pub connections: Vec<crate::model::ConnectionRow>,
}

/// Tests: the Devices page for a device online (with its recent connections), one offline, one being controlled,
/// this PC alone, logged out; then the other pages (on white, the window's own buttons dark there on Windows).
#[allow(dead_code)]
pub(crate) fn samples() -> Vec<Sample> {
    use crate::model::{AccountState, ConnectionRow, MainDevice, Page};
    let device = |id: &str, name: &str, online: bool, this_pc: bool| MainDevice {
        id: id.into(),
        name: name.into(),
        online,
        this_pc,
        controlled_by: String::new(),
    };
    let here = device("1", "Desk PC", true, true);
    let studio = device("2", "Studio", true, false);
    let laptop = device("3", "Laptop", true, false);
    let office = device("4", "Office PC", false, false);
    let sessions = |id: &str| {
        [
            ("Today 13:19", "1 min"),
            ("Today 12:46", "24 min"),
            ("Yesterday 09:51", "1 h 5 min"),
        ]
        .map(|(when, length)| ConnectionRow {
            device_id: id.into(),
            when: when.into(),
            length: length.into(),
        })
        .to_vec()
    };
    let sample = |name, devices, connections| Sample {
        name,
        page: Page::Devices,
        user: "lin",
        account: AccountState::Online,
        devices,
        connections,
    };
    vec![
        sample(
            "main_online",
            vec![here.clone(), studio.clone(), laptop.clone(), office.clone()],
            sessions("2"),
        ),
        sample(
            "main_offline",
            vec![here.clone(), office.clone(), studio.clone()],
            Vec::new(),
        ),
        sample(
            "main_controlled",
            vec![
                here.clone(),
                MainDevice {
                    controlled_by: "Laptop".into(),
                    ..studio.clone()
                },
                laptop,
            ],
            sessions("2"),
        ),
        sample("main_this_pc", vec![here.clone()], Vec::new()),
        Sample {
            user: "",
            account: AccountState::LoggedOut,
            ..sample("main_logged_out", Vec::new(), Vec::new())
        },
        Sample {
            page: Page::Help,
            ..sample("main_help", vec![here.clone(), studio.clone()], Vec::new())
        },
        Sample {
            page: Page::Transfers,
            ..sample(
                "main_transfers",
                vec![here.clone(), studio.clone()],
                Vec::new(),
            )
        },
        Sample {
            page: Page::Settings,
            ..sample("main_settings", vec![here, studio], Vec::new())
        },
    ]
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_painting_fills_any_room() {
        let source = super::source().expect("the painting decodes");
        assert_eq!((source.width(), source.height()), (1223, 477));
        let pixel = |picture: &tiny_skia::Pixmap, x: u32, y: u32| {
            let at = ((y * picture.width() + x) * 4) as usize;
            picture.data()[at..at + 4].to_vec()
        };
        // Narrower than the painting (cut at the left) and wider (the sky goes on): opaque everywhere, night blue at
        // the top left.
        for (width, height) in [(400, 260), (1800, 300)] {
            let picture = super::painting(width, height).unwrap();
            assert_eq!((picture.width(), picture.height()), (width, height));
            for (x, y) in [(0, 0), (width - 1, height - 1), (width / 2, height / 2)] {
                assert_eq!(pixel(&picture, x, y)[3], 255);
            }
            let corner = pixel(&picture, 2, 2);
            assert!(corner[2] > corner[0] && corner[0] < 0x40, "{corner:?}");
        }
    }
}
