//! The session window on X11, with the API of Windows' window.rs: input in the window collected as [`WindowEvent`]s
//! (keys as the protocol's scancodes, through the evdev table), `pump` called from the session's own loop, full screen
//! and "always on top" through the window manager (EWMH), the game mouse (the pointer held in the window, moves as
//! deltas), shortcuts sent while the window has the keyboard (a keyboard grab), the boss key as a global key grab.
//! The session menu opens from the session bar's More (overlay.rs, whose clicks come as _QUEQIAO_BAR messages), in a
//! window of its own while the session goes on.
//!
//! The window has Queqiao's own title bar (title_bar.rs: the other PC's name, its screens as tabs, "+", the control
//! center, the window's buttons; the user's request, 2026-12-03, as on Windows) instead of the window manager's: the
//! window asks for no frame (_MOTIF_WM_HINTS) and the bar is a child window at its top; the picture is below it, and
//! the pointer's place on the picture is counted from there. Dragged by the bar, the window is moved by the window
//! manager (_NET_WM_MOVERESIZE), as by its own title bar; its edges resize it the same way (thin input-only child
//! windows along them, each with its arrow). In full screen there is no bar and the floating bar shows instead.
//!
//! A tab dragged off the bar comes as `ScreenAction::Detach`; the session makes that screen's own window
//! (`new_detached`), which follows the pointer (`follow_pointer`: the window manager moves it while the button is held)
//! and tells where it is let go (`set_move_watch`): over the session window's bar (`bar_contains`), it goes back.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use queqiao_input::scancode::scancode_from_evdev;
use x11rb::connection::{Connection, RequestConnection};
use x11rb::protocol::Event;
use x11rb::protocol::randr::ConnectionExt as _;
use x11rb::protocol::xproto::{
    AtomEnum, ButtonPressEvent, ButtonReleaseEvent, ChangeWindowAttributesAux, ClientMessageEvent,
    ConfigureWindowAux, ConnectionExt as _, CreateGCAux, CreateWindowAux, EventMask, GrabMode,
    GrabStatus, ImageFormat, KeyButMask, ModMask, MotionNotifyEvent, PropMode, StackMode,
    Window as XWindow, WindowClass,
};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

use super::cursor::{RemoteCursor, XCursor};
use super::title_bar::{HEIGHT, Part, Press, TitleBar};
use super::{Result, x11_error};
use crate::model::{ScreenAction, ScreenTab, WindowEvent};
use crate::panel::PanelItem;
use crate::view::{
    Axis, BarPress, PictureScale, Placement, SCROLL_BAR_INSET, SCROLL_BAR_THICKNESS,
    SCROLL_BAR_THUMB, SCROLL_BAR_THUMB_DRAGGED, SCROLL_BAR_THUMB_HOVER, SCROLL_BAR_TRACK,
    SCROLL_BAR_WHEEL_STEP, ScrollBars, Span, place, scroll_bars,
};

x11rb::atom_manager! {
    pub(super) Atoms: AtomsCookie {
        WM_PROTOCOLS,
        WM_DELETE_WINDOW,
        UTF8_STRING,
        _NET_WM_NAME,
        _NET_WM_STATE,
        _NET_WM_STATE_FULLSCREEN,
        _NET_WM_STATE_ABOVE,
        _NET_WM_STATE_MAXIMIZED_VERT,
        _NET_WM_STATE_MAXIMIZED_HORZ,
        WM_CHANGE_STATE,
        _NET_WM_WINDOW_OPACITY,
        _NET_WM_STATE_HIDDEN,
        _NET_WM_MOVERESIZE,
        _NET_ACTIVE_WINDOW,
        _MOTIF_WM_HINTS,
        _QUEQIAO_BAR,
    }
}

/// Where the pointer is while the window is dragged by its title bar (on the screen), and where it is let go (true).
pub type MoveWatch = Box<dyn FnMut(i32, i32, bool)>;

/// The resize borders' width (pixels).
const EDGE: i32 = 4;
/// _NET_WM_MOVERESIZE's "move" (0 to 7 are the edges, from the top left round to the left).
const MOVE: u32 = 8;
/// The X cursor font's glyphs for each edge (top left, top, top right, right, bottom right, bottom, bottom left, left),
/// and its arrow (XC_left_ptr).
const EDGE_CURSORS: [u16; 8] = [134, 138, 136, 96, 14, 16, 12, 70];
const ARROW: u16 = 68;
/// Two clicks on the title bar's free room this close in time (ms) and place (pixels) maximise the window.
const DOUBLE_CLICK: (u32, i16) = (400, 4);
/// A press on the title bar's free room moves the window once the pointer went this far (pixels).
const DRAG_START: i16 = 3;

/// Each session window's title bar height now (0: none, as in full screen), for its overlays (their own X connection,
/// in this process): the floating bar shows only where the window has no title bar.
static BAR_HEIGHTS: Mutex<Vec<(u32, i32)>> = Mutex::new(Vec::new());

/// The title bar's height of the session window `window` now (0: none).
pub(super) fn bar_height_of(window: u32) -> i32 {
    BAR_HEIGHTS
        .lock()
        .ok()
        .and_then(|heights| {
            heights
                .iter()
                .find(|(at, _)| *at == window)
                .map(|(_, h)| *h)
        })
        .unwrap_or(0)
}

fn set_bar_height(window: u32, height: Option<i32>) {
    if let Ok(mut heights) = BAR_HEIGHTS.lock() {
        heights.retain(|(at, _)| *at != window);
        if let Some(height) = height {
            heights.push((window, height));
        }
    }
}

/// Tests: a part of the title bar by name ("tab N", "close N", "add", "merge", "minimize", "maximize", "close").
fn test_part(name: &str) -> Option<Part> {
    match name.split_once(' ') {
        Some(("tab", n)) => n.parse().ok().map(Part::Tab),
        Some(("close", n)) => n.parse().ok().map(Part::CloseTab),
        _ => match name {
            "add" => Some(Part::Add),
            "merge" => Some(Part::Merge),
            "minimize" => Some(Part::Minimize),
            "maximize" => Some(Part::Maximize),
            "close" => Some(Part::Close),
            _ => None,
        },
    }
}

/// A cursor of the X cursor font, white on black as the font's own (an arrow, the resize arrows).
fn font_cursor(connection: &RustConnection, glyph: u16) -> Result<u32> {
    let font = connection.generate_id().map_err(x11_error)?;
    let cursor = connection.generate_id().map_err(x11_error)?;
    connection.open_font(font, b"cursor").map_err(x11_error)?;
    connection
        .create_glyph_cursor(
            cursor,
            font,
            font,
            glyph,
            glyph + 1,
            0,
            0,
            0,
            0xFFFF,
            0xFFFF,
            0xFFFF,
        )
        .map_err(x11_error)?;
    connection.close_font(font).map_err(x11_error)?;
    Ok(cursor)
}

/// An event handled for longer than this is reported (`take_slow_messages`).
const SLOW: Duration = Duration::from_millis(50);

/// The X window is passed around as Windows' HWND (`.0` its number).
pub use crate::desktop::{Hwnd, Rect};

pub struct Window {
    pub(super) connection: RustConnection,
    pub(super) window: XWindow,
    root: XWindow,
    pub(super) depth: u8,
    atoms: Atoms,
    size: (u32, u32),
    visible: Cell<bool>,
    /// Minimised (the window manager's _NET_WM_STATE_HIDDEN).
    hidden: Cell<bool>,
    /// Part of the picture lost since the viewer last asked (uncovered, or the window resized).
    repaint: Cell<bool>,
    /// The GPU's window over the picture (gl.rs), whose exposures ask for a repaint too; 0 without one.
    picture_window: Cell<u32>,
    pub(super) video_child: std::sync::Arc<std::sync::atomic::AtomicU32>,
    closed: Cell<bool>,
    full_screen: bool,
    on_top: Cell<bool>,
    opacity: Cell<u8>,
    game_mouse: bool,
    send_shortcuts: bool,
    keyboard_grabbed: bool,
    focused: bool,
    pointer_hidden: Cell<bool>,
    /// That PC's pointer shape as this window's cursor, and the invisible one.
    remote_cursor: Option<XCursor>,
    hidden_cursor: RefCell<Option<XCursor>>,
    /// Hotkeys grabbed on the root window: id, modifiers, keycode.
    hotkeys: RefCell<Vec<(i32, u16, u8)>>,
    /// The session menu's items (id, text, checked): kept for the session bar to come.
    menu: RefCell<Vec<(u16, String, bool)>>,
    /// The control center: its items, the menu's check marks, the window while open.
    panel: RefCell<Vec<PanelItem>>,
    checks: RefCell<HashMap<u16, bool>>,
    /// How many times the items or check marks changed (`panel_changes`).
    panel_changes: Cell<u64>,
    center: RefCell<Option<crate::desktop::control_center::ControlCenter>>,
    events: RefCell<Vec<WindowEvent>>,
    slow: Vec<String>,
    /// The title bar: its state, its child window and the context its picture is put with; whether it shows (not in
    /// full screen).
    bar: RefCell<TitleBar>,
    bar_window: XWindow,
    bar_gc: u32,
    bar_shown: Cell<bool>,
    /// The resize borders (input-only child windows), in _NET_WM_MOVERESIZE's order of the edges.
    edges: [XWindow; 8],
    /// Maximised (the window manager's _NET_WM_STATE): no resize borders then, and the bar's button restores.
    maximized: Cell<bool>,
    /// A press on the bar's free room not yet a drag (where on the screen), and the last click there (time, place).
    caption_press: Option<(i16, i16)>,
    last_click: Option<(u32, i16, i16)>,
    /// The mouse buttons pressed on the picture (bit 0 left, 1 right, 2 middle, 3 and 4 the side buttons): a release
    /// goes to that PC only after its press did.
    held: Cell<u8>,
    /// A screen's own window just shown under the pointer: in front once mapped, and moved with the pointer while the
    /// button is held.
    follow: Cell<bool>,
    /// Told where the pointer is while the window manager moves the window from its bar (the last place told).
    move_watch: RefCell<Option<MoveWatch>>,
    moving: Cell<Option<(i32, i32)>>,
    /// How the picture fills the window (crate::view), the picture's size as last shown, the part shown's top left
    /// (at its own size), a scroll bar's thumb being dragged (its bar, how far into the thumb), the bar under the
    /// pointer; the bars' drawing context (the window's).
    scale: Cell<PictureScale>,
    picture: Cell<(u32, u32)>,
    scroll: Cell<(u32, u32)>,
    scroll_drag: Cell<Option<(Axis, i32)>>,
    scroll_hover: Cell<Option<Axis>>,
    scroll_gc: u32,
}

