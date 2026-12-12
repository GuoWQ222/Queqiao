//! The session window's own title bar on Windows (2026-12-03, for a user's request: the screens of the controlled PC as
//! tabs in the window's title bar; the user chose the title bar over Queqiao's floating bar): the other PC's name, a
//! tab for each of its screens (the one shown marked; a virtual screen added beside its own has a close button that
//! takes it away again), "+" that adds one, and the window's buttons. In viewing mode, the control center sits beside the window buttons.
//! During remote control it stays on the floating bar.
//!
//! Windows' frame stays on the other three sides (resizing, the shadow, snapping): only the top of it goes
//! (WM_NCCALCSIZE), and the top of the client area is this bar, drawn here with GDI. Where it shows nothing Windows is
//! told it is the caption (WM_NCHITTEST), so the window is dragged, maximised with a double click and given its
//! window menu with a right click there as before; over the maximise button it is told that button, for Windows 11's
//! snap layouts. The picture is a child window below the bar (the swap chain's), which the mouse passes through to the
//! session window: its mouse messages come as before, counted from the picture's top.
//! In full screen there is no bar: the picture fills the window, with Queqiao's floating bar at its top as in a window.
//! The window's title is the other PC's name; a notice of the session's shows in the bar's free room for a few
//! seconds.
//!
//! A tab dragged off the bar (up or down, or out at a side) becomes a window of its own showing that screen, which
//! goes on following the pointer until the button is let go (the session makes it; `tear_off`). Such a window's bar
//! (`begin(true)`) has its one tab, which drags it as the caption does, and no "+"; at the top
//! right, where the close button was, a button that puts the screen back into the session window as a tab again
//! (closing the window does the same). Dragged onto the session window's bar it goes back too: the bar shows where
//! (`set_drop_hint`).

use std::cell::RefCell;

use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BS_SOLID, BeginPaint, BitBlt, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, ClientToScreen,
    CreateCompatibleBitmap, CreateCompatibleDC, CreateFontW, CreatePen, CreateSolidBrush,
    DEFAULT_CHARSET, DRAW_TEXT_FORMAT, DT_CALCRECT, DT_CENTER, DT_END_ELLIPSIS, DT_LEFT,
    DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, DeleteDC, DeleteObject, DrawTextW, EndPaint,
    ExtCreatePen, FF_DONTCARE, FillRect, GetDC, GetStockObject, HDC, HFONT, InvalidateRect,
    LOGBRUSH, LineTo, MoveToEx, NULL_BRUSH, OUT_DEFAULT_PRECIS, PAINTSTRUCT, PEN_STYLE,
    PS_ENDCAP_FLAT, PS_GEOMETRIC, PS_SOLID, PS_USERSTYLE, Rectangle, ReleaseDC, RoundRect, SRCCOPY,
    ScreenToClient, SelectObject, SetBkMode, SetTextColor, TRANSPARENT,
};
use windows::Win32::UI::HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetCapture, ReleaseCapture, SetCapture, TME_LEAVE, TME_NONCLIENT, TRACKMOUSEEVENT,
    TrackMouseEvent,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::w;

use crate::model::{ScreenTab, TabKind};
use queqiao_core::text::tr;

/// The bar's height in pixels at 100 %.
const HEIGHT: i32 = 36;
/// The pointer left the client area / the frame (TrackMouseEvent); not in the windows crate's WindowsAndMessaging.
pub(crate) const WM_MOUSELEAVE: u32 = 0x02A3;
pub(crate) const WM_NCMOUSELEAVE: u32 = 0x02A2;
// Colours, 0x00RRGGBB (made GDI's BGR by `rgb`): Queqiao's night ink and gold, as the floating bar.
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
/// How far (pixels at 100 %) past the bar a pressed tab is dragged before it comes off as a window of its own.
const TEAR_OFF: i32 = 24;

/// A part of the bar the mouse can act on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Part {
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

/// Each part of the bar and its place (client coordinates).
type Parts = Vec<(Part, RECT)>;

struct Bar {
    hwnd: HWND,
    /// The picture's child window.
    picture: HWND,
    connecting: bool,
    /// False in full screen.
    shown: bool,
    name: String,
    tabs: Vec<ScreenTab>,
    current: usize,
    can_add: bool,
    viewing: bool,
    hover: Option<Part>,
    pressed: Option<Part>,
    /// The mouse is tracked for leaving the client area / the maximise button.
    tracking: bool,
    /// The program's icon at the size last drawn.
    icon: Option<(i32, HICON)>,
    /// The parts' places for a client area of this width at this DPI (measured again when the tabs change).
    layout: Option<((i32, u32), Parts)>,
    /// A notice for a few seconds (the session's, as the window title had them), in the bar's free room.
    notice: Option<String>,
    /// The bar of a screen's own window (a tab dragged off the session window's).
    detached: bool,
    /// The tabs may be dragged off (the session window, while another screen may be shown at once).
    can_detach: bool,
    /// A screen's own window is dragged over this bar: let go there, it comes back as a tab.
    drop_hint: bool,
}

thread_local! {
    /// The bar of this thread's session window (one session window per thread, as the control center's items).
    static BAR: RefCell<Option<Bar>> = const { RefCell::new(None) };
}

fn rgb(colour: u32) -> COLORREF {
    COLORREF(((colour & 0xFF) << 16) | (colour & 0xFF00) | ((colour >> 16) & 0xFF))
}

fn scale(hwnd: HWND) -> f64 {
    f64::from(unsafe { GetDpiForWindow(hwnd) }.max(96)) / 96.0
}

fn px(value: i32, scale: f64) -> i32 {
    (f64::from(value) * scale).round() as i32
}

