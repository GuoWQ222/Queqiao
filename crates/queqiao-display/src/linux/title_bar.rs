//! The session window's own title bar on Linux (X11; Windows draws the same bar, title_bar.rs; the user asked for it on
//! Linux too, 2026-12-03): the other PC's name, a tab for each of its screens (the one shown marked; a virtual screen
//! added beside its own has a close button that takes it away again), "+" that adds one, the control center, and the
//! window's buttons. The window manager's own title bar and frame go (_MOTIF_WM_HINTS), so the window has one title
//! bar, as on Windows.
//!
//! This is the bar's state, layout and picture, drawn on the CPU as the floating bar is (session_bar.rs); the window
//! (window.rs) shows it in a child window at its top, above the picture, and passes it the pointer. Where the bar shows
//! nothing the window is dragged (the window manager moves it, _NET_WM_MOVERESIZE) and a double click maximises it. In
//! full screen there is no bar, and Queqiao's floating bar shows instead (only then).
//!
//! A tab dragged off the bar (up or down, or out at a side) becomes a window of its own showing that screen, which goes
//! on following the pointer until the button is let go (`tear_off`; the session makes the window). Such a window's bar
//! (`TitleBar::new(true)`) has its one tab, which drags the window, and no "+" or control center; at the top right,
//! where the close button is, a button that puts the screen back into the session window as a tab (closing the window
//! does the same). Dragged onto the session window's bar it goes back too: the bar shows where (`set_drop_hint`).

use queqiao_core::text::tr;

use crate::model::{ScreenTab, TabKind};
use crate::session_bar::{Canvas, text_width};

/// The bar's height in pixels (X11 draws Queqiao's windows at 96 dpi).
pub(super) const HEIGHT: i32 = 36;
/// How far past the bar a pressed tab is dragged before it comes off as a window of its own.
const TEAR_OFF: i32 = 24;
/// The window's buttons' width.
const BUTTON: i32 = 46;
const TEXT_SIZE: f32 = 13.0;
const NAME_SIZE: f32 = 13.5;
// Colours, 0x00RRGGBB, as Windows' bar: Queqiao's night ink and gold.
const INK: u32 = 0x0014_1A3B;
const GOLD: u32 = 0x00E3_B45A;
const TEXT: u32 = 0x00EE_F0FA;
const MUTED: u32 = 0x00A9_B1D6;
const DIM: u32 = 0x0070_789E;
const HOVER: u32 = 0x0026_3169;
const PRESSED: u32 = 0x0031_3D80;
const SHOWN_TAB: u32 = 0x0024_2D66;
const DIVIDER: u32 = 0x003A_4370;
const CLOSE_RED: u32 = 0x00C4_2B1C;
const CLOSE_RED_PRESSED: u32 = 0x009B_2216;

/// A part of the bar the pointer can act on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Part {
    /// That PC's screen `n`'s tab.
    Tab(usize),
    /// The close button of an added screen's tab.
    CloseTab(usize),
    Add,
    ControlCenter,
    Minimize,
    Maximize,
    Close,
    /// A screen's own window: back into the session window (where the close button is in the session window).
    Merge,
}

/// A place in the bar: left and top in it, right and bottom past it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Place {
    pub(super) left: i32,
    pub(super) top: i32,
    pub(super) right: i32,
    pub(super) bottom: i32,
}

impl Place {
    fn new(left: i32, top: i32, right: i32, bottom: i32) -> Place {
        Place {
            left,
            top,
            right,
            bottom,
        }
    }

    fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.left && x < self.right && y >= self.top && y < self.bottom
    }

    fn width(&self) -> i32 {
        self.right - self.left
    }

    fn middle(&self) -> (i32, i32) {
        ((self.left + self.right) / 2, (self.top + self.bottom) / 2)
    }
}

/// The bar laid out: each part's place, and where the icon, the name and the rest go.
#[derive(Clone)]
struct Placed {
    parts: Vec<(Part, Place)>,
    icon: Place,
    name: Place,
    divider: Option<Place>,
    /// Where a screen's own window would go back as a tab (`set_drop_hint`).
    drop: Place,
    /// The free room after the tabs and "+" (a notice goes there).
    free: Place,
}

