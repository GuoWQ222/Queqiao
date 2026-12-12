//! The session window's control center on Linux (Windows: control_center.rs; macOS: a native menu, mac/control_menu.rs;
//! what it shows: panel.rs), laid out as Windows' is: at first only the column of groups, under the bar's Control
//! center button; pointing at a group opens its choices on a card beside the column, level with its row, and a group
//! inside it (Screen's "Other resolutions") opens a third card beside that one. Check marks, dots, a line of
//! explanation, the keys, the volume as a slider, in Queqiao's night ink and gold. The arrow keys, Enter and Esc work
//! as on Windows. It closes when a choice is made, on Esc, on a click outside its cards, or when it loses the keyboard
//! (a click elsewhere), as a menu does. Choices reach the session window as the bar's clicks do (window.rs).
//!
//! The GUI thread (egui) draws the cards in one frameless window that covers every place where a card can open: a
//! window for each card would take the keyboard from the one before, which closes a menu, and Wayland lets no program
//! place its windows. Around the cards the window is transparent; on X11 it is also cut to them (the SHAPE extension),
//! so that nothing shows there and clicks go through, a compositor or not. It shows once it is cut.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use eframe::egui::{self, Align2, Color32, FontId, Pos2, Rect, Vec2, pos2, vec2};
use queqiao_core::text::tr;

use super::Result;
use super::gui::{self, Opened, View};
use crate::panel::{Mark, PanelItem};
use crate::relay_picker::{self, Paint, Picker};

const INK: Color32 = Color32::from_rgb(0x14, 0x1A, 0x3B);
const HOVER: Color32 = Color32::from_rgb(0x26, 0x31, 0x69);
const GOLD: Color32 = Color32::from_rgb(0xE3, 0xB4, 0x5A);
const TEXT: Color32 = Color32::from_rgb(0xEE, 0xF0, 0xFA);
const MUTED: Color32 = Color32::from_rgb(0xA9, 0xB1, 0xD6);
const DIM: Color32 = Color32::from_rgb(0x66, 0x6E, 0x99);
const DIVIDER: Color32 = Color32::from_rgb(0x2E, 0x36, 0x66);
const DANGER: Color32 = Color32::from_rgb(0xFF, 0x8A, 0x7A);
const TRACK: Color32 = Color32::from_rgb(0x3A, 0x43, 0x70);

// Sizes in points, as Windows' control center has them.
const MAIN_WIDTH: f32 = 228.0;
const SUB_WIDTH: f32 = 304.0;
const NETWORK_WIDTH: f32 = relay_picker::WIDTH as f32;
const ITEM: f32 = 36.0;
const SUB_ITEM: f32 = 32.0;
const SLIDER: f32 = 54.0;
const HEADING: f32 = 28.0;
const SEPARATOR: f32 = 9.0;
const PAD: f32 = 8.0;
const GAP: f32 = 6.0;
const RADIUS: f32 = 12.0;
/// A line of explanation's width (a card's, less the room at its left and right).
const DETAIL_WIDTH: f32 = SUB_WIDTH - 52.0;
/// Wayland, where the window goes where the system puts it: its height at most.
const WAYLAND_HEIGHT: f32 = 720.0;
/// The pointer on its way to an open card may cross other rows of the card it opened from: a row passed while the
/// pointer moves toward the open card opens its own group only once the pointer rests on it this long.
const CROSSING: Duration = Duration::from_millis(300);
/// X11: how long the window waits, hidden, to be found and cut to its cards; after that it shows uncut.
const CUT_WAIT: Duration = Duration::from_secs(1);

/// What the person chose: a menu id, or a slider's new value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Choice {
    Menu(u16),
    Value(u16, u8),
}

/// Where the control center opens, in the screen's pixels (X11): the column's top right, under the bar's Control
/// center button, and the part of the monitor it may use.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Spot {
    pub(crate) right: i32,
    pub(crate) top: i32,
    pub(crate) area: crate::desktop::Rect,
}

/// The window's place and where the cards open in it, in points.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Layout {
    /// The pixels per point it was made for.
    ppp: f32,
    /// The window's top left on the screen (none: where the system puts it), and its size.
    position: Option<Pos2>,
    size: Vec2,
    /// The column's top right in the window.
    column: Pos2,
    /// The open group's card opens left of the column (else right of it).
    group_left: bool,
    /// The card of a group inside it opens left of that card (else right of it).
    side_left: bool,
}

impl Layout {
    /// From the column's spot (X11), as Windows places its cards: the open group's card left of the column where
    /// there is room on the monitor (else right), the next one further out where there is room (else back the other
    /// way). The window reaches from the column's top down to the bottom of the area it may use. Without a spot
    /// (Wayland): a window of its own size with the column at its top right, the cards opening left.
    fn new(spot: Option<Spot>, ppp: f32, height: Option<f32>) -> Layout {
        let Some(spot) = spot else {
            let width = MAIN_WIDTH + 2.0 * (GAP + SUB_WIDTH);
            let height = height.map_or(WAYLAND_HEIGHT, |height| {
                WAYLAND_HEIGHT.min(height - 60.0).max(320.0)
            });
            return Layout {
                ppp,
                position: None,
                size: vec2(width, height),
                column: pos2(width, 0.0),
                group_left: true,
                side_left: true,
            };
        };
        let points = |pixels: i32| pixels as f32 / ppp;
        let (left, top, right, bottom) = (
            points(spot.area.left),
            points(spot.area.top),
            points(spot.area.right),
            points(spot.area.bottom),
        );
        let column_right = points(spot.right).min(right).max(left + MAIN_WIDTH);
        let column_left = column_right - MAIN_WIDTH;
        let column_top = points(spot.top)
            .max(top)
            .min((bottom - 4.0 * ITEM).max(top));
        let group_left = column_left - GAP - SUB_WIDTH >= left;
        let group_from = if group_left {
            column_left - GAP - SUB_WIDTH
        } else {
            column_right + GAP
        };
        let side_left = if group_left {
            group_from - GAP - SUB_WIDTH >= left
        } else {
            group_from + SUB_WIDTH + GAP + SUB_WIDTH > right
        };
        let side_from = if side_left {
            group_from - GAP - SUB_WIDTH
        } else {
            group_from + SUB_WIDTH + GAP
        }
        .min(right - SUB_WIDTH)
        .max(left);
        let from = column_left.min(group_from).min(side_from);
        let to = column_right
            .max(group_from + SUB_WIDTH)
            .max(side_from + SUB_WIDTH);
        Layout {
            ppp,
            position: Some(pos2(from, column_top)),
            size: vec2(to - from, bottom - column_top),
            column: pos2(column_right - from, 0.0),
            group_left,
            side_left,
        }
    }
}