impl Window {
    /// A window whose drawing area is `width` x `height`.
    pub fn new(title: &str, width: i32, height: i32) -> Result<Self> {
        Self::create(title, width, height, true, false, false)
    }

    /// A screen's own window (one of that PC's screens dragged off the session window's title bar): its bar has the
    /// screen's tab, and at the top right a button that puts it back into the session window instead of closing it
    /// (closing it does the same: `ScreenAction::Merge`). Not shown until `follow_pointer`.
    pub fn new_detached(title: &str, width: i32, height: i32) -> Result<Self> {
        Self::create(title, width, height, false, false, true)
    }

    /// As [`Window::new`], never shown (until [`Window::set_visible`]): a session for files or a command line only.
    pub fn new_hidden(title: &str, width: i32, height: i32) -> Result<Self> {
        Self::create(title, width, height, false, false, false)
    }

    /// As [`Window::new`], maximized from the start (EWMH: the state set before the window is mapped); `width` x
    /// `height` when it is restored.
    pub fn new_maximized(title: &str, width: i32, height: i32) -> Result<Self> {
        Self::create(title, width, height, true, true, false)
    }

    fn create(
        title: &str,
        width: i32,
        height: i32,
        shown: bool,
        maximized: bool,
        detached: bool,
    ) -> Result<Self> {
        let (connection, screen_number) = x11rb::connect(None).map_err(x11_error)?;
        let screen = connection.setup().roots[screen_number].clone();
        let atoms = Atoms::new(&connection)
            .map_err(x11_error)?
            .reply()
            .map_err(x11_error)?;
        let window = connection.generate_id().map_err(x11_error)?;
        // The drawing area below the title bar.
        let (width, height) = (
            width.clamp(64, 16384) as u16,
            (height.clamp(64, 16384) + HEIGHT) as u16,
        );
        let events = EventMask::KEY_PRESS
            | EventMask::KEY_RELEASE
            | EventMask::BUTTON_PRESS
            | EventMask::BUTTON_RELEASE
            | EventMask::POINTER_MOTION
            | EventMask::FOCUS_CHANGE
            | EventMask::STRUCTURE_NOTIFY
            | EventMask::PROPERTY_CHANGE
            | EventMask::EXPOSURE;
        connection
            .create_window(
                screen.root_depth,
                window,
                screen.root,
                0,
                0,
                width,
                height,
                0,
                WindowClass::INPUT_OUTPUT,
                screen.root_visual,
                &CreateWindowAux::new()
                    .background_pixel(screen.black_pixel)
                    .event_mask(events),
            )
            .map_err(x11_error)?;
        connection
            .change_property32(
                PropMode::REPLACE,
                window,
                atoms.WM_PROTOCOLS,
                AtomEnum::ATOM,
                &[atoms.WM_DELETE_WINDOW],
            )
            .map_err(x11_error)?;
        // No title bar or frame of the window manager's: the window has its own bar (Motif's hints: decorations
        // given, none).
        connection
            .change_property32(
                PropMode::REPLACE,
                window,
                atoms._MOTIF_WM_HINTS,
                atoms._MOTIF_WM_HINTS,
                &[2, 0, 0, 0, 0],
            )
            .map_err(x11_error)?;
        // The bar: a child window at the top with the usual arrow (else it would take the window's cursor, that PC's
        // pointer shape), drawn by `draw_bar`.
        let arrow = font_cursor(&connection, ARROW)?;
        let bar_window = connection.generate_id().map_err(x11_error)?;
        connection
            .create_window(
                x11rb::COPY_DEPTH_FROM_PARENT,
                bar_window,
                window,
                0,
                0,
                width,
                HEIGHT as u16,
                0,
                WindowClass::INPUT_OUTPUT,
                x11rb::COPY_FROM_PARENT,
                &CreateWindowAux::new()
                    .background_pixel(0x0014_1A3B)
                    .event_mask(
                        EventMask::EXPOSURE
                            | EventMask::BUTTON_PRESS
                            | EventMask::BUTTON_RELEASE
                            | EventMask::POINTER_MOTION
                            | EventMask::LEAVE_WINDOW,
                    )
                    .cursor(arrow),
            )
            .map_err(x11_error)?;
        connection.free_cursor(arrow).map_err(x11_error)?;
        connection.map_window(bar_window).map_err(x11_error)?;
        let bar_gc = connection.generate_id().map_err(x11_error)?;
        connection
            .create_gc(bar_gc, bar_window, &CreateGCAux::new())
            .map_err(x11_error)?;
        let scroll_gc = connection.generate_id().map_err(x11_error)?;
        connection
            .create_gc(scroll_gc, window, &CreateGCAux::new())
            .map_err(x11_error)?;
        // The resize borders: input-only windows along the edges (over the bar's top and the picture's sides), each
        // with its arrow; a press there has the window manager resize the window.
        let mut edges = [0u32; 8];
        for (edge, glyph) in edges.iter_mut().zip(EDGE_CURSORS) {
            let cursor = font_cursor(&connection, glyph)?;
            *edge = connection.generate_id().map_err(x11_error)?;
            connection
                .create_window(
                    0,
                    *edge,
                    window,
                    0,
                    0,
                    1,
                    1,
                    0,
                    WindowClass::INPUT_ONLY,
                    x11rb::COPY_FROM_PARENT,
                    &CreateWindowAux::new()
                        .event_mask(EventMask::BUTTON_PRESS)
                        .cursor(cursor),
                )
                .map_err(x11_error)?;
            connection.free_cursor(cursor).map_err(x11_error)?;
        }
        let mut bar = TitleBar::new(detached);
        bar.set_width(i32::from(width));
        bar.set_maximized(maximized);
        let window = Window {
            connection,
            window,
            root: screen.root,
            depth: screen.root_depth,
            atoms,
            size: (u32::from(width), u32::from(height)),
            visible: Cell::new(shown || !detached),
            hidden: Cell::new(false),
            repaint: Cell::new(false),
            picture_window: Cell::new(0),
            video_child: Default::default(),
            closed: Cell::new(false),
            full_screen: false,
            on_top: Cell::new(false),
            opacity: Cell::new(100),
            game_mouse: false,
            send_shortcuts: false,
            keyboard_grabbed: false,
            focused: false,
            pointer_hidden: Cell::new(false),
            remote_cursor: None,
            hidden_cursor: RefCell::new(None),
            hotkeys: RefCell::new(Vec::new()),
            menu: RefCell::new(Vec::new()),
            panel: RefCell::new(Vec::new()),
            checks: RefCell::new(HashMap::new()),
            panel_changes: Cell::new(0),
            center: RefCell::new(None),
            events: RefCell::new(Vec::new()),
            slow: Vec::new(),
            bar: RefCell::new(bar),
            bar_window,
            bar_gc,
            bar_shown: Cell::new(true),
            edges,
            maximized: Cell::new(maximized),
            caption_press: None,
            last_click: None,
            held: Cell::new(0),
            follow: Cell::new(false),
            move_watch: RefCell::new(None),
            moving: Cell::new(None),
            scale: Cell::new(PictureScale::Fit),
            picture: Cell::new((0, 0)),
            scroll: Cell::new((0, 0)),
            scroll_drag: Cell::new(None),
            scroll_hover: Cell::new(None),
            scroll_gc,
        };
        set_bar_height(window.window, Some(HEIGHT));
        window.place_children();
        window.set_title(title);
        if maximized {
            window
                .connection
                .change_property32(
                    PropMode::REPLACE,
                    window.window,
                    window.atoms._NET_WM_STATE,
                    AtomEnum::ATOM,
                    &[
                        window.atoms._NET_WM_STATE_MAXIMIZED_VERT,
                        window.atoms._NET_WM_STATE_MAXIMIZED_HORZ,
                    ],
                )
                .map_err(x11_error)?;
        }
        if shown {
            window
                .connection
                .map_window(window.window)
                .map_err(x11_error)?;
        }
        window.connection.flush().map_err(x11_error)?;
        Ok(window)
    }