/// The bar of a window `width` wide, as Windows' bar lays it out (title_bar.rs `place`).
fn place(width: i32, name: &str, tabs: &[ScreenTab], can_add: bool, detached: bool) -> Placed {
    let h = HEIGHT;
    let mut parts = Vec::new();
    // The window's buttons, from the right (a screen's own window: back into the session window, not closed).
    let last = if detached { Part::Merge } else { Part::Close };
    for (index, part) in [last, Part::Maximize, Part::Minimize]
        .into_iter()
        .enumerate()
    {
        let right = width - BUTTON * index as i32;
        parts.push((part, Place::new(right - BUTTON, 0, right, h)));
    }
    let buttons_left = width - BUTTON * 3;
    // The control center: its gear and name (none in a screen's own window).
    let center = if detached {
        Place::new(buttons_left, 4, buttons_left, h - 4)
    } else {
        let center_width = 12 + 16 + 6 + 12 + text_width(tr("Control center"), TEXT_SIZE);
        let center = Place::new(buttons_left - 6 - center_width, 4, buttons_left - 6, h - 4);
        parts.push((Part::ControlCenter, center));
        center
    };
    // The icon and the other PC's name.
    let icon = Place::new(12, (h - 16) / 2, 28, (h - 16) / 2 + 16);
    let name_left = icon.right + 8;
    let name_width = text_width(name, NAME_SIZE).min(200);
    let name_place = Place::new(name_left, 0, name_left + name_width, h);
    let mut x = name_place.right + 12;
    let divider = (!tabs.is_empty()).then(|| {
        let line = Place::new(x, (h - 16) / 2, x + 1, (h + 16) / 2);
        x += 1 + 8;
        line
    });
    // The tabs, as wide as their names need (at most 220), narrower when the bar has no room; "+" after them; at
    // least 48 of free room left to drag the window by.
    let add_width = if can_add { 32 } else { 0 };
    let room = (center.left - 48 - add_width - x).max(0);
    let natural: Vec<i32> = tabs
        .iter()
        .map(|tab| {
            let close = if tab.kind == TabKind::Added {
                8 + 16
            } else {
                0
            };
            (12 + 16 + 8 + 12 + text_width(&tab.label, TEXT_SIZE) + close).min(220)
        })
        .collect();
    let total: i32 = natural.iter().sum();
    let narrow = (!tabs.is_empty() && total > room).then(|| (room / tabs.len() as i32).max(48));
    let tab_top = 6;
    for (index, (tab, natural)) in tabs.iter().zip(&natural).enumerate() {
        let tab_width = narrow.map_or(*natural, |narrow| narrow.min(*natural));
        let place = Place::new(x, tab_top, x + tab_width, h);
        if place.right > center.left - 8 {
            break;
        }
        parts.push((Part::Tab(index), place));
        if tab.kind == TabKind::Added && tab_width >= 72 && !detached {
            let size = 18;
            let right = place.right - 8;
            let middle = place.middle().1;
            parts.push((
                Part::CloseTab(index),
                Place::new(
                    right - size,
                    middle - size / 2,
                    right,
                    middle - size / 2 + size,
                ),
            ));
        }
        x = place.right + 2;
    }
    if can_add && !detached && x + 28 <= center.left - 8 {
        let size = 28;
        let top = (h - size) / 2 + 2;
        parts.push((Part::Add, Place::new(x + 4, top, x + 4 + size, top + size)));
        x += 4 + 28;
    }
    Placed {
        parts,
        icon,
        name: name_place,
        divider,
        drop: Place::new(x + 4, tab_top, (x + 4 + 120).min(center.left - 8), h),
        free: Place::new(x + 16, 0, center.left - 16, h),
    }
}

/// `text` cut short with "..." to fit `width` pixels.
fn fit(text: &str, size: f32, width: i32) -> String {
    if text_width(text, size) <= width {
        return text.to_string();
    }
    let mut chars: Vec<char> = text.chars().collect();
    while !chars.is_empty() {
        chars.pop();
        let cut: String = chars.iter().collect::<String>().trim_end().to_string() + "...";
        if text_width(&cut, size) <= width {
            return cut;
        }
    }
    String::new()
}

