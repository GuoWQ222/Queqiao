//! The session window's overlays, in Queqiao's night-blue and gold: a slim bar at the top centre with the session's
//! commands, which tucks away into a small tab when the pointer leaves it, and a card with the session's figures (direct
//! or relayed, the delay, frames, data, codec, picture, time, the delay's recent course), shown from the start at the
//! bottom right, dragged anywhere inside the window (never out of it) and closed with its button.
//! Each is a layered popup owned by the session window, so it moves, hides and minimises with it and never covers
//! other programs; they are drawn with GDI into a 32-bit bitmap given per-pixel alpha (rounded, translucent). The bar
//! sends its commands to the session window as its menu items do (WM_SYSCOMMAND), "More" opens that same menu.

use crate::model::{BAR_END, BAR_MORE, BarButton, ButtonLook, CARD_SIZE, Figures, bar_place};
use std::cell::RefCell;
use std::ffi::c_void;
use std::sync::Once;
use std::time::{Duration, Instant};

use queqiao_core::text::tr;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION,
    CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, ClientToScreen, CreateCompatibleDC, CreateDIBSection,
    CreateFontW, CreateSolidBrush, DEFAULT_CHARSET, DIB_RGB_COLORS, DT_CENTER, DT_END_ELLIPSIS,
    DT_LEFT, DT_NOPREFIX, DT_RIGHT, DT_SINGLELINE, DT_VCENTER, DT_WORDBREAK, DeleteDC,
    DeleteObject, DrawTextW, FF_DONTCARE, FillRect, GetDC, HDC, HFONT, OUT_DEFAULT_PRECIS,
    ReleaseDC, ScreenToClient, SelectObject, SetBkMode, SetTextColor, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetCapture, ReleaseCapture, SetCapture, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, Result, w};

const CLASS: PCWSTR = w!("QueqiaoOverlay");
static REGISTER: Once = Once::new();

// Colours (0x00RRGGBB here: the bitmap is BGRA, written by hand).
const INK: u32 = 0x0014_1A3B;
const GOLD: u32 = 0x00E3_B45A;
const TEXT: u32 = 0x00EE_F0FA;
const MUTED: u32 = 0x00A9_B1D6;
const END_RED: u32 = 0x00C8_4A3C;
const GOOD: u32 = 0x006F_D3A0;
const FAIR: u32 = 0x00E8_B04A;
const POOR: u32 = 0x00E8_6A5A;
/// A button under the pointer.
const HOVER: u32 = 0x0026_3169;
/// How opaque the bar and the card are (of 255).
const OPACITY: u32 = 232;
/// WM_MOUSELEAVE (winuser.h): the pointer left the bar (asked for with TrackMouseEvent).
const WM_MOUSELEAVE: u32 = 0x02A3;
/// How long the bar stays after the pointer left it.
const BAR_STAYS: Duration = Duration::from_millis(1500);
/// The tucked bar's tab (96-DPI units): its size and how far below the top of the picture it is (at the bar's first
/// place, BAR_TOP down: where the person dragged the bar, as much higher than the bar's top).
const TAB_SIZE: (i32, i32) = (64, 10);
const TAB_TOP: i32 = 4;
/// The bar's top below the picture's top, until the person drags it elsewhere (96-DPI units).
const BAR_TOP: i32 = 8;
/// The pointer on the tab, or this near it (96-DPI units: beside it, and from the top of the picture), brings the bar
/// out. The whole top 56 of the picture did before: the bar came out when the pointer went for things at the top of
/// that PC's screen, before it reached the tab (the user's report, 2026-12-02).
const TAB_REACH: (i32, i32) = (16, 20);

/// What the bar's window procedure needs: its layout and the session window it serves.
struct BarState {
    fixed: bool,
    owner: HWND,
    /// Where its buttons' commands go: the window it is on, or the session window for a bar on a screen's own window
    /// (`commands_to`), but for the commands in `own`.
    target: HWND,
    own: Vec<u16>,
    scale: f64,
    /// Each button's place (pixels, in the bar) and id.
    places: Vec<(RECT, u16)>,
    hover: Option<usize>,
    /// Where the person dragged the bar (`bar_place`); None: the top centre.
    place: Option<(u16, u16)>,
    /// A press on the bar: where the pointer and the bar were (screen). Past the system's drag distance it is a drag
    /// (`dragging`), and letting go clicks nothing.
    press: Option<(POINT, POINT)>,
    dragging: bool,
    pressed_tab: bool,
    /// The picture's area (screen) and the bar's size when last drawn out: where a drag may put it.
    area: RECT,
    size: (i32, i32),
}

/// What the card's window procedure needs: the card can be dragged about the session window's drawing area (never out
/// of it) and closed with its button (2026-11-26: the person wanted it so, shown from the start).
struct CardState {
    card: HWND,
    /// Its top left as the person put it, from the drawing area's top left (None: the bottom right corner).
    offset: Option<(i32, i32)>,
    /// While it is dragged: where the pointer and the card were when the drag began (screen).
    drag: Option<(POINT, POINT)>,
    /// The close button's place in the card; the pointer over it; pressed on it.
    close: RECT,
    close_hover: bool,
    close_pressed: bool,
    /// Closed with its button (taken by `tick`); to be drawn again (the close button's highlight changed).
    closed: bool,
    dirty: bool,
    /// The drawing area on the screen and the card's size, where a drag may put it.
    area: RECT,
    size: (i32, i32),
}

impl CardState {
    /// The card's top left on the screen in `area`: as the person put it or at the bottom right, always inside.
    fn place(&self, area: RECT, size: (i32, i32), margin: i32) -> (i32, i32) {
        let (x, y) = match self.offset {
            Some((dx, dy)) => (area.left + dx, area.top + dy),
            None => (area.right - size.0 - margin, area.bottom - size.1 - margin),
        };
        (
            x.min(area.right - size.0).max(area.left),
            y.min(area.bottom - size.1).max(area.top),
        )
    }
}

thread_local! {
    static BAR: RefCell<Option<BarState>> = const { RefCell::new(None) };
    static CARD: RefCell<Option<CardState>> = const { RefCell::new(None) };
}

pub struct SessionOverlay {
    owner: HWND,
    scale: f64,
    name: String,
    buttons: Vec<BarButton>,
    bar: HWND,
    center: HWND,
    watch_tools: Option<bool>,
    card: HWND,
    /// The label of the button under the pointer, under the bar, when the bar shows no labels.
    tip: HWND,
    /// The bar is out (else only its tab shows).
    bar_out: bool,
    last_near: Instant,
    card_on: bool,
    /// The person closed the card with its button (see `take_card_closed`).
    card_closed: bool,
    figures: Figures,
    /// Where the bar and card were put last (screen), to move them only when the window moved.
    placed: (RECT, bool, bool),
    hover_drawn: Option<usize>,
    fonts: (HFONT, HFONT, HFONT, HFONT, HFONT),
    /// Tests: the bar stays out (for a picture of it).
    keep_out: bool,
    /// The name's width, and each button's with its label and without (pixels).
    name_width: i32,
    button_widths: [Vec<i32>; 2],
    /// How much of the bar shows (see `width_at`), by the window's width.
    level: usize,
    /// The bar's place (`BarState::place`) when it was drawn last.
    drawn_place: Option<(u16, u16)>,
}

