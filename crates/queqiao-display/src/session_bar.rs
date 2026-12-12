//! The session window's overlays on Linux and macOS (Windows: overlay.rs), in Queqiao's night-blue and gold: the bar at
//! the top centre with the session's commands, which tucks away into a small tab when the pointer leaves it; the tip
//! under a button when the bar has no room for labels; the card of figures, at the bottom right until the person drags
//! it elsewhere in the window, with a close button.
//!
//! What they show and how they behave is this module: each is drawn on the CPU (text by ab_glyph with egui's font and
//! the system's for Chinese and Japanese; the buttons' icons drawn as shapes, Segoe MDL2's glyphs being Windows'
//! own), and the pointer moves the bar out and in. Each system puts the pictures in small windows of its own over the
//! session window ([`Pieces`]: linux/overlay.rs X11 child windows, mac/overlay.rs child windows of the session's
//! NSWindow), and tells this module where the pointer goes.

use std::sync::OnceLock;
use std::time::{Duration, Instant};

use ab_glyph::{Font, FontArc, PxScale, ScaleFont, point};
use queqiao_core::text::tr;

use crate::model::{BAR_END, BarButton, ButtonLook, Figures, bar_place};

// Colours (0x00RRGGBB), as on Windows.
pub(crate) const INK: u32 = 0x0014_1A3B;
const GOLD: u32 = 0x00E3_B45A;
const TEXT: u32 = 0x00EE_F0FA;
const MUTED: u32 = 0x00A9_B1D6;
const END_RED: u32 = 0x00C8_4A3C;
const END_HOVER: u32 = 0x00DE_5C4C;
const HOVER: u32 = 0x0026_3169;
const DIVIDER: u32 = 0x003A_4370;
const GOOD: u32 = 0x006F_D3A0;
const FAIR: u32 = 0x00E8_B04A;
const POOR: u32 = 0x00E8_6A5A;
/// How long the bar stays after the pointer left it.
const BAR_STAYS: Duration = Duration::from_millis(1500);
/// The tucked bar's tab (pixels): its size and how far below the top of the picture it is.
const TAB_SIZE: (i32, i32) = (64, 10);
const TAB_TOP: i32 = 4;
/// The bar's top below the window's top until the person drags it elsewhere (the tab, tucked, TAB_TOP down there: as
/// much higher than the bar's top wherever it is).
const BAR_TOP: i32 = 8;
/// How far a press on the bar moves before it drags the bar (and is no button's click): the systems' usual distance.
const DRAG_DISTANCE: i32 = 4;
/// The pointer on the tab, or this near it (pixels: beside it, and from the top of the picture), brings the bar out.
/// The whole top 56 of the picture did before: the bar came out when the pointer went for things at the top of that
/// PC's screen, before it reached the tab (the user's report, 2026-12-02).
const TAB_REACH: (i32, i32) = (16, 20);
/// egui's font, then the system's for Chinese and Japanese (as the GUI thread finds them), loaded once.
fn fonts() -> &'static [FontArc] {
    static FONTS: OnceLock<Vec<FontArc>> = OnceLock::new();
    FONTS.get_or_init(|| {
        let mut fonts: Vec<FontArc> = FontArc::try_from_slice(epaint_default_fonts::UBUNTU_LIGHT)
            .into_iter()
            .collect();
        fonts.extend(
            crate::desktop::gui::system_font_files()
                .into_iter()
                .filter_map(|(path, index)| Some((std::fs::read(path).ok()?, index)))
                .filter_map(|(bytes, index)| {
                    ab_glyph::FontVec::try_from_vec_and_index(bytes, index)
                        .ok()
                        .map(FontArc::new)
                }),
        );
        fonts
    })
}