/// What a press of the left button on the bar began.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Press {
    /// One of its parts: clicked when the button is let go over it again.
    Part(Part),
    /// The window dragged by its bar (the free room; a screen's own window: its tab too), or a double click there.
    Caption,
}

/// The bar of one window.
pub(super) struct TitleBar {
    width: i32,
    name: String,
    tabs: Vec<ScreenTab>,
    current: usize,
    can_add: bool,
    hover: Option<Part>,
    pressed: Option<Part>,
    /// A notice for a few seconds (the session's), in the bar's free room.
    notice: Option<String>,
    /// The bar of a screen's own window (a tab dragged off the session window's).
    detached: bool,
    /// The tabs may be dragged off (the session window, while another screen may be shown at once).
    can_detach: bool,
    /// A screen's own window is dragged over this bar: let go there, it comes back as a tab.
    drop_hint: bool,
    /// The window has the keyboard (its name and buttons brighter).
    active: bool,
    maximized: bool,
    /// The layout for the bar as it is (made again when the width or the tabs change).
    placed: Option<Placed>,
    /// The program's icon, 16 x 16 RGBA.
    icon: Option<Vec<u8>>,
}

impl TitleBar {
    pub(super) fn new(detached: bool) -> TitleBar {
        TitleBar {
            width: 1,
            name: String::new(),
            tabs: Vec::new(),
            current: 0,
            can_add: false,
            hover: None,
            pressed: None,
            notice: None,
            detached,
            can_detach: false,
            drop_hint: false,
            active: false,
            maximized: false,
            placed: None,
            icon: icon_16(),
        }
    }

    fn placed(&mut self) -> &Placed {
        let (width, detached) = (self.width, self.detached);
        let (name, tabs, can_add) = (&self.name, &self.tabs, self.can_add);
        self.placed
            .get_or_insert_with(|| place(width, name, tabs, can_add, detached))
    }

    /// The window is `width` wide: true when the bar is to be drawn again.
    pub(super) fn set_width(&mut self, width: i32) -> bool {
        let width = width.max(1);
        if width == self.width {
            return false;
        }
        self.width = width;
        self.placed = None;
        true
    }

    /// What the bar shows: the other PC's name, its screens' tabs (`current` shown) and whether "+" is offered. True:
    /// to be drawn again.
    pub(super) fn set_tabs(
        &mut self,
        name: &str,
        tabs: &[ScreenTab],
        current: usize,
        can_add: bool,
    ) -> bool {
        let changed = self.name != name
            || self.tabs != tabs
            || self.current != current
            || self.can_add != can_add;
        if changed {
            self.name = name.to_string();
            self.tabs = tabs.to_vec();
            self.current = current;
            self.can_add = can_add;
            self.hover = None;
            self.pressed = None;
            self.placed = None;
        }
        changed
    }

    /// The tabs as shown, the one shown and whether "+" is offered.
    pub(super) fn tabs(&self) -> (Vec<ScreenTab>, usize, bool) {
        (self.tabs.clone(), self.current, self.can_add)
    }

    pub(super) fn detached(&self) -> bool {
        self.detached
    }

    /// A notice in the free room (None: none): true when it changed.
    pub(super) fn set_notice(&mut self, text: Option<&str>) -> bool {
        let changed = self.notice.as_deref() != text;
        self.notice = text.map(str::to_string);
        changed
    }

    /// Whether the tabs may be dragged off the bar.
    pub(super) fn set_detach(&mut self, on: bool) {
        self.can_detach = on;
    }

    /// A screen's own window over the bar (or not): true when it changed.
    pub(super) fn set_drop_hint(&mut self, on: bool) -> bool {
        std::mem::replace(&mut self.drop_hint, on) != on
    }

    /// The window has the keyboard (or not): true when it changed.
    pub(super) fn set_active(&mut self, on: bool) -> bool {
        std::mem::replace(&mut self.active, on) != on
    }

    /// The window is maximised (or not): its button shows "restore" (true when it changed).
    pub(super) fn set_maximized(&mut self, on: bool) -> bool {
        std::mem::replace(&mut self.maximized, on) != on
    }