impl SessionOverlay {
    /// The overlays of the session window `owner` (the other PC's `name`), with the bar's `buttons`.
    pub fn new(owner: HWND, name: &str, buttons: Vec<BarButton>) -> Result<SessionOverlay> {
        let instance = unsafe { GetModuleHandleW(None) }?;
        REGISTER.call_once(|| unsafe {
            let class = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(overlay_proc),
                hInstance: instance.into(),
                hCursor: LoadCursorW(None, IDC_HAND).unwrap_or_default(),
                lpszClassName: CLASS,
                ..Default::default()
            };
            RegisterClassExW(&class);
        });
        let make = |ex: WINDOW_EX_STYLE| unsafe {
            CreateWindowExW(
                ex | WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                CLASS,
                PCWSTR::null(),
                WS_POPUP,
                0,
                0,
                1,
                1,
                Some(owner),
                None,
                Some(instance.into()),
                None,
            )
        };
        let bar = make(WINDOW_EX_STYLE(0))?;
        // The card takes the mouse: it is dragged about and has a close button.
        let card = make(WINDOW_EX_STYLE(0))?;
        let tip = make(WS_EX_TRANSPARENT)?;
        let center = make(WINDOW_EX_STYLE(0))?;
        unsafe { SetWindowLongPtrW(center, GWLP_USERDATA, 1); }
        let dpi = unsafe { GetDpiForWindow(owner) }.max(96);
        let scale = f64::from(dpi) / 96.0;
        let font = |size: i32, weight: i32, face: PCWSTR| unsafe {
            CreateFontW(
                -px(size, scale),
                0,
                0,
                0,
                weight,
                0,
                0,
                0,
                DEFAULT_CHARSET,
                OUT_DEFAULT_PRECIS,
                CLIP_DEFAULT_PRECIS,
                CLEARTYPE_QUALITY,
                FF_DONTCARE.0 as u32,
                face,
            )
        };
        let fonts = (
            font(13, 400, w!("Segoe UI")),
            font(13, 600, w!("Segoe UI")),
            font(15, 400, w!("Segoe MDL2 Assets")),
            font(12, 400, w!("Segoe UI")),
            font(10, 400, w!("Segoe MDL2 Assets")),
        );
        BAR.with_borrow_mut(|state| {
            *state = Some(BarState {
                fixed: false,
                owner,
                target: owner,
                own: Vec::new(),
                scale,
                places: Vec::new(),
                hover: None,
                place: None,
                press: None,
                dragging: false,
                pressed_tab: false,
                area: RECT::default(),
                size: (0, 0),
            })
        });
        CARD.with_borrow_mut(|state| {
            *state = Some(CardState {
                card,
                offset: None,
                drag: None,
                close: RECT::default(),
                close_hover: false,
                close_pressed: false,
                closed: false,
                dirty: false,
                area: RECT::default(),
                size: (0, 0),
            })
        });
        let mut overlay = SessionOverlay {
            owner,
            scale,
            name: name.to_string(),
            buttons,
            center,
            watch_tools: None,
            bar,
            card,
            tip,
            bar_out: true,
            last_near: Instant::now(),
            card_on: false,
            card_closed: false,
            figures: Figures::default(),
            placed: (RECT::default(), false, false),
            hover_drawn: None,
            fonts,
            keep_out: false,
            name_width: 0,
            button_widths: [Vec::new(), Vec::new()],
            level: 0,
            drawn_place: None,
        };
        overlay.measure();
        Ok(overlay)
    }

    /// A bar on a screen's own window: its buttons' commands go to the session window `target` (`Window::raw_handle`), End
    /// included, but for those in `own`, which the window it is on takes (full screen, its own control center).
    pub fn commands_to(&mut self, target: usize, own: &[u16]) {
        BAR.with_borrow_mut(|state| {
            if let Some(state) = state {
                state.target = HWND(target as *mut _);
                state.own = own.to_vec();
            }
        });
    }

    /// Shows or hides the card of figures.
    pub fn set_card(&mut self, on: bool) {
        self.card_on = on;
        self.placed.2 = !on;
        self.tick();
    }

    pub fn card_shown(&self) -> bool {
        self.card_on
    }

    /// Whether the person closed the card with its button since the last call (the session unticks its menu item).
    pub fn take_card_closed(&mut self) -> bool {
        std::mem::take(&mut self.card_closed)
    }

    /// Tests: the card dragged by (dx, dy) pixels as the mouse drags it (then whether it is still inside the session
    /// window's drawing area).
    pub fn drag_card_for_test(&mut self, dx: i32, dy: i32) -> bool {
        let mut place = RECT::default();
        let _ = unsafe { GetWindowRect(self.card, &mut place) };
        let start = POINT {
            x: place.left,
            y: place.top,
        };
        card_drag(start, POINT { x: dx, y: dy });
        self.card_inside()
    }

    /// Whether the card lies inside the session window's drawing area.
    fn card_inside(&self) -> bool {
        let mut place = RECT::default();
        let _ = unsafe { GetWindowRect(self.card, &mut place) };
        // The picture's area, below the title bar.
        let (corner, client) = crate::window::picture_area(self.owner);
        place.left >= corner.x
            && place.top >= corner.y
            && place.right <= corner.x + client.right
            && place.bottom <= corner.y + client.bottom
    }

    /// Tests: a click on the card's close button, as the mouse gives it to the card's window.
    pub fn close_card_for_test(&mut self) {
        let close = CARD.with_borrow(|state| state.as_ref().map(|state| state.close));
        let Some(close) = close else {
            return;
        };
        let point = (((close.top + close.bottom) / 2) as u32 & 0xFFFF) << 16
            | (((close.left + close.right) / 2) as u32 & 0xFFFF);
        unsafe {
            SendMessageW(
                self.card,
                WM_LBUTTONDOWN,
                Some(WPARAM(1)),
                Some(LPARAM(point as isize)),
            );
            SendMessageW(
                self.card,
                WM_LBUTTONUP,
                Some(WPARAM(0)),
                Some(LPARAM(point as isize)),
            );
        }
        self.tick();
    }

    /// Tests: for the bar and the card, whether each shows, and whether it is in front of the session window (owned
    /// windows belong just above their owner: one behind it cannot be seen).
    pub fn shown_for_test(&self) -> ((bool, bool), (bool, bool)) {
        let state = |hwnd: HWND| unsafe {
            let shown = IsWindowVisible(hwnd).as_bool();
            let mut above = GetWindow(self.owner, GW_HWNDPREV);
            let mut in_front = false;
            while let Ok(window) = above {
                if window.0.is_null() {
                    break;
                }
                if window == hwnd {
                    in_front = true;
                    break;
                }
                above = GetWindow(window, GW_HWNDPREV);
            }
            (shown, in_front)
        };
        (state(self.bar), state(self.card))
    }

    /// Tests: puts the pointer on the tab at the top of the session window, as the person does to bring the bar out.
    pub fn point_at_top_for_test(&mut self) {
        // The picture's area, below the title bar.
        let (corner, client) = crate::window::picture_area(self.owner);
        unsafe {
            let _ = SetCursorPos(
                corner.x + client.right / 2,
                corner.y + px(TAB_TOP + TAB_SIZE.1 / 2, self.scale),
            );
        }
    }

    /// Tests: whether the bar is seen on the screen: the window Windows finds on top at a point of it near its left end
    /// (beside the name) is the bar itself (a copy of the screen cannot tell: it leaves the layered bar out over the
    /// picture), and it is always on top just when its window is; with where it is.
    pub fn bar_seen_for_test(&self) -> (bool, String) {
        let mut place = RECT::default();
        let _ = unsafe { GetWindowRect(self.bar, &mut place) };
        let point = POINT {
            x: place.left + px(7, self.scale),
            y: (place.top + place.bottom) / 2,
        };
        let on_top = unsafe { WindowFromPoint(point) };
        let what = if on_top == self.bar {
            "the bar".to_string()
        } else if on_top == self.owner {
            "the session window".to_string()
        } else {
            let mut class = [0u16; 64];
            let length = unsafe { GetClassNameW(on_top, &mut class) }.max(0) as usize;
            let root = unsafe { GetAncestor(on_top, GA_ROOT) };
            format!(
                "another window ({}{})",
                String::from_utf16_lossy(&class[..length]),
                if root == self.owner {
                    ", in the session window"
                } else {
                    ""
                }
            )
        };
        let mut window = RECT::default();
        let _ = unsafe { GetWindowRect(self.owner, &mut window) };
        // Whether the bar is above the window it belongs to (as an owned window always should be), and which is
        // topmost.
        let mut above = None;
        let mut next = unsafe { GetWindow(self.bar, GW_HWNDNEXT) }.ok();
        for _ in 0..2000 {
            match next {
                Some(window) if window == self.owner => {
                    above = Some(true);
                    break;
                }
                Some(window) if !window.0.is_null() => {
                    next = unsafe { GetWindow(window, GW_HWNDNEXT) }.ok()
                }
                _ => {
                    above = Some(false);
                    break;
                }
            }
        }
        let topmost = crate::window::is_topmost;
        let order = format!(
            "bar {} its window (bar topmost {}, window topmost {})",
            match above {
                Some(true) => "above",
                Some(false) => "BELOW",
                None => "?",
            },
            topmost(self.bar),
            topmost(self.owner)
        );
        let (corner, client) = crate::window::picture_area(self.owner);
        (
            on_top == self.bar && topmost(self.bar) == topmost(self.owner),
            format!(
                "bar at {},{} {}x{}{}, on top there: {what}; its window at {},{} {}x{}, picture at {},{} {}x{}; {order}",
                place.left,
                place.top,
                place.right - place.left,
                place.bottom - place.top,
                if unsafe { IsWindowVisible(self.bar) }.as_bool() {
                    ""
                } else {
                    " (hidden)"
                },
                window.left,
                window.top,
                window.right - window.left,
                window.bottom - window.top,
                corner.x,
                corner.y,
                client.right,
                client.bottom
            ),
        )
    }

    /// Tests: keeps the bar out whatever the pointer does (for a picture of it).
    pub fn keep_bar_out(&mut self, on: bool) {
        self.keep_out = on;
    }

    /// The tab's position within this session. A new session starts at the top centre.
    pub fn bar_place(&self) -> Option<(u16, u16)> {
        BAR.with_borrow(|state| state.as_ref().and_then(|state| state.place))
    }

    /// Positions the toolbar within this session. Passing None restores the top centre.
    pub fn set_bar_place(&mut self, place: Option<(u16, u16)>) {
        let place = place.map(|(x, y)| (x.min(bar_place::WHOLE), y.min(bar_place::WHOLE)));
        BAR.with_borrow_mut(|state| {
            if let Some(state) = state {
                state.place = place;
            }
        });
        self.placed.1 = false;
        self.tick();
    }

    /// Tests: the bar dragged by (dx, dy) pixels from where it is, as the mouse drags it (then whether it, or its tab,
    /// is still inside the picture).
    pub fn drag_bar_for_test(&mut self, dx: i32, dy: i32) -> bool {
        // Out, to be dragged (the tab brings it out first).
        self.last_near = Instant::now();
        self.tick();
        let mut place = RECT::default();
        let _ = unsafe { GetWindowRect(self.bar, &mut place) };
        let start = POINT {
            x: place.left + 2,
            y: place.top + 2,
        };
        BAR.with_borrow_mut(|state| {
            if let Some(state) = state {
                state.press = Some((
                    start,
                    POINT {
                        x: place.left,
                        y: place.top,
                    },
                ));
                state.dragging = false;
            }
        });
        if let Some((x, y)) = bar_drag(POINT {
            x: start.x + dx,
            y: start.y + dy,
        }) {
            let _ = unsafe {
                SetWindowPos(
                    self.bar,
                    None,
                    x,
                    y,
                    0,
                    0,
                    SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                )
            };
        }
        BAR.with_borrow_mut(|state| {
            if let Some(state) = state {
                state.press = None;
                state.dragging = false;
            }
        });
        self.tick();
        let _ = unsafe { GetWindowRect(self.bar, &mut place) };
        let (corner, client) = crate::window::picture_area(self.owner);
        let area = (corner.x,corner.y,client.right,client.bottom);
        let layout = bar_place::Layout::new(area,self.bar_size(),(px(TAB_SIZE.0,self.scale),px(TAB_SIZE.1,self.scale)));
        let (left,top) = layout.tab_origin(self.bar_place(),px(TAB_TOP,self.scale));
        layout.origin(self.bar_place(),px(BAR_TOP,self.scale)) == (place.left,place.top)
            && left >= corner.x && top >= corner.y
            && left + layout.tab.0 <= corner.x + client.right && top + layout.tab.1 <= corner.y + client.bottom
    }

    /// Tests: a click on the bar's button `id` (as the mouse gives it to the bar's window): false when the bar does not
    /// show that button now.
    pub fn click_for_test(&self, id: u16) -> bool {
        let place = BAR.with_borrow(|state| {
            state
                .as_ref()?
                .places
                .iter()
                .find(|(_, place_id)| *place_id == id)
                .map(|(place, _)| *place)
        });
        let Some(place) = place else {
            return false;
        };
        let (x, y) = (
            (place.left + place.right) / 2,
            (place.top + place.bottom) / 2,
        );
        let point = ((y as u32 & 0xFFFF) << 16) | (x as u32 & 0xFFFF);
        unsafe {
            SendMessageW(
                self.bar,
                WM_LBUTTONUP,
                Some(WPARAM(0)),
                Some(LPARAM(point as isize)),
            );
        }
        true
    }

    /// The bottom right of the bar's button `id` on the screen (where the control center opens), while it shows.
    pub fn anchor_of(&self, id: u16) -> Option<(i32, i32)> {
        let place = BAR.with_borrow(|state| {
            state
                .as_ref()?
                .places
                .iter()
                .find(|(_, place_id)| *place_id == id)
                .map(|(place, _)| *place)
        })?;
        let mut corner = POINT {
            x: place.right,
            y: place.bottom,
        };
        let _ = unsafe { ClientToScreen(self.bar, &mut corner) };
        Some((corner.x, corner.y))
    }

    /// Tests: the button `index` drawn as under the pointer (its highlight, and its tip when the bar has no labels).
    pub fn hover_for_test(&mut self, index: Option<usize>) {
        BAR.with_borrow_mut(|state| {
            if let Some(state) = state {
                state.hover = index;
            }
        });
    }

    /// None restores remote control. Some(false) leaves only the viewing control center.
    pub fn set_viewing(&mut self, toolbar: Option<bool>, buttons: Vec<BarButton>) {
        crate::title_bar::set_viewing(self.owner, toolbar.is_some());
        self.watch_tools = toolbar;
        self.buttons = buttons;
        self.measure();
        self.placed.1 = false;
        self.hover_drawn = None;
        self.last_near = Instant::now();
        BAR.with_borrow_mut(|state| {
            if let Some(state) = state {
                state.fixed = toolbar.is_some();
                state.press = None;
                state.dragging = false;
                state.hover = None;
                state.places.clear();
            }
        });
        if toolbar.is_none() {
            let _ = unsafe { ShowWindow(self.center, SW_HIDE) };
        }
        self.tick();
    }

    /// The bar's button with a new label and look.
    pub fn set_button(&mut self, id: u16, label: &str, look: ButtonLook) {
        let Some(button) = self.buttons.iter_mut().find(|button| button.id == id) else {
            return;
        };
        if button.label == label && button.look == look {
            return;
        }
        button.label = label.to_string();
        button.look = look;
        self.measure();
        if self.bar_out && self.placed.0.right > self.placed.0.left {
            self.draw_bar(self.placed.0);
        }
    }

    /// The bar's button `id`: its label and look now (tests).
    pub fn button_for_test(&self, id: u16) -> Option<(String, ButtonLook)> {
        self.buttons
            .iter()
            .find(|button| button.id == id)
            .map(|button| (button.label.clone(), button.look))
    }

    /// New figures (once a second): the card is drawn again.
    pub fn set_figures(&mut self, figures: Figures) {
        self.figures = figures;
        if self.card_on {
            self.draw_card();
        }
        // The bar's clock and delay dot.
        if self.bar_out && self.level < 2 && self.placed.0.right > self.placed.0.left {
            self.draw_bar(self.placed.0);
        }
    }

    /// Follows the session window, and brings the bar out or tucks it away by where the pointer is. Called often
    /// (the session's loop); it only redraws what changed.
    pub fn tick(&mut self) {
        unsafe {
            if IsIconic(self.owner).as_bool() || !IsWindowVisible(self.owner).as_bool() {
                // Hidden with it (Windows left the card on the desktop: hidden here, not left to it); all drawn and
                // shown again once it is back.
                for window in [self.bar, self.card, self.tip, self.center] {
                    if IsWindowVisible(window).as_bool() {
                        let _ = ShowWindow(window, SW_HIDE);
                    }
                }
                self.placed.1 = false;
                self.placed.2 = false;
                return;
            }
        }
        // The picture's area, below the title bar.
        let (corner, client) = crate::window::picture_area(self.owner);
        let area = RECT {
            left: corner.x,
            top: corner.y,
            right: corner.x + client.right,
            bottom: corner.y + client.bottom,
        };
        // As much of the bar as the window has room for.
        let room = area.right - area.left - px(24, self.scale);
        let level = (0..2)
            .find(|&level| self.width_at(level) <= room)
            .unwrap_or(2);
        let level = if self.watch_tools.is_some() {2} else {level};
        let relaid = level != self.level;
        self.level = level;
        let mut cursor = POINT::default();
        let _ = unsafe { GetCursorPos(&mut cursor) };
        let s = self.scale;
        let (bar_width, bar_height) = self.bar_size();
        let (place, dragging) = BAR.with_borrow(|state| {
            state
                .as_ref()
                .map_or((None, false), |state| (state.place, state.dragging))
        });
        let (bar_left, bar_top) =
            bar_layout(area, (bar_width,bar_height), s).origin(place,px(BAR_TOP,s));
        // Out: kept out while the pointer is on it (or drags it). Tucked: only the tab (and a little around it) brings
        // it out, where the bar was.
        let over_bar = self.bar_out
            && (bar_left..bar_left + bar_width).contains(&cursor.x)
            && (bar_top..bar_top + bar_height).contains(&cursor.y);
        let layout = bar_layout(area,(bar_width,bar_height),s);
        let tab = layout.tab;
        let (tab_left, tab_top) = layout.tab_origin(place,px(TAB_TOP,s));
        let reach = px(TAB_REACH.0, s);
        let reach_top = tab_top - px(TAB_TOP, s);
        let near_tab = (tab_left - reach..tab_left + tab.0 + reach).contains(&cursor.x)
            && (reach_top..reach_top + px(TAB_REACH.1, s)).contains(&cursor.y);
        if over_bar || near_tab || dragging {
            self.last_near = Instant::now();
        }
        let out = self.watch_tools.is_some() || self.keep_out || self.last_near.elapsed() < BAR_STAYS;
        let hover = BAR.with_borrow(|state| state.as_ref().and_then(|state| state.hover));
        let moved = self.placed.0 != area;
        // A drag moves the bar's window itself; drawn again at its place once it ends.
        let replaced = place != self.drawn_place && !dragging;
        if moved
            || relaid
            || out != self.bar_out
            || !self.placed.1
            || hover != self.hover_drawn
            || replaced
        {
            self.bar_out = out;
            self.hover_drawn = hover;
            self.draw_bar(area);
            self.placed.1 = true;
        }
        // The card: closed with its button, or its close button's highlight changed.
        let (closed, dirty) = CARD.with_borrow_mut(|state| match state {
            Some(state) => (
                std::mem::take(&mut state.closed),
                std::mem::take(&mut state.dirty),
            ),
            None => (false, false),
        });
        if closed && self.card_on {
            self.card_on = false;
            self.card_closed = true;
        }
        if self.card_on && (moved || !self.placed.2 || dirty) {
            self.draw_card_at(area);
            self.placed.2 = true;
        } else if !self.card_on && self.placed.2 {
            let _ = unsafe { ShowWindow(self.card, SW_HIDE) };
            self.placed.2 = false;
        }
        self.placed.0 = area;
    }

    /// The name's width and the buttons', with their labels and without, measured once.
    fn measure(&mut self) {
        let dc = unsafe { GetDC(None) };
        self.name_width = text_width(dc, &self.name, self.fonts.1);
        self.button_widths = [true, false].map(|labelled| {
            self.buttons
                .iter()
                .map(|button| self.button_width(dc, button, labelled))
                .collect()
        });
        unsafe { ReleaseDC(None, dc) };
    }

    /// The bar's width at `level`: 0 all of it, 1 without the buttons' labels, 2 without the name either.
    fn width_at(&self, level: usize) -> i32 {
        let name = if level < 2 {
            px(14, self.scale)
                + self.name_width
                + px(10, self.scale)
                + self.clock_width()
                + px(14, self.scale)
        } else {
            px(4, self.scale)
        };
        name + self.button_widths[level.min(1)].iter().sum::<i32>() + px(8, self.scale)
    }

    /// The delay dot and the session's time after the name ("● 00:12:34").
    fn clock_width(&self) -> i32 {
        px(14, self.scale) + px(54, self.scale)
    }

    /// The bar's size when out (pixels).
    fn bar_size(&self) -> (i32, i32) {
        (self.width_at(self.level), px(36, self.scale))
    }

    fn button_width(&self, dc: HDC, button: &BarButton, labelled: bool) -> i32 {
        let label = if !labelled || button.label.is_empty() {
            0
        } else {
            px(6, self.scale) + text_width(dc, &button.label, self.fonts.0)
        };
        px(12, self.scale) + px(16, self.scale) + label + px(12, self.scale)
    }

    fn draw_bar(&mut self, area: RECT) {
        let s = self.scale;
        let place = BAR.with_borrow(|state| state.as_ref().and_then(|state| state.place));
        self.drawn_place = place;
        if let Some(shown) = self.watch_tools {
            // Full screen has no title bar. Keep its control center reachable even with the tools hidden.
            if crate::title_bar::height(self.owner) == 0 {
                let h = px(30,s);
                let dc = unsafe { GetDC(None) };
                let width = text_width(dc, tr("Control center"), self.fonts.0) + px(42,s);
                unsafe { ReleaseDC(None,dc) };
                let left = (area.right - width - px(8,s)).max(area.left);
                paint_layered(self.center,left,area.top+px(6,s),width,h,px(10,s),|dc,w,h| {
                    fill(dc,0,0,w,h,INK);
                    text(dc,"\u{E713}",rect(0,0,px(30,s),h),self.fonts.2,GOLD,DT_CENTER.0);
                    text(dc,tr("Control center"),rect(px(30,s),0,w-px(32,s),h),self.fonts.0,TEXT,DT_LEFT.0);
                });
            } else {
                let _ = unsafe { ShowWindow(self.center, SW_HIDE) };
            }
            if !shown {
                unsafe {let _=ShowWindow(self.bar,SW_HIDE);let _=ShowWindow(self.tip,SW_HIDE);}
                return;
            }
        }
        if !self.bar_out {
            // The tab: a small gold-edged pill where the bar's top centre is (the top centre until it is dragged).
            let layout = bar_layout(area, self.bar_size(), s);
            let (width, height) = layout.tab;
            let (left, top) = layout.tab_origin(place,px(TAB_TOP,s));
            BAR.with_borrow_mut(|state| {
                if let Some(state) = state {
                    state.places.clear();
                    state.hover = None;
                }
            });
            paint_layered(self.bar, left, top, width, height, height, |dc, w, h| {
                fill(dc, 0, 0, w, h, INK);
                fill(dc, px(16, s), h / 2 - 1, w - px(32, s), 2, GOLD);
            });
            let _ = unsafe { ShowWindow(self.tip, SW_HIDE) };
            return;
        }
        let (width, height) = self.bar_size();
        let (left,top) = if self.watch_tools.is_some() {
            (area.left+((area.right-area.left-width)/2).max(0), (area.bottom-height-px(12,s)).max(area.top))
        } else {bar_layout(area,(width,height),s).origin(place,px(BAR_TOP,s))};
        BAR.with_borrow_mut(|state| {
            if let Some(state) = state {
                state.area = area;
                state.size = (width, height);
            }
        });
        let fonts = self.fonts;
        let name = self.name.clone();
        let buttons = self.buttons.clone();
        let hover = self.hover_drawn;
        let mut places = Vec::new();
        let level = self.level;
        let widths = self.button_widths[level.min(1)].clone();
        let name_width = self.name_width;
        let clock_width = self.clock_width();
        let elapsed = self.figures.elapsed.as_secs();
        let clock = format!(
            "{:02}:{:02}:{:02}",
            elapsed / 3600,
            elapsed / 60 % 60,
            elapsed % 60
        );
        let dot = match self.figures.delay_ms {
            Some(ms) if ms < 30.0 => GOOD,
            Some(ms) if ms < 80.0 => FAIR,
            Some(_) => POOR,
            None => MUTED,
        };
        paint_layered(self.bar, left, top, width, height, height, |dc, w, h| {
            fill(dc, 0, 0, w, h, INK);
            let mut x = px(4, s);
            if level < 2 {
                x = px(14, s);
                text(
                    dc,
                    &name,
                    rect(x, 0, name_width, h),
                    fonts.1,
                    TEXT,
                    DT_LEFT.0,
                );
                x += name_width + px(10, s);
                // The delay's dot and the session's time.
                let size = px(7, s);
                fill_round(dc, &rect(x, (h - size) / 2, size, size), size, dot);
                text(
                    dc,
                    &clock,
                    rect(x + px(12, s), 0, clock_width - px(12, s), h),
                    fonts.3,
                    MUTED,
                    DT_LEFT.0,
                );
                x += clock_width + px(4, s);
                fill(dc, x, h / 2 - px(8, s), 1, px(16, s), 0x003A_4370);
                x += px(4, s);
            }
            for (index, (button, width)) in buttons.iter().zip(&widths).enumerate() {
                let place = RECT {
                    left: x,
                    top: px(4, s),
                    right: x + width,
                    bottom: h - px(4, s),
                };
                let end = button.id == BAR_END;
                let selected = self.watch_tools.is_some() && button.look == ButtonLook::On;
                if self.watch_tools.is_some() && matches!(index, 2 | 4 | 5) {
                    fill(dc, x, h/2-px(7,s), 1, px(14,s), 0x003A_4370);
                }
                if selected || end || hover == Some(index) {
                    let color = match (end, hover == Some(index)) {
                        (true, true) => 0x00DE_5C4C,
                        (true, false) => END_RED,
                        _ if selected => GOLD,
                        _ => 0x0026_3169,
                    };
                    let mut highlight = place;
                    if self.watch_tools.is_some() {
                        highlight.left += px(4,s);
                        highlight.right -= px(4,s);
                    }
                    fill_round(dc, &highlight, px(14, s), color);
                }
                let color = if end { 0x00FF_FFFF } else { TEXT };
                let mut cx = x + px(12, s);
                let glyph_color = if selected { INK } else if end { color } else { button.glyph_colour(GOLD) };
                if button.glyph == "\u{ECE9}" {
                    pan_hand(dc, cx, h / 2 - px(8,s), s, glyph_color);
                } else {
                    text(dc, button.glyph, rect(cx, 0, px(16,s), h), fonts.2, glyph_color, DT_CENTER.0);
                }
                if button.microphone_off() {
                    let backing = if hover == Some(index) { HOVER } else { INK };
                    microphone_slash(dc, cx, h / 2 - px(8, s), s, glyph_color, backing);
                } else if button.look == ButtonLook::InUse {
                    let glyph_top = h / 2 - px(8, s);
                    let size = px(6, s);
                    fill_round(
                        dc,
                        &rect(cx + px(17, s) - size, glyph_top - px(1, s), size, size),
                        size,
                        glyph_color,
                    );
                }
                cx += px(16, s);
                if level == 0 && !button.label.is_empty() {
                    cx += px(6, s);
                    text(
                        dc,
                        &button.label,
                        rect(cx, 0, w - cx, h),
                        fonts.0,
                        if button.look == ButtonLook::Plain { color } else { glyph_color },
                        DT_LEFT.0,
                    );
                }
                places.push((place, button.id));
                x += width;
            }
        });
        // Without labels on the bar, the one under the pointer shows beneath it.
        let tip = hover
            .filter(|_| level > 0)
            .and_then(|index| Some((places.get(index)?.0, buttons.get(index)?.label.clone())))
            .filter(|(_, label)| !label.is_empty());
        match tip {
            Some((place, label)) => {
                let dc = unsafe { GetDC(None) };
                let tip_width = text_width(dc, &label, fonts.0) + px(20, s);
                unsafe { ReleaseDC(None, dc) };
                let tip_height = px(26, s);
                let tip_left = left + (place.left + place.right) / 2 - tip_width / 2;
                // Beneath the bar; above it when the bar was dragged down to the picture's bottom.
                let mut tip_top = top + height + px(6, s);
                if tip_top + tip_height > area.bottom {
                    tip_top = top - px(6, s) - tip_height;
                }
                paint_layered(
                    self.tip,
                    tip_left,
                    tip_top,
                    tip_width,
                    tip_height,
                    px(8, s),
                    |dc, w, h| {
                        fill(dc, 0, 0, w, h, INK);
                        text(dc, &label, rect(0, 0, w, h), fonts.0, TEXT, DT_CENTER.0);
                    },
                );
            }
            None => {
                let _ = unsafe { ShowWindow(self.tip, SW_HIDE) };
            }
        }
        BAR.with_borrow_mut(|state| {
            if let Some(state) = state {
                state.places = places;
            }
        });
    }

    fn draw_card(&mut self) {
        let area = self.placed.0;
        if area.right > area.left {
            self.draw_card_at(area);
        }
    }

    fn draw_card_at(&mut self, area: RECT) {
        let s = self.scale;
        let (width, height) = (px(CARD_SIZE.0, s), px(CARD_SIZE.1, s));
        // Where the person put it (or the bottom right), inside the drawing area; the close button at the top right.
        let close = RECT {
            left: width - px(30, s),
            top: px(4, s),
            right: width - px(6, s),
            bottom: px(28, s),
        };
        let (left, top, close_hover) = CARD.with_borrow_mut(|state| match state {
            Some(state) => {
                let (left, top) = state.place(area, (width, height), px(12, s));
                state.area = area;
                state.size = (width, height);
                state.close = close;
                (left, top, state.close_hover)
            }
            None => (
                area.right - width - px(12, s),
                area.bottom - height - px(12, s),
                false,
            ),
        });
        let fonts = self.fonts;
        let figures = self.figures.clone();
        paint_layered(
            self.card,
            left,
            top,
            width,
            height,
            px(8, s),
            |dc, w, _h| {
                fill(dc, 0, 0, w, height, INK);
                let pad = px(12, s);
                // The close button (Segoe MDL2's "ChromeClose").
                if close_hover {
                    fill_round(dc, &close, px(6, s), HOVER);
                }
                text(
                    dc,
                    "\u{E8BB}",
                    close,
                    fonts.4,
                    if close_hover { TEXT } else { MUTED },
                    DT_CENTER.0,
                );
                // The path and the delay, coloured by how good it is.
                let (dot, delay) = match figures.delay_ms {
                    Some(ms) if ms < 30.0 => (GOOD, format!("{ms:.0} ms")),
                    Some(ms) if ms < 80.0 => (FAIR, format!("{ms:.0} ms")),
                    Some(ms) => (POOR, format!("{ms:.0} ms")),
                    None => (MUTED, "- ms".to_string()),
                };
                fill_round(
                    dc,
                    &RECT {
                        left: pad,
                        top: px(14, s),
                        right: pad + px(8, s),
                        bottom: px(22, s),
                    },
                    px(8, s),
                    dot,
                );
                let path = figures.path_label();
                text(
                    dc,
                    path,
                    rect(pad + px(14, s), px(8, s), w - 2 * pad, px(20, s)),
                    fonts.1,
                    TEXT,
                    DT_LEFT.0,
                );
                text(
                    dc,
                    &delay,
                    rect(pad, px(8, s), w - 2 * pad - px(24, s), px(20, s)),
                    fonts.1,
                    dot,
                    DT_RIGHT.0,
                );
                let elapsed = figures.elapsed.as_secs();
                let rows = [
                    (tr("Protocol"), figures.protocol_label().to_owned()),
                    (tr("Frame rate"), format!("{:.0} fps", figures.fps)),
                    (tr("Data"), or_dash(&figures.rate)),
                    (tr("Encoding"), or_dash(&figures.encoding)),
                    (tr("Decoding"), or_dash(&figures.decoding)),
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
                    (tr("Relay"), or_dash(&figures.relay)),
                ];
                for (index, (label, value)) in rows.iter().enumerate() {
                    let y = px(32 + index as i32 * 20, s);
                    text(
                        dc,
                        label,
                        rect(pad, y, w - 2 * pad, px(20, s)),
                        fonts.3,
                        MUTED,
                        DT_LEFT.0,
                    );
                    text(
                        dc,
                        value,
                        rect(pad, y, w - 2 * pad, px(20, s)),
                        fonts.0,
                        TEXT,
                        DT_RIGHT.0,
                    );
                }
                // The delay's recent course, as bars (taller is slower).
                let graph_top = height - px(36, s);
                let graph_height = px(24, s);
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
                    let step = (w - 2 * pad) / 40;
                    for (index, value) in delays.iter().enumerate() {
                        let bar = ((value / top_value) * f64::from(graph_height)).max(1.0) as i32;
                        let color = if *value < 30.0 {
                            GOOD
                        } else if *value < 80.0 {
                            FAIR
                        } else {
                            POOR
                        };
                        let x = pad + index as i32 * step;
                        fill(
                            dc,
                            x,
                            graph_top + graph_height - bar,
                            (step - 1).max(1),
                            bar,
                            color,
                        );
                    }
                }
                // A gold hairline along the top, Queqiao's touch.
                fill(dc, px(14, s), 0, w - px(28, s), 1, GOLD);
            },
        );
    }
}