/// Text in `size` pixels (the font's em): each character from the first font that has it.
fn glyphs(text: &str) -> impl Iterator<Item = (&'static FontArc, ab_glyph::GlyphId)> + '_ {
    let fonts = fonts();
    text.chars().filter_map(move |c| {
        fonts
            .iter()
            .map(|font| (font, font.glyph_id(c)))
            .find(|(_, id)| id.0 != 0)
            .or_else(|| fonts.first().map(|font| (font, font.glyph_id(c))))
    })
}

pub(crate) fn text_width(text: &str, size: f32) -> i32 {
    glyphs(text)
        .map(|(font, id)| font.as_scaled(PxScale::from(size)).h_advance(id))
        .sum::<f32>()
        .ceil() as i32
}

/// A picture being drawn: 0x00RRGGBB pixels, top row first.
pub(crate) struct Canvas {
    pub(crate) width: i32,
    pub(crate) height: i32,
    pub(crate) pixels: Vec<u32>,
}

impl Canvas {
    pub(crate) fn new(width: i32, height: i32, colour: u32) -> Canvas {
        Canvas {
            width,
            height,
            pixels: vec![colour; (width.max(0) * height.max(0)) as usize],
        }
    }

    pub(crate) fn blend(&mut self, x: i32, y: i32, colour: u32, alpha: f32) {
        if x < 0 || y < 0 || x >= self.width || y >= self.height || alpha <= 0.0 {
            return;
        }
        let at = (y * self.width + x) as usize;
        let alpha = alpha.min(1.0);
        let under = self.pixels[at];
        let mix = |shift: u32| {
            let a = ((colour >> shift) & 0xFF) as f32;
            let b = ((under >> shift) & 0xFF) as f32;
            ((a * alpha + b * (1.0 - alpha)).round() as u32) << shift
        };
        self.pixels[at] = mix(16) | mix(8) | mix(0);
    }

    pub(crate) fn fill(&mut self, x: i32, y: i32, width: i32, height: i32, colour: u32) {
        for row in y.max(0)..(y + height).min(self.height) {
            for column in x.max(0)..(x + width).min(self.width) {
                self.pixels[(row * self.width + column) as usize] = colour;
            }
        }
    }

    /// A rectangle with round corners of `radius`, edges smoothed.
    pub(crate) fn fill_round(
        &mut self,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        radius: i32,
        colour: u32,
    ) {
        let radius = radius.min(width / 2).min(height / 2) as f32;
        for row in y..y + height {
            for column in x..x + width {
                let (px, py) = (column as f32 + 0.5, row as f32 + 0.5);
                let cx = px.clamp(x as f32 + radius, (x + width) as f32 - radius);
                let cy = py.clamp(y as f32 + radius, (y + height) as f32 - radius);
                let distance = ((px - cx).powi(2) + (py - cy).powi(2)).sqrt();
                self.blend(column, row, colour, radius - distance + 0.5);
            }
        }
    }

    /// A line `thickness` wide from (x0, y0) to (x1, y1), edges smoothed (the icons).
    pub(crate) fn line(&mut self, from: (f32, f32), to: (f32, f32), thickness: f32, colour: u32) {
        let half = thickness / 2.0;
        let (left, right) = (from.0.min(to.0) - half - 1.0, from.0.max(to.0) + half + 1.0);
        let (top, bottom) = (from.1.min(to.1) - half - 1.0, from.1.max(to.1) + half + 1.0);
        let (dx, dy) = (to.0 - from.0, to.1 - from.1);
        let length = (dx * dx + dy * dy).max(1e-6);
        for row in top.floor() as i32..bottom.ceil() as i32 {
            for column in left.floor() as i32..right.ceil() as i32 {
                let (px, py) = (column as f32 + 0.5, row as f32 + 0.5);
                let t = (((px - from.0) * dx + (py - from.1) * dy) / length).clamp(0.0, 1.0);
                let (nx, ny) = (from.0 + t * dx, from.1 + t * dy);
                let distance = ((px - nx).powi(2) + (py - ny).powi(2)).sqrt();
                self.blend(column, row, colour, half - distance + 0.5);
            }
        }
    }

    /// Text in `size` pixels from `x`, centred on the line `middle`; its width.
    pub(crate) fn text(&mut self, text: &str, x: i32, middle: i32, size: f32, colour: u32) -> i32 {
        let scale = PxScale::from(size);
        let mut pen = x as f32;
        for (font, id) in glyphs(text) {
            let scaled = font.as_scaled(scale);
            let baseline = middle as f32 + (scaled.ascent() + scaled.descent()) / 2.0;
            let glyph = id.with_scale_and_position(scale, point(pen, baseline));
            pen += scaled.h_advance(id);
            if let Some(outline) = font.outline_glyph(glyph) {
                let bounds = outline.px_bounds();
                outline.draw(|gx, gy, coverage| {
                    self.blend(
                        bounds.min.x as i32 + gx as i32,
                        bounds.min.y as i32 + gy as i32,
                        colour,
                        coverage,
                    );
                });
            }
        }
        (pen - x as f32).ceil() as i32
    }

    /// Text ending at `right`.
    fn text_right(&mut self, text: &str, right: i32, middle: i32, size: f32, colour: u32) {
        let width = text_width(text, size);
        self.text(text, right - width, middle, size, colour);
    }

    /// Strike through the muted microphone, or mark a button in use with a dot.
    fn look(&mut self, button: &BarButton, x: i32, y: i32, colour: u32, backing: u32) {
        let (x, y) = (x as f32, y as f32);
        if button.microphone_off() {
            let (from, to) = ((x + 1.5, y + 1.5), (x + 14.5, y + 14.5));
            self.line(from, to, 3.7, backing);
            self.line(from, to, 1.7, colour);
        } else if button.look == ButtonLook::InUse {
            self.line((x + 14.0, y + 2.0), (x + 14.1, y + 2.0), 4.4, colour);
        }
    }

    /// The button's icon (Windows: its Segoe MDL2 glyph) in a 16-pixel square at (x, y).
    pub(crate) fn icon(&mut self, glyph: &str, x: i32, y: i32, colour: u32) {
        let (x, y) = (x as f32, y as f32);
        let p = |a: f32, b: f32| (x + a, y + b);
        match glyph {
            "\u{E71F}" | "\u{E8A3}" => {
                for i in 0..16 {
                    let point=|i:i32| {let a=i as f32*std::f32::consts::TAU/16.0;p(6.5+5.0*a.cos(),6.5+5.0*a.sin())};
                    self.line(point(i),point(i+1),1.4,colour);
                }
                self.line(p(10.3,10.3),p(15.0,15.0),1.8,colour);
                self.line(p(4.0,6.5),p(9.0,6.5),1.2,colour);
                if glyph=="\u{E8A3}" {self.line(p(6.5,4.0),p(6.5,9.0),1.2,colour);}
            }
            "\u{E70F}" => {
                for (a,b) in [(p(2.,14.),p(3.,10.)),(p(3.,10.),p(11.,2.)),(p(11.,2.),p(14.,5.)),(p(14.,5.),p(6.,13.)),(p(6.,13.),p(2.,14.))] {self.line(a,b,1.5,colour);}
            }
            "\u{ECE9}" => {
                for segment in crate::model::PAN_HAND.windows(2) {
                    let point = |(a,b): (i32,i32)| p(a as f32+0.5, b as f32+0.5);
                    self.line(point(segment[0]),point(segment[1]),1.15,colour);
                }
            }
            // Microphone: a capsule in a cradle on a stand.
            "\u{E720}" => {
                self.line(p(8.0, 3.5), p(8.0, 7.5), 5.0, colour);
                for step in 0..8 {
                    let (a, b) = (
                        step as f32 * std::f32::consts::PI / 8.0,
                        (step + 1) as f32 * std::f32::consts::PI / 8.0,
                    );
                    self.line(
                        p(8.0 + a.cos() * 4.8, 7.5 + a.sin() * 4.8),
                        p(8.0 + b.cos() * 4.8, 7.5 + b.sin() * 4.8),
                        1.4,
                        colour,
                    );
                }
                self.line(p(8.0, 12.3), p(8.0, 14.5), 1.4, colour);
                self.line(p(5.0, 14.8), p(11.0, 14.8), 1.4, colour);
            }
            // Full screen: four corners.
            "\u{E740}" => {
                for (corner, h, v) in [
                    (p(1.0, 1.0), 5.0, 5.0),
                    (p(15.0, 1.0), -5.0, 5.0),
                    (p(1.0, 15.0), 5.0, -5.0),
                    (p(15.0, 15.0), -5.0, -5.0),
                ] {
                    self.line(corner, (corner.0 + h, corner.1), 1.6, colour);
                    self.line(corner, (corner.0, corner.1 + v), 1.6, colour);
                }
            }
            // Super Screen: a display on a stand.
            "\u{E7F4}" => {
                for (from, to) in [
                    (p(1.0, 2.0), p(15.0, 2.0)),
                    (p(1.0, 11.0), p(15.0, 11.0)),
                    (p(1.0, 2.0), p(1.0, 11.0)),
                    (p(15.0, 2.0), p(15.0, 11.0)),
                    (p(8.0, 11.0), p(8.0, 14.0)),
                    (p(5.0, 14.0), p(11.0, 14.0)),
                ] {
                    self.line(from, to, 1.4, colour);
                }
            }
            // Ctrl+Alt+Del: a keyboard.
            "\u{E765}" => {
                for (from, to) in [
                    (p(1.0, 3.5), p(15.0, 3.5)),
                    (p(1.0, 12.5), p(15.0, 12.5)),
                    (p(1.0, 3.5), p(1.0, 12.5)),
                    (p(15.0, 3.5), p(15.0, 12.5)),
                ] {
                    self.line(from, to, 1.4, colour);
                }
                for column in 0..4 {
                    for row in 0..2 {
                        let at = p(4.0 + column as f32 * 2.7, 6.0 + row as f32 * 2.4);
                        self.line(at, (at.0 + 0.6, at.1), 1.4, colour);
                    }
                }
                self.line(p(5.0, 10.5), p(11.0, 10.5), 1.4, colour);
            }
            // Send files: an arrow up onto a line.
            "\u{E898}" => {
                self.line(p(8.0, 2.0), p(8.0, 11.5), 1.6, colour);
                self.line(p(8.0, 2.0), p(4.0, 6.0), 1.6, colour);
                self.line(p(8.0, 2.0), p(12.0, 6.0), 1.6, colour);
                self.line(p(2.0, 14.5), p(14.0, 14.5), 1.6, colour);
            }
            // Command line: a window with a prompt.
            "\u{E756}" => {
                for (from, to) in [
                    (p(1.0, 2.0), p(15.0, 2.0)),
                    (p(1.0, 14.0), p(15.0, 14.0)),
                    (p(1.0, 2.0), p(1.0, 14.0)),
                    (p(15.0, 2.0), p(15.0, 14.0)),
                ] {
                    self.line(from, to, 1.4, colour);
                }
                self.line(p(4.0, 6.0), p(7.0, 8.5), 1.4, colour);
                self.line(p(7.0, 8.5), p(4.0, 11.0), 1.4, colour);
                self.line(p(8.5, 11.0), p(12.0, 11.0), 1.4, colour);
            }
            // Figures: three bars.
            "\u{E9D9}" => {
                for (column, height) in [(2.5, 6.0), (8.0, 12.0), (13.5, 9.0)] {
                    self.line(p(column, 15.0), p(column, 15.0 - height), 2.4, colour);
                }
            }
            // File transfer: a folder.
            "\u{E8B7}" => {
                for (from, to) in [
                    (p(1.0, 4.0), p(6.0, 4.0)),
                    (p(6.0, 4.0), p(7.5, 6.0)),
                    (p(7.5, 6.0), p(15.0, 6.0)),
                    (p(15.0, 6.0), p(15.0, 14.0)),
                    (p(15.0, 14.0), p(1.0, 14.0)),
                    (p(1.0, 14.0), p(1.0, 4.0)),
                ] {
                    self.line(from, to, 1.4, colour);
                }
            }
            // Control center: a gear (a ring with teeth).
            "\u{E713}" => {
                for step in 0..8 {
                    let angle = step as f32 * std::f32::consts::PI / 4.0;
                    let (sin, cos) = angle.sin_cos();
                    self.line(
                        p(8.0 + cos * 5.0, 8.0 + sin * 5.0),
                        p(8.0 + cos * 7.0, 8.0 + sin * 7.0),
                        2.0,
                        colour,
                    );
                }
                for step in 0..16 {
                    let (a, b) = (
                        step as f32 * std::f32::consts::PI / 8.0,
                        (step + 1) as f32 * std::f32::consts::PI / 8.0,
                    );
                    self.line(
                        p(8.0 + a.cos() * 4.5, 8.0 + a.sin() * 4.5),
                        p(8.0 + b.cos() * 4.5, 8.0 + b.sin() * 4.5),
                        1.4,
                        colour,
                    );
                }
            }
            // More: three dots.
            "\u{E712}" => {
                for column in [3.0, 8.0, 13.0] {
                    self.line(p(column, 8.0), p(column + 0.1, 8.0), 2.6, colour);
                }
            }
            // End: a cross.
            "\u{E711}" => {
                self.line(p(3.0, 3.0), p(13.0, 13.0), 1.7, colour);
                self.line(p(13.0, 3.0), p(3.0, 13.0), 1.7, colour);
            }
            _ => self.line(p(7.0, 8.0), p(9.0, 8.0), 3.0, colour),
        }
    }

    /// The pixels as PutImage takes them for a 24-bit window, and macOS's images (32 bits a pixel: blue, green, red,
    /// unused).
    pub(crate) fn bytes(&self) -> Vec<u8> {
        self.pixels
            .iter()
            .flat_map(|pixel| pixel.to_le_bytes())
            .collect()
    }
}

/// The card's size, and its close button (x, y, width, height) in it.
const CARD_SIZE: (i32, i32) = (214, 216);
const CLOSE: (i32, i32, i32, i32) = (CARD_SIZE.0 - 30, 4, 24, 24);

/// Whether (x, y) in the card is on its close button.
fn on_close(x: i32, y: i32) -> bool {
    (CLOSE.0..CLOSE.0 + CLOSE.2).contains(&x) && (CLOSE.1..CLOSE.1 + CLOSE.3).contains(&y)
}
const NAME_SIZE: f32 = 14.0;
/// The delay's dot and the time after the name ("● 00:12:34").
const CLOCK_WIDTH: i32 = 70;
const LABEL_SIZE: f32 = 13.5;
const SMALL_SIZE: f32 = 12.5;

/// The overlay windows: the bar (or its tab), the card, the tip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Which {
    Bar,
    Card,
    Tip,
    Center,
}