    /// The session menu's items (shown by the bar's More).
    pub fn add_menu_items(&self, items: &[(u16, &str)]) {
        self.menu.borrow_mut().extend(
            items
                .iter()
                .map(|(id, text)| (*id, text.to_string(), false)),
        );
    }

    /// The control center's items (the floating bar's "Control center" opens it); its check marks follow
    /// `check_menu_item`.
    pub fn set_panel(&self, items: Vec<PanelItem>) {
        if *self.panel.borrow() != items {
            *self.panel.borrow_mut() = items;
            self.panel_changed();
        }
    }

    /// Changes the control center's items.
    pub fn update_panel(&self, change: impl FnOnce(&mut Vec<PanelItem>)) {
        change(&mut self.panel.borrow_mut());
        self.panel_changed();
    }

    /// How many times the control center's items or check marks changed: a screen's own window takes them again when
    /// this changes (`panel_snapshot`).
    pub fn panel_changes(&self) -> u64 {
        self.panel_changes.get()
    }

    /// The control center's items and check marks as they are now (a screen's own window shows the session's).
    pub fn panel_snapshot(&self) -> (Vec<PanelItem>, HashMap<u16, bool>) {
        (self.panel.borrow().clone(), self.checks.borrow().clone())
    }

    fn panel_changed(&self) {
        self.panel_changes
            .set(self.panel_changes.get().wrapping_add(1));
    }

    /// Tests: the control center's item `id` chosen, as the control center gives it (the window's menu command).
    pub fn choose_for_test(&self, id: u16) {
        self.events.borrow_mut().push(WindowEvent::Menu(id));
    }

    pub fn panel_offers(&self, id: u16) -> bool {
        self.panel.borrow().iter().any(|item| item.contains_enabled_action(id))
    }

    /// Opens the control center (tests: with `groups` open: a group of the column, then one inside it), or closes it
    /// when it is open. `anchor`: where the bar's Control center button ends (its bottom right, in this window), as
    /// Windows takes it: the column opens under it, its right edge there. (0, 0): not known (the bar tucked away); then
    /// at the window's top right, under the bar.
    pub fn open_panel(&self, anchor: (i32, i32), groups: &[usize]) {
        if self.panel_open() {
            *self.center.borrow_mut() = None;
            return;
        }
        let top = if self.bar_shown.get() { HEIGHT } else { 0 };
        let spot = self.screen_origin().map(|(x, y)| {
            let (right, top) = if anchor == (0, 0) {
                (x + self.size.0 as i32 - 10, y + top + 52)
            } else {
                (x + anchor.0, y + anchor.1 + 6)
            };
            crate::desktop::control_center::Spot {
                right,
                top,
                area: self.usable_area(),
            }
        });
        let center = crate::desktop::control_center::ControlCenter::open(
            self.panel.borrow().clone(),
            self.checks.borrow().clone(),
            spot,
            groups,
        );
        *self.center.borrow_mut() = center.ok();
    }

    /// The monitor the window is on, less what the desktop's panels take (_NET_WORKAREA, where the window manager
    /// gives it).
    fn usable_area(&self) -> Rect {
        let screen = &self.connection.setup().roots[0];
        let monitor = self.monitor_rect().unwrap_or(Rect {
            left: 0,
            top: 0,
            right: screen.width_in_pixels.into(),
            bottom: screen.height_in_pixels.into(),
        });
        let work = self
            .connection
            .intern_atom(false, b"_NET_WORKAREA")
            .ok()
            .and_then(|cookie| cookie.reply().ok())
            .and_then(|atom| {
                self.connection
                    .get_property(false, self.root, atom.atom, AtomEnum::CARDINAL, 0, 4)
                    .ok()?
                    .reply()
                    .ok()
            })
            .and_then(|reply| {
                let values: Vec<i32> = reply.value32()?.map(|value| value as i32).collect();
                match values[..] {
                    [left, top, width, height] if width > 0 && height > 0 => Some(Rect {
                        left,
                        top,
                        right: left + width,
                        bottom: top + height,
                    }),
                    _ => None,
                }
            });
        match work {
            Some(work)
                if work.left.max(monitor.left) < work.right.min(monitor.right)
                    && work.top.max(monitor.top) < work.bottom.min(monitor.bottom) =>
            {
                Rect {
                    left: work.left.max(monitor.left),
                    top: work.top.max(monitor.top),
                    right: work.right.min(monitor.right),
                    bottom: work.bottom.min(monitor.bottom),
                }
            }
            _ => monitor,
        }
    }

    /// The control center is open.
    pub fn panel_open(&self) -> bool {
        self.center
            .borrow()
            .as_ref()
            .is_some_and(crate::desktop::control_center::ControlCenter::is_open)
    }

    /// Tests: a picture of the open control center (a window of its own here).
    pub fn save_panel_picture(&self, path: &std::path::Path) -> std::io::Result<()> {
        match self.center.borrow().as_ref() {
            Some(center) => super::forms::save_screen_picture(center.hwnd(), path),
            None => Err(std::io::Error::other("the control center is not open")),
        }
    }

    /// The window's top left on the screen.
    fn screen_origin(&self) -> Option<(i32, i32)> {
        let root = self.connection.setup().roots.first()?.root;
        let reply = self
            .connection
            .translate_coordinates(self.window, root, 0, 0)
            .ok()?
            .reply()
            .ok()?;
        Some((i32::from(reply.dst_x), i32::from(reply.dst_y)))
    }

    /// The control center's choices as menu commands and values.
    fn take_choices(&self) {
        let choices = match self.center.borrow().as_ref() {
            Some(center) => center.take(),
            None => return,
        };
        for choice in choices {
            let event = match choice {
                crate::desktop::control_center::Choice::Menu(id) => WindowEvent::Menu(id),
                crate::desktop::control_center::Choice::Value(id, value) => {
                    crate::panel::set_value(&mut self.panel.borrow_mut(), id, value);
                    self.panel_changed();
                    WindowEvent::Value { id, value }
                }
            };
            self.events.borrow_mut().push(event);
        }
        if !self.panel_open() && self.center.borrow().is_some() {
            *self.center.borrow_mut() = None;
        }
    }

    pub fn add_submenu(&self, _title: &str, items: &[(u16, &str)]) {
        self.add_menu_items(items);
    }

    /// The submenu's items made again (that PC's screens, told again when they change): those with `ids` go first.
    pub fn replace_submenu(&self, title: &str, items: &[(u16, &str)], ids: std::ops::Range<u16>) {
        self.menu
            .borrow_mut()
            .retain(|(id, _, _)| !ids.contains(id));
        self.add_submenu(title, items);
    }

    /// A notice of the session's for a few seconds (None: none), shown in the title bar's free room. True: the window
    /// shows it there (else the caller puts it in the window's title).
    pub fn set_bar_notice(&self, text: Option<&str>) -> bool {
        if self.bar.borrow_mut().set_notice(text) {
            self.draw_bar();
        }
        true
    }

    /// Whether the screens' tabs may be dragged off the title bar (`ScreenAction::Detach`).
    pub fn set_detach(&self, on: bool) {
        self.bar.borrow_mut().set_detach(on);
    }

    /// A screen's own window is dragged over this window's title bar (or not): the bar shows where it would go back.
    pub fn set_drop_hint(&self, on: bool) {
        if self.bar.borrow_mut().set_drop_hint(on) {
            self.draw_bar();
        }
    }

    /// Whether the point `x`, `y` on the screen is over this window's title bar (as it is shown now: not minimised,
    /// not full screen).
    pub fn bar_contains(&self, x: i32, y: i32) -> bool {
        if !self.bar_shown.get() || !self.visible.get() || self.hidden.get() {
            return false;
        }
        let Some((left, top)) = self.screen_origin() else {
            return false;
        };
        x >= left && x < left + self.size.0 as i32 && y >= top && y < top + HEIGHT
    }

    /// Tests: the title bar's tabs as shown, the one shown and whether "+" is offered.
    pub fn screen_tabs(&self) -> (Vec<ScreenTab>, usize, bool) {
        self.bar.borrow().tabs()
    }

    /// Tests: a click on a part of the title bar, as the mouse gives it ("tab N", "close N", "add", "merge").
    pub fn click_title_bar_for_test(&self, part: &str) -> bool {
        let Some(place) = test_part(part).and_then(|part| self.bar.borrow_mut().part_place(part))
        else {
            return false;
        };
        let (x, y) = (
            (place.left + place.right) / 2,
            (place.top + place.bottom) / 2,
        );
        let clicked = {
            let mut bar = self.bar.borrow_mut();
            match bar.press(x, y) {
                Press::Part(_) => bar.release(x, y).flatten(),
                Press::Caption => None,
            }
        };
        if let Some(part) = clicked {
            self.bar_click(part);
        }
        self.draw_bar();
        true
    }