    /// The part under (x, y), in the bar.
    pub(super) fn part_at(&mut self, x: i32, y: i32) -> Option<Part> {
        if !(0..HEIGHT).contains(&y) {
            return None;
        }
        let parts = &self.placed().parts;
        // Close buttons lie inside their tabs: looked at first.
        parts
            .iter()
            .filter(|(part, _)| matches!(part, Part::CloseTab(_)))
            .chain(
                parts
                    .iter()
                    .filter(|(part, _)| !matches!(part, Part::CloseTab(_))),
            )
            .find(|(_, place)| place.contains(x, y))
            .map(|(part, _)| *part)
    }

    /// A part's place in the bar.
    pub(super) fn part_place(&mut self, part: Part) -> Option<Place> {
        self.placed()
            .parts
            .iter()
            .find(|(found, _)| *found == part)
            .map(|(_, place)| *place)
    }

    /// A press of the bar's goes on (the pointer is the bar's until it is let go).
    pub(super) fn pressing(&self) -> bool {
        self.pressed.is_some()
    }

    /// The pointer at (x, y) in the bar: the part under it lights up (while one is pressed, only that one). True: to be
    /// drawn again.
    pub(super) fn pointer_at(&mut self, x: i32, y: i32) -> bool {
        let part = self.part_at(x, y);
        std::mem::replace(&mut self.hover, part) != part
    }

    /// The pointer left the bar (no press going on): true when to be drawn again.
    pub(super) fn leave(&mut self) -> bool {
        self.pressed.is_none() && self.hover.take().is_some()
    }

    /// The left button down at (x, y) in the bar.
    pub(super) fn press(&mut self, x: i32, y: i32) -> Press {
        match self.part_at(x, y) {
            // A screen's own window: its one tab is where it is dragged by (as a browser's).
            Some(Part::Tab(_)) if self.detached => Press::Caption,
            Some(part) => {
                self.pressed = Some(part);
                self.hover = Some(part);
                Press::Part(part)
            }
            None => Press::Caption,
        }
    }

    /// The left button up at (x, y): None when no press of a part went on; Some(the part clicked) otherwise (Some(None):
    /// let go elsewhere).
    pub(super) fn release(&mut self, x: i32, y: i32) -> Option<Option<Part>> {
        let pressed = self.pressed.take()?;
        let at = self.part_at(x, y);
        self.hover = at;
        Some((at == Some(pressed)).then_some(pressed))
    }

    /// The pointer at (x, y) (in the bar's coordinates, maybe outside it) while a tab is pressed: dragged far enough off
    /// the bar, the tab comes off (the press ends): the screen it shows. None: not (yet), or not allowed.
    pub(super) fn tear_off(&mut self, x: i32, y: i32) -> Option<u8> {
        let off = !(-TEAR_OFF..HEIGHT + TEAR_OFF).contains(&y)
            || !(-TEAR_OFF..self.width + TEAR_OFF).contains(&x);
        if !off || !self.can_detach || self.detached {
            return None;
        }
        let Some(Part::Tab(index)) = self.pressed else {
            return None;
        };
        let screen = self.tabs.get(index)?.screen;
        self.pressed = None;
        self.hover = None;
        Some(screen)
    }