/// A card as it shows now: its place in the window, its items' places (top and height from the card's top, not
/// scrolled), and how far it is scrolled (taller than the window).
#[derive(Clone, Debug)]
struct Card {
    rect: Rect,
    places: Vec<(f32, f32)>,
    scroll: f32,
    /// The height of all its items, its margins included.
    content: f32,
}

impl Card {
    /// Item `index`'s row in the window.
    fn row(&self, index: usize) -> Rect {
        let (top, height) = self.places.get(index).copied().unwrap_or_default();
        Rect::from_min_size(
            pos2(self.rect.left(), self.rect.top() + top - self.scroll),
            vec2(self.rect.width(), height),
        )
    }

    /// The item under `point`, if any.
    fn at(&self, point: Pos2) -> Option<usize> {
        if !self.rect.contains(point) {
            return None;
        }
        let y = point.y - self.rect.top() + self.scroll;
        self.places
            .iter()
            .position(|(top, height)| (*top..top + height).contains(&y))
    }
}

/// The group at `index` of `items`' own items (none: not a group).
fn group_items(items: &[PanelItem], index: Option<usize>) -> &[PanelItem] {
    match index.and_then(|index| items.get(index)) {
        Some(PanelItem::Group { items, .. }) => items,
        _ => &[],
    }
}

fn detail_font() -> FontId {
    FontId::proportional(12.0)
}

fn label_font() -> FontId {
    FontId::proportional(14.0)
}

/// A line of explanation laid out in its width.
fn detail_galley(ctx: &egui::Context, detail: &str, colour: Color32) -> Arc<egui::Galley> {
    ctx.fonts(|fonts| fonts.layout(detail.to_owned(), detail_font(), colour, DETAIL_WIDTH))
}

/// The places of `items` on a card (the column's rows are taller; an item with a line of explanation is taller), and
/// the height of them all with the card's margins.
fn places(ctx: &egui::Context, items: &[PanelItem], column: bool) -> (Vec<(f32, f32)>, f32) {
    let mut top = PAD;
    let places = items
        .iter()
        .map(|item| {
            let height = match item {
                PanelItem::Separator => SEPARATOR,
                PanelItem::Heading(_) => HEADING,
                PanelItem::Slider { .. } => SLIDER,
                _ if column => ITEM,
                PanelItem::Action { detail, .. } if !detail.is_empty() => {
                    SUB_ITEM + detail_galley(ctx, detail, MUTED).size().y + 6.0
                }
                _ => SUB_ITEM,
            };
            let place = (top, height);
            top += height;
            place
        })
        .collect();
    (places, top + PAD)
}

/// A slider's track on a card `width` wide: its left and right ends from the card's left.
fn slider_track(width: f32) -> (f32, f32) {
    (16.0, width - 16.0)
}

/// What a key or a click asks for.
enum Then {
    Nothing,
    Close,
    Choose(Choice),
}

fn picker_result(result: relay_picker::Result) -> Then {
    match result {
        relay_picker::Result::Stay => Then::Nothing,
        relay_picker::Result::Choose(id) => Then::Choose(Choice::Menu(id)),
    }
}

struct CenterView {
    title: String,
    items: Vec<PanelItem>,
    checks: HashMap<u16, bool>,
    spot: Option<Spot>,
    layout: Layout,
    /// The group open beside the column, and the group open inside it (their indexes in their lists).
    open: Option<usize>,
    picker: Option<Picker>,
    wheel: f32,
    side: Option<usize>,
    /// The row pointed at, or reached with the keys, on each card: the column, the open group, the group inside it.
    hover: [Option<usize>; 3],
    /// The card the keys work on (an index as `hover`'s).
    level: usize,
    scroll: [f32; 3],
    /// A slider of the open group being dragged (its index there).
    dragging: Option<usize>,
    /// A row whose group opens (or which closes the open one) once the pointer rested on it (`CROSSING`): its card,
    /// its index, since when.
    waiting: Option<(usize, usize, Instant)>,
    /// The pointer's last move and when (a frame drawn again where it rests has none of its own).
    heading: Option<(Vec2, Instant)>,
    /// X11: the window found, and the cut to make at the next frame (once the frame that drew its cards is up).
    cut: Option<x11::Cut>,
    next_cut: Option<Vec<[i32; 4]>>,
    shown: bool,
    since: Instant,
    choices: Arc<Mutex<Vec<Choice>>>,
    /// False once the window closed (a choice, Esc, a click elsewhere).
    alive: Arc<AtomicBool>,
    /// Had the keyboard once (losing it then closes the window).
    focused_once: bool,
    done: bool,
    /// The cards drawn last, in pixels in the window: x, y, width, height (tests: the picture's part).
    drawn: Option<[i32; 4]>,
}

/// Wayland: the GUI's windows are Wayland's (winit takes Wayland when it is there), placed by the system.
fn wayland() -> bool {
    std::env::var_os("WAYLAND_DISPLAY").is_some() || std::env::var_os("WAYLAND_SOCKET").is_some()
}

impl View for CenterView {
    fn builder(&self) -> egui::ViewportBuilder {
        let builder = egui::ViewportBuilder::default()
            .with_title(self.title.clone())
            .with_inner_size(self.layout.size)
            .with_resizable(false)
            .with_decorations(false)
            .with_transparent(true)
            .with_always_on_top()
            .with_taskbar(false)
            .with_visible(self.shown);
        match self.layout.position {
            Some(position) => builder.with_position(position),
            None => builder,
        }
    }