    /// Tests: where a part of the title bar is on the screen (its middle): as `click_title_bar_for_test` names them,
    /// and "minimize", "maximize", "close", or "room" (the free room the window is dragged by).
    pub fn title_bar_point_for_test(&self, part: &str) -> Option<(i32, i32)> {
        let (left, top) = self.screen_origin()?;
        let mut bar = self.bar.borrow_mut();
        if part == "room" {
            let right = bar.part_place(Part::Minimize)?.left;
            return Some((left + right - 30, top + HEIGHT / 2));
        }
        let place = bar.part_place(test_part(part)?)?;
        Some((
            left + (place.left + place.right) / 2,
            top + (place.top + place.bottom) / 2,
        ))
    }

    /// Tests: the window's top left on the screen.
    pub fn screen_origin_for_test(&self) -> Option<(i32, i32)> {
        self.screen_origin()
    }

    /// What the title bar shows: the other PC's name, a tab for each of its screens (`current` is shown) and "+" to
    /// add one (`can_add`). Clicks come as [`WindowEvent::Screen`].
    pub fn set_screen_tabs(&self, name: &str, tabs: &[ScreenTab], current: usize, can_add: bool) {
        if self.bar.borrow_mut().set_tabs(name, tabs, current, can_add) {
            self.draw_bar();
        }
    }

    /// Where the pointer is while this window is dragged by its title bar, and where it is let go.
    pub fn set_move_watch(&self, watch: Option<MoveWatch>) {
        *self.move_watch.borrow_mut() = watch;
    }

    /// A screen's own window just made from a tab dragged off: shown with its tab under the pointer, in front, and
    /// moved on with the pointer while the button that dragged the tab is held (the window manager moves it, from when
    /// it is mapped). False when the button was let go already (shown where the pointer is).
    pub fn follow_pointer(&self) -> bool {
        let (x, y, held) = self.pointer().unwrap_or((0, 0, false));
        let (tab_x, tab_y) = self
            .bar
            .borrow_mut()
            .part_place(Part::Tab(0))
            .map_or((60, HEIGHT / 2), |tab| {
                ((tab.left + tab.right) / 2, (tab.top + tab.bottom) / 2)
            });
        let (left, top) = (x - tab_x, y - tab_y);
        // Where the program puts it (WM_NORMAL_HINTS: the place and size given, as asked by the person's action).
        const US_POSITION: u32 = 1;
        const US_SIZE: u32 = 2;
        const P_POSITION: u32 = 4;
        const P_SIZE: u32 = 8;
        let mut hints = [0u32; 18];
        hints[0] = US_POSITION | US_SIZE | P_POSITION | P_SIZE;
        hints[1] = left as u32;
        hints[2] = top as u32;
        hints[3] = self.size.0;
        hints[4] = self.size.1;
        let _ = self.connection.change_property32(
            PropMode::REPLACE,
            self.window,
            AtomEnum::WM_NORMAL_HINTS,
            AtomEnum::WM_SIZE_HINTS,
            &hints,
        );
        let _ = self.connection.configure_window(
            self.window,
            &ConfigureWindowAux::new()
                .x(left)
                .y(top)
                .stack_mode(StackMode::ABOVE),
        );
        self.follow.set(true);
        self.visible.set(true);
        let _ = self.connection.map_window(self.window);
        let _ = self.connection.flush();
        held
    }

    /// Brings the window to the front with the keyboard (the window manager decides: _NET_ACTIVE_WINDOW from the
    /// program). True: asked.
    pub fn take_keyboard_from_queqiao(&self) -> bool {
        let message = ClientMessageEvent::new(
            32,
            self.window,
            self.atoms._NET_ACTIVE_WINDOW,
            [1, 0, 0, 0, 0],
        );
        let mask = EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY;
        let _ = self.connection.send_event(false, self.root, mask, message);
        let _ = self.connection.flush();
        true
    }

    /// The pointer on the screen, and whether the left button is held.
    fn pointer(&self) -> Option<(i32, i32, bool)> {
        let reply = self
            .connection
            .query_pointer(self.root)
            .ok()?
            .reply()
            .ok()?;
        Some((
            i32::from(reply.root_x),
            i32::from(reply.root_y),
            reply.mask.contains(KeyButMask::BUTTON1),
        ))
    }

    /// The title bar's height now (0 in full screen): the picture is below it.
    fn top(&self) -> i32 {
        if self.bar_shown.get() { HEIGHT } else { 0 }
    }

    /// Where the picture starts in the window (below the title bar).
    pub(super) fn picture_top(&self) -> i16 {
        self.top() as i16
    }

    /// The bar and the resize borders put where they go (after a change of size, of full screen or of maximised).
    fn place_children(&self) {
        let (width, height) = (self.size.0 as i32, self.size.1 as i32);
        let _ = if self.bar_shown.get() {
            let _ = self.connection.configure_window(
                self.bar_window,
                &ConfigureWindowAux::new()
                    .x(0)
                    .y(0)
                    .width(width.max(1) as u32)
                    .height(HEIGHT as u32),
            );
            self.connection.map_window(self.bar_window)
        } else {
            self.connection.unmap_window(self.bar_window)
        };
        let on = !self.full_screen && !self.maximized.get();
        let (e, c) = (EDGE, EDGE * 2);
        let places = [
            (0, 0, c, e),
            (c, 0, width - 2 * c, e),
            (width - c, 0, c, e),
            (width - e, e, e, height - e - c),
            (width - c, height - c, c, c),
            (c, height - e, width - 2 * c, e),
            (0, height - c, c, c),
            (0, e, e, height - e - c),
        ];
        for (edge, (x, y, w, h)) in self.edges.iter().zip(places) {
            let _ = self.connection.configure_window(
                *edge,
                &ConfigureWindowAux::new()
                    .x(x)
                    .y(y)
                    .width(w.max(1) as u32)
                    .height(h.max(1) as u32)
                    .stack_mode(StackMode::ABOVE),
            );
            let _ = if on {
                self.connection.map_window(*edge)
            } else {
                self.connection.unmap_window(*edge)
            };
        }
        let _ = self.connection.flush();
        // The scroll bars where the new size puts them.
        self.scrolled();
    }

    /// The title bar's picture put on its window (in bands that fit a request).
    fn draw_bar(&self) {
        if !self.bar_shown.get() {
            return;
        }
        let canvas = self.bar.borrow_mut().paint();
        let bytes = canvas.bytes();
        let row = canvas.width.max(1) as usize * 4;
        let band = ((self.connection.maximum_request_bytes() - 64) / row).max(1);
        for (index, rows) in bytes.chunks(band * row).enumerate() {
            let _ = self.connection.put_image(
                ImageFormat::Z_PIXMAP,
                self.bar_window,
                self.bar_gc,
                canvas.width as u16,
                (rows.len() / row) as u16,
                0,
                (index * band) as i16,
                0,
                self.depth,
                rows,
            );
        }
        let _ = self.connection.flush();
    }

    /// The window manager moves (MOVE) or resizes (an edge) the window from the pointer at (x, y) on the screen, while
    /// the button is held (the pointer is let go here first, for it to take).
    fn move_resize(&self, direction: u32, x: i16, y: i16) {
        let _ = self.connection.ungrab_pointer(x11rb::CURRENT_TIME);
        let message = ClientMessageEvent::new(
            32,
            self.window,
            self.atoms._NET_WM_MOVERESIZE,
            [i32::from(x) as u32, i32::from(y) as u32, direction, 1, 1],
        );
        let mask = EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY;
        let _ = self.connection.send_event(false, self.root, mask, message);
        let _ = self.connection.flush();
        if direction == MOVE && self.move_watch.borrow().is_some() {
            self.moving.set(Some((i32::MIN, i32::MIN)));
        }
    }

    /// A click on the title bar: the window's own buttons act here; the screens' are the session's; the control
    /// center opens under its button.
    fn bar_click(&self, part: Part) {
        let (tabs, current, _) = self.bar.borrow().tabs();
        let detached = self.bar.borrow().detached();
        let event = match part {
            Part::Tab(index) if !detached && index != current => tabs
                .get(index)
                .map(|tab| WindowEvent::Screen(ScreenAction::Show(tab.screen))),
            Part::Tab(_) => None,
            Part::CloseTab(index) => tabs
                .get(index)
                .map(|tab| WindowEvent::Screen(ScreenAction::Remove(tab.screen))),
            Part::Add => Some(WindowEvent::Screen(ScreenAction::Add)),
            Part::Merge => Some(WindowEvent::Screen(ScreenAction::Merge)),
            Part::Minimize => {
                self.set_minimized(true);
                None
            }
            Part::Maximize => {
                self.set_maximized(!self.maximized.get());
                None
            }
            Part::Close => {
                self.closed.set(true);
                None
            }
        };
        if let Some(event) = event {
            self.events.borrow_mut().push(event);
        }
    }

