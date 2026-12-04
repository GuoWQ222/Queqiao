//! A session window's scroll bars on Windows: its picture at its own size (crate::view, PictureScale::Actual) and
//! larger than the window has a bar along the bottom and/or the right (crate::view::scroll_bars: where, how long),
//! thin, in the window's colours, beside the picture (not over it): the picture's own window (QueqiaoPicture) is made
//! that much smaller. A thumb dragged, or the track clicked (most of a window further), moves the part shown; the wheel
//! over a bar moves it too, while over the picture it stays that PC's. Drawn and followed here rather than by Windows'
//! own scroll bars, whose drag holds the thread in a loop of its own: the picture goes on showing while a thumb moves.
//! One window per thread (the session window's, and each screen's own window on its own thread), as for the title bar.

use std::cell::RefCell;

use windows::Win32::Foundation::{COLORREF, HWND, POINT, RECT};
use windows::Win32::Graphics::Gdi::{
    CreatePen, CreateSolidBrush, DeleteObject, FillRect, GetDC, InvalidateRect, PS_SOLID,
    ReleaseDC, RoundRect, ScreenToClient, SelectObject,
};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetCapture, ReleaseCapture, SetCapture, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent,
};
use windows::Win32::UI::WindowsAndMessaging::{GetClientRect, GetCursorPos};

use crate::title_bar;
use crate::view::{Axis, BarPress, PictureScale, Placement, ScrollBars, Span, place, scroll_bars};

use crate::view::{
    SCROLL_BAR_INSET as INSET, SCROLL_BAR_THICKNESS as THICKNESS, SCROLL_BAR_THUMB as THUMB,
    SCROLL_BAR_THUMB_DRAGGED as THUMB_DRAGGED, SCROLL_BAR_THUMB_HOVER as THUMB_HOVER,
    SCROLL_BAR_TRACK as TRACK, SCROLL_BAR_WHEEL_STEP,
};

#[derive(Default)]
struct State {
    scale: PictureScale,
    picture: (u32, u32),
    /// The part shown's top left in the picture.
    scroll: (u32, u32),
    /// A thumb being dragged: its bar, and how far into the thumb it was taken.
    drag: Option<(Axis, i32)>,
    hover: Option<Axis>,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::new(State::default());
}

fn dpi(hwnd: HWND) -> u32 {
    unsafe { GetDpiForWindow(hwnd) }.max(96)
}

/// The picture area (below the title bar): its top in the client area, its size.
fn area(hwnd: HWND) -> (i32, (u32, u32)) {
    let mut client = RECT::default();
    let _ = unsafe { GetClientRect(hwnd, &mut client) };
    let top = title_bar::height(hwnd).min(client.bottom);
    (
        top,
        (
            client.right.max(1) as u32,
            (client.bottom - top).max(1) as u32,
        ),
    )
}

/// The bars as the window is now, and the picture area's top.
fn bars(hwnd: HWND) -> (i32, ScrollBars) {
    let (top, size) = area(hwnd);
    let dpi = dpi(hwnd);
    let (scale, picture, scroll) =
        STATE.with_borrow(|state| (state.scale, state.picture, state.scroll));
    let bars = scroll_bars(
        size,
        picture,
        scale,
        scroll,
        (THICKNESS * dpi / 96).max(6),
        INSET * dpi / 96,
    );
    (top, bars)
}

fn rect(span: Span, top: i32) -> RECT {
    RECT {
        left: span.left as i32,
        top: top + span.top as i32,
        right: span.right() as i32,
        bottom: top + span.bottom() as i32,
    }
}

/// The picture's own window's place in the client area.
pub(crate) fn picture_rect(hwnd: HWND) -> RECT {
    let (top, bars) = bars(hwnd);
    RECT {
        left: 0,
        top,
        right: bars.shown.0 as i32,
        bottom: top + bars.shown.1 as i32,
    }
}

/// Tests: the bottom bar's thumb and track in the client area (None without the bar).
pub(crate) fn across_for_test(hwnd: HWND) -> Option<(RECT, RECT)> {
    let (top, bars) = bars(hwnd);
    bars.across
        .map(|bar| (rect(bar.thumb, top), rect(bar.track, top)))
}

/// How the picture fills the window.
pub(crate) fn scale() -> PictureScale {
    STATE.with_borrow(|state| state.scale)
}

/// The picture fitted to the window, or at its own size from its top left.
pub(crate) fn set_scale(hwnd: HWND, scale: PictureScale) {
    let changed = STATE.with_borrow_mut(|state| {
        let changed = state.scale != scale;
        state.scale = scale;
        state.scroll = (0, 0);
        state.drag = None;
        changed
    });
    if changed {
        relayout(hwnd);
    }
}