const BAR: usize = 0;
const CARD: usize = 1;
const TIP: usize = 2;

impl Which {
    fn index(self) -> usize {
        match self {
            Which::Bar => BAR,
            Which::Card => CARD,
            Which::Tip => TIP,
            Which::Center => 3,
        }
    }
}

/// The system's windows for the overlays, over the session window (positions in its pixels).
pub(crate) trait Pieces {
    /// Puts `which` at `place` (x, y, width, height), its corners cut round by `radius`, and shows it.
    fn place(&mut self, which: Which, place: (i32, i32, i32, i32), radius: i32);
    /// Gives `which` this picture (its size: the place's), kept to draw again when the system asks.
    fn draw(&mut self, which: Which, canvas: Canvas);
    fn hide(&mut self, which: Which);
    /// Moves `which` (the card being dragged), its size unchanged.
    fn move_to(&mut self, which: Which, x: i32, y: i32);
    /// A button's command to the session window (as its menu would give it).
    fn send(&self, id: u16);
    /// The same, with where the button ends (its bottom right, in the session window): macOS opens the control
    /// center's menu under it.
    fn send_from(&self, id: u16, _anchor: (i32, i32)) {
        self.send(id);
    }
}

/// The overlays' state: what shows where, the pointer, the bar out or tucked, the card and its drag, the figures.
pub(crate) struct Bar {
    watch_tools: Option<bool>,
    name: String,
    buttons: Vec<BarButton>,
    /// Each piece shows, and where (x, y, width, height in the session window).
    shown: [bool; 4],
    place: [(i32, i32, i32, i32); 4],
    /// The session window's size.
    area: (i32, i32),
    /// The pointer in the session window (None: outside it).
    pointer: Option<(i32, i32)>,
    /// The bar is out (else only its tab shows).
    bar_out: bool,
    last_near: Instant,
    card_on: bool,
    /// The card's top left as the person dragged it (None: the bottom right); while dragged, where the pointer (on the
    /// screen) and the card were when it began; the pointer over its close button, pressed on it; closed with it.
    card_offset: Option<(i32, i32)>,
    card_drag: Option<((i32, i32), (i32, i32))>,
    close_hover: bool,
    close_pressed: bool,
    card_closed: bool,
    figures: Figures,
    /// The button under the pointer, and the one pressed.
    hover: Option<usize>,
    pressed: Option<usize>,
    /// Where the person dragged the bar ([`bar_place`]; None: the top centre); a press on it: where the pointer was
    /// (on the screen) and the bar (in the session window), and whether it has moved past DRAG_DISTANCE (a drag, no
    /// click).
    bar_offset: Option<(u16, u16)>,
    bar_drag: Option<((i32, i32), (i32, i32))>,
    bar_dragging: bool,
    /// Each button's place in the bar and id.
    places: Vec<((i32, i32, i32, i32), u16)>,
    /// Tests: the bar stays out (for a picture of it).
    keep_out: bool,
    name_width: i32,
    button_widths: [Vec<i32>; 2],
    /// How much of the bar shows (see `width_at`), by the window's width.
    level: usize,
    /// What the bar was drawn with last.
    drawn: Option<Drawn>,
}

/// Each button's width in the bar, with its label (index 0) and without (1).
fn button_widths(buttons: &[BarButton]) -> [Vec<i32>; 2] {
    [true, false].map(|labelled| {
        buttons
            .iter()
            .map(|button| {
                let label = if labelled && !button.label.is_empty() {
                    6 + text_width(&button.label, LABEL_SIZE)
                } else {
                    0
                };
                12 + 16 + label + 12
            })
            .collect()
    })
}

impl Bar {
    /// The overlays of a session window of `area` (the other PC's `name`), with the bar's `buttons`.
    pub(crate) fn new(name: &str, buttons: Vec<BarButton>, area: (i32, i32)) -> Bar {
        let name_width = text_width(name, NAME_SIZE);
        let button_widths = button_widths(&buttons);
        Bar {
            watch_tools: None,
            name: name.to_string(),
            buttons,
            shown: [false; 4],
            place: [(0, 0, 0, 0); 4],
            area,
            pointer: None,
            bar_out: true,
            last_near: Instant::now(),
            card_on: false,
            card_offset: None,
            card_drag: None,
            close_hover: false,
            close_pressed: false,
            card_closed: false,
            figures: Figures::default(),
            hover: None,
            pressed: None,
            bar_offset: None,
            bar_drag: None,
            bar_dragging: false,
            places: Vec::new(),
            keep_out: false,
            name_width,
            button_widths,
            level: 0,
            drawn: None,
        }
    }