/// The session window about to be made has the bar (called before CreateWindowEx: Windows asks for its frame while
/// making it); `detached`: a screen's own window.
pub(crate) fn begin(detached: bool) {
    BAR.with_borrow_mut(|bar| {
        *bar = Some(Bar {
            hwnd: HWND::default(),
            picture: HWND::default(),
            connecting: false,
            shown: true,
            name: String::new(),
            tabs: Vec::new(),
            current: 0,
            can_add: false,
            viewing: false,
            hover: None,
            pressed: None,
            tracking: false,
            icon: None,
            layout: None,
            notice: None,
            detached,
            can_detach: false,
            drop_hint: false,
        })
    });
}

/// The window made, and its picture's child window.
pub(crate) fn attach(hwnd: HWND, picture: HWND) {
    BAR.with_borrow_mut(|bar| {
        if let Some(bar) = bar.as_mut() {
            bar.hwnd = hwnd;
            bar.picture = picture;
        }
    });
}

/// The window is gone.
pub(crate) fn end(hwnd: HWND) {
    let gone = BAR.with_borrow_mut(|bar| {
        if bar.as_ref().is_some_and(|bar| bar.hwnd == hwnd) {
            bar.take()
        } else {
            None
        }
    });
    if let Some((_, icon)) = gone.and_then(|bar| bar.icon) {
        let _ = unsafe { DestroyIcon(icon) };
    }
}

/// Runs `f` on the bar of `hwnd` (one being made counts as any window's), if it has one.
fn with_bar<T>(hwnd: HWND, f: impl FnOnce(&mut Bar) -> T) -> Option<T> {
    BAR.with_borrow_mut(|bar| match bar.as_mut() {
        Some(bar) if bar.hwnd == hwnd || bar.hwnd.is_invalid() => Some(f(bar)),
        _ => None,
    })
}

/// Whether `hwnd` shows the bar now.
fn shown(hwnd: HWND) -> bool {
    with_bar(hwnd, |bar| bar.shown).unwrap_or(false)
}

/// The bar's height at `dpi` (96: 100 %).
pub(crate) fn height_at(dpi: u32) -> i32 {
    px(HEIGHT, f64::from(dpi.max(96)) / 96.0)
}

/// The bar's height in `hwnd`'s client area (0: no bar, as in full screen).
pub(crate) fn height(hwnd: HWND) -> i32 {
    if shown(hwnd) {
        px(HEIGHT, scale(hwnd))
    } else {
        0
    }
}

/// The picture's child window of `hwnd`, if it has one.
pub(crate) fn picture(hwnd: HWND) -> Option<HWND> {
    with_bar(hwnd, |bar| bar.picture).filter(|picture| !picture.is_invalid())
}

/// The bar shown (a window) or not (full screen); the frame is asked for again by the caller (SWP_FRAMECHANGED).
pub(crate) fn set_shown(hwnd: HWND, on: bool) {
    with_bar(hwnd, |bar| {
        bar.shown = on;
        bar.hover = None;
        bar.pressed = None;
    });
}

/// What the bar shows: the other PC's name, its screens' tabs (`current` shown) and whether "+" is offered.
pub(crate) fn set_tabs(hwnd: HWND, name: &str, tabs: &[ScreenTab], current: usize, can_add: bool) {
    let changed = with_bar(hwnd, |bar| {
        let changed = bar.name != name
            || bar.tabs != tabs
            || bar.current != current
            || bar.can_add != can_add;
        bar.name = name.to_string();
        bar.tabs = tabs.to_vec();
        bar.current = current;
        bar.can_add = can_add;
        if changed {
            bar.hover = None;
            bar.pressed = None;
            bar.layout = None;
        }
        changed
    })
    .unwrap_or(false);
    if changed {
        invalidate(hwnd);
    }
}

/// In viewing mode the control center shares the title bar with the screen tabs.
pub(crate) fn set_viewing(hwnd: HWND, viewing: bool) {
    with_bar(hwnd, |bar| {
        bar.viewing = viewing;
        bar.layout = None;
        bar.hover = None;
        bar.pressed = None;
    });
    invalidate(hwnd);
}

/// A notice shown in the bar's free room, between the tabs and the window's buttons (None: none).
pub(crate) fn set_notice(hwnd: HWND, text: Option<&str>) {
    let changed = with_bar(hwnd, |bar| {
        let changed = bar.notice.as_deref() != text;
        bar.notice = text.map(str::to_string);
        changed
    })
    .unwrap_or(false);
    if changed {
        invalidate(hwnd);
    }
}

/// Whether `hwnd` is a screen's own window (its bar's).
pub(crate) fn detached(hwnd: HWND) -> bool {
    with_bar(hwnd, |bar| bar.detached).unwrap_or(false)
}

/// Whether the tabs may be dragged off the bar.
pub(crate) fn set_detach(hwnd: HWND, on: bool) {
    with_bar(hwnd, |bar| bar.can_detach = on);
}

/// A screen's own window over the bar (or not).
pub(crate) fn set_drop_hint(hwnd: HWND, on: bool) {
    let changed =
        with_bar(hwnd, |bar| std::mem::replace(&mut bar.drop_hint, on) != on).unwrap_or(false);
    if changed {
        invalidate(hwnd);
    }
}

/// Whether `point` (on the screen) is over the bar of `hwnd`, as it is shown now (not minimised, not full screen).
pub(crate) fn contains(hwnd: HWND, point: POINT) -> bool {
    if !shown(hwnd)
        || unsafe { IsIconic(hwnd) }.as_bool()
        || !unsafe { IsWindowVisible(hwnd) }.as_bool()
    {
        return false;
    }
    let mut at = point;
    let _ = unsafe { ScreenToClient(hwnd, &mut at) };
    let mut area = RECT::default();
    let _ = unsafe { GetClientRect(hwnd, &mut area) };
    at.x >= 0 && at.x < area.right && at.y >= 0 && at.y < height(hwnd)
}

/// A part's place in the client area.
pub(crate) fn part_place(hwnd: HWND, part: Part) -> Option<RECT> {
    layout(hwnd)?
        .into_iter()
        .find(|(found, _)| *found == part)
        .map(|(_, place)| place)
}