    /// The left button down on the bar.
    fn bar_press(&mut self, press: &ButtonPressEvent) {
        if press.detail != 1 {
            return;
        }
        let (x, y) = (i32::from(press.event_x), i32::from(press.event_y));
        match self.bar.get_mut().press(x, y) {
            Press::Part(_) => self.draw_bar(),
            // Dragged from here once the pointer moves a little; a click stays a click (two maximise).
            Press::Caption => self.caption_press = Some((press.root_x, press.root_y)),
        }
    }

    /// The pointer moved over the bar, or anywhere while a press of the bar's goes on (the bar has the pointer then).
    fn bar_motion(&mut self, motion: &MotionNotifyEvent) {
        if let Some((x, y)) = self.caption_press {
            if (motion.root_x - x).abs() > DRAG_START || (motion.root_y - y).abs() > DRAG_START {
                self.caption_press = None;
                self.last_click = None;
                self.move_resize(MOVE, x, y);
            }
            return;
        }
        let (x, y) = (i32::from(motion.event_x), i32::from(motion.event_y));
        let bar = self.bar.get_mut();
        // A tab dragged off the bar: that screen in a window of its own (the session makes it; it follows the pointer
        // from there, which is let go here for its window to take).
        if bar.pressing()
            && let Some(screen) = bar.tear_off(x, y)
        {
            let _ = self.connection.ungrab_pointer(x11rb::CURRENT_TIME);
            self.events
                .get_mut()
                .push(WindowEvent::Screen(ScreenAction::Detach {
                    screen,
                    x: i32::from(motion.root_x),
                    y: i32::from(motion.root_y),
                }));
            self.draw_bar();
            return;
        }
        if bar.pointer_at(x, y) {
            self.draw_bar();
        }
    }

    /// The left button up after a press on the bar.
    fn bar_release(&mut self, release: &ButtonReleaseEvent) {
        if release.detail != 1 {
            return;
        }
        if self.caption_press.take().is_some() {
            // A click on the free room: two in a row maximise the window (or restore it).
            let double = self.last_click.is_some_and(|(time, x, y)| {
                release.time.wrapping_sub(time) < DOUBLE_CLICK.0
                    && (release.root_x - x).abs() <= DOUBLE_CLICK.1
                    && (release.root_y - y).abs() <= DOUBLE_CLICK.1
            });
            if double {
                self.last_click = None;
                self.set_maximized(!self.maximized.get());
            } else {
                self.last_click = Some((release.time, release.root_x, release.root_y));
            }
            return;
        }
        let (x, y) = (i32::from(release.event_x), i32::from(release.event_y));
        let clicked = self.bar.get_mut().release(x, y);
        if clicked.is_some() {
            self.draw_bar();
        }
        if let Some(Some(part)) = clicked {
            self.bar_click(part);
        }
    }

    /// The window manager's states of the window changed: maximised (no resize borders, the button restores),
    /// minimised.
    fn states_changed(&mut self) {
        let states = self.states();
        self.hidden
            .set(states.contains(&self.atoms._NET_WM_STATE_HIDDEN));
        let maximized = states.contains(&self.atoms._NET_WM_STATE_MAXIMIZED_VERT)
            && states.contains(&self.atoms._NET_WM_STATE_MAXIMIZED_HORZ);
        if self.maximized.replace(maximized) != maximized {
            self.bar.get_mut().set_maximized(maximized);
            self.place_children();
            self.draw_bar();
        }
    }

    fn states(&self) -> Vec<u32> {
        self.connection
            .get_property(
                false,
                self.window,
                self.atoms._NET_WM_STATE,
                AtomEnum::ATOM,
                0,
                64,
            )
            .ok()
            .and_then(|cookie| cookie.reply().ok())
            .and_then(|reply| reply.value32().map(Iterator::collect))
            .unwrap_or_default()
    }

    pub fn rename_menu_item(&self, id: u16, text: &str) {
        if let Some(item) = self.menu.borrow_mut().iter_mut().find(|item| item.0 == id) {
            item.1 = text.to_string();
        }
        crate::panel::rename(&mut self.panel.borrow_mut(), id, text);
        self.panel_changed();
    }

    pub fn check_menu_item(&self, id: u16, checked: bool) {
        if let Some(item) = self.menu.borrow_mut().iter_mut().find(|item| item.0 == id) {
            item.2 = checked;
        }
        if self.checks.borrow_mut().insert(id, checked) != Some(checked) {
            self.panel_changed();
        }
    }

    /// That PC's pointer shape as this window's cursor (None: the usual arrow).
    pub fn set_remote_cursor(&mut self, cursor: Option<RemoteCursor>) {
        let made = cursor.and_then(|cursor| XCursor::new(&self.connection, self.root, &cursor));
        let old = std::mem::replace(&mut self.remote_cursor, made);
        self.apply_cursor();
        if let Some(old) = old {
            old.free(&self.connection);
        }
    }

    /// Hides the pointer over the window (that PC's pointer is hidden) or shows it again.
    pub fn set_pointer_hidden(&self, hidden: bool) {
        self.pointer_hidden.set(hidden);
        self.apply_cursor();
    }

    fn apply_cursor(&self) {
        let cursor = if self.pointer_hidden.get() || self.game_mouse {
            let mut hidden = self.hidden_cursor.borrow_mut();
            if hidden.is_none() {
                *hidden = XCursor::new(&self.connection, self.root, &RemoteCursor::invisible());
            }
            hidden.as_ref().map_or(0, |c| c.id)
        } else {
            self.remote_cursor.as_ref().map_or(0, |c| c.id)
        };
        let _ = self.connection.change_window_attributes(
            self.window,
            &ChangeWindowAttributesAux::new().cursor(cursor),
        );
        let _ = self.connection.flush();
    }

    /// Registers a key with `modifiers` (X modifier bits) and X keycode `key` anywhere on the display: it comes as
    /// [`WindowEvent::Hotkey`]. False if another program has it.
    pub fn register_hotkey(&self, id: i32, modifiers: u32, key: u32) -> bool {
        let (Ok(modifiers), Ok(key)) = (u16::try_from(modifiers), u8::try_from(key)) else {
            return false;
        };
        // With and without Caps Lock and Num Lock (Mod2), which X counts as modifiers too.
        let locks = [
            0u16,
            u16::from(ModMask::LOCK),
            u16::from(ModMask::M2),
            u16::from(ModMask::LOCK | ModMask::M2),
        ];
        let grabbed = locks.iter().all(|lock| {
            self.connection
                .grab_key(
                    true,
                    self.root,
                    ModMask::from(modifiers | lock),
                    key,
                    GrabMode::ASYNC,
                    GrabMode::ASYNC,
                )
                .ok()
                .and_then(|cookie| cookie.check().ok())
                .is_some()
        });
        if grabbed {
            self.hotkeys.borrow_mut().push((id, modifiers, key));
        } else {
            self.ungrab(modifiers, key);
        }
        grabbed
    }

    fn ungrab(&self, modifiers: u16, key: u8) {
        for lock in [
            0u16,
            u16::from(ModMask::LOCK),
            u16::from(ModMask::M2),
            u16::from(ModMask::LOCK | ModMask::M2),
        ] {
            let _ = self
                .connection
                .ungrab_key(key, self.root, ModMask::from(modifiers | lock));
        }
        let _ = self.connection.flush();
    }

    pub fn unregister_hotkey(&self, id: i32) {
        let removed: Vec<(i32, u16, u8)> = self
            .hotkeys
            .borrow()
            .iter()
            .copied()
            .filter(|h| h.0 == id)
            .collect();
        self.hotkeys.borrow_mut().retain(|h| h.0 != id);
        for (_, modifiers, key) in removed {
            self.ungrab(modifiers, key);
        }
    }

    /// For tests: as the hotkey pressed.
    pub fn press_hotkey(&self, id: i32) {
        self.events.borrow_mut().push(WindowEvent::Hotkey(id));
    }

    /// Shown and in front with the keyboard (the window manager decides): asked for by another viewer of this PC
    /// started for the same device (one window per device).
    pub fn come_forward(&self) {
        self.set_visible(true);
        let _ = self.take_keyboard_from_queqiao();
    }

    pub fn set_visible(&self, visible: bool) {
        self.visible.set(visible);
        let _ = if visible {
            self.connection.map_window(self.window)
        } else {
            self.connection.unmap_window(self.window)
        };
        let _ = self.connection.flush();
    }

    pub fn is_visible(&self) -> bool {
        self.visible.get()
    }

    /// Whether this PC's input method composes in the session window: never (the window takes keys from X itself, with
    /// no XIM or input method module), so keys go to that PC as they are, for its own input method.
    pub fn has_input_method(&self) -> bool {
        false
    }

    /// Maximises the window, or restores it (EWMH: both maximised states at once); tests.
    pub fn set_maximized(&self, on: bool) {
        let message = ClientMessageEvent::new(
            32,
            self.window,
            self.atoms._NET_WM_STATE,
            [
                u32::from(on),
                self.atoms._NET_WM_STATE_MAXIMIZED_VERT,
                self.atoms._NET_WM_STATE_MAXIMIZED_HORZ,
                1,
                0,
            ],
        );
        let mask = EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY;
        let _ = self.connection.send_event(false, self.root, mask, message);
        let _ = self.connection.flush();
    }