    /// Whether `which` shows, and where.
    pub(crate) fn piece(&self, which: Which) -> (bool, (i32, i32, i32, i32)) {
        (self.shown[which.index()], self.place[which.index()])
    }

    /// The bar is out (not only its tab).
    pub(crate) fn bar_out(&self) -> bool {
        self.bar_out
    }

    /// The session window's new size.
    pub(crate) fn resized(&mut self, width: i32, height: i32) {
        self.area = (width, height);
    }

    /// The pointer over the session window (None: it left).
    pub(crate) fn pointer_at(&mut self, pointer: Option<(i32, i32)>) {
        self.pointer = pointer;
    }

    /// The pointer moved over the bar, at (x, y) in it and `root` on the screen (or dragging it, wherever it is: the
    /// bar keeps the pointer while pressed). Past DRAG_DISTANCE from where it was pressed, the bar follows it, kept
    /// inside the window, and the press clicks nothing (a user's report, 2026-12-07: it covered text).
    pub(crate) fn bar_motion(&mut self, pieces: &mut dyn Pieces, x: i32, y: i32, root: (i32, i32)) {
        self.pointer = Some((self.place[BAR].0 + x, self.place[BAR].1 + y));
        if let Some((start, origin)) = self.bar_drag.filter(|_|self.watch_tools.is_none()) {
            // On the screen: the bar moving under the pointer does not change it.
            let (dx, dy) = (root.0 - start.0, root.1 - start.1);
            if !self.bar_dragging && (dx.abs() > DRAG_DISTANCE || dy.abs() > DRAG_DISTANCE) {
                self.bar_dragging = true;
                self.pressed = None;
                self.hover = None;
                self.hide(pieces, Which::Tip);
            }
            if self.bar_dragging {
                let area = (0, 0, self.area.0, self.area.1);
                let size = (self.place[BAR].2, self.place[BAR].3);
                let left = (origin.0 + dx).min(area.2 - size.0).max(0);
                let top = (origin.1 + dy).min(area.3 - size.1).max(0);
                self.bar_offset = Some(bar_place::of((left, top), area, size));
                pieces.move_to(Which::Bar, left, top);
                self.place[BAR].0 = left;
                self.place[BAR].1 = top;
                return;
            }
        }
        self.hover = self.place_at(x, y);
    }

    /// The pointer came onto the bar, at (x, y) in it.
    pub(crate) fn bar_enter(&mut self, x: i32, y: i32) {
        self.last_near = Instant::now();
        self.hover = self.place_at(x, y);
    }

    pub(crate) fn bar_leave(&mut self) {
        self.hover = None;
        self.pressed = None;
    }

    /// The pointer pressed on the bar at (x, y) in it, `root` on the screen: a click when let go there without moving,
    /// else a drag of the bar (only the bar out: the tab brings it out first).
    pub(crate) fn bar_press(&mut self, x: i32, y: i32, root: (i32, i32)) {
        self.pressed = self.place_at(x, y);
        self.bar_dragging = false;
        self.bar_drag = self
            .bar_out
            .then_some((root, (self.place[BAR].0, self.place[BAR].1)));
        if !self.bar_out {
            self.last_near = Instant::now();
        }
    }

    /// The pointer let go over the bar at (x, y): a click on the button it was pressed on sends its command (not at the
    /// end of a drag).
    pub(crate) fn bar_release(&mut self, pieces: &mut dyn Pieces, x: i32, y: i32) {
        self.bar_drag = None;
        if std::mem::take(&mut self.bar_dragging) {
            self.pressed = None;
            self.drawn = None;
            return;
        }
        let at = self.place_at(x, y);
        if let Some(index) = at.filter(|index| Some(*index) == self.pressed)
            && let Some((_, id)) = self.places.get(index)
        {
            pieces.send_from(*id, self.anchor_of(*id).unwrap_or((0, 0)));
        }
        self.pressed = None;
    }

    /// The pointer left the card: its close button no longer lit.
    pub(crate) fn card_leave(&mut self, pieces: &mut dyn Pieces) {
        if self.close_hover && self.card_on {
            self.close_hover = false;
            self.draw_card(pieces);
        }
    }

    /// Places `which` at (x, y) in the session window with this picture, its corners cut round by `radius`.
    fn show(
        &mut self,
        pieces: &mut dyn Pieces,
        which: Which,
        x: i32,
        y: i32,
        canvas: Canvas,
        radius: i32,
    ) {
        let place = (x, y, canvas.width, canvas.height);
        let index = which.index();
        if self.place[index] != place || !self.shown[index] {
            pieces.place(which, place, radius);
            self.shown[index] = true;
            self.place[index] = place;
        }
        pieces.draw(which, canvas);
    }

    fn hide(&mut self, pieces: &mut dyn Pieces, which: Which) {
        let index = which.index();
        if self.shown[index] {
            pieces.hide(which);
            self.shown[index] = false;
        }
    }

    /// Shows or hides the card of figures.
    pub(crate) fn set_card(&mut self, pieces: &mut dyn Pieces, on: bool) {
        self.card_on = on;
        if on {
            self.draw_card(pieces);
        } else {
            self.hide(pieces, Which::Card);
        }
    }

    pub(crate) fn card_shown(&self) -> bool {
        self.card_on
    }

    /// Whether the person closed the card with its button since the last call (the session unticks its menu item).
    pub(crate) fn take_card_closed(&mut self) -> bool {
        std::mem::take(&mut self.card_closed)
    }

    /// Tests: the card dragged by (dx, dy) pixels as the pointer drags it (then whether it is still inside the session
    /// window).
    pub(crate) fn drag_card_for_test(&mut self, pieces: &mut dyn Pieces, dx: i32, dy: i32) -> bool {
        self.card_press(CARD_SIZE.0 / 2, CARD_SIZE.1 / 2, (0, 0));
        self.card_motion(pieces, CARD_SIZE.0 / 2, CARD_SIZE.1 / 2, (dx, dy));
        self.card_release(pieces, CARD_SIZE.0 / 2, CARD_SIZE.1 / 2);
        let (x, y, width, height) = self.place[CARD];
        x >= 0 && y >= 0 && x + width <= self.area.0 && y + height <= self.area.1
    }

    /// Tests: a click on the card's close button.
    pub(crate) fn close_card_for_test(&mut self, pieces: &mut dyn Pieces) {
        let (x, y) = (CLOSE.0 + CLOSE.2 / 2, CLOSE.1 + CLOSE.3 / 2);
        self.card_press(x, y, (0, 0));
        self.card_release(pieces, x, y);
    }

    /// Tests: the pointer on the tab (at the top of the session window until the bar is dragged), as the person puts
    /// it to bring the bar out.
    pub(crate) fn point_at_top_for_test(&mut self) {
        let (left, top) = self.tab_origin();
        self.pointer = Some((left + TAB_SIZE.0 / 2, top + TAB_SIZE.1 / 2));
    }

    /// Where the person dragged the bar ([`bar_place`]), to keep for the next session; None: the top centre.
    pub(crate) fn bar_place(&self) -> Option<(u16, u16)> {
        self.bar_offset
    }

    /// Puts the bar where it was left (the last session's [`Bar::bar_place`]).
    pub(crate) fn set_bar_place(&mut self, place: Option<(u16, u16)>) {
        self.bar_offset = place.map(|(x, y)| (x.min(bar_place::WHOLE), y.min(bar_place::WHOLE)));
        self.drawn = None;
    }