/// The pointer at `point` (client coordinates) while a tab is pressed: dragged far enough off the bar, the tab comes
/// off (the bar lets the mouse go): the screen it shows. None: not (yet), or not allowed.
pub(crate) fn tear_off(hwnd: HWND, point: POINT) -> Option<u8> {
    if !shown(hwnd) {
        return None;
    }
    let margin = px(TEAR_OFF, scale(hwnd));
    let mut area = RECT::default();
    let _ = unsafe { GetClientRect(hwnd, &mut area) };
    let off = point.y < -margin
        || point.y >= height(hwnd) + margin
        || point.x < -margin
        || point.x >= area.right + margin;
    if !off {
        return None;
    }
    let screen = with_bar(hwnd, |bar| {
        let Some(Part::Tab(index)) = bar.pressed else {
            return None;
        };
        if !bar.can_detach || bar.detached {
            return None;
        }
        let screen = bar.tabs.get(index)?.screen;
        bar.pressed = None;
        bar.hover = None;
        Some(screen)
    })
    .flatten()?;
    if unsafe { GetCapture() } == hwnd {
        let _ = unsafe { ReleaseCapture() };
    }
    invalidate(hwnd);
    Some(screen)
}

/// The bar's tabs as shown now (tests).
pub(crate) fn tabs(hwnd: HWND) -> (Vec<ScreenTab>, usize, bool) {
    with_bar(hwnd, |bar| (bar.tabs.clone(), bar.current, bar.can_add)).unwrap_or_default()
}

fn invalidate(hwnd: HWND) {
    let mut area = RECT::default();
    let _ = unsafe { GetClientRect(hwnd, &mut area) };
    area.bottom = area.top + height(hwnd);
    let _ = unsafe { InvalidateRect(Some(hwnd), Some(&area), false) };
}

/// The picture's child window put below the bar (after a change of size, or of the bar), beside the scroll bars where
/// it has them (crate::scroll_bars).
pub(crate) fn place_picture(hwnd: HWND) {
    let Some(picture) = picture(hwnd) else {
        return;
    };
    let area = crate::scroll_bars::picture_rect(hwnd);
    let _ = unsafe {
        SetWindowPos(
            picture,
            None,
            area.left,
            area.top,
            (area.right - area.left).max(1),
            (area.bottom - area.top).max(1),
            SWP_NOZORDER | SWP_NOACTIVATE,
        )
    };
}

/// The frame's thickness at the top (pixels), which a maximised window has off the screen.
fn frame(hwnd: HWND) -> i32 {
    let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96);
    unsafe {
        GetSystemMetricsForDpi(SM_CYSIZEFRAME, dpi) + GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi)
    }
}

/// WM_NCCALCSIZE: Windows' frame without its top (the bar is the client area's top). None: Windows' own.
pub(crate) fn calc_size(hwnd: HWND, wparam: WPARAM, lparam: LPARAM) -> Option<LRESULT> {
    if !shown(hwnd) {
        return None;
    }
    Some(frame_without_top(hwnd, wparam, lparam))
}

/// WM_NCCALCSIZE for a window whose client area reaches up into its caption's place (this bar; the main window's
/// painting): Windows' frame on the other three sides (resizing, the shadow, snapping), none at the top.
pub(crate) fn frame_without_top(hwnd: HWND, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // The window's rectangle in, its client area out: the first of rgrc (wparam TRUE), or a lone RECT (FALSE: what
    // Windows asks while it makes the window; left to Windows, its caption stayed above the bar, 2026-12-03).
    let area = if wparam.0 == 0 {
        unsafe { &mut *(lparam.0 as *mut RECT) }
    } else {
        unsafe { &mut (*(lparam.0 as *mut NCCALCSIZE_PARAMS)).rgrc[0] }
    };
    let top = area.top;
    unsafe { DefWindowProcW(hwnd, WM_NCCALCSIZE, wparam, lparam) };
    // Maximised, the window reaches past the screen by its frame on every side.
    area.top = top
        + if unsafe { IsZoomed(hwnd) }.as_bool() {
            frame(hwnd)
        } else {
            0
        };
    LRESULT(0)
}

/// WM_NCHITTEST at `point` (client coordinates) of such a window: its top edge resizes as Windows' own frame does
/// there, over its sizing border's width (4 pixels at 100 %). None: not on the edge (or maximised: no edge).
pub(crate) fn top_edge(hwnd: HWND, point: POINT) -> Option<u32> {
    let edge =
        unsafe { GetSystemMetricsForDpi(SM_CYSIZEFRAME, GetDpiForWindow(hwnd).max(96)) }.max(2);
    if unsafe { IsZoomed(hwnd) }.as_bool() || point.y >= edge {
        return None;
    }
    let mut area = RECT::default();
    let _ = unsafe { GetClientRect(hwnd, &mut area) };
    Some(if point.x < edge * 2 {
        HTTOPLEFT
    } else if point.x >= area.right - edge * 2 {
        HTTOPRIGHT
    } else {
        HTTOP
    })
}

/// WM_NCHITTEST over the bar: the top edge resizes, the maximise button is Windows' own (snap layouts), the bar's
/// tabs and buttons are the client area's, the rest is the caption. None: Windows' own (or the picture's).
pub(crate) fn hit_test(hwnd: HWND, lparam: LPARAM) -> Option<LRESULT> {
    if !shown(hwnd) {
        return None;
    }
    let found = unsafe { DefWindowProcW(hwnd, WM_NCHITTEST, WPARAM(0), lparam) };
    if found.0 as u32 != HTCLIENT {
        return Some(found);
    }
    let mut point = POINT {
        x: (lparam.0 & 0xFFFF) as i16 as i32,
        y: ((lparam.0 >> 16) & 0xFFFF) as i16 as i32,
    };
    let _ = unsafe { ScreenToClient(hwnd, &mut point) };
    if point.y >= height(hwnd) {
        return None;
    }
    // The top edge resizes as Windows' own frame does there.
    if let Some(code) = top_edge(hwnd, point) {
        return Some(LRESULT(code as isize));
    }
    let detached = with_bar(hwnd, |bar| bar.detached).unwrap_or(false);
    Some(LRESULT(match part_at(hwnd, point) {
        Some(Part::Maximize) => HTMAXBUTTON,
        // A screen's own window: its one tab is where it is dragged by (as a browser's).
        Some(Part::Tab(_)) if detached => HTCAPTION,
        Some(_) => HTCLIENT,
        None => HTCAPTION,
    } as isize))
}