    fn draw(&mut self, ctx: &egui::Context) -> bool {
        let keep = self.draw_center(ctx);
        if !keep {
            self.alive.store(false, Ordering::Relaxed);
        }
        keep
    }

    fn closed(&mut self) {
        self.alive.store(false, Ordering::Relaxed);
    }

    fn picture_area(&self) -> Option<[i32; 4]> {
        self.drawn
    }
}

impl CenterView {
    fn checked(&self, id: u16) -> bool {
        self.checks.get(&id).copied().unwrap_or(false)
    }

    /// The items of the card `level`.
    fn list(&self, level: usize) -> &[PanelItem] {
        match level {
            0 => &self.items,
            1 => group_items(&self.items, self.open),
            _ => group_items(group_items(&self.items, self.open), self.side),
        }
    }

    /// The cards that show: the column, the open group's beside it level with its row, the group open inside that
    /// beside it level with its row; each kept inside the window, scrolled where taller.
    fn cards(&self, ctx: &egui::Context) -> [Option<Card>; 3] {
        let size = self.layout.size;
        let card = |level: usize, left: f32, top: f32, width: f32, column: bool| {
            let (places, content) = places(ctx, self.list(level), column);
            let height = content.min(size.y);
            let top = top.min(size.y - height).max(0.0);
            let left = left.min(size.x - width).max(0.0);
            Card {
                rect: Rect::from_min_size(pos2(left, top), vec2(width, height)),
                places,
                scroll: self.scroll[level].min(content - height).max(0.0),
                content,
            }
        };
        let column = card(
            0,
            self.layout.column.x - MAIN_WIDTH,
            self.layout.column.y,
            MAIN_WIDTH,
            true,
        );
        let beside = |of: &Card, row: usize, left_side: bool| {
            let left = if left_side {
                of.rect.left() - GAP - SUB_WIDTH
            } else {
                of.rect.right() + GAP
            };
            (left, of.row(row).top() - PAD)
        };
        let group = self
            .open
            .filter(|index| matches!(self.items.get(*index), Some(PanelItem::Group { .. })))
            .map(|index| {
                let (left, top) = beside(&column, index, self.layout.group_left);
                if let Some(p) = &self.picker {
                    let height = p.height() as f32;
                    let left = if self.layout.group_left {
                        left + SUB_WIDTH - NETWORK_WIDTH
                    } else {
                        left
                    };
                    let at = pos2(
                        left.min(size.x - NETWORK_WIDTH).max(0.),
                        top.min(size.y - height).max(0.),
                    );
                    Card {
                        rect: Rect::from_min_size(at, vec2(NETWORK_WIDTH, height)),
                        places: vec![],
                        scroll: 0.,
                        content: height,
                    }
                } else {
                    card(1, left, top, SUB_WIDTH, false)
                }
            });
        let side = match (&group, self.side) {
            (Some(group), Some(index))
                if matches!(self.list(1).get(index), Some(PanelItem::Group { .. })) =>
            {
                let (left, top) = beside(group, index, self.layout.side_left);
                Some(card(2, left, top, SUB_WIDTH, false))
            }
            _ => None,
        };
        [Some(column), group, side]
    }

    /// The card under `point` (a later card lies over an earlier one where they meet) and its item there that can be
    /// pointed at.
    fn under(&self, cards: &[Option<Card>; 3], point: Pos2) -> Option<(usize, Option<usize>)> {
        let level = (0..3).rev().find(|level| {
            cards[*level]
                .as_ref()
                .is_some_and(|card| card.rect.contains(point))
        })?;
        let row = cards[level]
            .as_ref()
            .and_then(|card| card.at(point))
            .filter(|index| self.list(level)[*index].selectable());
        Some((level, row))
    }

    fn sync_picker(&mut self) {
        if self.picker.is_none()
            && let Some(PanelItem::Group {
                network: Some(menu),
                ..
            }) = self.open.and_then(|i| self.items.get(i))
        {
            let work = self
                .spot
                .map(|s| (s.area.bottom - s.area.top) as f32 / self.layout.ppp)
                .unwrap_or(self.layout.size.y);
            let limit = (work * 0.60).min(self.layout.size.y).floor() as i32;
            self.picker = Some(Picker::new(
                menu,
                self.list(1),
                |id| self.checked(id),
                limit,
                |text| text.lines().count() as i32 * 17,
            ));
            self.wheel = 0.;
        }
    }

    fn open_group(&mut self, index: usize) {
        if self.open != Some(index) {
            self.picker = None;
        }
        self.close_side();
        self.open = Some(index);
        self.sync_picker();
        self.hover[1] = None;
        self.scroll[1] = 0.0;
        self.dragging = None;
    }

    fn close_group(&mut self) {
        self.close_side();
        self.open = None;
        self.picker = None;
        self.hover[1] = None;
        self.dragging = None;
        self.level = 0;
    }

    fn open_side(&mut self, index: usize) {
        self.side = Some(index);
        self.hover[2] = None;
        self.scroll[2] = 0.0;
    }

    fn close_side(&mut self) {
        self.side = None;
        self.hover[2] = None;
        self.level = self.level.min(1);
    }

    /// Row `index` of card `level` (the column or the open group) chosen to open what it opens: its group beside it,
    /// or, a row that is no group, the group open beside it closed.
    fn open_from(&mut self, level: usize, index: usize) {
        self.waiting = None;
        let group = matches!(self.list(level).get(index), Some(PanelItem::Group { .. }));
        match (level, group) {
            (0, true) if self.open != Some(index) => self.open_group(index),
            (0, false) => self.close_group(),
            (1, true) if self.side != Some(index) => self.open_side(index),
            (1, false) => self.close_side(),
            _ => {}
        }
    }