    /// Tests: the bar dragged by (dx, dy) pixels as the pointer drags it (then whether it, or its tab, is still inside
    /// the session window, and the drag clicked nothing).
    pub(crate) fn drag_bar_for_test(&mut self, pieces: &mut dyn Pieces, dx: i32, dy: i32) -> bool {
        // Out, to be dragged (the tab brings it out first).
        self.last_near = Instant::now();
        self.tick(pieces);
        let (x, y) = (2, 2);
        self.bar_press(x, y, (0, 0));
        self.bar_motion(pieces, x + dx, y + dy, (dx, dy));
        let clicked = self.pressed.is_some();
        self.bar_release(pieces, x + dx, y + dy);
        self.tick(pieces);
        let (left, top, width, height) = self.place[BAR];
        !clicked
            && left >= 0
            && top >= 0
            && left + width <= self.area.0
            && top + height <= self.area.1
    }

    /// The bar's top left when out ([`bar_place::origin`]).
    fn bar_origin(&self, size: (i32, i32)) -> (i32, i32) {
        if self.watch_tools.is_some(){return (((self.area.0-size.0)/2).max(0),(self.area.1-size.1-12).max(0))}
        bar_place::origin(
            self.bar_offset,
            (0, 0, self.area.0, self.area.1),
            size,
            BAR_TOP,
        )
    }

    /// The tucked bar's tab: where the bar's top centre is.
    fn tab_origin(&self) -> (i32, i32) {
        let size = (self.width_at(self.level), 36);
        let (left, top) = self.bar_origin(size);
        bar_place::tab(
            (left, top, size.0),
            TAB_SIZE,
            (0, 0, self.area.0, self.area.1),
            BAR_TOP - TAB_TOP,
        )
    }

    /// Tests: keeps the bar out whatever the pointer does (for a picture of it).
    pub(crate) fn keep_bar_out(&mut self, on: bool) {
        self.keep_out = on;
    }

    /// Tests: a click on the bar's button `id`: false when the bar does not show that button now.
    pub(crate) fn click_for_test(&self, pieces: &dyn Pieces, id: u16) -> bool {
        if !self.places.iter().any(|(_, place_id)| *place_id == id) {
            return false;
        }
        pieces.send_from(id, self.anchor_of(id).unwrap_or((0, 0)));
        true
    }

    /// Tests: the button `index` drawn as under the pointer (its highlight, and its tip when the bar has no labels).
    pub(crate) fn hover_for_test(&mut self, index: Option<usize>) {
        self.hover = index;
    }

    /// The button `id` with a new label and look (the microphone's, as it goes on and off and a program there
    /// listens): drawn again at the next tick, as much of the bar as then fits. Whether it changed.
    pub(crate) fn set_button(&mut self, id: u16, label: &str, look: ButtonLook) -> bool {
        let Some(button) = self.buttons.iter_mut().find(|button| button.id == id) else {
            return false;
        };
        if button.label == label && button.look == look {
            return false;
        }
        button.label = label.to_string();
        button.look = look;
        self.button_widths = button_widths(&self.buttons);
        self.drawn = None;
        true
    }

    /// The button `id`'s label and look now (tests).
    #[cfg(test)]
    pub(crate) fn button(&self, id: u16) -> Option<(String, ButtonLook)> {
        self.buttons
            .iter()
            .find(|button| button.id == id)
            .map(|button| (button.label.clone(), button.look))
    }

    /// New figures (once a second): the card is drawn again.
    pub(crate) fn set_figures(&mut self, pieces: &mut dyn Pieces, figures: Figures) {
        self.figures = figures;
        if self.card_on {
            self.draw_card(pieces);
        }
        // The bar's clock and delay dot.
        if self.bar_out && self.level < 2 {
            self.draw_bar(pieces);
        }
    }

    /// Where the bar's button `id` ends (its bottom right, in the session window), while it shows.
    pub(crate) fn anchor_of(&self, id: u16) -> Option<(i32, i32)> {
        let ((left, top, width, height), _) =
            self.places.iter().find(|(_, place_id)| *place_id == id)?;
        Some((
            self.place[BAR].0 + left + width,
            self.place[BAR].1 + top + height,
        ))
    }

    /// The viewing toolbar is fixed at the bottom and the independent center remains accessible.
    pub(crate) fn set_viewing(&mut self, toolbar:Option<bool>, buttons:Vec<BarButton>) {
        self.watch_tools=toolbar;
        self.bar_drag = None;
        self.bar_dragging = false;
        self.last_near = Instant::now();
        self.button_widths=button_widths(&buttons);
        self.buttons=buttons;
        self.drawn=None;
        self.hover=None;
        self.pressed=None;
        self.places.clear();
    }

    pub(crate) fn tick(&mut self, pieces: &mut dyn Pieces) {
        let room = self.area.0 - 24;
        self.level = (0..2)
            .find(|&level| self.width_at(level) <= room)
            .unwrap_or(2);
        if self.watch_tools.is_some() {self.level=2;}
        let (bar_width, bar_height) = (self.width_at(self.level), 36);
        let (bar_left, bar_top) = self.bar_origin((bar_width, bar_height));
        if let Some((x, y)) = self.pointer {
            // Out: kept out while the pointer is on it (or drags it). Tucked: only the tab (and a little around it)
            // brings it out, where the bar was.
            let over_bar = self.bar_out
                && (bar_left..bar_left + bar_width).contains(&x)
                && (bar_top..bar_top + bar_height).contains(&y);
            let (tab_left, tab_top) = self.tab_origin();
            let reach_top = tab_top - TAB_TOP;
            let near_tab = (tab_left - TAB_REACH.0..tab_left + TAB_SIZE.0 + TAB_REACH.0)
                .contains(&x)
                && (reach_top..reach_top + TAB_REACH.1).contains(&y);
            if over_bar || near_tab || self.bar_dragging {
                self.last_near = Instant::now();
            }
        }
        self.bar_out = self.watch_tools.is_some() || self.keep_out || self.last_near.elapsed() < BAR_STAYS || self.bar_dragging;
        // A drag moves the bar's piece itself; drawn again at its place once it ends.
        let offset = if self.bar_dragging {
            self.drawn.map_or(self.bar_offset, |drawn| drawn.4)
        } else {
            self.bar_offset
        };
        let state = (self.bar_out, self.level, self.hover, self.area, offset);
        if self.drawn != Some(state) {
            self.drawn = Some(state);
            self.draw_bar(pieces);
            if self.card_on {
                self.draw_card(pieces);
            }
        }
    }

    /// The button at (x, y) in the bar.
    pub(crate) fn place_at(&self, x: i32, y: i32) -> Option<usize> {
        self.places
            .iter()
            .position(|((left, top, width, height), _)| {
                (*left..left + width).contains(&x) && (*top..top + height).contains(&y)
            })
    }

    /// The bar's width at `level`: 0 all of it, 1 without the buttons' labels, 2 without the name either.
    fn width_at(&self, level: usize) -> i32 {
        let name = if level < 2 {
            14 + self.name_width + 10 + CLOCK_WIDTH + 4
        } else {
            4
        };
        name + self.button_widths[level.min(1)].iter().sum::<i32>() + 8
    }