impl Drop for SessionOverlay {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.bar);
            let _ = DestroyWindow(self.card);
            let _ = DestroyWindow(self.tip);
            let _ = DestroyWindow(self.center);
            for font in [
                self.fonts.0,
                self.fonts.1,
                self.fonts.2,
                self.fonts.3,
                self.fonts.4,
            ] {
                let _ = DeleteObject(font.into());
            }
        }
        BAR.with_borrow_mut(|state| *state = None);
        CARD.with_borrow_mut(|state| *state = None);
    }
}

/// The value, or "-" while there is none yet.
fn or_dash(value: &str) -> String {
    if value.is_empty() {
        "-".to_string()
    } else {
        value.to_string()
    }
}

pub(crate) fn px(value: i32, scale: f64) -> i32 {
    (f64::from(value) * scale).round() as i32
}

pub(crate) fn rect(x: i32, y: i32, width: i32, height: i32) -> RECT {
    RECT {
        left: x,
        top: y,
        right: x + width,
        bottom: y + height,
    }
}

/// COLORREF from 0x00RRGGBB.
pub(crate) fn colorref(rgb: u32) -> COLORREF {
    COLORREF(((rgb & 0xFF) << 16) | (rgb & 0xFF00) | ((rgb >> 16) & 0xFF))
}