    /// The pointer on row `index` of card `level`: what it opens opened at once, or, while the pointer moves toward
    /// the card open beside it, once it rested there.
    fn point_row(&mut self, level: usize, index: usize, now: Instant) {
        let group = matches!(self.list(level).get(index), Some(PanelItem::Group { .. }));
        let (open, left) = if level == 0 {
            (self.open, self.layout.group_left)
        } else {
            (self.side, self.layout.side_left)
        };
        if open == Some(index) || (open.is_none() && !group) {
            self.waiting = None;
            return;
        }
        let moved = self
            .heading
            .filter(|(_, at)| now.duration_since(*at) < CROSSING)
            .map_or(Vec2::ZERO, |(moved, _)| moved);
        let toward = open.is_some() && if left { moved.x < -0.3 } else { moved.x > 0.3 };
        if !toward {
            self.open_from(level, index);
        } else if !matches!(self.waiting, Some((l, i, _)) if (l, i) == (level, index)) {
            self.waiting = Some((level, index, now));
        }
    }

    /// The pointer at `point`: rows lit, groups opened.
    fn pointed(&mut self, cards: &[Option<Card>; 3], point: Pos2, now: Instant) {
        let under = self.under(cards, point);
        // On a card opened from the row that waits: it waits no more.
        if let (Some((waits, _, _)), Some((level, _))) = (self.waiting, under)
            && level > waits
        {
            self.waiting = None;
        }
        // On a card, the rows that opened it are the ones lit before it (not one crossed on the way).
        if let Some((level, _)) = under {
            if level >= 1 {
                self.hover[0] = self.open;
            }
            if level >= 2 {
                self.hover[1] = self.side;
            }
        }
        match under {
            Some((2, Some(index))) => {
                self.hover[2] = Some(index);
                self.level = 2;
            }
            Some((1, Some(index))) => {
                self.hover[1] = Some(index);
                self.hover[2] = None;
                self.level = 1;
                self.point_row(1, index, now);
            }
            Some((0, Some(index))) => {
                self.hover[0] = Some(index);
                self.hover[1] = None;
                self.hover[2] = None;
                self.level = 0;
                self.point_row(0, index, now);
            }
            _ => {
                // Off every row: what is open stays open (its row stays lit).
                self.hover[2] = None;
                self.hover[1] = None;
                if self.open.is_none() {
                    self.hover[0] = None;
                }
            }
        }
    }

    /// The slider at `index` of the open group set from the pointer's `x` (window); its new value if it changed.
    fn slide(&mut self, card: &Card, index: usize, x: f32) -> Option<Choice> {
        let (left, right) = slider_track(card.rect.width());
        let value = ((x - card.rect.left() - left) * 100.0 / (right - left).max(1.0))
            .round()
            .clamp(0.0, 100.0) as u8;
        let group = self.open?;
        let PanelItem::Group { items, .. } = self.items.get_mut(group)? else {
            return None;
        };
        match items.get_mut(index) {
            Some(PanelItem::Slider { id, value: old, .. }) if *old != value => {
                *old = value;
                Some(Choice::Value(*id, value))
            }
            _ => None,
        }
    }

    fn choose(&self, item: Option<&PanelItem>) -> Then {
        match item {
            Some(PanelItem::Action {
                id, enabled: true, ..
            }) => Then::Choose(Choice::Menu(*id)),
            _ => Then::Nothing,
        }
    }

    /// A key, as on Windows: Up and Down move, Right or Enter open a group (also one inside a group), Left goes back,
    /// Enter or Space choose, Esc goes back a card or closes.
    fn key(&mut self, key: egui::Key) -> Then {
        use egui::Key;
        let step = |items: &[PanelItem], from: Option<usize>, down: bool| -> Option<usize> {
            let count = items.len();
            if count == 0 {
                return None;
            }
            let mut at = from.unwrap_or(if down { count - 1 } else { 0 });
            for _ in 0..count {
                at = if down {
                    (at + 1) % count
                } else {
                    (at + count - 1) % count
                };
                if items[at].selectable() {
                    return Some(at);
                }
            }
            None
        };
        let (vertical, down) = (
            matches!(key, Key::ArrowUp | Key::ArrowDown),
            key == Key::ArrowDown,
        );
        let enter = matches!(key, Key::Enter | Key::Space);
        self.waiting = None;
        if self.level == 1
            && let Some(p) = &mut self.picker
        {
            if vertical {
                p.step(down);
                return Then::Nothing;
            }
            if enter {
                return picker_result(p.enter());
            }
        }
        match key {
            // In the group open inside the open group.
            Key::Escape | Key::ArrowLeft if self.level == 2 => {
                self.level = 1;
                self.hover[2] = None;
            }
            _ if vertical && self.level == 2 => {
                self.hover[2] = step(self.list(2), self.hover[2], down);
            }
            _ if enter && self.level == 2 => {
                return self.choose(self.hover[2].and_then(|index| self.list(2).get(index)));
            }
            // On a group inside the open group: into it.
            Key::ArrowRight | Key::Enter | Key::Space
                if self.level == 1 && self.hover[1].is_some() && self.hover[1] == self.side =>
            {
                self.level = 2;
                self.hover[2] = step(self.list(2), None, true);
            }
            Key::Escape | Key::ArrowLeft if self.level == 1 => {
                self.close_side();
                self.level = 0;
                self.hover[1] = None;
            }
            Key::Escape => return Then::Close,
            _ if vertical && self.level == 1 => {
                self.hover[1] = step(self.list(1), self.hover[1], down);
                if let Some(index) = self.hover[1] {
                    self.open_from(1, index);
                }
            }
            _ if vertical => {
                self.hover[0] = step(&self.items, self.hover[0], down);
                if let Some(index) = self.hover[0] {
                    self.open_from(0, index);
                }
            }
            Key::ArrowRight if self.open.is_some() => {
                self.level = 1;
                if let Some(p) = &mut self.picker {
                    p.step(true);
                }
                self.hover[1] = step(self.list(1), None, true);
            }
            _ if enter && self.level == 1 => {
                return self.choose(self.hover[1].and_then(|index| self.list(1).get(index)));
            }
            _ if enter => match self.hover[0] {
                Some(index) if self.open == Some(index) => {
                    self.level = 1;
                    if let Some(p) = &mut self.picker {
                        p.step(true);
                    }
                    self.hover[1] = step(self.list(1), None, true);
                }
                Some(index) => return self.choose(self.items.get(index)),
                None => {}
            },
            _ => {}
        }
        Then::Nothing
    }