    fn draw_bar(&mut self, pieces: &mut dyn Pieces) {
        if let Some(on)=self.watch_tools {
            let width=text_width(tr("Control center"), 13.0)+42;
            let mut center=Canvas::new(width,30,INK);
            center.icon("\u{E713}",8,7,GOLD);
            center.text(tr("Control center"),30,15,13.0,TEXT);
            self.show(pieces,Which::Center,(self.area.0-width-8).max(0),5,center,8);
            if !on {self.hide(pieces,Which::Bar);self.hide(pieces,Which::Tip);return;}
        } else {self.hide(pieces,Which::Center);}

        if !self.bar_out {
            // The tab: a small gold-edged pill where the bar's top centre is (the top centre until it is dragged).
            let (width, height) = TAB_SIZE;
            let mut tab = Canvas::new(width, height, INK);
            tab.fill(16, height / 2 - 1, width - 32, 2, GOLD);
            self.places.clear();
            self.hover = None;
            let (left, top) = self.tab_origin();
            self.show(pieces, Which::Bar, left, top, tab, height / 2);
            self.hide(pieces, Which::Tip);
            return;
        }
        let (width, height) = (self.width_at(self.level), 36);
        let mut bar = Canvas::new(width, height, INK);
        let mut x = 4;
        if self.level < 2 {
            x = 14;
            bar.text(&self.name, x, height / 2, NAME_SIZE, TEXT);
            x += self.name_width + 10;
            // The delay's dot (its colour by the delay) and the session's time.
            let dot = match self.figures.delay_ms {
                Some(ms) if ms < 30.0 => GOOD,
                Some(ms) if ms < 80.0 => FAIR,
                Some(_) => POOR,
                None => MUTED,
            };
            bar.fill_round(x, height / 2 - 3, 7, 7, 3, dot);
            let elapsed = self.figures.elapsed.as_secs();
            let clock = format!(
                "{:02}:{:02}:{:02}",
                elapsed / 3600,
                elapsed / 60 % 60,
                elapsed % 60
            );
            bar.text(&clock, x + 12, height / 2, SMALL_SIZE, MUTED);
            x += CLOCK_WIDTH;
            bar.fill(x, height / 2 - 8, 1, 16, DIVIDER);
            x += 4;
        }
        let mut places = Vec::new();
        let widths = self.button_widths[self.level.min(1)].clone();
        for (index, (button, button_width)) in self.buttons.iter().zip(&widths).enumerate() {
            let place = (x, 4, *button_width, height - 8);
            let end = button.id == BAR_END;
            let hovered = self.hover == Some(index);
            let selected = self.watch_tools.is_some() && button.look == ButtonLook::On;
            if self.watch_tools.is_some() && matches!(index, 2 | 4 | 5) {
                bar.fill(x, height/2-7, 1, 14, DIVIDER);
            }
            if selected || end || hovered {
                let colour = match (end, hovered) {
                    (true, true) => END_HOVER,
                    (true, false) => END_RED,
                    _ if selected => GOLD,
                    _ => HOVER,
                };
                let inset = if self.watch_tools.is_some() {4} else {0};
                bar.fill_round(place.0+inset, place.1, place.2-2*inset, place.3, 14, colour);
            }
            let colour = if end { 0x00FF_FFFF } else { TEXT };
            let glyph_colour = if selected { INK } else if end { colour } else { button.glyph_colour(GOLD) };
            bar.icon(button.glyph, x + 12, height / 2 - 8, glyph_colour);
            let backing = if hovered { HOVER } else { INK };
            bar.look(button, x + 12, height / 2 - 8, glyph_colour, backing);
            if self.level == 0 && !button.label.is_empty() {
                bar.text(
                    &button.label,
                    x + 12 + 16 + 6,
                    height / 2,
                    LABEL_SIZE,
                    if button.look == ButtonLook::Plain { colour } else { glyph_colour },
                );
            }
            places.push((place, button.id));
            x += button_width;
        }
        // A gold hairline along the top, Queqiao's touch.
        bar.fill(14, 0, width - 28, 1, GOLD);
        let (left, top) = self.bar_origin((width, height));
        self.show(pieces, Which::Bar, left, top, bar, height / 2);
        // Without labels on the bar, the one under the pointer shows beneath it.
        let tip = self
            .hover
            .filter(|_| self.level > 0)
            .and_then(|index| Some((places.get(index)?.0, self.buttons.get(index)?.label.clone())))
            .filter(|(_, label)| !label.is_empty());
        self.places = places;
        match tip {
            Some((place, label)) => {
                let tip_width = text_width(&label, LABEL_SIZE) + 20;
                let tip_height = 26;
                let mut canvas = Canvas::new(tip_width, tip_height, INK);
                canvas.text(&label, 10, tip_height / 2, LABEL_SIZE, TEXT);
                let tip_left = left + place.0 + place.2 / 2 - tip_width / 2;
                // Beneath the bar; above it when the bar was dragged down to the window's bottom.
                let mut tip_top = top + height + 6;
                if tip_top + tip_height > self.area.1 {
                    tip_top = top - 6 - tip_height;
                }
                self.show(pieces, Which::Tip, tip_left, tip_top, canvas, 8);
            }
            None => self.hide(pieces, Which::Tip),
        }
    }

    /// The card's top left in the session window: where the person dragged it (or the bottom right), always inside.
    fn card_place(&self, size: (i32, i32)) -> (i32, i32) {
        let (x, y) = self
            .card_offset
            .unwrap_or((self.area.0 - size.0 - 12, self.area.1 - size.1 - 12));
        (
            x.min(self.area.0 - size.0).max(0),
            y.min(self.area.1 - size.1).max(0),
        )
    }

    /// The pointer pressed on the card at (x, y) in it, at `root` on the screen: on its close button, or a drag begins.
    pub(crate) fn card_press(&mut self, x: i32, y: i32, root: (i32, i32)) {
        if on_close(x, y) {
            self.close_pressed = true;
        } else {
            self.card_drag = Some((root, (self.place[CARD].0, self.place[CARD].1)));
        }
    }

    /// The pointer moved over the card (at (x, y) in it) or dragging it (at `root` on the screen).
    pub(crate) fn card_motion(
        &mut self,
        pieces: &mut dyn Pieces,
        x: i32,
        y: i32,
        root: (i32, i32),
    ) {
        if let Some((start, card)) = self.card_drag {
            self.card_offset = Some((card.0 + root.0 - start.0, card.1 + root.1 - start.1));
            let (left, top) = self.card_place(CARD_SIZE);
            pieces.move_to(Which::Card, left, top);
            self.place[CARD].0 = left;
            self.place[CARD].1 = top;
            self.card_offset = Some((left, top));
        } else if on_close(x, y) != self.close_hover {
            self.close_hover = !self.close_hover;
            self.draw_card(pieces);
        }
    }

    /// The pointer let go over the card at (x, y) in it: a click on its close button closes it.
    pub(crate) fn card_release(&mut self, pieces: &mut dyn Pieces, x: i32, y: i32) {
        self.card_drag = None;
        if std::mem::take(&mut self.close_pressed) && on_close(x, y) {
            self.close_hover = false;
            self.card_on = false;
            self.card_closed = true;
            self.hide(pieces, Which::Card);
        }
    }