// A thin cutout keeps the diagonal distinct where it crosses the microphone.
fn pan_hand(dc: HDC, x: i32, y: i32, scale: f64, colour: u32) {
    use windows::Win32::Graphics::Gdi::{CreatePen, Polyline, PS_SOLID};
    let points: Vec<_> = crate::model::PAN_HAND.iter().map(|&(a,b)| POINT {
        x:x+px(a,scale), y:y+px(b,scale),
    }).collect();
    unsafe {
        let pen = CreatePen(PS_SOLID, px(1,scale).max(1), colorref(colour));
        let previous = SelectObject(dc,pen.into());
        let _ = Polyline(dc,&points);
        SelectObject(dc,previous);
        let _ = DeleteObject(pen.into());
    }
}

fn microphone_slash(dc: HDC, x: i32, y: i32, scale: f64, colour: u32, backing: u32) {
    use windows::Win32::Graphics::Gdi::{CreatePen, LineTo, MoveToEx, PS_SOLID};
    unsafe {
        for (width, rgb) in [(3.7, backing), (1.7, colour)] {
            let pen = CreatePen(PS_SOLID, (width * scale).round().max(1.0) as i32, colorref(rgb));
            let previous = SelectObject(dc, pen.into());
            let _ = MoveToEx(dc, x + px(1, scale), y + px(1, scale), None);
            let _ = LineTo(dc, x + px(15, scale), y + px(15, scale));
            SelectObject(dc, previous);
            let _ = DeleteObject(pen.into());
        }
    }
}