    /// Minimises the window (ICCCM: WM_CHANGE_STATE to IconicState), or restores it (mapped again); tests.
    pub fn set_minimized(&self, on: bool) {
        let _ = if on {
            const ICONIC_STATE: u32 = 3;
            let message = ClientMessageEvent::new(
                32,
                self.window,
                self.atoms.WM_CHANGE_STATE,
                [ICONIC_STATE, 0, 0, 0, 0],
            );
            let mask = EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY;
            self.connection.send_event(false, self.root, mask, message)
        } else {
            self.connection.map_window(self.window)
        };
        let _ = self.connection.flush();
    }

    /// Whether the window lost part of its picture since the last call (uncovered, resized): the viewer shows its
    /// last picture again, as a still remote screen sends no new one.
    /// Exposures of `child` (the GPU's window over the picture, present.rs) ask for the last picture again, as the
    /// session window's own do.
    pub(super) fn watch_exposure(&self, child: u32) {
        self.picture_window.set(child);
        let _ = self.connection.change_window_attributes(
            child,
            &ChangeWindowAttributesAux::new().event_mask(EventMask::EXPOSURE),
        );
        let _ = self.connection.flush();
    }

    pub fn needs_repaint(&self) -> bool {
        let child = self.video_child.load(std::sync::atomic::Ordering::Acquire);
        let changed = self.picture_window.replace(child) != child;
        if changed && child != 0 {
            self.watch_exposure(child);
        }
        self.repaint.replace(false) || changed
    }

    /// Game mouse: the pointer is held in the window (hidden, put back in the middle after each move) and moves go
    /// to that PC as deltas ([`WindowEvent::MouseDelta`]).
    pub fn set_game_mouse(&mut self, on: bool) {
        self.game_mouse = on;
        if on {
            let events =
                EventMask::POINTER_MOTION | EventMask::BUTTON_PRESS | EventMask::BUTTON_RELEASE;
            let _ = self.connection.grab_pointer(
                true,
                self.window,
                events,
                GrabMode::ASYNC,
                GrabMode::ASYNC,
                self.window,
                x11rb::NONE,
                x11rb::CURRENT_TIME,
            );
            self.warp_to_middle();
        } else {
            let _ = self.connection.ungrab_pointer(x11rb::CURRENT_TIME);
        }
        self.apply_cursor();
    }

    fn middle(&self) -> (i16, i16) {
        ((self.size.0 / 2) as i16, (self.size.1 / 2) as i16)
    }

    fn warp_to_middle(&self) {
        let (x, y) = self.middle();
        let _ = self
            .connection
            .warp_pointer(x11rb::NONE, self.window, 0, 0, 0, 0, x, y);
        let _ = self.connection.flush();
    }

    /// Shortcuts (Alt+Tab, the Windows key...) go to that PC while the window has the keyboard: it is grabbed then.
    pub fn set_send_shortcuts(&mut self, on: bool) {
        self.send_shortcuts = on;
        self.update_keyboard_grab();
    }

    fn update_keyboard_grab(&mut self) {
        let want = self.send_shortcuts && self.focused && self.visible.get();
        if want && !self.keyboard_grabbed {
            let grabbed = self
                .connection
                .grab_keyboard(
                    true,
                    self.window,
                    x11rb::CURRENT_TIME,
                    GrabMode::ASYNC,
                    GrabMode::ASYNC,
                )
                .ok()
                .and_then(|cookie| cookie.reply().ok())
                .is_some_and(|reply| reply.status == GrabStatus::SUCCESS);
            self.keyboard_grabbed = grabbed;
        } else if !want && self.keyboard_grabbed {
            let _ = self.connection.ungrab_keyboard(x11rb::CURRENT_TIME);
            self.keyboard_grabbed = false;
        }
        let _ = self.connection.flush();
    }

    pub fn is_sending_shortcuts(&self) -> bool {
        self.send_shortcuts
    }

    pub fn is_game_mouse(&self) -> bool {
        self.game_mouse
    }

    /// Asks the window manager to keep the window above others (or not).
    pub fn set_always_on_top(&self, on: bool) {
        self.on_top.set(on);
        self.net_wm_state(on, self.atoms._NET_WM_STATE_ABOVE);
    }

    pub fn is_full_screen(&self) -> bool {
        self.full_screen
    }

    /// Whether the window manager has the window maximized (both ways, EWMH).
    pub fn is_maximized(&self) -> bool {
        let states = self.states();
        states.contains(&self.atoms._NET_WM_STATE_MAXIMIZED_VERT)
            && states.contains(&self.atoms._NET_WM_STATE_MAXIMIZED_HORZ)
    }

    /// The window's opacity, 20 to 100 percent (the compositor applies it).
    pub fn set_opacity(&self, percent: u8) {
        let percent = percent.clamp(20, 100);
        self.opacity.set(percent);
        let value = (u64::from(percent) * u64::from(u32::MAX) / 100) as u32;
        let _ = if percent >= 100 {
            self.connection
                .delete_property(self.window, self.atoms._NET_WM_WINDOW_OPACITY)
        } else {
            self.connection.change_property32(
                PropMode::REPLACE,
                self.window,
                self.atoms._NET_WM_WINDOW_OPACITY,
                AtomEnum::CARDINAL,
                &[value],
            )
        };
        let _ = self.connection.flush();
    }

    pub fn opacity(&self) -> u8 {
        self.opacity.get()
    }

    /// Makes the drawing area `width` x `height` (not while full screen): the window is the bar higher.
    pub fn set_client_size(&self, width: u32, height: u32) {
        if self.full_screen {
            return;
        }
        let size = ConfigureWindowAux::new()
            .width(width.clamp(64, 16384))
            .height(height.clamp(64, 16384) + self.top() as u32);
        let _ = self.connection.configure_window(self.window, &size);
        let _ = self.connection.flush();
    }

    /// Full screen on the monitor the window is on (the window manager does it, EWMH): no title bar then (the
    /// floating bar instead).
    pub fn set_full_screen(&mut self, on: bool) {
        self.full_screen = on;
        self.bar_shown.set(!on);
        set_bar_height(self.window, Some(self.top()));
        self.place_children();
        self.repaint.set(true);
        self.net_wm_state(on, self.atoms._NET_WM_STATE_FULLSCREEN);
        self.draw_bar();
    }

    fn net_wm_state(&self, on: bool, state: u32) {
        let message = ClientMessageEvent::new(
            32,
            self.window,
            self.atoms._NET_WM_STATE,
            [u32::from(on), state, 0, 1, 0],
        );
        let mask = EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY;
        let _ = self.connection.send_event(false, self.root, mask, message);
        let _ = self.connection.flush();
    }

    /// The refresh rate of the monitor the window is on (RandR: its CRTC's mode), in Hz (None: not known).
    pub fn refresh_hz(&self) -> Option<u32> {
        let monitor = self.monitor_rect()?;
        let resources = self
            .connection
            .randr_get_screen_resources_current(self.root)
            .ok()?
            .reply()
            .ok()?;
        resources
            .crtcs
            .iter()
            .filter_map(|crtc| {
                self.connection
                    .randr_get_crtc_info(*crtc, resources.config_timestamp)
                    .ok()?
                    .reply()
                    .ok()
            })
            .filter(|crtc| {
                crtc.mode != 0
                    && i32::from(crtc.x) == monitor.left
                    && i32::from(crtc.y) == monitor.top
            })
            .filter_map(|crtc| resources.modes.iter().find(|mode| mode.id == crtc.mode))
            .filter_map(|mode| {
                let dots = u64::from(mode.htotal) * u64::from(mode.vtotal);
                (dots > 0).then(|| (f64::from(mode.dot_clock) / dots as f64).round() as u32)
            })
            .max()
            .filter(|hz| *hz > 1)
    }

    /// The monitor the window is on (RandR), or the whole screen.
    pub fn monitor_rect(&self) -> Option<Rect> {
        let place = self
            .connection
            .translate_coordinates(self.window, self.root, 0, 0)
            .ok()?
            .reply()
            .ok()?;
        let (x, y) = (
            i32::from(place.dst_x) + self.size.0 as i32 / 2,
            i32::from(place.dst_y) + self.size.1 as i32 / 2,
        );
        let monitors = self
            .connection
            .randr_get_monitors(self.root, true)
            .ok()
            .and_then(|cookie| cookie.reply().ok())
            .map(|reply| reply.monitors)
            .unwrap_or_default();
        let rect = |left: i32, top: i32, width: i32, height: i32| Rect {
            left,
            top,
            right: left + width,
            bottom: top + height,
        };
        monitors
            .iter()
            .map(|m| rect(m.x.into(), m.y.into(), m.width.into(), m.height.into()))
            .find(|r| (r.left..r.right).contains(&x) && (r.top..r.bottom).contains(&y))
            .or_else(|| {
                let screen = &self.connection.setup().roots[0];
                Some(rect(
                    0,
                    0,
                    screen.width_in_pixels.into(),
                    screen.height_in_pixels.into(),
                ))
            })
    }