    /// The bar's picture.
    pub(super) fn paint(&mut self) -> Canvas {
        let placed = self.placed().clone();
        let (width, h) = (self.width, HEIGHT);
        let mut canvas = Canvas::new(width, h, INK);
        let active = self.active;
        // The icon and the name.
        if let Some(icon) = &self.icon {
            for row in 0..16 {
                for column in 0..16 {
                    let at = (row * 16 + column) as usize * 4;
                    let colour = (u32::from(icon[at]) << 16)
                        | (u32::from(icon[at + 1]) << 8)
                        | u32::from(icon[at + 2]);
                    canvas.blend(
                        placed.icon.left + column,
                        placed.icon.top + row,
                        colour,
                        f32::from(icon[at + 3]) / 255.0,
                    );
                }
            }
        }
        canvas.text(
            &fit(&self.name, NAME_SIZE, placed.name.width()),
            placed.name.left,
            h / 2,
            NAME_SIZE,
            if active { TEXT } else { MUTED },
        );
        if let Some(divider) = placed.divider {
            canvas.fill(
                divider.left,
                divider.top,
                1,
                divider.bottom - divider.top,
                DIVIDER,
            );
        }
        // Where a screen's own window dragged over the bar goes back: a tab's outline in gold.
        if self.drop_hint && placed.drop.width() >= 32 {
            let drop = placed.drop;
            canvas.fill_round(drop.left, drop.top, drop.width(), h - drop.top + 8, 8, GOLD);
            canvas.fill_round(
                drop.left + 2,
                drop.top + 2,
                drop.width() - 4,
                h - drop.top + 8,
                6,
                HOVER,
            );
        }
        // A notice in the free room (cut short with "..." where it does not fit).
        if let Some(notice) = self.notice.as_deref()
            && !self.drop_hint
            && placed.free.width() >= 60
        {
            canvas.text(
                &fit(notice, TEXT_SIZE, placed.free.width()),
                placed.free.left,
                h / 2,
                TEXT_SIZE,
                GOLD,
            );
        }
        let (hover, pressed) = (self.hover, self.pressed);
        let hot = |part: Part| {
            if pressed == Some(part) && hover == Some(part) {
                Some(true)
            } else if hover == Some(part) && pressed.is_none() {
                Some(false)
            } else {
                None
            }
        };
        for (part, place) in &placed.parts {
            let (cx, cy) = place.middle();
            match *part {
                Part::Tab(index) => {
                    let Some(tab) = self.tabs.get(index) else {
                        continue;
                    };
                    let is_current = index == self.current;
                    let background = if is_current {
                        Some(SHOWN_TAB)
                    } else {
                        hot(*part).map(|pressed| if pressed { PRESSED } else { HOVER })
                    };
                    // Rounded at the top, square where it meets the picture.
                    if let Some(colour) = background {
                        canvas.fill_round(
                            place.left,
                            place.top,
                            place.width(),
                            h - place.top + 8,
                            8,
                            colour,
                        );
                    }
                    if is_current {
                        canvas.fill(
                            place.left + 10,
                            place.bottom - 2,
                            place.width() - 20,
                            2,
                            GOLD,
                        );
                    }
                    let colour = if is_current {
                        TEXT
                    } else if active {
                        MUTED
                    } else {
                        DIM
                    };
                    let icon_left = place.left + 12;
                    screen_icon(
                        &mut canvas,
                        tab.kind,
                        icon_left,
                        cy - 7,
                        if is_current { GOLD } else { colour },
                    );
                    let close_room = placed
                        .parts
                        .iter()
                        .find(|(other, _)| *other == Part::CloseTab(index))
                        .map_or(12, |(_, close)| place.right - close.left + 6);
                    let label_left = icon_left + 16 + 8;
                    let room = place.right - close_room - label_left;
                    if room > 0 {
                        canvas.text(
                            &fit(&tab.label, TEXT_SIZE, room),
                            label_left,
                            cy,
                            TEXT_SIZE,
                            colour,
                        );
                    }
                }
                Part::CloseTab(_) => {
                    if let Some(pressed) = hot(*part) {
                        canvas.fill_round(
                            place.left,
                            place.top,
                            place.width(),
                            place.bottom - place.top,
                            4,
                            if pressed { PRESSED } else { HOVER },
                        );
                    }
                    let colour = if hot(*part).is_some() { TEXT } else { MUTED };
                    cross(&mut canvas, cx, cy, 3.5, colour);
                }
                Part::Add => {
                    if let Some(pressed) = hot(*part) {
                        canvas.fill_round(
                            place.left,
                            place.top,
                            place.width(),
                            place.bottom - place.top,
                            6,
                            if pressed { PRESSED } else { HOVER },
                        );
                    }
                    let colour = if hot(*part).is_some() { TEXT } else { MUTED };
                    let (x, y) = (cx as f32 + 0.5, cy as f32 + 0.5);
                    canvas.line((x - 6.0, y), (x + 6.0, y), 1.2, colour);
                    canvas.line((x, y - 6.0), (x, y + 6.0), 1.2, colour);
                }
                Part::ControlCenter => {
                    if let Some(pressed) = hot(*part) {
                        canvas.fill_round(
                            place.left,
                            place.top,
                            place.width(),
                            place.bottom - place.top,
                            6,
                            if pressed { PRESSED } else { HOVER },
                        );
                    }
                    let colour = if hot(*part).is_some() || active {
                        TEXT
                    } else {
                        MUTED
                    };
                    canvas.icon("\u{E713}", place.left + 12, cy - 8, colour);
                    canvas.text(
                        tr("Control center"),
                        place.left + 12 + 16 + 6,
                        cy,
                        TEXT_SIZE,
                        colour,
                    );
                }
                Part::Minimize | Part::Maximize | Part::Close | Part::Merge => {
                    let red = *part == Part::Close;
                    if let Some(pressed) = hot(*part) {
                        let colour = match (red, pressed) {
                            (true, true) => CLOSE_RED_PRESSED,
                            (true, false) => CLOSE_RED,
                            (false, true) => PRESSED,
                            (false, false) => HOVER,
                        };
                        canvas.fill(place.left, place.top, place.width(), h, colour);
                    }
                    let colour = if hot(*part).is_some() || active {
                        TEXT
                    } else {
                        MUTED
                    };
                    window_glyph(&mut canvas, *part, self.maximized, cx, cy, colour);
                }
            }
        }
        canvas
    }
}