pub(crate) fn fill(dc: HDC, x: i32, y: i32, width: i32, height: i32, rgb: u32) {
    unsafe {
        let brush = CreateSolidBrush(colorref(rgb));
        FillRect(dc, &rect(x, y, width, height), brush);
        let _ = DeleteObject(brush.into());
    }
}

/// Copy an opaque, already DPI-scaled tiny-skia picture to the DC's origin.
pub(crate) fn draw_pixmap(dc: HDC, picture: tiny_skia::Pixmap) {
    use windows::Win32::Graphics::Gdi::SetDIBitsToDevice;
    let (width, height) = (picture.width(), picture.height());
    // tiny-skia's RGBA (opaque: premultiplied is the same) as the BGRA GDI takes.
    let mut pixels = picture.take();
    for pixel in pixels.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width as i32,
            biHeight: -(height as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    unsafe {
        SetDIBitsToDevice(
            dc,
            0,
            0,
            width,
            height,
            0,
            0,
            0,
            height,
            pixels.as_ptr().cast(),
            &info,
            DIB_RGB_COLORS,
        )
    };
}

pub(crate) fn fill_round(dc: HDC, area: &RECT, round: i32, rgb: u32) {
    use windows::Win32::Graphics::Gdi::{GetStockObject, NULL_PEN, RoundRect};
    unsafe {
        let brush = CreateSolidBrush(colorref(rgb));
        let old_brush = SelectObject(dc, brush.into());
        let old_pen = SelectObject(dc, GetStockObject(NULL_PEN));
        let _ = RoundRect(
            dc,
            area.left,
            area.top,
            area.right + 1,
            area.bottom + 1,
            round,
            round,
        );
        SelectObject(dc, old_pen);
        SelectObject(dc, old_brush);
        let _ = DeleteObject(brush.into());
    }
}

pub(crate) fn text(dc: HDC, value: &str, area: RECT, font: HFONT, rgb: u32, align: u32) {
    // DrawTextW reads the text even when told it is 0 long: an empty Vec's dangling pointer crashes it.
    if value.is_empty() {
        return;
    }
    let mut value: Vec<u16> = value.encode_utf16().collect();
    let mut area = area;
    unsafe {
        let old = SelectObject(dc, font.into());
        SetBkMode(dc, TRANSPARENT);
        SetTextColor(dc, colorref(rgb));
        DrawTextW(
            dc,
            &mut value,
            &mut area,
            windows::Win32::Graphics::Gdi::DRAW_TEXT_FORMAT(
                align | DT_SINGLELINE.0 | DT_VCENTER.0 | DT_END_ELLIPSIS.0 | DT_NOPREFIX.0,
            ),
        );
        SelectObject(dc, old);
    }
}

pub(crate) fn text_width(dc: HDC, value: &str, font: HFONT) -> i32 {
    // DrawTextW reads the text even when told it is 0 long: an empty Vec's dangling pointer crashes it.
    if value.is_empty() {
        return 0;
    }
    let mut value: Vec<u16> = value.encode_utf16().collect();
    let mut area = RECT::default();
    unsafe {
        let old = SelectObject(dc, font.into());
        DrawTextW(
            dc,
            &mut value,
            &mut area,
            windows::Win32::Graphics::Gdi::DRAW_TEXT_FORMAT(
                0x400 | DT_SINGLELINE.0 | DT_NOPREFIX.0,
            ),
        );
        SelectObject(dc, old);
    }
    area.right - area.left
}

/// Text broken into lines within `area`'s width (from its top, left aligned).
pub(crate) fn text_wrapped(dc: HDC, value: &str, area: RECT, font: HFONT, rgb: u32) {
    if value.is_empty() {
        return;
    }
    let mut value: Vec<u16> = value.encode_utf16().collect();
    let mut area = area;
    unsafe {
        let old = SelectObject(dc, font.into());
        SetBkMode(dc, TRANSPARENT);
        SetTextColor(dc, colorref(rgb));
        DrawTextW(
            dc,
            &mut value,
            &mut area,
            windows::Win32::Graphics::Gdi::DRAW_TEXT_FORMAT(
                DT_LEFT.0 | DT_WORDBREAK.0 | DT_NOPREFIX.0,
            ),
        );
        SelectObject(dc, old);
    }
}

/// The height of `value` broken into lines `width` wide.
pub(crate) fn wrapped_height(dc: HDC, value: &str, width: i32, font: HFONT) -> i32 {
    if value.is_empty() {
        return 0;
    }
    let mut value: Vec<u16> = value.encode_utf16().collect();
    let mut area = rect(0, 0, width, 0);
    unsafe {
        let old = SelectObject(dc, font.into());
        DrawTextW(
            dc,
            &mut value,
            &mut area,
            windows::Win32::Graphics::Gdi::DRAW_TEXT_FORMAT(
                0x400 | DT_LEFT.0 | DT_WORDBREAK.0 | DT_NOPREFIX.0,
            ),
        );
        SelectObject(dc, old);
    }
    area.bottom - area.top
}

/// Draws `paint` into a 32-bit bitmap of `width` x `height`, gives it rounded corners (`round` radius) at OPACITY,
/// and puts it on the layered window `hwnd` at (left, top) on the screen.
fn paint_layered(
    hwnd: HWND,
    left: i32,
    top: i32,
    width: i32,
    height: i32,
    round: i32,
    paint: impl FnOnce(HDC, i32, i32),
) {
    paint_layered_at(hwnd, left, top, width, height, round, OPACITY, paint);
}

/// As `paint_layered`, `opacity` of 255.
#[allow(clippy::too_many_arguments)]
pub(crate) fn paint_layered_at(
    hwnd: HWND,
    left: i32,
    top: i32,
    width: i32,
    height: i32,
    round: i32,
    opacity: u32,
    paint: impl FnOnce(HDC, i32, i32),
) {
    if width <= 0 || height <= 0 {
        return;
    }
    unsafe {
        let screen = GetDC(None);
        let memory = CreateCompatibleDC(Some(screen));
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut c_void = std::ptr::null_mut();
        let Ok(bitmap) = CreateDIBSection(Some(memory), &info, DIB_RGB_COLORS, &mut bits, None, 0)
        else {
            let _ = DeleteDC(memory);
            ReleaseDC(None, screen);
            return;
        };
        let old = SelectObject(memory, bitmap.into());
        paint(memory, width, height);
        // GDI leaves the alpha bytes alone (or zero): set each pixel's from the rounded shape, premultiplied.
        let pixels = std::slice::from_raw_parts_mut(bits.cast::<u32>(), (width * height) as usize);
        let r = f64::from(round.min(width / 2).min(height / 2));
        for y in 0..height {
            for x in 0..width {
                let mut coverage = 0.0;
                for (dx, dy) in [(0.25, 0.25), (0.75, 0.25), (0.25, 0.75), (0.75, 0.75)] {
                    let (fx, fy) = (f64::from(x) + dx, f64::from(y) + dy);
                    let cx = fx.clamp(r, f64::from(width) - r);
                    let cy = fy.clamp(r, f64::from(height) - r);
                    if (fx - cx).powi(2) + (fy - cy).powi(2) <= r * r {
                        coverage += 0.25;
                    }
                }
                let alpha = (f64::from(opacity.min(255)) * coverage).round() as u32;
                let pixel = &mut pixels[(y * width + x) as usize];
                let scale = |channel: u32| (channel * alpha + 127) / 255;
                let (b, g, red) = (*pixel & 0xFF, (*pixel >> 8) & 0xFF, (*pixel >> 16) & 0xFF);
                *pixel = (alpha << 24) | (scale(red) << 16) | (scale(g) << 8) | scale(b);
            }
        }
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        let position = POINT { x: left, y: top };
        let size = SIZE {
            cx: width,
            cy: height,
        };
        let source = POINT::default();
        let _ = UpdateLayeredWindow(
            hwnd,
            Some(screen),
            Some(&raw const position),
            Some(&raw const size),
            Some(memory),
            Some(&raw const source),
            COLORREF(0),
            Some(&raw const blend),
            ULW_ALPHA,
        );
        // Never on the desktop while the window it belongs to is minimised or hidden: Windows hides owned windows
        // then, and showing one again here (the card of figures, drawn each second) left it on the desktop
        // (2026-11-26). The owner's `tick` draws it again once that window is back.
        let owner_away = GetWindow(hwnd, GW_OWNER).is_ok_and(|owner| {
            !owner.0.is_null() && (IsIconic(owner).as_bool() || !IsWindowVisible(owner).as_bool())
        });
        if owner_away {
            if IsWindowVisible(hwnd).as_bool() {
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
        } else if !IsWindowVisible(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }
        SelectObject(memory, old);
        let _ = DeleteObject(bitmap.into());
        let _ = DeleteDC(memory);
        ReleaseDC(None, screen);
    }
}

extern "system" fn overlay_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if unsafe { GetWindowLongPtrW(hwnd,GWLP_USERDATA) } == 1 {
        if message==WM_LBUTTONUP {
            unsafe {
                if let Ok(owner)=GetWindow(hwnd,GW_OWNER) {
                    let mut r=RECT::default();
                    let _=GetWindowRect(hwnd,&mut r);
                    let packed=((r.bottom as u32 & 65535)<<16) | (r.right as u32 & 65535);
                    let _=PostMessageW(Some(owner), WM_SYSCOMMAND, WPARAM(BAR_MORE as usize), LPARAM(packed as i32 as isize));
                }
            }
            return LRESULT(0);
        }
        if message==WM_MOUSEACTIVATE {return LRESULT(MA_NOACTIVATE as isize);}
        return unsafe {DefWindowProcW(hwnd,message,wparam,lparam)};
    }
    if CARD.with_borrow(|state| state.as_ref().is_some_and(|state| state.card == hwnd)) {
        return card_proc(hwnd, message, wparam, lparam);
    }
    match message {
        // A press: a click when let go there without moving, a drag of the bar once moved past the system's drag
        // distance. A press on the tab keeps its anchor even as the bar opens.
        WM_LBUTTONDOWN => {
            let mut cursor = POINT::default();
            let mut place = RECT::default();
            unsafe {
                let _ = GetCursorPos(&mut cursor);
                let _ = GetWindowRect(hwnd, &mut place);
            }
            let pressed = BAR.with_borrow_mut(|state| {
                let state = state.as_mut()?;
                let layout = bar_layout(state.area,state.size,state.scale);
                state.pressed_tab = state.places.is_empty();
                let origin = if state.pressed_tab {
                    layout.expanded_at_tab((place.left,place.top))
                } else {(place.left,place.top)};
                state.press = Some((cursor, POINT {x:origin.0,y:origin.1}));
                state.dragging = false;
                Some(())
            });
            if pressed.is_some() {
                unsafe { SetCapture(hwnd) };
            }
            LRESULT(0)
        }
        WM_CAPTURECHANGED => {
            BAR.with_borrow_mut(|state| {
                if let Some(state) = state {
                    state.press = None;
                    state.dragging = false;
                }
            });
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let mut cursor = POINT::default();
            let _ = unsafe { GetCursorPos(&mut cursor) };
            if let Some((x, y)) = bar_drag(cursor) {
                let _ = unsafe {
                    SetWindowPos(
                        hwnd,
                        None,
                        x,
                        y,
                        0,
                        0,
                        SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                    )
                };
                return LRESULT(0);
            }
            let (x, y) = (
                (lparam.0 & 0xFFFF) as i16 as i32,
                ((lparam.0 >> 16) & 0xFFFF) as i16 as i32,
            );
            BAR.with_borrow_mut(|state| {
                if let Some(state) = state {
                    state.hover = state.places.iter().position(|(place, _)| {
                        (place.left..place.right).contains(&x)
                            && (place.top..place.bottom).contains(&y)
                    });
                }
            });
            // Told when the pointer leaves, to drop the highlight.
            let mut track = TRACKMOUSEEVENT {
                cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: hwnd,
                dwHoverTime: 0,
            };
            let _ = unsafe { TrackMouseEvent(&mut track) };
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            BAR.with_borrow_mut(|state| {
                if let Some(state) = state {
                    state.hover = None;
                }
            });
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            // The end of a drag clicks nothing.
            let dragged = BAR.with_borrow_mut(|state| {
                state.as_mut().is_some_and(|state| {
                    state.press = None;
                    let dragged = std::mem::take(&mut state.dragging);
                    std::mem::take(&mut state.pressed_tab) || dragged
                })
            });
            if unsafe { GetCapture() } == hwnd {
                let _ = unsafe { ReleaseCapture() };
            }
            if dragged {
                return LRESULT(0);
            }
            let (x, y) = (
                (lparam.0 & 0xFFFF) as i16 as i32,
                ((lparam.0 >> 16) & 0xFFFF) as i16 as i32,
            );
            let hit = BAR.with_borrow(|state| {
                let state = state.as_ref()?;
                let (place, id) = state.places.iter().find(|(place, _)| {
                    (place.left..place.right).contains(&x) && (place.top..place.bottom).contains(&y)
                })?;
                let to = if state.own.contains(id) {
                    state.owner
                } else {
                    state.target
                };
                Some((to, *id, *place, state.scale))
            });
            if let Some((owner, id, place, _)) = hit {
                unsafe {
                    match id {
                        BAR_END => {
                            let _ = PostMessageW(Some(owner), WM_CLOSE, WPARAM(0), LPARAM(0));
                        }
                        BAR_MORE => {
                            // The control center, under the button: the session window opens it there.
                            let mut corner = POINT {
                                x: place.right,
                                y: place.bottom,
                            };
                            let _ = ClientToScreen(hwnd, &mut corner);
                            let packed =
                                ((corner.y as u32 & 0xFFFF) << 16) | (corner.x as u32 & 0xFFFF);
                            let _ = PostMessageW(
                                Some(owner),
                                WM_SYSCOMMAND,
                                WPARAM(usize::from(BAR_MORE)),
                                LPARAM(packed as i32 as isize),
                            );
                        }
                        id => {
                            let _ = PostMessageW(
                                Some(owner),
                                WM_SYSCOMMAND,
                                WPARAM(usize::from(id)),
                                LPARAM(0),
                            );
                        }
                    }
                }
            }
            LRESULT(0)
        }
        // A hand over the buttons and the tab, the four arrows of moving elsewhere on the bar (and while dragging it).
        WM_SETCURSOR => {
            let mut cursor = POINT::default();
            unsafe {
                let _ = GetCursorPos(&mut cursor);
                let _ = ScreenToClient(hwnd, &mut cursor);
            }
            let hand = BAR.with_borrow(|state| {
                state.as_ref().is_none_or(|state| {
                    !state.dragging
                        && (state.places.is_empty()
                            || state.places.iter().any(|(place, _)| {
                                (place.left..place.right).contains(&cursor.x)
                                    && (place.top..place.bottom).contains(&cursor.y)
                            }))
                })
            });
            let shape = if hand { IDC_HAND } else { IDC_SIZEALL };
            unsafe {
                if let Ok(shape) = LoadCursorW(None, shape) {
                    SetCursor(Some(shape));
                }
            }
            LRESULT(1)
        }
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        _ => unsafe { DefWindowProcW(hwnd, message, wparam, lparam) },
    }
}

/// A rectangle as (left, top, width, height), as `bar_place` takes it.
fn parts(area: RECT) -> (i32, i32, i32, i32) {
    (
        area.left,
        area.top,
        area.right - area.left,
        area.bottom - area.top,
    )
}

fn bar_layout(area: RECT, size: (i32, i32), scale: f64) -> bar_place::Layout {
    bar_place::Layout::new(
        parts(area),
        size,
        (px(TAB_SIZE.0, scale), px(TAB_SIZE.1, scale)),
    )
}

/// The bar dragged with the pointer now at `cursor` (screen): once past the system's drag distance from where it was
/// pressed, the bar follows with its collapsed tab inside the picture. Returns the visible piece's top left.
fn bar_drag(cursor: POINT) -> Option<(i32, i32)> {
    BAR.with_borrow_mut(|state| {
        let state = state.as_mut()?;
        if state.fixed {
            return None;
        }
        let (start, origin) = state.press?;
        let (dx, dy) = (cursor.x - start.x, cursor.y - start.y);
        if !state.dragging {
            let (far_x, far_y) =
                unsafe { (GetSystemMetrics(SM_CXDRAG), GetSystemMetrics(SM_CYDRAG)) };
            if dx.abs() <= far_x && dy.abs() <= far_y {
                return None;
            }
            state.dragging = true;
            state.hover = None;
        }
        let layout = bar_layout(state.area, state.size, state.scale);
        state.place = Some(layout.dragged((origin.x + dx, origin.y + dy)));
        Some(if state.places.is_empty() {
            layout.tab_origin(state.place, 0)
        } else {
            layout.origin(state.place, 0)
        })
    })
}

/// The card's window: dragged anywhere inside the session window's drawing area (never out of it), closed with its
/// button at the top right.
fn card_proc(hwnd: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let at = || POINT {
        x: (lparam.0 & 0xFFFF) as i16 as i32,
        y: ((lparam.0 >> 16) & 0xFFFF) as i16 as i32,
    };
    let on_close = |point: POINT| {
        CARD.with_borrow(|state| {
            state.as_ref().is_some_and(|state| {
                (state.close.left..state.close.right).contains(&point.x)
                    && (state.close.top..state.close.bottom).contains(&point.y)
            })
        })
    };
    match message {
        WM_LBUTTONDOWN => {
            let point = at();
            let mut cursor = POINT::default();
            let mut place = RECT::default();
            unsafe {
                let _ = GetCursorPos(&mut cursor);
                let _ = GetWindowRect(hwnd, &mut place);
                SetCapture(hwnd);
            }
            let close = on_close(point);
            CARD.with_borrow_mut(|state| {
                if let Some(state) = state {
                    state.close_pressed = close;
                    state.drag = (!close).then_some((
                        cursor,
                        POINT {
                            x: place.left,
                            y: place.top,
                        },
                    ));
                }
            });
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let drag = CARD.with_borrow(|state| state.as_ref().and_then(|state| state.drag));
            if let Some((start, card)) = drag {
                let mut cursor = POINT::default();
                let _ = unsafe { GetCursorPos(&mut cursor) };
                card_drag(
                    card,
                    POINT {
                        x: cursor.x - start.x,
                        y: cursor.y - start.y,
                    },
                );
            } else {
                let hover = on_close(at());
                CARD.with_borrow_mut(|state| {
                    if let Some(state) = state
                        && state.close_hover != hover
                    {
                        state.close_hover = hover;
                        state.dirty = true;
                    }
                });
                let mut track = TRACKMOUSEEVENT {
                    cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                let _ = unsafe { TrackMouseEvent(&mut track) };
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let point = at();
            let close = on_close(point);
            let closed = CARD.with_borrow_mut(|state| {
                let state = state.as_mut()?;
                state.drag = None;
                let closed = std::mem::take(&mut state.close_pressed) && close;
                if closed {
                    state.closed = true;
                    state.close_hover = false;
                }
                Some(closed)
            });
            unsafe {
                let _ = ReleaseCapture();
                if closed == Some(true) {
                    let _ = ShowWindow(hwnd, SW_HIDE);
                }
            }
            LRESULT(0)
        }
        WM_CAPTURECHANGED => {
            CARD.with_borrow_mut(|state| {
                if let Some(state) = state {
                    state.drag = None;
                }
            });
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            CARD.with_borrow_mut(|state| {
                if let Some(state) = state
                    && state.close_hover
                {
                    state.close_hover = false;
                    state.dirty = true;
                }
            });
            LRESULT(0)
        }
        // A hand over the close button, the four arrows of moving elsewhere.
        WM_SETCURSOR => {
            let mut cursor = POINT::default();
            unsafe {
                let _ = GetCursorPos(&mut cursor);
                let _ = ScreenToClient(hwnd, &mut cursor);
                let shape = if on_close(cursor) {
                    IDC_HAND
                } else {
                    IDC_SIZEALL
                };
                if let Ok(shape) = LoadCursorW(None, shape) {
                    SetCursor(Some(shape));
                }
            }
            LRESULT(1)
        }
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        _ => unsafe { DefWindowProcW(hwnd, message, wparam, lparam) },
    }
}

/// Moves the card to `card` + `moved` (screen), kept inside the drawing area, and keeps that place for the rest of the
/// session (as an offset from the drawing area's top left, so it follows the window).
fn card_drag(card: POINT, moved: POINT) {
    let placed = CARD.with_borrow_mut(|state| {
        let state = state.as_mut()?;
        let (area, size) = (state.area, state.size);
        let x = (card.x + moved.x).min(area.right - size.0).max(area.left);
        let y = (card.y + moved.y).min(area.bottom - size.1).max(area.top);
        state.offset = Some((x - area.left, y - area.top));
        Some((state.card, x, y))
    });
    if let Some((window, x, y)) = placed {
        let _ = unsafe {
            SetWindowPos(
                window,
                None,
                x,
                y,
                0,
                0,
                SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            )
        };
    }
}

#[cfg(test)]
mod bar_window_tests {
    use super::*;
    use crate::Window;

    #[test]
    #[ignore = "uses a visible Windows overlay"]
    fn tab_at_every_corner_and_fresh_session_at_top_center() {
        let window = Window::new("Queqiao toolbar test", 640, 480).unwrap();
        let buttons = vec![BarButton {
            id: 7,
            label: "Test button".into(),
            ..Default::default()
        }];
        let mut overlay = SessionOverlay::new(window.hwnd(), "Test", buttons.clone()).unwrap();
        overlay.tick();
        let area = overlay.placed.0;
        let rect_of = |hwnd| {
            let mut rect = RECT::default();
            unsafe { GetWindowRect(hwnd, &mut rect) }.unwrap();
            rect
        };
        for (dx, dy) in [(-9000, -9000), (9000, -9000), (9000, 9000), (-9000, 9000)] {
            assert!(overlay.drag_bar_for_test(dx, dy));
            let expanded = rect_of(overlay.bar);
            assert!(expanded.left < area.left || expanded.right > area.right);
            overlay.bar_out = false;
            overlay.draw_bar(area);
            let tab = rect_of(overlay.bar);
            assert_eq!(
                if dx < 0 { tab.left } else { tab.right },
                if dx < 0 { area.left } else { area.right }
            );
            assert_eq!(
                if dy < 0 { tab.top } else { tab.bottom },
                if dy < 0 { area.top } else { area.bottom }
            );
            assert!(
                tab.left >= area.left
                    && tab.top >= area.top
                    && tab.right <= area.right
                    && tab.bottom <= area.bottom
            );
        }
        unsafe {
            SendMessageW(
                overlay.bar,
                WM_LBUTTONDOWN,
                Some(WPARAM(0)),
                Some(LPARAM(0)),
            )
        };
        let start = BAR.with_borrow(|bar| bar.as_ref().unwrap().press.unwrap().0);
        let from_tab = bar_drag(POINT {
            x: start.x + 9000,
            y: start.y - 9000,
        });
        assert_eq!(
            from_tab,
            Some((area.right - px(TAB_SIZE.0, overlay.scale), area.top))
        );
        unsafe { SendMessageW(overlay.bar, WM_LBUTTONUP, Some(WPARAM(0)), Some(LPARAM(0))) };
        overlay.draw_bar(area);
        let tab = rect_of(overlay.bar);
        assert_eq!((tab.right, tab.top), (area.right, area.top));
        drop(overlay);
        let mut next = SessionOverlay::new(window.hwnd(), "Test", buttons).unwrap();
        next.tick();
        assert!(next.bar_place().is_none());
        let fresh = rect_of(next.bar);
        assert!((fresh.left + fresh.right - area.left - area.right).abs() <= 1);
        assert_eq!(fresh.top, area.top + px(BAR_TOP, next.scale));
    }
}