/// The part under `point` (client coordinates), if it is in the bar.
pub(crate) fn part_at(hwnd: HWND, point: POINT) -> Option<Part> {
    if point.y < 0 || point.y >= height(hwnd) {
        return None;
    }
    let parts = layout(hwnd)?;
    // Close buttons lie inside their tabs: looked at first.
    parts
        .iter()
        .filter(|(part, _)| matches!(part, Part::CloseTab(_)))
        .chain(
            parts
                .iter()
                .filter(|(part, _)| !matches!(part, Part::CloseTab(_))),
        )
        .find(|(_, place)| {
            point.x >= place.left
                && point.x < place.right
                && point.y >= place.top
                && point.y < place.bottom
        })
        .map(|(part, _)| *part)
}

/// Where each part is (client coordinates), measured with the bar's fonts.
fn layout(hwnd: HWND) -> Option<Parts> {
    let mut area = RECT::default();
    let _ = unsafe { GetClientRect(hwnd, &mut area) };
    let key = (area.right, unsafe { GetDpiForWindow(hwnd) });
    let (name, tabs, can_add, kept) = with_bar(hwnd, |bar| {
        (
            bar.name.clone(),
            bar.tabs.clone(),
            bar.can_add,
            bar.layout
                .as_ref()
                .filter(|(at, _)| *at == key)
                .map(|(_, parts)| parts.clone()),
        )
    })?;
    if kept.is_some() {
        return kept;
    }
    let dc = unsafe { GetDC(Some(hwnd)) };
    let fonts = Fonts::new(scale(hwnd));
    let parts = place(hwnd, dc, &fonts, &name, &tabs, can_add).parts;
    fonts.free();
    unsafe { ReleaseDC(Some(hwnd), dc) };
    with_bar(hwnd, |bar| bar.layout = Some((key, parts.clone())));
    Some(parts)
}

struct Fonts {
    text: HFONT,
    name: HFONT,
    glyphs: HFONT,
    small_glyphs: HFONT,
}