/// Where a picture of `picture` pixels is drawn in the picture's own window now. A new size moves the bars.
pub(crate) fn placement(hwnd: HWND, picture: (u32, u32)) -> Placement {
    let changed =
        STATE.with_borrow_mut(|state| std::mem::replace(&mut state.picture, picture) != picture);
    if changed {
        relayout(hwnd);
    }
    let (_, bars) = bars(hwnd);
    let (scale, scroll) = STATE.with_borrow(|state| (state.scale, state.scroll));
    place(picture, bars.shown, scale, bars.keep(scroll))
}

/// After a change of size, picture or scale: the part shown kept within the picture, the picture's own window beside
/// the bars, the bars drawn again.
pub(crate) fn relayout(hwnd: HWND) {
    let (_, bars) = bars(hwnd);
    STATE.with_borrow_mut(|state| {
        state.scroll = bars.keep(state.scroll);
        if state.drag.is_some_and(|(axis, _)| bars.bar(axis).is_none()) {
            state.drag = None;
        }
    });
    title_bar::place_picture(hwnd);
    invalidate(hwnd);
}

/// The bars drawn again (WM_PAINT): the strips below and right of the picture.
fn invalidate(hwnd: HWND) {
    let mut client = RECT::default();
    let _ = unsafe { GetClientRect(hwnd, &mut client) };
    let picture = picture_rect(hwnd);
    for strip in [
        RECT {
            left: 0,
            top: picture.bottom,
            right: client.right,
            bottom: client.bottom,
        },
        RECT {
            left: picture.right,
            top: picture.top,
            right: client.right,
            bottom: client.bottom,
        },
    ] {
        if strip.right > strip.left && strip.bottom > strip.top {
            let _ = unsafe { InvalidateRect(Some(hwnd), Some(&strip), false) };
        }
    }
}

/// The part shown along `axis` moved to `value` (kept within the picture).
fn scroll_to(hwnd: HWND, axis: Axis, value: i64) {
    let (_, bars) = bars(hwnd);
    let Some(bar) = bars.bar(axis) else {
        return;
    };
    let value = value.clamp(0, i64::from(bar.range)) as u32;
    let moved = STATE.with_borrow_mut(|state| {
        let at = match axis {
            Axis::Across => &mut state.scroll.0,
            Axis::Down => &mut state.scroll.1,
        };
        std::mem::replace(at, value) != value
    });
    if moved {
        invalidate(hwnd);
    }
}

fn scroll_of(axis: Axis) -> u32 {
    STATE.with_borrow(|state| match axis {
        Axis::Across => state.scroll.0,
        Axis::Down => state.scroll.1,
    })
}

/// A press of the left button at `point` (client area): true where it was on a bar (its thumb taken, or the part
/// shown moved most of a window towards it) or their corner; then it is not that PC's.
pub(crate) fn press(hwnd: HWND, point: POINT) -> bool {
    let (top, bars) = bars(hwnd);
    let (x, y) = (point.x, point.y - top);
    let Some(under) = bars.under(x, y) else {
        return false;
    };
    if let Some(bar) = under.and_then(|axis| bars.bar(axis)) {
        match bar.press(x, y, scroll_of(bar.axis)) {
            BarPress::Thumb(grab) => {
                STATE.with_borrow_mut(|state| state.drag = Some((bar.axis, grab)));
                unsafe { SetCapture(hwnd) };
                invalidate(hwnd);
            }
            BarPress::Page(to) => scroll_to(hwnd, bar.axis, i64::from(to)),
        }
    }
    true
}

/// Whether a thumb is being dragged (the pointer's moves and the button's release are the bar's then).
pub(crate) fn dragging() -> bool {
    STATE.with_borrow(|state| state.drag.is_some())
}

/// The pointer moved to `point` while a thumb is dragged: the part shown follows it.
pub(crate) fn drag_to(hwnd: HWND, point: POINT) {
    let Some((axis, grab)) = STATE.with_borrow(|state| state.drag) else {
        return;
    };
    let (top, bars) = bars(hwnd);
    if let Some(bar) = bars.bar(axis) {
        let to = bar.drag(point.x, point.y - top, grab);
        scroll_to(hwnd, axis, i64::from(to));
    }
}

/// The left button let go: true where it ended a thumb's drag.
pub(crate) fn release(hwnd: HWND) -> bool {
    let was = STATE.with_borrow_mut(|state| state.drag.take().is_some());
    if was {
        if unsafe { GetCapture() } == hwnd {
            let _ = unsafe { ReleaseCapture() };
        }
        invalidate(hwnd);
    }
    was
}

/// The mouse was taken by another window (WM_CAPTURECHANGED): a drag ends where it is.
pub(crate) fn capture_lost(hwnd: HWND) {
    if STATE.with_borrow_mut(|state| state.drag.take().is_some()) {
        invalidate(hwnd);
    }
}