/// The program's icon at 16 x 16 (RGBA), from the nearest image of its own.
fn icon_16() -> Option<Vec<u8>> {
    let (width, height, rgba) = crate::desktop::icon::icon(16)?;
    if width == 0 || height == 0 || rgba.len() < (width * height * 4) as usize {
        return None;
    }
    // Each pixel of the small one: the average of the pixels it covers (alpha-weighted colour).
    let mut small = vec![0u8; 16 * 16 * 4];
    for row in 0..16u32 {
        for column in 0..16u32 {
            let (top, bottom) = (
                row * height / 16,
                ((row + 1) * height / 16).max(row * height / 16 + 1),
            );
            let (left, right) = (
                column * width / 16,
                ((column + 1) * width / 16).max(column * width / 16 + 1),
            );
            let mut sum = [0u64; 4];
            let mut count = 0u64;
            for y in top..bottom.min(height) {
                for x in left..right.min(width) {
                    let at = ((y * width + x) * 4) as usize;
                    let alpha = u64::from(rgba[at + 3]);
                    for channel in 0..3 {
                        sum[channel] += u64::from(rgba[at + channel]) * alpha;
                    }
                    sum[3] += alpha;
                    count += 1;
                }
            }
            let at = ((row * 16 + column) * 4) as usize;
            for channel in 0..3 {
                small[at + channel] = sum[channel].checked_div(sum[3]).unwrap_or(0) as u8;
            }
            small[at + 3] = (sum[3] / count.max(1)) as u8;
        }
    }
    Some(small)
}

/// A cross `half` pixels each way from (cx, cy) (the tab's close button).
fn cross(canvas: &mut Canvas, cx: i32, cy: i32, half: f32, colour: u32) {
    let (x, y) = (cx as f32 + 0.5, cy as f32 + 0.5);
    canvas.line((x - half, y - half), (x + half, y + half), 1.2, colour);
    canvas.line((x + half, y - half), (x - half, y + half), 1.2, colour);
}

/// A rectangle's outline from (left, top) to (right, bottom), lines through pixel centres.
fn outline(canvas: &mut Canvas, left: f32, top: f32, right: f32, bottom: f32, colour: u32) {
    for (from, to) in [
        ((left, top), (right, top)),
        ((right, top), (right, bottom)),
        ((right, bottom), (left, bottom)),
        ((left, bottom), (left, top)),
    ] {
        canvas.line(from, to, 1.0, colour);
    }
}