impl Fonts {
    fn new(scale: f64) -> Self {
        let font = |size: i32, weight: i32, face| unsafe {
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
        Self {
            text: font(13, 400, w!("Segoe UI")),
            name: font(13, 600, w!("Segoe UI")),
            glyphs: font(10, 400, w!("Segoe MDL2 Assets")),
            small_glyphs: font(8, 400, w!("Segoe MDL2 Assets")),
        }
    }

    fn free(&self) {
        for font in [self.text, self.name, self.glyphs, self.small_glyphs] {
            let _ = unsafe { DeleteObject(font.into()) };
        }
    }
}

/// The width of `text` in `font`.
fn text_width(dc: HDC, font: HFONT, text: &str) -> i32 {
    if text.is_empty() {
        return 0;
    }
    let mut wide: Vec<u16> = text.encode_utf16().collect();
    let mut area = RECT::default();
    unsafe {
        let before = SelectObject(dc, font.into());
        DrawTextW(
            dc,
            &mut wide,
            &mut area,
            DT_CALCRECT | DT_SINGLELINE | DT_NOPREFIX,
        );
        SelectObject(dc, before);
    }
    area.right - area.left
}

/// The bar laid out: each part's place, and where the name and the icon go.
struct Placed {
    parts: Parts,
    icon: RECT,
    name: RECT,
    divider: Option<RECT>,
    /// Where a screen's own window would go back as a tab (`set_drop_hint`).
    drop: RECT,
    /// The free room after the tabs and "+" (a notice goes there).
    free: RECT,
}

fn place(
    hwnd: HWND,
    dc: HDC,
    fonts: &Fonts,
    name: &str,
    tabs: &[ScreenTab],
    can_add: bool,
) -> Placed {
    let s = scale(hwnd);
    let mut area = RECT::default();
    let _ = unsafe { GetClientRect(hwnd, &mut area) };
    let (width, h) = (area.right, height(hwnd));
    let detached = with_bar(hwnd, |bar| bar.detached).unwrap_or(false);
    let mut parts = Vec::new();
    // The window's buttons, from the right (a screen's own window: back into the session window, not closed).
    let button = px(46, s);
    let last = if detached { Part::Merge } else { Part::Close };
    for (index, part) in [last, Part::Maximize, Part::Minimize]
        .into_iter()
        .enumerate()
    {
        let right = width - button * index as i32;
        parts.push((
            part,
            RECT {
                left: right - button,
                top: 0,
                right,
                bottom: h,
            },
        ));
    }
    // Keep the tabs and notices out of the control center. In a narrow window its icon suffices.
    let buttons_left = width - button * 3;
    let viewing = with_bar(hwnd, |bar| bar.viewing).unwrap_or(false) && !detached;
    let center_width = if !viewing {
        px(6,s)
    } else if width < px(490,s) {
        px(36,s)
    } else {
        px(44,s) + text_width(dc, fonts.text, tr("Control center"))
    };
    let center = RECT {
        left: buttons_left - center_width,
        top: px(4,s),
        right: buttons_left,
        bottom: h - px(4,s),
    };
    if viewing {
        parts.push((Part::ControlCenter,center));
    }
    // The icon and the other PC's name.
    let icon_size = px(16, s);
    let icon = RECT {
        left: px(12, s),
        top: (h - icon_size) / 2,
        right: px(12, s) + icon_size,
        bottom: (h - icon_size) / 2 + icon_size,
    };
    let name_left = icon.right + px(8, s);
    let name_width = text_width(dc, fonts.name, name).min(px(200, s)).min((center.left-name_left-px(12,s)).max(0));
    let name_place = RECT {
        left: name_left,
        top: 0,
        right: name_left + name_width,
        bottom: h,
    };
    let mut x = name_place.right + px(12, s);
    let divider = (!tabs.is_empty()).then(|| {
        let line = RECT {
            left: x,
            top: (h - px(16, s)) / 2,
            right: x + 1,
            bottom: (h + px(16, s)) / 2,
        };
        x += 1 + px(8, s);
        line
    });
    // The tabs, as wide as their names need (at most 220 at 100 %), narrower when the bar has no room; "+" after
    // them; at least 48 of caption left to drag the window by.
    let add_width = if can_add { px(32, s) } else { 0 };
    let room = (center.left - px(48, s) - add_width - x).max(0);
    let natural: Vec<i32> = tabs
        .iter()
        .map(|tab| {
            let close = if tab.kind == TabKind::Added {
                px(8 + 16, s)
            } else {
                0
            };
            (px(12 + 16 + 8 + 12, s) + text_width(dc, fonts.text, &tab.label) + close)
                .min(px(220, s))
        })
        .collect();
    let total: i32 = natural.iter().sum();
    let narrow =
        (!tabs.is_empty() && total > room).then(|| (room / tabs.len() as i32).max(px(48, s)));
    let tab_top = px(6, s);
    for (index, (tab, natural)) in tabs.iter().zip(&natural).enumerate() {
        let tab_width = narrow.map_or(*natural, |narrow| narrow.min(*natural));
        let place = RECT {
            left: x,
            top: tab_top,
            right: x + tab_width,
            bottom: h,
        };
        if place.right > center.left - px(8, s) {
            break;
        }
        parts.push((Part::Tab(index), place));
        if tab.kind == TabKind::Added && tab_width >= px(72, s) && !detached {
            let size = px(18, s);
            let right = place.right - px(8, s);
            let middle = (place.top + place.bottom) / 2;
            parts.push((
                Part::CloseTab(index),
                RECT {
                    left: right - size,
                    top: middle - size / 2,
                    right,
                    bottom: middle - size / 2 + size,
                },
            ));
        }
        x = place.right + px(2, s);
    }
    if can_add && !detached && x + px(28, s) <= center.left - px(8, s) {
        let size = px(28, s);
        let top = (h - size) / 2 + px(2, s);
        parts.push((
            Part::Add,
            RECT {
                left: x + px(4, s),
                top,
                right: x + px(4, s) + size,
                bottom: top + size,
            },
        ));
        x += px(4 + 28, s);
    }
    // Where a screen's own window dragged over the bar would go back as a tab.
    let drop = RECT {
        left: x + px(4, s),
        top: tab_top,
        right: (x + px(4 + 120, s)).min(center.left - px(8, s)),
        bottom: h,
    };
    Placed {
        parts,
        icon,
        name: name_place,
        divider,
        drop,
        free: RECT {
            left: x + px(16, s),
            top: 0,
            right: center.left - px(16, s),
            bottom: h,
        },
    }
}

/// WM_PAINT: the bar drawn (into a bitmap first, so it never flickers). False when there is no bar to draw.
pub(crate) fn paint(hwnd: HWND) -> bool {
    if !shown(hwnd) {
        return false;
    }
    let Some((name, tabs, current, can_add, hover, pressed, notice, drop_hint)) =
        with_bar(hwnd, |bar| {
            (
                bar.name.clone(),
                bar.tabs.clone(),
                bar.current,
                bar.can_add,
                bar.hover,
                bar.pressed,
                bar.notice.clone(),
                bar.drop_hint,
            )
        })
    else {
        return false;
    };
    let mut paint = PAINTSTRUCT::default();
    let window_dc = unsafe { BeginPaint(hwnd, &mut paint) };
    let s = scale(hwnd);
    let mut area = RECT::default();
    let _ = unsafe { GetClientRect(hwnd, &mut area) };
    let (width, h) = (area.right.max(1), height(hwnd).max(1));
    let active = unsafe { GetForegroundWindow() } == hwnd;
    let maximised = unsafe { IsZoomed(hwnd) }.as_bool();
    unsafe {
        let dc = CreateCompatibleDC(Some(window_dc));
        let bitmap = CreateCompatibleBitmap(window_dc, width, h);
        let old_bitmap = SelectObject(dc, bitmap.into());
        let fonts = Fonts::new(s);
        let placed = place(hwnd, dc, &fonts, &name, &tabs, can_add);
        fill(
            dc,
            RECT {
                left: 0,
                top: 0,
                right: width,
                bottom: h,
            },
            INK,
        );
        SetBkMode(dc, TRANSPARENT);
        // The icon and the name.
        let icon_size = placed.icon.right - placed.icon.left;
        let icon = with_bar(hwnd, |bar| match bar.icon {
            Some((size, icon)) if size == icon_size => icon,
            _ => {
                let icon = crate::icon::app_icon(icon_size);
                if let Some((_, old)) = bar.icon.replace((icon_size, icon)) {
                    let _ = DestroyIcon(old);
                }
                icon
            }
        });
        if let Some(icon) = icon {
            let _ = DrawIconEx(
                dc,
                placed.icon.left,
                placed.icon.top,
                icon,
                icon_size,
                icon_size,
                0,
                None,
                DI_NORMAL,
            );
        }
        text(
            dc,
            fonts.name,
            &name,
            placed.name,
            if active { TEXT } else { MUTED },
            DT_LEFT,
        );
        if let Some(divider) = placed.divider {
            fill(dc, divider, DIVIDER);
        }
        // Where a screen's own window dragged over the bar goes back: a tab's outline in gold.
        if drop_hint && placed.drop.right - placed.drop.left >= px(32, s) {
            let pen = CreatePen(PS_SOLID, px(2, s).max(1), rgb(GOLD));
            let brush = CreateSolidBrush(rgb(HOVER));
            let old_pen = SelectObject(dc, pen.into());
            let old_brush = SelectObject(dc, brush.into());
            let round = px(8, s);
            let _ = RoundRect(
                dc,
                placed.drop.left,
                placed.drop.top,
                placed.drop.right,
                placed.drop.bottom + round,
                round,
                round,
            );
            SelectObject(dc, old_pen);
            SelectObject(dc, old_brush);
            let _ = DeleteObject(pen.into());
            let _ = DeleteObject(brush.into());
        }
        // A notice in the free room (cut short with "..." where it does not fit).
        if let Some(notice) = notice.as_deref()
            && !drop_hint
            && placed.free.right - placed.free.left >= px(60, s)
        {
            text(dc, fonts.text, notice, placed.free, GOLD, DT_LEFT);
        }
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
            match *part {
                Part::Tab(index) => {
                    let Some(tab) = tabs.get(index) else {
                        continue;
                    };
                    let is_current = index == current;
                    let background = if is_current {
                        Some(SHOWN_TAB)
                    } else {
                        hot(*part).map(|pressed| if pressed { PRESSED } else { HOVER })
                    };
                    if let Some(colour) = background {
                        // Rounded at the top, square where it meets the picture.
                        let brush = CreateSolidBrush(rgb(colour));
                        let pen = CreatePen(PS_SOLID, 1, rgb(colour));
                        let old_brush = SelectObject(dc, brush.into());
                        let old_pen = SelectObject(dc, pen.into());
                        let round = px(8, s);
                        let _ = RoundRect(
                            dc,
                            place.left,
                            place.top,
                            place.right,
                            place.bottom + round,
                            round,
                            round,
                        );
                        SelectObject(dc, old_brush);
                        SelectObject(dc, old_pen);
                        let _ = DeleteObject(brush.into());
                        let _ = DeleteObject(pen.into());
                    }
                    if is_current {
                        fill(
                            dc,
                            RECT {
                                left: place.left + px(10, s),
                                top: place.bottom - px(2, s),
                                right: place.right - px(10, s),
                                bottom: place.bottom,
                            },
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
                    let icon_left = place.left + px(12, s);
                    let middle = (place.top + place.bottom) / 2;
                    screen_icon(
                        dc,
                        tab.kind,
                        RECT {
                            left: icon_left,
                            top: middle - px(7, s),
                            right: icon_left + px(16, s),
                            bottom: middle + px(7, s),
                        },
                        if is_current { GOLD } else { colour },
                        s,
                    );
                    let close_room = placed
                        .parts
                        .iter()
                        .find(|(other, _)| *other == Part::CloseTab(index))
                        .map_or(px(12, s), |(_, close)| place.right - close.left + px(6, s));
                    let label = RECT {
                        left: icon_left + px(16 + 8, s),
                        top: place.top,
                        right: place.right - close_room,
                        bottom: place.bottom,
                    };
                    text(dc, fonts.text, &tab.label, label, colour, DT_LEFT);
                }
                Part::CloseTab(_) => {
                    if let Some(pressed) = hot(*part) {
                        round_fill(dc, *place, if pressed { PRESSED } else { HOVER }, s);
                    }
                    let colour = if hot(*part).is_some() { TEXT } else { MUTED };
                    // Segoe MDL2's ChromeClose.
                    text(
                        dc,
                        fonts.small_glyphs,
                        "\u{E8BB}",
                        *place,
                        colour,
                        DT_CENTER,
                    );
                }
                Part::ControlCenter => {
                    if let Some(pressed) = hot(*part) {
                        round_fill(dc, *place, if pressed { PRESSED } else { HOVER }, s);
                    }
                    let split = place.left + px(36,s);
                    text(dc, fonts.glyphs, "\u{E713}", RECT {right: split, ..*place}, GOLD, DT_CENTER);
                    if split < place.right {
                        text(dc, fonts.text, tr("Control center"), RECT {left: split, ..*place}, TEXT, DT_LEFT);
                    }
                }
                Part::Add => {
                    if let Some(pressed) = hot(*part) {
                        round_fill(dc, *place, if pressed { PRESSED } else { HOVER }, s);
                    }
                    let colour = if hot(*part).is_some() { TEXT } else { MUTED };
                    text(dc, fonts.glyphs, "\u{E710}", *place, colour, DT_CENTER);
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
                        fill(dc, *place, colour);
                    }
                    let glyph = match *part {
                        Part::Minimize => "\u{E921}",
                        Part::Maximize if maximised => "\u{E923}",
                        Part::Maximize => "\u{E922}",
                        // Segoe MDL2's BackToWindow.
                        Part::Merge => "\u{E73F}",
                        _ => "\u{E8BB}",
                    };
                    let colour = if hot(*part).is_some() || active {
                        TEXT
                    } else {
                        MUTED
                    };
                    text(dc, fonts.glyphs, glyph, *place, colour, DT_CENTER);
                }
            }
        }
        fonts.free();
        let _ = BitBlt(window_dc, 0, 0, width, h, Some(dc), 0, 0, SRCCOPY);
        SelectObject(dc, old_bitmap);
        let _ = DeleteObject(bitmap.into());
        let _ = DeleteDC(dc);
        let _ = EndPaint(hwnd, &paint);
    }
    true
}

fn fill(dc: HDC, area: RECT, colour: u32) {
    unsafe {
        let brush = CreateSolidBrush(rgb(colour));
        FillRect(dc, &area, brush);
        let _ = DeleteObject(brush.into());
    }
}

fn round_fill(dc: HDC, area: RECT, colour: u32, s: f64) {
    unsafe {
        let brush = CreateSolidBrush(rgb(colour));
        let pen = CreatePen(PS_SOLID, 1, rgb(colour));
        let old_brush = SelectObject(dc, brush.into());
        let old_pen = SelectObject(dc, pen.into());
        let round = px(6, s);
        let _ = RoundRect(
            dc,
            area.left,
            area.top,
            area.right,
            area.bottom,
            round,
            round,
        );
        SelectObject(dc, old_brush);
        SelectObject(dc, old_pen);
        let _ = DeleteObject(brush.into());
        let _ = DeleteObject(pen.into());
    }
}

fn text(dc: HDC, font: HFONT, text: &str, area: RECT, colour: u32, align: DRAW_TEXT_FORMAT) {
    if text.is_empty() {
        return;
    }
    let mut wide: Vec<u16> = text.encode_utf16().collect();
    let mut area = area;
    unsafe {
        let before = SelectObject(dc, font.into());
        SetTextColor(dc, rgb(colour));
        DrawTextW(
            dc,
            &mut wide,
            &mut area,
            align | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
        );
        SelectObject(dc, before);
    }
}

/// A small screen: an outline with a stand. One of that PC's own: drawn whole; an added virtual one: dashed;
/// Queqiao's virtual screen standing in for that PC's own: lit.
fn screen_icon(dc: HDC, kind: TabKind, area: RECT, colour: u32, s: f64) {
    let thick = px(1, s).max(1) as u32;
    let stand = px(3, s);
    let frame = RECT {
        bottom: area.bottom - stand,
        ..area
    };
    unsafe {
        let brush = LOGBRUSH {
            lbStyle: BS_SOLID,
            lbColor: rgb(colour),
            lbHatch: 0,
        };
        let dash = [px(2, s).max(1) as u32, px(2, s).max(1) as u32];
        let pen = if kind == TabKind::Added {
            ExtCreatePen(
                PEN_STYLE(PS_GEOMETRIC.0 | PS_USERSTYLE.0 | PS_ENDCAP_FLAT.0),
                thick,
                &brush,
                Some(&dash),
            )
        } else {
            CreatePen(PS_SOLID, thick as i32, rgb(colour))
        };
        let old_pen = SelectObject(dc, pen.into());
        let old_brush = SelectObject(dc, GetStockObject(NULL_BRUSH));
        let _ = Rectangle(dc, frame.left, frame.top, frame.right, frame.bottom);
        SelectObject(dc, old_brush);
        if kind == TabKind::Virtual {
            let inset = thick as i32 + px(1, s);
            fill(
                dc,
                RECT {
                    left: frame.left + inset,
                    top: frame.top + inset,
                    right: frame.right - inset,
                    bottom: frame.bottom - inset,
                },
                colour,
            );
        }
        // The stand, and its foot.
        let middle = (area.left + area.right) / 2;
        let solid = CreatePen(PS_SOLID, thick as i32, rgb(colour));
        SelectObject(dc, solid.into());
        let _ = DeleteObject(pen.into());
        let _ = MoveToEx(dc, middle, frame.bottom, None);
        let _ = LineTo(dc, middle, area.bottom - 1);
        let _ = MoveToEx(dc, middle - px(4, s), area.bottom - 1, None);
        let _ = LineTo(dc, middle + px(4, s) + 1, area.bottom - 1);
        SelectObject(dc, old_pen);
        let _ = DeleteObject(solid.into());
    }
}

/// The pointer at `point` (client coordinates) while no button of the picture is held: the bar's hover follows it.
/// True when the point is the bar's (or the bar holds the mouse): not that PC's.
pub(crate) fn pointer(hwnd: HWND, point: POINT) -> bool {
    if !shown(hwnd) {
        return false;
    }
    let pressing = with_bar(hwnd, |bar| bar.pressed.is_some()).unwrap_or(false);
    let over = point.y >= 0 && point.y < height(hwnd);
    if !over && !pressing {
        set_hover(hwnd, None);
        return false;
    }
    set_hover(hwnd, part_at(hwnd, point));
    // Told when the pointer leaves the client area (onto the caption, or away), so the hover goes.
    let tracked = with_bar(hwnd, |bar| std::mem::replace(&mut bar.tracking, true)).unwrap_or(true);
    if !tracked {
        let mut track = TRACKMOUSEEVENT {
            cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
            dwFlags: TME_LEAVE,
            hwndTrack: hwnd,
            dwHoverTime: 0,
        };
        let _ = unsafe { TrackMouseEvent(&mut track) };
    }
    true
}

fn set_hover(hwnd: HWND, part: Option<Part>) {
    let changed =
        with_bar(hwnd, |bar| std::mem::replace(&mut bar.hover, part) != part).unwrap_or(false);
    if changed {
        invalidate(hwnd);
    }
}

/// WM_MOUSELEAVE / WM_NCMOUSELEAVE: no hover.
pub(crate) fn mouse_left(hwnd: HWND) {
    with_bar(hwnd, |bar| bar.tracking = false);
    set_hover(hwnd, None);
}

/// The left button down at `point`: true when it is the bar's (it holds the mouse until the button comes up; a tab
/// held may be dragged off, `tear_off`).
pub(crate) fn press(hwnd: HWND, point: POINT) -> bool {
    if !shown(hwnd) || point.y < 0 || point.y >= height(hwnd) {
        return false;
    }
    let part = part_at(hwnd, point);
    with_bar(hwnd, |bar| {
        bar.pressed = part;
        bar.hover = part;
    });
    if part.is_some() {
        unsafe { SetCapture(hwnd) };
    }
    invalidate(hwnd);
    true
}

/// The left button up at `point`: None when no press of the bar's was going on; Some(the part clicked) otherwise
/// (Some(None): released elsewhere).
pub(crate) fn release(hwnd: HWND, point: POINT) -> Option<Option<Part>> {
    let pressed = with_bar(hwnd, |bar| bar.pressed.take()).flatten()?;
    if unsafe { GetCapture() } == hwnd {
        let _ = unsafe { ReleaseCapture() };
    }
    invalidate(hwnd);
    Some((part_at(hwnd, point) == Some(pressed)).then_some(pressed))
}

/// The mouse was taken from the window (another window took it): no press goes on.
pub(crate) fn capture_lost(hwnd: HWND) {
    if with_bar(hwnd, |bar| bar.pressed.take().is_some()).unwrap_or(false) {
        invalidate(hwnd);
    }
}

/// The maximise button as Windows' own (HTMAXBUTTON): its hover, press and click, which Windows would otherwise draw
/// as an old-style button. None: not the bar's.
pub(crate) fn non_client(hwnd: HWND, message: u32, wparam: WPARAM) -> Option<LRESULT> {
    if !shown(hwnd) {
        return None;
    }
    let on_button = wparam.0 as u32 == HTMAXBUTTON;
    match message {
        WM_NCMOUSEMOVE => {
            set_hover(hwnd, on_button.then_some(Part::Maximize));
            let mut track = TRACKMOUSEEVENT {
                cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE | TME_NONCLIENT,
                hwndTrack: hwnd,
                dwHoverTime: 0,
            };
            let _ = unsafe { TrackMouseEvent(&mut track) };
            None
        }
        WM_NCLBUTTONDOWN | WM_NCLBUTTONDBLCLK if on_button => {
            with_bar(hwnd, |bar| bar.pressed = Some(Part::Maximize));
            invalidate(hwnd);
            Some(LRESULT(0))
        }
        WM_NCLBUTTONUP if on_button => {
            let pressed = with_bar(hwnd, |bar| bar.pressed.take()).flatten();
            invalidate(hwnd);
            if pressed == Some(Part::Maximize) {
                click(hwnd, Part::Maximize);
            }
            Some(LRESULT(0))
        }
        WM_NCMOUSELEAVE => {
            mouse_left(hwnd);
            None
        }
        _ => None,
    }
}

/// The window's own buttons act at once; the others are the session's (returned for the window to pass on).
pub(crate) fn click(hwnd: HWND, part: Part) -> Option<Part> {
    let command = match part {
        Part::Minimize => SC_MINIMIZE,
        Part::Maximize if unsafe { IsZoomed(hwnd) }.as_bool() => SC_RESTORE,
        Part::Maximize => SC_MAXIMIZE,
        Part::Close => SC_CLOSE,
        other => return Some(other),
    };
    let _ = unsafe {
        PostMessageW(
            Some(hwnd),
            WM_SYSCOMMAND,
            WPARAM(command as usize),
            LPARAM(0),
        )
    };
    None
}

/// A part's bottom right on the screen (tests click there).
pub(crate) fn part_corner(hwnd: HWND, part: Part) -> Option<POINT> {
    let place = layout(hwnd)?
        .into_iter()
        .find(|(found, _)| *found == part)
        .map(|(_, place)| place)?;
    let mut corner = POINT {
        x: place.right,
        y: height(hwnd),
    };
    let _ = unsafe { ClientToScreen(hwnd, &mut corner) };
    Some(corner)
}

/// Whether the pointer is over the bar now.
pub(crate) fn pointer_over(hwnd: HWND) -> bool {
    if !shown(hwnd) {
        return false;
    }
    let mut point = POINT::default();
    if unsafe { GetCursorPos(&mut point) }.is_err() {
        return false;
    }
    let _ = unsafe { ScreenToClient(hwnd, &mut point) };
    point.y >= 0 && point.y < height(hwnd)
}

/// The same child HWND hands off to the swap chain once the first frame arrives.
pub(crate) fn connecting(hwnd: HWND, active: bool) {
    if let Some(child) = with_bar(hwnd, |bar| {
        bar.connecting = active;
        bar.picture
    }) && active
        && !child.is_invalid()
    {
        let _ = unsafe { InvalidateRect(Some(child), None, false) };
    }
}

fn paint_connecting(hwnd: HWND, dc: HDC) {
    let s = scale(hwnd);
    let mut area = RECT::default();
    unsafe {
        let _ = GetClientRect(hwnd, &mut area);
        SetBkMode(dc, TRANSPARENT);
    }
    fill(dc, area, INK);
    let center = area.bottom / 2;
    let size = px(54, s);
    let icon = crate::icon::app_icon(size);
    if !icon.is_invalid() {
        unsafe {
            let _ = DrawIconEx(
                dc,
                (area.right - size) / 2,
                center - size - px(6, s),
                icon,
                size,
                size,
                0,
                None,
                DI_NORMAL,
            );
            let _ = DestroyIcon(icon);
        }
    }
    let fonts = Fonts::new(1.25 * s);
    area.top = center;
    area.bottom = center + px(42, s);
    text(dc, fonts.name, tr("Connecting…"), area, TEXT, DT_CENTER);
    fonts.free();
    let x = area.right / 2;
    fill(
        dc,
        RECT {
            left: x - px(15, s),
            right: x + px(15, s),
            top: area.bottom + px(4, s),
            bottom: area.bottom + px(6, s),
        },
        GOLD,
    );
}

pub(crate) extern "system" fn picture_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            let mut paint = PAINTSTRUCT::default();
            unsafe {
                let dc = BeginPaint(hwnd, &mut paint);
                if let Ok(parent) = GetParent(hwnd)
                    && with_bar(parent, |bar| bar.connecting) == Some(true)
                {
                    paint_connecting(hwnd, dc);
                }
                let _ = EndPaint(hwnd, &paint);
            }
            LRESULT(0)
        }
        // Files dropped on the picture are the session window's.
        WM_DROPFILES => match unsafe { GetParent(hwnd) } {
            Ok(parent) => unsafe { SendMessageW(parent, message, Some(wparam), Some(lparam)) },
            Err(_) => LRESULT(0),
        },
        _ => unsafe { DefWindowProcW(hwnd, message, wparam, lparam) },
    }
}