    pub fn set_title(&self, title: &str) {
        let _ = self.connection.change_property8(
            PropMode::REPLACE,
            self.window,
            self.atoms._NET_WM_NAME,
            self.atoms.UTF8_STRING,
            title.as_bytes(),
        );
        let _ = self.connection.change_property8(
            PropMode::REPLACE,
            self.window,
            AtomEnum::WM_NAME,
            AtomEnum::STRING,
            title.as_bytes(),
        );
        let _ = self.connection.flush();
    }

    /// Asks the person to confirm (yes / no; no unless Yes is pressed).
    pub fn confirm(&self, title: &str, text: &str) -> bool {
        crate::desktop::dialogs::confirm(title, text)
    }

    pub fn hwnd(&self) -> Hwnd {
        Hwnd(self.window as usize)
    }

    /// The window's X id as a number, for another thread (a screen's own window's bar sends the session window its
    /// commands: `SessionOverlay::commands_to`).
    pub fn raw_handle(&self) -> usize {
        self.window as usize
    }

    /// Handles what came for the window. False once it was closed.
    pub fn pump(&mut self) -> bool {
        let mut pending = Vec::new();
        while let Ok(Some(event)) = self.connection.poll_for_event() {
            pending.push(event);
        }
        for index in 0..pending.len() {
            let started = Instant::now();
            // Key repeat: X sends a release and a press at the same time; only the press goes on (as Windows'
            // repeated key-down).
            if let Event::KeyRelease(release) = &pending[index]
                && let Some(Event::KeyPress(press)) = pending.get(index + 1)
                && press.detail == release.detail
                && press.time == release.time
            {
                continue;
            }
            self.handle(&pending[index]);
            if started.elapsed() > SLOW && self.slow.len() < 20 {
                self.slow.push(format!(
                    "event {:?} took {} ms",
                    pending[index].response_type(),
                    started.elapsed().as_millis()
                ));
            }
        }
        // The window moved by the window manager from its bar: where the pointer is, until it is let go.
        if let Some(last) = self.moving.get()
            && let Some((x, y, held)) = self.pointer()
        {
            let ended = !held;
            if ended {
                self.moving.set(None);
            } else {
                self.moving.set(Some((x, y)));
            }
            if (ended || (x, y) != last)
                && let Some(watch) = self.move_watch.get_mut().as_mut()
            {
                watch(x, y, ended);
            }
        }
        let _ = self.connection.flush();
        !self.closed.get()
    }

    fn handle(&mut self, event: &Event) {
        match event {
            Event::KeyPress(key) if key.event == self.root => {
                let modifiers = u16::from(key.state)
                    & !(u16::from(ModMask::LOCK) | u16::from(ModMask::M2) | 0xFF00);
                let found = self
                    .hotkeys
                    .borrow()
                    .iter()
                    .find(|(_, m, k)| *k == key.detail && *m == modifiers)
                    .map(|(id, _, _)| *id);
                if let Some(id) = found {
                    self.events.borrow_mut().push(WindowEvent::Hotkey(id));
                }
            }
            Event::KeyPress(key) => self.key(key.detail, true),
            Event::KeyRelease(key) => self.key(key.detail, false),
            // The title bar (a child window: its pointer events are its own).
            Event::ButtonPress(press) if press.event == self.bar_window => self.bar_press(press),
            Event::ButtonRelease(release) if release.event == self.bar_window => {
                self.bar_release(release);
            }
            Event::MotionNotify(motion) if motion.event == self.bar_window => {
                self.bar_motion(motion);
            }
            Event::LeaveNotify(leave) if leave.event == self.bar_window => {
                if self.bar.get_mut().leave() {
                    self.draw_bar();
                }
            }
            Event::Expose(expose) if expose.window == self.bar_window && expose.count == 0 => {
                self.draw_bar();
            }
            // A resize border: the window manager resizes the window from that edge.
            Event::ButtonPress(press) if self.edges.contains(&press.event) => {
                if press.detail == 1
                    && let Some(direction) = self.edges.iter().position(|edge| *edge == press.event)
                {
                    self.move_resize(direction as u32, press.root_x, press.root_y);
                }
            }
            // On a scroll bar: its own (a thumb's drag ends with the left button).
            Event::ButtonPress(button)
                if self.scroll_press(
                    button.detail,
                    i32::from(button.event_x),
                    i32::from(button.event_y) - self.top(),
                ) => {}
            Event::ButtonRelease(button)
                if button.detail == 1 && self.scroll_drag.take().is_some() =>
            {
                self.draw_scroll_bars();
            }
            Event::ButtonPress(button) => self.button(button.detail, true),
            Event::ButtonRelease(button) => self.button(button.detail, false),
            Event::MotionNotify(motion) => {
                let (x, y) = (i32::from(motion.event_x), i32::from(motion.event_y));
                if self.game_mouse {
                    let (mx, my) = self.middle();
                    let (dx, dy) = (x - i32::from(mx), y - i32::from(my));
                    if (dx, dy) != (0, 0) {
                        self.events
                            .borrow_mut()
                            .push(WindowEvent::MouseDelta { dx, dy });
                        self.warp_to_middle();
                    }
                } else {
                    // Counted from the picture's top; over a scroll bar (or dragging its thumb), the bar's.
                    let y = y - self.top();
                    if !self.scroll_motion(x, y) {
                        self.events
                            .borrow_mut()
                            .push(WindowEvent::MouseMove { x, y });
                    }
                }
            }
            Event::FocusIn(_) => {
                self.focused = true;
                self.update_keyboard_grab();
                if self.bar.get_mut().set_active(true) {
                    self.draw_bar();
                }
            }
            Event::FocusOut(focus) => {
                // A grab's own focus changes are not the window losing the keyboard.
                if focus.mode != x11rb::protocol::xproto::NotifyMode::GRAB
                    && focus.mode != x11rb::protocol::xproto::NotifyMode::UNGRAB
                {
                    self.focused = false;
                    self.events.borrow_mut().push(WindowEvent::FocusLost);
                    self.update_keyboard_grab();
                    if self.bar.get_mut().set_active(false) {
                        self.draw_bar();
                    }
                }
            }
            Event::ConfigureNotify(configure) if configure.window == self.window => {
                let size = (u32::from(configure.width), u32::from(configure.height));
                if size != self.size {
                    self.repaint.set(true);
                    self.size = size;
                    self.place_children();
                    if self.bar.get_mut().set_width(i32::from(configure.width)) {
                        self.draw_bar();
                    }
                }
            }
            Event::PropertyNotify(property)
                if property.window == self.window && property.atom == self.atoms._NET_WM_STATE =>
            {
                self.states_changed();
            }
            // A part uncovered (the session bar tucked away, a window moved off): the X server keeps no picture of it.
            Event::Expose(expose)
                if (expose.window == self.window || expose.window == self.picture_window.get())
                    && expose.count == 0 =>
            {
                self.repaint.set(true);
                self.draw_scroll_bars();
            }
            Event::MapNotify(map) if map.window == self.window => {
                self.visible.set(true);
                // A screen's own window just shown under the pointer: in front, and moved on with the pointer while
                // the button is held.
                if self.follow.replace(false) {
                    self.take_keyboard_from_queqiao();
                    if let Some((x, y, true)) = self.pointer() {
                        self.move_resize(MOVE, x as i16, y as i16);
                    }
                }
            }
            Event::UnmapNotify(unmap) if unmap.window == self.window => self.visible.set(false),
            // Closed: a screen's own window goes back into the session window instead.
            Event::ClientMessage(message)
                if message.type_ == self.atoms.WM_PROTOCOLS
                    && message.data.as_data32()[0] == self.atoms.WM_DELETE_WINDOW =>
            {
                if self.bar.get_mut().detached() {
                    self.events
                        .get_mut()
                        .push(WindowEvent::Screen(ScreenAction::Merge));
                } else {
                    self.closed.set(true);
                }
            }
            // The session bar: a button's command, as the menu gives it (End closes the window, More opens the menu).
            // From a screen's own window's bar: the session's commands (End ends the session).
            Event::ClientMessage(message) if message.type_ == self.atoms._QUEQIAO_BAR => {
                match message.data.as_data32()[0] as u16 {
                    crate::model::BAR_END => self.closed.set(true),
                    // With where its button ends (`data[1]` 1, then x and y in this window), when the bar gave it.
                    crate::model::BAR_MORE => {
                        let data = message.data.as_data32();
                        let anchor = if data[1] == 1 {
                            (data[2] as i32, data[3] as i32)
                        } else {
                            (0, 0)
                        };
                        self.open_panel(anchor, &[]);
                    }
                    id => self.events.borrow_mut().push(WindowEvent::Menu(id)),
                }
            }
            _ => {}
        }
    }

    fn key(&mut self, keycode: u8, down: bool) {
        // X keycodes are evdev codes + 8; keys the table does not know are left out.
        let Some((scancode, extended)) = keycode
            .checked_sub(8)
            .and_then(|code| scancode_from_evdev(u16::from(code)))
        else {
            return;
        };
        self.events.borrow_mut().push(WindowEvent::Key {
            scancode,
            extended,
            down,
        });
    }