/// The window's buttons' glyphs (Windows: Segoe MDL2's), 10 pixels square around (cx, cy).
fn window_glyph(canvas: &mut Canvas, part: Part, maximized: bool, cx: i32, cy: i32, colour: u32) {
    let (x, y) = (cx as f32 + 0.5, cy as f32 + 0.5);
    match part {
        Part::Minimize => canvas.line((x - 5.0, y), (x + 5.0, y), 1.0, colour),
        Part::Maximize if maximized => {
            // Restore: a window with another behind it.
            outline(canvas, x - 5.0, y - 3.0, x + 3.0, y + 5.0, colour);
            canvas.line((x - 3.0, y - 5.0), (x + 5.0, y - 5.0), 1.0, colour);
            canvas.line((x + 5.0, y - 5.0), (x + 5.0, y + 3.0), 1.0, colour);
            canvas.line((x - 3.0, y - 5.0), (x - 3.0, y - 3.0), 1.0, colour);
            canvas.line((x + 3.0, y + 3.0), (x + 5.0, y + 3.0), 1.0, colour);
        }
        Part::Maximize => outline(canvas, x - 5.0, y - 5.0, x + 5.0, y + 5.0, colour),
        // Back into the session window: two arrows pointing in from opposite corners.
        Part::Merge => {
            canvas.line((x + 5.0, y - 5.0), (x + 1.0, y - 1.0), 1.0, colour);
            canvas.line((x + 1.0, y - 1.0), (x + 1.0, y - 4.0), 1.0, colour);
            canvas.line((x + 1.0, y - 1.0), (x + 4.0, y - 1.0), 1.0, colour);
            canvas.line((x - 5.0, y + 5.0), (x - 1.0, y + 1.0), 1.0, colour);
            canvas.line((x - 1.0, y + 1.0), (x - 1.0, y + 4.0), 1.0, colour);
            canvas.line((x - 1.0, y + 1.0), (x - 4.0, y + 1.0), 1.0, colour);
        }
        _ => cross(canvas, cx, cy, 5.0, colour),
    }
}