    /// The row reached with the keys scrolled into sight on its card.
    fn keep_in_sight(&mut self, cards: &[Option<Card>; 3]) {
        for level in 0..3 {
            if let (Some(card), Some(index)) = (&cards[level], self.hover[level]) {
                let (top, height) = card.places.get(index).copied().unwrap_or_default();
                let seen = card.rect.height();
                let scroll = &mut self.scroll[level];
                if top - PAD < *scroll {
                    *scroll = top - PAD;
                } else if top + height + PAD > *scroll + seen {
                    *scroll = top + height + PAD - seen;
                }
                *scroll = scroll.min(card.content - seen).max(0.0);
            }
        }
    }

    fn draw_center(&mut self, ctx: &egui::Context) -> bool {
        if self.done {
            return false;
        }
        let now = Instant::now();
        // The window's place for this screen's pixels per point (known once the window is made).
        let ppp = ctx.pixels_per_point();
        if (ppp - self.layout.ppp).abs() > 0.01 {
            let height = ctx.input(|input| input.viewport().monitor_size.map(|size| size.y));
            self.layout = Layout::new(self.spot, ppp, height);
            self.picker = None;
        }
        if let Some(next) = self.next_cut.take()
            && let Some(cut) = &mut self.cut
        {
            cut.set(&next, (RADIUS * ppp).round() as i32);
        }
        let focused = ctx.input(|input| input.viewport().focused).unwrap_or(true);
        if self.shown && focused {
            self.focused_once = true;
        } else if self.shown && self.focused_once && !focused {
            return false;
        }

        // The pointer and the keys.
        let mut then = Then::Nothing;
        let (pointer, moved, pressed, down, released, wheel, keys) = ctx.input(|input| {
            let keys: Vec<egui::Key> = input
                .events
                .iter()
                .filter_map(|event| match event {
                    egui::Event::Key {
                        key, pressed: true, ..
                    } => Some(*key),
                    _ => None,
                })
                .collect();
            (
                input.pointer.hover_pos(),
                input.pointer.delta(),
                input.pointer.primary_pressed(),
                input.pointer.primary_down(),
                input.pointer.primary_released(),
                input.raw_scroll_delta.y,
                keys,
            )
        });
        if moved != Vec2::ZERO {
            self.heading = Some((moved, now));
        }
        self.sync_picker();
        if let Some(p) = &mut self.picker {
            p.tick();
            ctx.request_repaint_after(Duration::from_millis(750));
        }
        let cards = self.cards(ctx);
        if let (Some(point), Some(p), Some(card)) = (pointer, &mut self.picker, &cards[1])
            && (card.rect.contains(point) || p.dragging())
        {
            let delta = point - card.rect.min;
            let (x, y) = (delta.x.floor() as i32, delta.y.floor() as i32);
            if moved != Vec2::ZERO || pressed || wheel != 0. {
                self.waiting = None;
                self.level = 1;
                p.pointer(x, y);
            }
            if wheel != 0. {
                self.wheel -= wheel;
                let rows = (self.wheel / 28.).trunc() as i32;
                self.wheel -= 28. * rows as f32;
                if rows != 0 {
                    p.scroll(rows);
                }
            }
            if pressed {
                p.press(x, y);
            }
            if released {
                then = picker_result(p.release(x, y));
            }
        } else if let Some(point) = pointer {
            let under = self.under(&cards, point);
            if wheel != 0.0
                && let Some((level, _)) = under
            {
                self.scroll[level] -= wheel;
            }
            // As Windows' menus: rows follow the pointer when it moves (a frame drawn again where it rests leaves what
            // the keys did).
            if self.dragging.is_none() && moved != Vec2::ZERO {
                self.pointed(&cards, point, now);
            }
            // A press and its release may come in one frame.
            if pressed {
                match under {
                    None => then = Then::Close,
                    Some((1, Some(index)))
                        if matches!(self.list(1)[index], PanelItem::Slider { .. }) =>
                    {
                        self.dragging = Some(index);
                    }
                    _ => {}
                }
            }
            if let Some(index) = self.dragging
                && let Some(card) = &cards[1]
                && let Some(choice) = self.slide(card, index, point.x)
            {
                then = Then::Choose(choice);
            }
            if released
                && self.dragging.take().is_none()
                && let Some((level, Some(index))) = under
            {
                if level < 2 {
                    self.open_from(level, index);
                }
                then = self.choose(self.list(level).get(index));
            }
        }
        if !down {
            self.dragging = None;
        }
        // A row the pointer rested on.
        if let Some((level, index, since)) = self.waiting {
            let still = pointer
                .is_some_and(|point| self.under(&cards, point) == Some((level, Some(index))));
            if !still {
                self.waiting = None;
            } else if now.duration_since(since) >= CROSSING {
                self.open_from(level, index);
            } else {
                ctx.request_repaint_after(CROSSING - now.duration_since(since));
            }
        }
        for key in &keys {
            if matches!(then, Then::Nothing) {
                then = self.key(*key);
            }
        }
        match then {
            Then::Close => return false,
            Then::Choose(choice) => {
                if let Ok(mut choices) = self.choices.lock() {
                    choices.push(choice);
                }
                if matches!(choice, Choice::Menu(_)) {
                    self.done = true;
                    return false;
                }
            }
            Then::Nothing => {}
        }
        // What the input changed, drawn.
        let mut cards = self.cards(ctx);
        if matches!(then, Then::Nothing) && !keys.is_empty() {
            self.keep_in_sight(&cards);
        }
        if clamp_scrolls(&cards, &mut self.scroll) {
            cards = self.cards(ctx);
        }
        let painter = ctx.layer_painter(egui::LayerId::background());
        for (level, card) in cards.iter().enumerate() {
            if let Some(card) = card {
                self.paint_card(ctx, &painter, level, card);
            }
        }
        self.drawn = cards
            .iter()
            .flatten()
            .map(|card| card.rect)
            .reduce(|all, rect| all.union(rect))
            .map(|rect| pixels(rect, ppp));
        self.cut_to(ctx, &cards, ppp, now);
        !self.done
    }