    fn button(&mut self, button: u8, down: bool) {
        // A release goes to that PC only after its press did (a press on the title bar or a border was not that PC's).
        let bit = match button {
            1 => 1,
            3 => 2,
            2 => 4,
            8 => 8,
            9 => 16,
            _ => 0,
        };
        if bit != 0 {
            if down {
                self.held.set(self.held.get() | bit);
            } else if self.held.get() & bit == 0 {
                return;
            } else {
                self.held.set(self.held.get() & !bit);
            }
        }
        let event = match button {
            1 => WindowEvent::MouseButton { button: 0, down },
            2 => WindowEvent::MouseButton { button: 2, down },
            3 => WindowEvent::MouseButton { button: 1, down },
            8 => WindowEvent::MouseButton { button: 3, down },
            9 => WindowEvent::MouseButton { button: 4, down },
            // The wheel: a press per notch (the release says nothing more).
            4..=7 if !down => return,
            4 => WindowEvent::Wheel {
                delta: 120,
                horizontal: false,
            },
            5 => WindowEvent::Wheel {
                delta: -120,
                horizontal: false,
            },
            6 => WindowEvent::Wheel {
                delta: -120,
                horizontal: true,
            },
            7 => WindowEvent::Wheel {
                delta: 120,
                horizontal: true,
            },
            _ => return,
        };
        self.events.borrow_mut().push(event);
    }

    pub fn take_slow_messages(&mut self) -> Vec<String> {
        std::mem::take(&mut self.slow)
    }

    pub fn take_events(&mut self) -> Vec<WindowEvent> {
        self.take_choices();
        std::mem::take(self.events.get_mut())
    }

    /// How the picture fills the window (crate::view): fitted to it, or at its own size.
    pub fn picture_scale(&self) -> PictureScale {
        self.scale.get()
    }

    /// The picture fitted to the window, or at its own size (one of that PC's pixels to one of this screen's), with
    /// scroll bars where it is larger than the window. The window keeps its size.
    pub fn set_picture_scale(&self, scale: PictureScale) {
        if self.scale.replace(scale) != scale {
            self.scroll.set((0, 0));
            self.scroll_drag.set(None);
            self.scrolled();
        }
    }

    /// Where a picture of `picture` pixels is drawn now: the presenter draws it so, and the pointer's moves map back
    /// through it (its area: the drawing area below the title bar, beside the scroll bars).
    pub fn placement(&self, picture: (u32, u32)) -> Placement {
        if self.picture.replace(picture) != picture {
            self.scrolled();
        }
        let bars = self.scroll_bars();
        place(
            picture,
            bars.shown,
            self.scale.get(),
            bars.keep(self.scroll.get()),
        )
    }

    /// The scroll bars as the window is now (crate::view::scroll_bars), in the drawing area's pixels.
    fn scroll_bars(&self) -> ScrollBars {
        scroll_bars(
            self.client_size(),
            self.picture.get(),
            self.scale.get(),
            self.scroll.get(),
            SCROLL_BAR_THICKNESS,
            SCROLL_BAR_INSET,
        )
    }

    /// After a change of size, picture or scale: the part shown kept within the picture, the bars drawn again.
    fn scrolled(&self) {
        let bars = self.scroll_bars();
        self.scroll.set(bars.keep(self.scroll.get()));
        if self
            .scroll_drag
            .get()
            .is_some_and(|(axis, _)| bars.bar(axis).is_none())
        {
            self.scroll_drag.set(None);
        }
        self.draw_scroll_bars();
    }

    /// The part shown along `axis` moved to `value` (kept within the picture).
    fn scroll_to(&self, axis: Axis, value: i64) {
        let Some(bar) = self.scroll_bars().bar(axis) else {
            return;
        };
        let value = value.clamp(0, i64::from(bar.range)) as u32;
        let (x, y) = self.scroll.get();
        let next = match axis {
            Axis::Across => (value, y),
            Axis::Down => (x, value),
        };
        if self.scroll.replace(next) != next {
            self.draw_scroll_bars();
        }
    }

    fn scroll_of(&self, axis: Axis) -> u32 {
        match axis {
            Axis::Across => self.scroll.get().0,
            Axis::Down => self.scroll.get().1,
        }
    }

    /// A button pressed at `x`, `y` (the drawing area's pixels) with none held on the picture: true where it was on a
    /// scroll bar or their corner (then it is not that PC's): the left button takes the thumb or moves the part shown
    /// most of a window towards it, the wheel moves it along the bar.
    fn scroll_press(&self, button: u8, x: i32, y: i32) -> bool {
        if self.held.get() != 0 || self.game_mouse {
            return false;
        }
        let bars = self.scroll_bars();
        let Some(under) = bars.under(x, y) else {
            return false;
        };
        match button {
            1 => {
                if let Some(bar) = under.and_then(|axis| bars.bar(axis)) {
                    match bar.press(x, y, self.scroll_of(bar.axis)) {
                        BarPress::Thumb(grab) => {
                            self.scroll_drag.set(Some((bar.axis, grab)));
                            self.draw_scroll_bars();
                        }
                        BarPress::Page(to) => self.scroll_to(bar.axis, i64::from(to)),
                    }
                }
            }
            // The wheel (4 up, 5 down, 6 left, 7 right): over the bottom bar it moves across; tilted, always.
            4..=7 => {
                let axis = if button >= 6 {
                    Axis::Across
                } else {
                    under.unwrap_or(Axis::Down)
                };
                let step = i64::from(SCROLL_BAR_WHEEL_STEP);
                let moved = if button == 4 || button == 6 {
                    -step
                } else {
                    step
                };
                self.scroll_to(axis, i64::from(self.scroll_of(axis)) + moved);
            }
            _ => {}
        }
        true
    }

    /// The pointer at `x`, `y` (the drawing area's pixels): true where the scroll bars take it (a thumb dragged, or
    /// over a bar with no button held on the picture); the bar under it lit.
    fn scroll_motion(&self, x: i32, y: i32) -> bool {
        let bars = self.scroll_bars();
        if let Some((axis, grab)) = self.scroll_drag.get() {
            if let Some(bar) = bars.bar(axis) {
                self.scroll_to(axis, i64::from(bar.drag(x, y, grab)));
            }
            return true;
        }
        if self.held.get() != 0 || self.game_mouse {
            return false;
        }
        let under = bars.under(x, y);
        let hover = under.flatten();
        if self.scroll_hover.replace(hover) != hover {
            self.draw_scroll_bars();
        }
        under.is_some()
    }

    /// The scroll bars drawn (nothing where there are none), beside the picture in the window itself.
    fn draw_scroll_bars(&self) {
        let bars = self.scroll_bars();
        if bars.across.is_none() && bars.down.is_none() {
            return;
        }
        let top = self.top();
        let fill = |colour: u32, span: Span| {
            let _ = self.connection.change_gc(
                self.scroll_gc,
                &x11rb::protocol::xproto::ChangeGCAux::new().foreground(colour),
            );
            let _ = self.connection.poly_fill_rectangle(
                self.window,
                self.scroll_gc,
                &[x11rb::protocol::xproto::Rectangle {
                    x: span.left as i16,
                    y: (top + span.top as i32) as i16,
                    width: span.width as u16,
                    height: span.height as u16,
                }],
            );
        };
        for span in [
            bars.across.map(|bar| bar.track),
            bars.down.map(|bar| bar.track),
            bars.corner,
        ]
        .into_iter()
        .flatten()
        {
            fill(SCROLL_BAR_TRACK, span);
        }
        let (hover, drag) = (
            self.scroll_hover.get(),
            self.scroll_drag.get().map(|(axis, _)| axis),
        );
        for bar in [bars.across, bars.down].into_iter().flatten() {
            let shade = if drag == Some(bar.axis) {
                SCROLL_BAR_THUMB_DRAGGED
            } else if hover == Some(bar.axis) {
                SCROLL_BAR_THUMB_HOVER
            } else {
                SCROLL_BAR_THUMB
            };
            fill(shade, bar.thumb);
        }
        let _ = self.connection.flush();
    }

    /// The drawing area's size (below the title bar).
    pub fn client_size(&self) -> (u32, u32) {
        (
            self.size.0,
            self.size.1.saturating_sub(self.top() as u32).max(1),
        )
    }

    /// The screen's DPI as the window sees it (96: 100 %; X11 draws Queqiao's windows at that).
    pub fn dpi(&self) -> u32 {
        96
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        for (_, modifiers, key) in std::mem::take(self.hotkeys.get_mut()) {
            self.ungrab(modifiers, key);
        }
        if self.game_mouse {
            let _ = self.connection.ungrab_pointer(x11rb::CURRENT_TIME);
        }
        if self.keyboard_grabbed {
            let _ = self.connection.ungrab_keyboard(x11rb::CURRENT_TIME);
        }
        set_bar_height(self.window, None);
        let _ = self.connection.free_gc(self.bar_gc);
        let _ = self.connection.free_gc(self.scroll_gc);
        // Its children (the bar, the borders) go with it.
        let _ = self.connection.destroy_window(self.window);
        for cursor in [
            self.remote_cursor.take(),
            self.hidden_cursor.get_mut().take(),
        ]
        .into_iter()
        .flatten()
        {
            cursor.free(&self.connection);
        }
        let _ = self.connection.flush();
    }
}