    fn draw_card(&mut self, pieces: &mut dyn Pieces) {
        let (width, height) = CARD_SIZE;
        let mut card = Canvas::new(width, height, INK);
        let pad = 12;
        let figures = &self.figures;
        // The path and the delay, coloured by how good it is.
        let (dot, delay) = match figures.delay_ms {
            Some(ms) if ms < 30.0 => (GOOD, format!("{ms:.0} ms")),
            Some(ms) if ms < 80.0 => (FAIR, format!("{ms:.0} ms")),
            Some(ms) => (POOR, format!("{ms:.0} ms")),
            None => (MUTED, "- ms".to_string()),
        };
        card.fill_round(pad, 14, 8, 8, 4, dot);
        let path = if figures.relayed {
            tr("Relayed")
        } else {
            tr("Direct")
        };
        // With how the packets travel: "Relayed · TCP", "Direct · UDP".
        let path = if figures.transport.is_empty() {
            path.to_string()
        } else {
            format!("{path} · {}", figures.transport)
        };
        card.text(&path, pad + 14, 18, NAME_SIZE, TEXT);
        card.text_right(&delay, width - pad - 24, 18, NAME_SIZE, dot);
        let elapsed = figures.elapsed.as_secs();
        let dash = |value: &str| {
            if value.is_empty() {
                "-".to_string()
            } else {
                value.to_string()
            }
        };
        let rows = [
            (tr("Frame rate"), format!("{:.0} fps", figures.fps)),
            (tr("Data"), dash(&figures.rate)),
            (tr("Encoding"), dash(&figures.encoding)),
            (tr("Decoding"), dash(&figures.decoding)),
            (
                tr("Picture"),
                if figures.picture.0 > 0 {
                    format!("{} × {}", figures.picture.0, figures.picture.1)
                } else {
                    "-".to_string()
                },
            ),
            (
                tr("Time"),
                format!(
                    "{:02}:{:02}:{:02}",
                    elapsed / 3600,
                    elapsed / 60 % 60,
                    elapsed % 60
                ),
            ),
            // Which relay the session goes through (the user, 2026-11-26).
            (tr("Relay"), dash(&figures.relay)),
        ];
        for (index, (label, value)) in rows.iter().enumerate() {
            let middle = 42 + index as i32 * 20;
            card.text(label, pad, middle, SMALL_SIZE, MUTED);
            card.text_right(value, width - pad, middle, LABEL_SIZE, TEXT);
        }
        // The delay's recent course, as bars (taller is slower).
        let (graph_top, graph_height) = (180, 24);
        let delays: Vec<f64> = figures
            .delays
            .iter()
            .rev()
            .take(40)
            .rev()
            .copied()
            .collect();
        if !delays.is_empty() {
            let top_value = delays.iter().copied().fold(20.0_f64, f64::max);
            let step = (width - 2 * pad) / 40;
            for (index, value) in delays.iter().enumerate() {
                let bar = ((value / top_value) * f64::from(graph_height)).max(1.0) as i32;
                let colour = if *value < 30.0 {
                    GOOD
                } else if *value < 80.0 {
                    FAIR
                } else {
                    POOR
                };
                card.fill(
                    pad + index as i32 * step,
                    graph_top + graph_height - bar,
                    (step - 1).max(1),
                    bar,
                    colour,
                );
            }
        }
        card.fill(14, 0, width - 28, 1, GOLD);
        // The close button: a cross at the top right.
        let (cx, cy) = (
            (CLOSE.0 + CLOSE.2 / 2) as f32,
            (CLOSE.1 + CLOSE.3 / 2) as f32,
        );
        if self.close_hover {
            card.fill_round(CLOSE.0, CLOSE.1, CLOSE.2, CLOSE.3, 6, HOVER);
        }
        let colour = if self.close_hover { TEXT } else { MUTED };
        card.line((cx - 4.5, cy - 4.5), (cx + 4.5, cy + 4.5), 1.4, colour);
        card.line((cx + 4.5, cy - 4.5), (cx - 4.5, cy + 4.5), 1.4, colour);
        let (left, top) = self.card_place((width, height));
        self.show(pieces, Which::Card, left, top, card, 8);
    }
}

/// What the bar is drawn with: out or tucked, its level, the button under the pointer, the window's size.
type Drawn = (bool, usize, Option<usize>, (i32, i32), Option<(u16, u16)>);

#[cfg(test)]
mod tests {
    use super::*;

    /// The system's windows as calls written down.
    #[derive(Default)]
    struct Recorded {
        placed: Vec<(Which, (i32, i32, i32, i32))>,
        drawn: Vec<(Which, i32, i32)>,
        hidden: Vec<Which>,
        moved: Vec<(Which, i32, i32)>,
        sent: std::cell::RefCell<Vec<u16>>,
    }

    impl Pieces for Recorded {
        fn place(&mut self, which: Which, place: (i32, i32, i32, i32), _radius: i32) {
            self.placed.push((which, place));
        }
        fn draw(&mut self, which: Which, canvas: Canvas) {
            self.drawn.push((which, canvas.width, canvas.height));
        }
        fn hide(&mut self, which: Which) {
            self.hidden.push(which);
        }
        fn move_to(&mut self, which: Which, x: i32, y: i32) {
            self.moved.push((which, x, y));
        }
        fn send(&self, id: u16) {
            self.sent.borrow_mut().push(id);
        }
    }

    fn bar() -> Bar {
        let buttons = vec![
            BarButton {
                glyph: "\u{E740}",
                label: "Full screen".into(),
                id: 7,
                ..Default::default()
            },
            BarButton {
                glyph: "\u{E711}",
                label: "End".into(),
                id: BAR_END,
                ..Default::default()
            },
        ];
        Bar::new("that PC", buttons, (1600, 900))
    }

    #[test]
    fn viewing_tools_can_hide_independently_of_the_center() {
        let (mut bar, mut pieces) = (bar(), Recorded::default());
        let buttons = bar.buttons.clone();
        bar.set_viewing(Some(true), buttons.clone());
        bar.tick(&mut pieces);
        let (shown, (x, y, w, h)) = bar.piece(Which::Bar);
        assert!(shown && x == (1600-w)/2 && y+h == 900-12);
        let (shown, (cx, cy, cw, _)) = bar.piece(Which::Center);
        assert!(shown && cx+cw == 1600-8 && cy == 5);
        bar.set_viewing(Some(false), buttons.clone());
        bar.tick(&mut pieces);
        assert!(!bar.piece(Which::Bar).0 && bar.piece(Which::Center).0);
        assert!(bar.places.is_empty());
        bar.set_viewing(None, buttons);
        bar.tick(&mut pieces);
        assert!(!bar.piece(Which::Center).0 && bar.piece(Which::Bar).0);
        assert_eq!(bar.piece(Which::Bar).1.1, 8);
    }

    #[test]
    fn the_bar_shows_centred_and_its_buttons_send() {
        let (mut bar, mut pieces) = (bar(), Recorded::default());
        bar.tick(&mut pieces);
        let (shown, (x, y, width, height)) = bar.piece(Which::Bar);
        assert!(shown && bar.bar_out());
        assert_eq!((x, y, height), ((1600 - width) / 2, 8, 36));
        assert_eq!(pieces.placed, vec![(Which::Bar, (x, y, width, height))]);
        // Nothing changed: nothing drawn again.
        bar.tick(&mut pieces);
        assert_eq!(pieces.drawn.len(), 1);
        // A click on a button (pressed and let go on it) sends its id; the test's click too.
        let ((left, top, _, _), id) = bar.places[0];
        bar.bar_press(left + 2, top + 2, (500, 300));
        // A slip of the hand within the drag distance is still a click.
        bar.bar_motion(&mut pieces, left + 4, top + 3, (502, 301));
        bar.bar_release(&mut pieces, left + 4, top + 3);
        assert!(bar.click_for_test(&pieces, BAR_END));
        assert!(!bar.click_for_test(&pieces, 99));
        assert_eq!(*pieces.sent.borrow(), vec![id, BAR_END]);
    }