    /// X11: the window cut to `cards` (pixels): cards gone at once, new ones at the next frame, once this frame (which
    /// draws them) is up. Hidden until the first cut, or until `CUT_WAIT` passed without one (Wayland: at once).
    fn cut_to(&mut self, ctx: &egui::Context, cards: &[Option<Card>; 3], ppp: f32, now: Instant) {
        let radius = (RADIUS * ppp).round() as i32;
        let wanted: Vec<[i32; 4]> = cards
            .iter()
            .flatten()
            .map(|card| pixels(card.rect, ppp))
            .collect();
        if !self.shown {
            if self.cut.is_none() && !wayland() {
                self.cut = x11::Cut::find(&self.title);
            }
            match &mut self.cut {
                Some(cut) => {
                    cut.set(&wanted, radius);
                    self.shown = true;
                }
                None if wayland() || now.duration_since(self.since) >= CUT_WAIT => {
                    self.shown = true
                }
                None => ctx.request_repaint_after(Duration::from_millis(30)),
            }
            if self.shown {
                ctx.request_repaint();
            }
            return;
        }
        if let Some(cut) = &mut self.cut {
            let kept: Vec<[i32; 4]> = cut
                .now()
                .iter()
                .filter(|rect| wanted.contains(rect))
                .copied()
                .collect();
            if kept.len() != cut.now().len() {
                cut.set(&kept, radius);
            }
            if wanted != cut.now() {
                self.next_cut = Some(wanted);
                ctx.request_repaint();
            }
        }
    }