/// The pointer at `point` (client area): true where it is over a bar or their corner (then it is not that PC's); the
/// bar under it lit.
pub(crate) fn hover(hwnd: HWND, point: POINT) -> bool {
    let (top, bars) = bars(hwnd);
    let under = bars.under(point.x, point.y - top);
    let axis = under.flatten();
    let changed = STATE.with_borrow_mut(|state| std::mem::replace(&mut state.hover, axis) != axis);
    if changed {
        if axis.is_some() {
            // Told when the pointer leaves the window, to light the bar no longer.
            let mut track = TRACKMOUSEEVENT {
                cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: hwnd,
                dwHoverTime: 0,
            };
            let _ = unsafe { TrackMouseEvent(&mut track) };
        }
        invalidate(hwnd);
    }
    under.is_some()
}

/// The pointer left the window (WM_MOUSELEAVE).
pub(crate) fn left(hwnd: HWND) {
    if STATE.with_borrow_mut(|state| state.hover.take().is_some()) {
        invalidate(hwnd);
    }
}

/// The pointer's place in the client area now.
fn pointer(hwnd: HWND) -> Option<POINT> {
    let mut point = POINT::default();
    unsafe { GetCursorPos(&mut point) }.ok()?;
    let _ = unsafe { ScreenToClient(hwnd, &mut point) };
    Some(point)
}

/// Whether the pointer is over a bar or their corner now (WM_SETCURSOR: the arrow there, not that PC's pointer).
pub(crate) fn pointer_over(hwnd: HWND) -> bool {
    let Some(point) = pointer(hwnd) else {
        return false;
    };
    let (top, bars) = bars(hwnd);
    bars.under(point.x, point.y - top).is_some()
}

/// The wheel turned `delta` (120 a notch) with the pointer over a bar: the part shown moves along it (true); over
/// the picture it is that PC's (false).
pub(crate) fn wheel(hwnd: HWND, delta: i16, horizontal: bool) -> bool {
    let Some(point) = pointer(hwnd) else {
        return false;
    };
    let (top, bars) = bars(hwnd);
    let Some(under) = bars.under(point.x, point.y - top) else {
        return false;
    };
    // Over the bottom bar the wheel moves across; a tilted wheel always does.
    let axis = if horizontal {
        Axis::Across
    } else {
        under.unwrap_or(Axis::Down)
    };
    if bars.bar(axis).is_some() {
        let step = i64::from(SCROLL_BAR_WHEEL_STEP * dpi(hwnd) / 96);
        // Turned towards the person (negative) or tilted right: further along.
        let notches = i64::from(delta) * step / 120;
        let moved = if horizontal { notches } else { -notches };
        scroll_to(hwnd, axis, i64::from(scroll_of(axis)) + moved);
    }
    true
}

fn colour(rgb: u32) -> COLORREF {
    COLORREF(((rgb & 0xFF) << 16) | (rgb & 0xFF00) | ((rgb >> 16) & 0xFF))
}

/// The bars drawn (WM_PAINT; nothing where there are none).
pub(crate) fn paint(hwnd: HWND) {
    let (top, bars) = bars(hwnd);
    if bars.across.is_none() && bars.down.is_none() {
        return;
    }
    let (hover, drag) = STATE.with_borrow(|state| (state.hover, state.drag.map(|(axis, _)| axis)));
    unsafe {
        let dc = GetDC(Some(hwnd));
        let track = CreateSolidBrush(colour(TRACK));
        for span in [
            bars.across.map(|bar| bar.track),
            bars.down.map(|bar| bar.track),
            bars.corner,
        ]
        .into_iter()
        .flatten()
        {
            FillRect(dc, &rect(span, top), track);
        }
        let _ = DeleteObject(track.into());
        for bar in [bars.across, bars.down].into_iter().flatten() {
            let shade = if drag == Some(bar.axis) {
                THUMB_DRAGGED
            } else if hover == Some(bar.axis) {
                THUMB_HOVER
            } else {
                THUMB
            };
            let brush = CreateSolidBrush(colour(shade));
            let pen = CreatePen(PS_SOLID, 1, colour(shade));
            let old_brush = SelectObject(dc, brush.into());
            let old_pen = SelectObject(dc, pen.into());
            let thumb = rect(bar.thumb, top);
            let round = bar.thumb.width.min(bar.thumb.height).max(2) as i32;
            let _ = RoundRect(
                dc,
                thumb.left,
                thumb.top,
                thumb.right,
                thumb.bottom,
                round,
                round,
            );
            SelectObject(dc, old_brush);
            SelectObject(dc, old_pen);
            let _ = DeleteObject(brush.into());
            let _ = DeleteObject(pen.into());
        }
        ReleaseDC(Some(hwnd), dc);
    }
}