/// A screen's icon in 16 x 14 pixels at (left, top): its own screen an outline, a virtual one filled, one added beside
/// them dashed; a stand and its foot below.
fn screen_icon(canvas: &mut Canvas, kind: TabKind, left: i32, top: i32, colour: u32) {
    let (l, t) = (left as f32 + 0.5, top as f32 + 0.5);
    let (r, b) = (l + 15.0, t + 10.0);
    if kind == TabKind::Added {
        // Dashes of 2 pixels, 2 apart.
        let mut x = l;
        while x < r {
            let end = (x + 2.0).min(r);
            canvas.line((x, t), (end, t), 1.0, colour);
            canvas.line((x, b), (end, b), 1.0, colour);
            x += 4.0;
        }
        let mut y = t;
        while y < b {
            let end = (y + 2.0).min(b);
            canvas.line((l, y), (l, end), 1.0, colour);
            canvas.line((r, y), (r, end), 1.0, colour);
            y += 4.0;
        }
    } else {
        outline(canvas, l, t, r, b, colour);
    }
    if kind == TabKind::Virtual {
        canvas.fill(left + 2, top + 2, 12, 7, colour);
    }
    let middle = l + 7.5;
    canvas.line((middle, b), (middle, b + 3.0), 1.0, colour);
    canvas.line(
        (middle - 4.0, b + 3.0),
        (middle + 4.0, b + 3.0),
        1.0,
        colour,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tab(label: &str, kind: TabKind, screen: u8) -> ScreenTab {
        ScreenTab {
            label: label.to_string(),
            kind,
            screen,
        }
    }

    fn bar(width: i32) -> TitleBar {
        let mut bar = TitleBar::new(false);
        bar.set_width(width);
        bar.set_tabs(
            "office",
            &[
                tab("Screen 1", TabKind::Own, 0),
                tab("Virtual screen 1", TabKind::Added, 1),
            ],
            0,
            true,
        );
        bar.set_detach(true);
        bar
    }

    #[test]
    fn parts_are_where_windows_puts_them() {
        let mut bar = bar(1280);
        let close = bar.part_place(Part::Close).expect("close");
        assert_eq!((close.left, close.right), (1280 - 46, 1280));
        let minimize = bar.part_place(Part::Minimize).expect("minimize");
        assert_eq!(minimize.right, 1280 - 2 * 46);
        let first = bar.part_place(Part::Tab(0)).expect("tab 0");
        let second = bar.part_place(Part::Tab(1)).expect("tab 1");
        assert!(first.right < second.left);
        let add = bar.part_place(Part::Add).expect("+");
        assert!(add.left > second.right);
        let center = bar.part_place(Part::ControlCenter).expect("control center");
        assert!(center.left > add.right && center.right < minimize.left);
        // The added screen's tab has its close button, which is found first.
        let close_tab = bar.part_place(Part::CloseTab(1)).expect("close of tab 1");
        let (x, y) = close_tab.middle();
        assert_eq!(bar.part_at(x, y), Some(Part::CloseTab(1)));
        assert_eq!(bar.part_at(second.left + 4, y), Some(Part::Tab(1)));
        // The free room: no part (the window is dragged there).
        assert_eq!(bar.part_at(add.right + 40, HEIGHT / 2), None);
        assert_eq!(bar.part_at(10, HEIGHT + 3), None);
    }

    #[test]
    fn a_click_is_a_press_and_a_release_on_the_same_part() {
        let mut bar = bar(1280);
        let add = bar.part_place(Part::Add).expect("+");
        let (x, y) = add.middle();
        assert_eq!(bar.press(x, y), Press::Part(Part::Add));
        assert!(bar.pressing());
        assert_eq!(bar.release(x, y), Some(Some(Part::Add)));
        assert_eq!(bar.press(x, y), Press::Part(Part::Add));
        assert_eq!(bar.release(x, y + 100), Some(None));
        assert_eq!(bar.release(x, y), None);
        let free = (add.right + 40, HEIGHT / 2);
        assert_eq!(bar.press(free.0, free.1), Press::Caption);
        assert!(!bar.pressing());
    }

    #[test]
    fn a_tab_comes_off_only_past_the_margin_and_when_allowed() {
        let mut bar = bar(1280);
        let second = bar.part_place(Part::Tab(1)).expect("tab 1");
        let (x, y) = second.middle();
        assert_eq!(bar.press(x, y), Press::Part(Part::Tab(1)));
        assert_eq!(bar.tear_off(x, HEIGHT + TEAR_OFF - 1), None);
        assert_eq!(bar.tear_off(x, HEIGHT + TEAR_OFF), Some(1));
        assert!(!bar.pressing());
        // Not allowed: nothing comes off.
        bar.set_detach(false);
        assert_eq!(bar.press(x, y), Press::Part(Part::Tab(1)));
        assert_eq!(bar.tear_off(x, -200), None);
        // A screen's own window: its tab drags the window.
        let mut own = TitleBar::new(true);
        own.set_width(960);
        own.set_tabs("office", &[tab("Screen 2", TabKind::Own, 1)], 0, false);
        own.set_detach(true);
        let only = own.part_place(Part::Tab(0)).expect("its tab");
        assert_eq!(own.press(only.middle().0, only.middle().1), Press::Caption);
        assert_eq!(
            own.part_place(Part::Merge).map(|place| place.right),
            Some(960)
        );
        assert_eq!(own.part_place(Part::Close), None);
        assert_eq!(own.part_place(Part::Add), None);
        assert_eq!(own.part_place(Part::ControlCenter), None);
    }

    #[test]
    fn narrow_windows_keep_room_to_drag() {
        let mut bar = bar(520);
        let minimize = bar.part_place(Part::Minimize).expect("minimize");
        assert!(minimize.left >= 0);
        if let Some(last) = (0..2)
            .rev()
            .find_map(|index| bar.part_place(Part::Tab(index)))
        {
            let center = bar.part_place(Part::ControlCenter).expect("control center");
            assert!(last.right <= center.left - 8);
        }
        let picture = bar.paint();
        assert_eq!((picture.width, picture.height), (520, HEIGHT));
    }

    #[test]
    fn long_text_is_cut_short() {
        let cut = fit("a very long name for a screen of that PC", TEXT_SIZE, 60);
        assert!(cut.ends_with("..."), "{cut}");
        assert!(text_width(&cut, TEXT_SIZE) <= 60);
        assert_eq!(fit("short", TEXT_SIZE, 200), "short");
    }
}