    /// Card `level` drawn: the column (icons, labels, a group's chevron, a check mark or the key) or a group's
    /// choices (check marks, dots, a line of explanation, the keys, a slider, a group's chevron).
    fn paint_card(&self, ctx: &egui::Context, painter: &egui::Painter, level: usize, card: &Card) {
        if level == 1
            && let Some(p) = &self.picker
        {
            let painter = painter.with_clip_rect(card.rect);
            let color = |v: u32| Color32::from_rgb((v >> 16) as u8, (v >> 8) as u8, v as u8);
            let bounds = |[x, y, w, h]: [i32; 4]| {
                Rect::from_min_size(
                    card.rect.min + vec2(x as f32, y as f32),
                    vec2(w as f32, h as f32),
                )
            };
            p.paint(|op| match op {
                Paint::Box(b, r, c) => {
                    painter.rect_filled(bounds(b), r as f32, color(c));
                }
                Paint::Label(b, s, face, align, c) => {
                    let a = match align {
                        -1 => egui::Align2::LEFT_CENTER,
                        1 => egui::Align2::RIGHT_CENTER,
                        _ => egui::Align2::CENTER_CENTER,
                    };
                    use relay_picker::Face;
                    let font = match face {
                        Face::Detail => {
                            let area = bounds(b);
                            let galley = painter.layout(s, detail_font(), color(c), area.width());
                            painter
                                .with_clip_rect(area)
                                .galley(area.min, galley, color(c));
                            return;
                        }
                        Face::Heading => super::theme::bold(12.),
                        Face::Metric => super::theme::bold(14.),
                        Face::Label => label_font(),
                        Face::Symbol => super::theme::regular(16.),
                    };
                    super::theme::text_in(&painter, bounds(b), a, &s, font, color(c));
                }
            });
            return;
        }
        painter.rect_filled(card.rect, RADIUS, INK);
        if level == 0 {
            painter.rect_filled(
                Rect::from_min_size(
                    card.rect.min + vec2(18.0, 0.0),
                    vec2(card.rect.width() - 36.0, 1.0),
                ),
                0.0,
                GOLD,
            );
        }
        let painter = painter.with_clip_rect(card.rect.shrink2(vec2(0.0, 2.0)));
        let open = match level {
            0 => self.open,
            1 => self.side,
            _ => None,
        };
        let hover = self.hover[level];
        for (index, item) in self.list(level).iter().enumerate() {
            let row = card.row(index);
            if !row.intersects(card.rect) {
                continue;
            }
            let (left, w) = (row.left(), row.width());
            let middle = |height: f32| row.top() + height / 2.0;
            let lit = Rect::from_min_size(
                pos2(left + 6.0, row.top() + 1.0),
                vec2(w - 12.0, row.height() - 2.0),
            );
            match item {
                PanelItem::Separator => {
                    painter.rect_filled(
                        Rect::from_min_size(
                            pos2(left + 14.0, row.center().y.floor()),
                            vec2(w - 28.0, 1.0),
                        ),
                        0.0,
                        DIVIDER,
                    );
                }
                PanelItem::Heading(label) => {
                    painter.text(
                        pos2(left + 16.0, row.top() + 4.0 + (row.height() - 4.0) / 2.0),
                        Align2::LEFT_CENTER,
                        label,
                        FontId::proportional(12.0),
                        MUTED,
                    );
                }
                PanelItem::Slider { label, value, .. } => {
                    painter.text(
                        pos2(left + 16.0, row.top() + 15.0),
                        Align2::LEFT_CENTER,
                        label,
                        label_font(),
                        TEXT,
                    );
                    painter.text(
                        pos2(row.right() - 16.0, row.top() + 15.0),
                        Align2::RIGHT_CENTER,
                        format!("{value} %"),
                        detail_font(),
                        MUTED,
                    );
                    let (from, to) = slider_track(w);
                    let track_y = row.top() + 36.0;
                    let at = from + (to - from) * f32::from(*value) / 100.0;
                    painter.rect_filled(
                        Rect::from_min_max(
                            pos2(left + from, track_y),
                            pos2(left + to, track_y + 4.0),
                        ),
                        2.0,
                        TRACK,
                    );
                    painter.rect_filled(
                        Rect::from_min_max(
                            pos2(left + from, track_y),
                            pos2(left + at, track_y + 4.0),
                        ),
                        2.0,
                        GOLD,
                    );
                    let ring = if hover == Some(index) || self.dragging == Some(index) {
                        TEXT
                    } else {
                        GOLD
                    };
                    painter.circle_filled(pos2(left + at, track_y + 2.0), 7.0, ring);
                }
                PanelItem::Group { icon, label, .. } => {
                    if hover == Some(index) || open == Some(index) {
                        painter.rect_filled(lit, 8.0, HOVER);
                    }
                    if level == 0 {
                        painter.text(
                            pos2(left + 25.0, middle(row.height())),
                            Align2::CENTER_CENTER,
                            icon.symbol(),
                            label_font(),
                            GOLD,
                        );
                    }
                    painter.text(
                        pos2(
                            left + if level == 0 { 46.0 } else { 38.0 },
                            middle(row.height()),
                        ),
                        Align2::LEFT_CENTER,
                        label,
                        label_font(),
                        TEXT,
                    );
                    painter.text(
                        pos2(row.right() - 14.0, middle(row.height())),
                        Align2::RIGHT_CENTER,
                        "›",
                        FontId::proportional(18.0),
                        MUTED,
                    );
                }
                PanelItem::Action {
                    id,
                    icon,
                    label,
                    detail,
                    shortcut,
                    mark,
                    danger,
                    enabled,
                } => {
                    if *enabled && hover == Some(index) {
                        painter.rect_filled(lit, 8.0, HOVER);
                    }
                    let colour = if !*enabled {
                        DIM
                    } else if *danger {
                        DANGER
                    } else {
                        TEXT
                    };
                    let on = *mark != Mark::None && self.checked(*id);
                    if level == 0 {
                        // The column: icon, label, and at the right a check mark or the key.
                        let y = middle(row.height());
                        let icon_colour = if !*enabled {
                            DIM
                        } else if *danger {
                            DANGER
                        } else {
                            GOLD
                        };
                        painter.text(
                            pos2(left + 25.0, y),
                            Align2::CENTER_CENTER,
                            icon.symbol(),
                            label_font(),
                            icon_colour,
                        );
                        painter.text(
                            pos2(left + 46.0, y),
                            Align2::LEFT_CENTER,
                            label,
                            label_font(),
                            colour,
                        );
                        let right = pos2(row.right() - 14.0, y);
                        if on {
                            painter.text(right, Align2::RIGHT_CENTER, "✔", label_font(), GOLD);
                        } else if !shortcut.is_empty() {
                            painter.text(
                                right,
                                Align2::RIGHT_CENTER,
                                shortcut,
                                detail_font(),
                                MUTED,
                            );
                        }
                        continue;
                    }
                    // A group's choice: its mark at the left, the label, the key at the right, the explanation under.
                    let y = row.top() + SUB_ITEM / 2.0;
                    match mark {
                        Mark::Check if on => {
                            painter.text(
                                pos2(left + 22.0, y),
                                Align2::CENTER_CENTER,
                                "✔",
                                label_font(),
                                GOLD,
                            );
                        }
                        Mark::Radio if on => {
                            painter.circle_filled(pos2(left + 22.0, y), 3.5, GOLD);
                        }
                        _ => {}
                    }
                    painter.text(
                        pos2(left + 38.0, y),
                        Align2::LEFT_CENTER,
                        label,
                        label_font(),
                        colour,
                    );
                    if !shortcut.is_empty() {
                        painter.text(
                            pos2(row.right() - 14.0, y),
                            Align2::RIGHT_CENTER,
                            shortcut,
                            detail_font(),
                            MUTED,
                        );
                    }
                    if !detail.is_empty() {
                        let galley = detail_galley(ctx, detail, if *enabled { MUTED } else { DIM });
                        painter.galley(
                            pos2(left + 38.0, row.top() + SUB_ITEM - 5.0),
                            galley,
                            MUTED,
                        );
                    }
                }
            }
        }
    }
}

/// Each card's scroll kept within its content; true when one changed (the cards are then laid out again).
fn clamp_scrolls(cards: &[Option<Card>; 3], scroll: &mut [f32; 3]) -> bool {
    let mut changed = false;
    for (level, card) in cards.iter().enumerate() {
        let most = card
            .as_ref()
            .map_or(0.0, |card| (card.content - card.rect.height()).max(0.0));
        let kept = scroll[level].clamp(0.0, most);
        if kept != scroll[level] {
            scroll[level] = kept;
            changed = true;
        }
    }
    changed
}

/// A rectangle in points as pixels: x, y, width, height.
fn pixels(rect: Rect, ppp: f32) -> [i32; 4] {
    let (left, top) = ((rect.left() * ppp).round(), (rect.top() * ppp).round());
    let (right, bottom) = ((rect.right() * ppp).round(), (rect.bottom() * ppp).round());
    [
        left as i32,
        top as i32,
        (right - left) as i32,
        (bottom - top) as i32,
    ]
}

/// X11: the control center's window found among this process' windows, and cut to its cards.
mod x11 {
    use x11rb::connection::{Connection, RequestConnection};
    use x11rb::protocol::shape::{self, ConnectionExt as _};
    use x11rb::protocol::xproto::{
        AtomEnum, ClipOrdering, ConnectionExt as _, MapState, Rectangle,
    };
    use x11rb::rust_connection::RustConnection;

    pub(super) struct Cut {
        connection: RustConnection,
        window: u32,
        /// The rectangles (x, y, width, height in pixels) it is cut to now.
        now: Vec<[i32; 4]>,
    }