    /// The microphone's button: a new label and look draw the bar again (its width follows the label); the same again
    /// changes nothing; each look draws its icon its own way.
    #[test]
    fn a_switch_button_changes_its_label_and_look() {
        let buttons = vec![
            BarButton {
                glyph: "\u{E720}",
                label: "Microphone off".into(),
                id: 9,
                look: ButtonLook::Off,
            },
            BarButton {
                glyph: "\u{E711}",
                label: "End".into(),
                id: BAR_END,
                ..Default::default()
            },
        ];
        let (mut bar, mut pieces) = (
            Bar::new("that PC", buttons, (1600, 900)),
            Recorded::default(),
        );
        bar.tick(&mut pieces);
        let width_off = bar.piece(Which::Bar).1.2;
        assert!(bar.set_button(9, "Microphone on, a program listens", ButtonLook::InUse));
        assert!(!bar.set_button(9, "Microphone on, a program listens", ButtonLook::InUse));
        assert!(!bar.set_button(99, "nothing", ButtonLook::On));
        bar.tick(&mut pieces);
        assert_eq!(pieces.drawn.len(), 2);
        assert!(bar.piece(Which::Bar).1.2 > width_off);
        assert_eq!(
            bar.button(9),
            Some((
                "Microphone on, a program listens".to_string(),
                ButtonLook::InUse
            ))
        );
        let drawn = |look: ButtonLook| {
            let mut canvas = Canvas::new(20, 20, INK);
            canvas.icon("\u{E720}", 2, 2, GOLD);
            let button = BarButton { glyph: "\u{E720}", look, ..Default::default() };
            canvas.look(&button, 2, 2, GOLD, INK);
            canvas.pixels
        };
        let plain = drawn(ButtonLook::On);
        assert_ne!(
            plain,
            Canvas::new(20, 20, INK).pixels,
            "no microphone drawn"
        );
        let muted = drawn(ButtonLook::Off);
        for i in 3..=16 {
            assert_eq!(muted[i * 20 + i], GOLD, "missing slash at {i}");
        }
        assert_ne!(muted[3 * 20 + 3], plain[3 * 20 + 3]);
        assert_ne!(drawn(ButtonLook::InUse), plain);
        assert_eq!(drawn(ButtonLook::Plain), plain);
    }

    #[test]
    fn the_bar_is_dragged_anywhere_inside_and_tucks_where_it_is() {
        let (mut bar, mut pieces) = (bar(), Recorded::default());
        bar.tick(&mut pieces);
        let (_, (x, y, width, height)) = bar.piece(Which::Bar);
        // Pressed on a button and moved past the drag distance: the bar follows, and the button clicks nothing.
        let ((left, top, _, _), _) = bar.places[1];
        bar.bar_press(left + 2, top + 2, (700, 20));
        bar.bar_motion(&mut pieces, left + 2, top + 2, (700 - 300, 20 + 400));
        assert_eq!(pieces.moved.last(), Some(&(Which::Bar, x - 300, y + 400)));
        bar.tick(&mut pieces);
        assert!(bar.bar_out(), "out while dragged");
        bar.bar_release(&mut pieces, left + 2, top + 2);
        assert!(pieces.sent.borrow().is_empty(), "a drag is no click");
        bar.tick(&mut pieces);
        assert_eq!(bar.piece(Which::Bar).1, (x - 300, y + 400, width, height));
        let place = bar.bar_place().expect("kept");
        // Far out at the bottom right: at the window's edges, never past them.
        assert!(bar.drag_bar_for_test(&mut pieces, 9000, 9000));
        assert_eq!(
            bar.piece(Which::Bar).1,
            (1600 - width, 900 - height, width, height)
        );
        // Tucked, the tab is where the bar's top centre is, and only there brings it out.
        if let Some(at) = Instant::now().checked_sub(BAR_STAYS * 2) {
            bar.last_near = at;
        }
        bar.pointer = Some((800, 10));
        bar.tick(&mut pieces);
        assert!(!bar.bar_out(), "the top centre no longer brings it out");
        let (_, (tab_x, tab_y, tab_width, _)) = bar.piece(Which::Bar);
        assert_eq!(
            (tab_x, tab_y, tab_width),
            (
                1600 - width + (width - TAB_SIZE.0) / 2,
                900 - height - 4,
                TAB_SIZE.0
            )
        );
        bar.point_at_top_for_test();
        bar.tick(&mut pieces);
        assert!(bar.bar_out());
        // The next session puts it back where it was left; a smaller window keeps it in the same part, inside.
        let mut next = Bar::new("that PC", bar.buttons.clone(), (1600, 900));
        next.set_bar_place(Some(place));
        next.tick(&mut pieces);
        assert_eq!(next.piece(Which::Bar).1, (x - 300, y + 400, width, height));
        next.resized(800, 600);
        next.tick(&mut pieces);
        let (_, (x2, y2, width2, height2)) = next.piece(Which::Bar);
        assert!(x2 >= 0 && y2 >= 0 && x2 + width2 <= 800 && y2 + height2 <= 600);
    }

    #[test]
    fn the_card_stays_inside_and_closes_with_its_button() {
        let (mut bar, mut pieces) = (bar(), Recorded::default());
        bar.tick(&mut pieces);
        bar.set_card(&mut pieces, true);
        let (shown, (x, y, width, height)) = bar.piece(Which::Card);
        assert!(shown);
        assert_eq!((x + width, y + height), (1600 - 12, 900 - 12));
        assert!(bar.drag_card_for_test(&mut pieces, -5000, -5000));
        assert_eq!(bar.piece(Which::Card).1.0, 0);
        assert_eq!(pieces.moved.last(), Some(&(Which::Card, 0, 0)));
        bar.close_card_for_test(&mut pieces);
        assert!(!bar.card_shown() && bar.take_card_closed());
        assert_eq!(pieces.hidden.last(), Some(&Which::Card));
    }

    /// Tucked away, the bar comes out only for the pointer on its tab (or just beside it): not for the pointer
    /// anywhere else along the top of the picture (the user's report, 2026-12-02).
    #[test]
    fn only_the_tab_brings_the_bar_out() {
        let (mut bar, mut pieces) = (bar(), Recorded::default());
        let long_ago = |bar: &mut Bar| {
            if let Some(at) = Instant::now().checked_sub(BAR_STAYS * 2) {
                bar.last_near = at;
            }
        };
        long_ago(&mut bar);
        bar.pointer = Some((800, 500));
        bar.tick(&mut pieces);
        assert!(!bar.bar_out());
        for (x, y) in [
            (10, 2),
            (800 + 200, 20),
            (800 - 60, 4),
            (800, 30),
            (1590, 0),
        ] {
            bar.pointer = Some((x, y));
            bar.tick(&mut pieces);
            assert!(!bar.bar_out(), "came out at {x},{y}");
        }
        bar.point_at_top_for_test();
        bar.tick(&mut pieces);
        assert!(bar.bar_out());
        // Out, it stays while the pointer is on it, wherever on the bar.
        let (_, (x, y, width, _)) = bar.piece(Which::Bar);
        long_ago(&mut bar);
        bar.pointer = Some((x + width - 4, y + 20));
        bar.tick(&mut pieces);
        assert!(bar.bar_out());
        // Just beside the tab counts too.
        long_ago(&mut bar);
        bar.pointer = Some((800, 500));
        bar.tick(&mut pieces);
        assert!(!bar.bar_out());
        bar.pointer = Some((800 + TAB_SIZE.0 / 2 + TAB_REACH.0 - 1, TAB_REACH.1 - 1));
        bar.tick(&mut pieces);
        assert!(bar.bar_out());
    }

    #[test]
    fn a_narrow_window_drops_the_labels_then_the_name() {
        let (mut bar, mut pieces) = (bar(), Recorded::default());
        bar.tick(&mut pieces);
        let wide = bar.piece(Which::Bar).1.2;
        bar.resized(wide - 10, 600);
        bar.tick(&mut pieces);
        assert_eq!(bar.level, 1);
        let narrower = bar.piece(Which::Bar).1.2;
        assert!(narrower < wide);
        bar.resized(60, 600);
        bar.tick(&mut pieces);
        assert_eq!(bar.level, 2);
    }
}