    impl Cut {
        /// The window: one of this process' titled `title` that is not shown yet (the one just made; a control center
        /// that closes may still be there). None before winit made it, or with no X server or no SHAPE extension.
        pub(super) fn find(title: &str) -> Option<Cut> {
            let (connection, screen) = x11rb::connect(None).ok()?;
            connection
                .extension_information(shape::X11_EXTENSION_NAME)
                .ok()??;
            let root = connection.setup().roots.get(screen)?.root;
            let atom = |name: &str| {
                connection
                    .intern_atom(false, name.as_bytes())
                    .ok()?
                    .reply()
                    .ok()
                    .map(|reply| reply.atom)
            };
            let (pid_atom, name_atom, utf8) = (
                atom("_NET_WM_PID")?,
                atom("_NET_WM_NAME")?,
                atom("UTF8_STRING")?,
            );
            let children = connection.query_tree(root).ok()?.reply().ok()?.children;
            // All asked at once, then the answers read: one round trip, not one per window.
            let asked: Vec<_> = children
                .iter()
                .map(|&window| {
                    (
                        window,
                        connection
                            .get_property(false, window, pid_atom, AtomEnum::CARDINAL, 0, 1)
                            .ok(),
                        connection
                            .get_property(false, window, name_atom, utf8, 0, 256)
                            .ok(),
                        connection.get_window_attributes(window).ok(),
                    )
                })
                .collect();
            let pid = std::process::id();
            let mut found = None;
            for (window, pid_of, name_of, attributes) in asked {
                let ours = pid_of
                    .and_then(|cookie| cookie.reply().ok())
                    .and_then(|reply| reply.value32().and_then(|mut values| values.next()))
                    == Some(pid);
                let named = name_of
                    .and_then(|cookie| cookie.reply().ok())
                    .is_some_and(|reply| reply.value == title.as_bytes());
                let hidden = attributes
                    .and_then(|cookie| cookie.reply().ok())
                    .is_some_and(|reply| reply.map_state == MapState::UNMAPPED);
                if ours && named && hidden && found.is_none() {
                    found = Some(window);
                }
            }
            Some(Cut {
                connection,
                window: found?,
                now: Vec::new(),
            })
        }

        pub(super) fn now(&self) -> &[[i32; 4]] {
            &self.now
        }

        /// The window cut to `rects`, their corners rounded by `radius` (row by row there).
        pub(super) fn set(&mut self, rects: &[[i32; 4]], radius: i32) {
            let mut rows = Vec::new();
            for &[x, y, width, height] in rects {
                let r = radius.min(height / 2).min(width / 2).max(0);
                let inset = |row: i32| {
                    let from_edge = (row as f32 + 0.5).min(height as f32 - row as f32 - 0.5);
                    let r = r as f32;
                    if from_edge < r {
                        (r - (r * r - (r - from_edge).powi(2)).max(0.0).sqrt()).round() as i32
                    } else {
                        0
                    }
                };
                let mut row = 0;
                while row < height {
                    if row >= r && row < height - r {
                        // The straight middle in one piece.
                        rows.push(rectangle(x, y + row, width, height - 2 * r));
                        row = height - r;
                        continue;
                    }
                    let cut = inset(row);
                    rows.push(rectangle(x + cut, y + row, width - 2 * cut, 1));
                    row += 1;
                }
            }
            let _ = self.connection.shape_rectangles(
                shape::SO::SET,
                shape::SK::BOUNDING,
                ClipOrdering::UNSORTED,
                self.window,
                0,
                0,
                &rows,
            );
            let _ = self.connection.flush();
            self.now = rects.to_vec();
        }
    }

    fn rectangle(x: i32, y: i32, width: i32, height: i32) -> Rectangle {
        Rectangle {
            x: x as i16,
            y: y as i16,
            width: width.max(0) as u16,
            height: height.max(0) as u16,
        }
    }
}

/// The control center while it is open: choices come from `choices`.
pub(crate) struct ControlCenter {
    _opened: Opened,
    choices: Arc<Mutex<Vec<Choice>>>,
    /// False once the window closed (a choice, Esc, a click elsewhere).
    alive: Arc<AtomicBool>,
}

impl ControlCenter {
    /// Opens it with `items` (check marks from `checks`); `spot`: where the column goes, where known (X11);
    /// `groups`: open from the start (tests): a group of the column, then one inside it.
    pub(crate) fn open(
        items: Vec<PanelItem>,
        checks: HashMap<u16, bool>,
        spot: Option<Spot>,
        groups: &[usize],
    ) -> Result<ControlCenter> {
        let choices = Arc::new(Mutex::new(Vec::new()));
        let alive = Arc::new(AtomicBool::new(true));
        // Wayland: no place of the window's own (the system's).
        let spot = spot.filter(|_| !wayland());
        let view = CenterView {
            title: format!("Queqiao - {}", tr("Control center")),
            items,
            checks,
            spot,
            // Laid out again at the first frame, for the screen's pixels per point (0: not known yet).
            layout: Layout {
                ppp: 0.0,
                ..Layout::new(spot, 1.0, None)
            },
            open: groups.first().copied(),
            picker: None,
            wheel: 0.,
            side: groups.get(1).copied(),
            hover: [None; 3],
            level: 0,
            scroll: [0.0; 3],
            dragging: None,
            waiting: None,
            heading: None,
            cut: None,
            next_cut: None,
            shown: false,
            since: Instant::now(),
            choices: choices.clone(),
            alive: alive.clone(),
            focused_once: false,
            done: false,
            drawn: None,
        };
        Ok(ControlCenter {
            _opened: gui::open(Box::new(view))?,
            choices,
            alive,
        })
    }

    /// The window as a handle (tests: its picture).
    pub(crate) fn hwnd(&self) -> super::Hwnd {
        self._opened.hwnd()
    }

    /// Still open (not closed by a choice, Esc or a click elsewhere).
    pub(crate) fn is_open(&self) -> bool {
        self.alive.load(Ordering::Relaxed)
    }

    pub(crate) fn take(&self) -> Vec<Choice> {
        self.choices
            .lock()
            .map(|mut choices| std::mem::take(&mut *choices))
            .unwrap_or_default()
    }
}
