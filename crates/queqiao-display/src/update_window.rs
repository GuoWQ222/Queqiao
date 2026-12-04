//! The update window on Windows (the user's design, 2026-12-05: "This is absolutely better for update page"): the
//! picture update_art.rs paints (the night sky with the magpies' arch above, the light panel below, the buttons), shown
//! as it is, with the words written on it in the system's font, scaled to the window's DPI. A timer moves the stars
//! and the light on the arch while there is something to wait for. The buttons are parts of the picture: the window
//! finds them under the mouse (a hand, lighter, darker pressed), Enter is the gold one, Esc hides or closes. One
//! update window per thread.

use std::cell::RefCell;
use std::sync::Once;

use queqiao_core::text::tr;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DWMWINDOWATTRIBUTE, DwmSetWindowAttribute};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BeginPaint, BitBlt, CreateCompatibleBitmap,
    CreateCompatibleDC, CreateDIBSection, DIB_RGB_COLORS, DeleteDC, DeleteObject, EndPaint,
    GdiFlush, GetDC, GetMonitorInfoW, HDC, HFONT, HGDIOBJ, InvalidateRect,
    MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow, PAINTSTRUCT, ReleaseDC, SRCCOPY,
    ScreenToClient, SelectObject, SetDIBitsToDevice,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    ReleaseCapture, SetCapture, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, Result, w};

use crate::forms::{CLOSED, ID_CANCEL, push_action, take_action};
use crate::main_window::{CENTRED, LINE, font, rect, text, text_width, wrapped_height};
use crate::update_art::{
    self, HEIGHT, Hot, Label, Layout, TITLE_BAR, UpdateAction, UpdateStage, UpdateView, WIDTH,
};

const CLASS: PCWSTR = w!("QueqiaoUpdate");
static REGISTER: Once = Once::new();

/// What the person did: the gold button, the other one (ID_CANCEL and CLOSED: Esc, the window closed).
const ID_PRIMARY: u16 = 1;
const ID_SECONDARY: u16 = 3;
const TIMER: usize = 1;
/// 25 frames a second while it moves.
const FRAME_MS: u32 = 40;
/// WM_MOUSELEAVE (winuser.h): the mouse left the window (asked for with TrackMouseEvent).
const WM_MOUSELEAVE: u32 = 0x02A3;
const VK_RETURN: usize = 0x0D;
const VK_ESCAPE: usize = 0x1B;
/// Wrapped text (DT_WORDBREAK | DT_EDITCONTROL | DT_NOPREFIX), centred or not (DT_CENTER).
const WRAP: u32 = 0x0010 | 0x2000 | 0x0800;
const DT_CENTER: u32 = 0x1;

const DWMWA_USE_IMMERSIVE_DARK_MODE: DWMWINDOWATTRIBUTE = DWMWINDOWATTRIBUTE(20);
const DWMWA_BORDER_COLOR: DWMWINDOWATTRIBUTE = DWMWINDOWATTRIBUTE(34);
const DWMWA_CAPTION_COLOR: DWMWINDOWATTRIBUTE = DWMWINDOWATTRIBUTE(35);
const DWMWA_TEXT_COLOR: DWMWINDOWATTRIBUTE = DWMWINDOWATTRIBUTE(36);

/// The sizes the layout writes in (96-DPI pixels), each regular and bold.
const SIZES: [i32; 5] = [12, 13, 14, 18, 48];

struct State {
    scale: f64,
    view: UpdateView,
    layout: Layout,
    tick: u32,
    /// The button under the mouse; the one the mouse went down on (held until it goes up); whether WM_MOUSELEAVE is
    /// asked for.
    over: Option<usize>,
    down: Option<usize>,
    tracking: bool,
    /// (size, bold, font).
    fonts: Vec<(i32, bool, HFONT)>,
}

impl State {
    /// The font nearest `size`, bold or not.
    fn font(&self, size: f32, bold: bool) -> HFONT {
        self.fonts
            .iter()
            .filter(|font| font.1 == bold)
            .min_by(|a, b| {
                (a.0 as f32 - size)
                    .abs()
                    .total_cmp(&(b.0 as f32 - size).abs())
            })
            .map_or(HFONT::default(), |font| font.2)
    }

    /// The button to show lit: under the mouse, pressed while the mouse is on the one it went down on.
    fn hot(&self) -> Option<Hot> {
        self.over.map(|index| Hot {
            index,
            pressed: self.down == Some(index),
        })
    }

    /// The button at (x, y) in the window (pixels).
    fn button_at(&self, x: i32, y: i32) -> Option<usize> {
        let (x, y) = (x as f32 / self.scale as f32, y as f32 / self.scale as f32);
        self.layout
            .buttons
            .iter()
            .position(|button| button.contains(x, y))
    }
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

fn with_state<R>(default: R, f: impl FnOnce(&mut State) -> R) -> R {
    STATE.with_borrow_mut(|state| state.as_mut().map_or(default, f))
}

/// The words' face: Microsoft YaHei UI where Queqiao speaks Chinese (a bold of its own, where Segoe UI's stand-in for
/// Chinese is made bold by smearing it: blurred at 12 px), Segoe UI otherwise.
pub(crate) fn face() -> PCWSTR {
    if matches!(
        queqiao_core::text::language(),
        queqiao_core::text::Language::Chinese
    ) {
        w!("Microsoft YaHei UI")
    } else {
        w!("Segoe UI")
    }
}

/// 0xRRGGBB as GDI's 0x00BBGGRR.
fn bgr(rgb: u32) -> u32 {
    ((rgb & 0xFF) << 16) | (rgb & 0xFF00) | ((rgb >> 16) & 0xFF)
}

pub(crate) struct UpdateWindow {
    pub(crate) hwnd: HWND,
}

impl UpdateWindow {
    /// The window, in front: the person asked for it.
    pub(crate) fn new(view: &UpdateView) -> Result<UpdateWindow> {
        UpdateWindow::open(view, true)
    }

    /// `front`: brought to the front with the keyboard's focus; otherwise (tests) on top, the focus left where it is.
    fn open(view: &UpdateView, front: bool) -> Result<UpdateWindow> {
        let instance = unsafe { GetModuleHandleW(None) }?;
        REGISTER.call_once(|| unsafe {
            let class = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(update_proc),
                hInstance: instance.into(),
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                hIcon: crate::icon::app_icon(32),
                hIconSm: crate::icon::app_icon(16),
                lpszClassName: CLASS,
                ..Default::default()
            };
            RegisterClassExW(&class);
        });
        let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;
        let ex_style = WINDOW_EX_STYLE::default();
        let title: Vec<u16> = tr("Queqiao update").encode_utf16().chain(Some(0)).collect();
        let hwnd = unsafe {
            CreateWindowExW(
                ex_style,
                CLASS,
                PCWSTR(title.as_ptr()),
                style,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                WIDTH,
                HEIGHT,
                None,
                None,
                Some(instance.into()),
                None,
            )
        }?;
        // The title bar in the night sky's colour, its text white (Windows 11; earlier Windows keep their own).
        unsafe {
            let dark: i32 = 1;
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_USE_IMMERSIVE_DARK_MODE,
                std::ptr::from_ref(&dark).cast(),
                size_of::<i32>() as u32,
            );
            for (attribute, color) in [
                (DWMWA_CAPTION_COLOR, bgr(TITLE_BAR)),
                (DWMWA_BORDER_COLOR, bgr(TITLE_BAR)),
                (DWMWA_TEXT_COLOR, bgr(0xFF_FFFF)),
            ] {
                let _ = DwmSetWindowAttribute(
                    hwnd,
                    attribute,
                    std::ptr::from_ref(&color).cast(),
                    size_of::<u32>() as u32,
                );
            }
        }
        let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96);
        let scale = f64::from(dpi) / 96.0;
        let mut frame = rect(0, 0, WIDTH, HEIGHT, scale);
        unsafe { AdjustWindowRectExForDpi(&mut frame, style, false, ex_style, dpi) }?;
        let (outer_w, outer_h) = (frame.right - frame.left, frame.bottom - frame.top);
        let mut monitor = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let _ = unsafe {
            GetMonitorInfoW(
                MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST),
                &mut monitor,
            )
        };
        let work = monitor.rcWork;
        let x = work.left + ((work.right - work.left) - outer_w).max(0) / 2;
        let y = work.top + ((work.bottom - work.top) - outer_h).max(0) / 2;
        unsafe { SetWindowPos(hwnd, None, x, y, outer_w, outer_h, SWP_NOZORDER) }?;
        let fonts = SIZES
            .iter()
            .flat_map(|&size| {
                [false, true].map(|bold| {
                    (
                        size,
                        bold,
                        font(size, if bold { 700 } else { 400 }, face(), scale),
                    )
                })
            })
            .collect();
        STATE.with_borrow_mut(|state| {
            *state = Some(State {
                scale,
                view: view.clone(),
                layout: Layout::default(),
                tick: 0,
                over: None,
                down: None,
                tracking: false,
                fonts,
            })
        });
        let window = UpdateWindow { hwnd };
        window.place();
        unsafe {
            if front {
                let _ = ShowWindow(hwnd, SW_SHOWNORMAL);
                let _ = SetForegroundWindow(hwnd);
            } else {
                SetWindowPos(
                    hwnd,
                    Some(HWND_TOPMOST),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
                )?;
            }
        }
        window.timer();
        Ok(window)
    }

    /// Shows `view` (drawn again only when it changed).
    pub(crate) fn set_view(&self, view: &UpdateView) {
        let changed = with_state(false, |state| {
            let changed = state.view != *view;
            state.view = view.clone();
            changed
        });
        if changed {
            self.place();
            self.timer();
            self.redraw();
        }
    }

    /// In front again (the person asked once more).
    pub(crate) fn raise(&self) {
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_RESTORE);
            let _ = SetForegroundWindow(self.hwnd);
        }
    }

    /// What the person did, if anything: a button (as the view says it acts), Esc or the window closed (Hide while
    /// the update goes on, else Close).
    pub(crate) fn take(&self) -> Option<UpdateAction> {
        let command = take_action(self.hwnd)?;
        let view = with_state(None, |state| Some(state.view.clone()))?;
        let (primary, secondary) = update_art::buttons(&view);
        match command {
            ID_PRIMARY => primary,
            ID_SECONDARY => secondary,
            ID_CANCEL | CLOSED => Some(if view.animated() && view.stage != UpdateStage::UpToDate {
                UpdateAction::Hide
            } else {
                UpdateAction::Close
            }),
            _ => None,
        }
    }

    /// A picture of its inside (tests), painted as the window paints itself: no screen is needed (a picture taken of
    /// the window comes out black without one, as over SSH), and nothing shows on the screen of a PC in use.
    pub(crate) fn save_picture(&self, path: &std::path::Path) -> std::io::Result<()> {
        let mut client = RECT::default();
        unsafe { GetClientRect(self.hwnd, &mut client) }.map_err(std::io::Error::other)?;
        let (width, height) = (client.right, client.bottom);
        if width <= 0 || height <= 0 {
            return Err(std::io::Error::other("the window has no size"));
        }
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
        let length = (width * height * 4) as usize;
        let mut pixels = Vec::with_capacity(length);
        unsafe {
            let memory = CreateCompatibleDC(None);
            let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
            let bitmap = CreateDIBSection(Some(memory), &info, DIB_RGB_COLORS, &mut bits, None, 0);
            if let Ok(bitmap) = bitmap {
                if !bits.is_null() {
                    let old = SelectObject(memory, bitmap.into());
                    STATE.with_borrow(|state| {
                        if let Some(state) = state {
                            paint_window(memory, state);
                        }
                    });
                    let _ = GdiFlush();
                    pixels.extend_from_slice(std::slice::from_raw_parts(bits.cast::<u8>(), length));
                    SelectObject(memory, old);
                }
                let _ = DeleteObject(bitmap.into());
            }
            let _ = DeleteDC(memory);
        }
        if pixels.len() != length {
            return Err(std::io::Error::other("no picture for the window"));
        }
        crate::forms::write_bmp(path, width, height, &pixels)
    }

    /// Lays the view out, measuring its words in the window's fonts; the mouse's button may have gone.
    fn place(&self) {
        let dc = unsafe { GetDC(Some(self.hwnd)) };
        with_state((), |state| {
            let scale = state.scale as f32;
            let measure = |words: &str, size: f32, bold: bool| {
                text_width(dc, words, state.font(size, bold)) as f32 / scale
            };
            let layout = update_art::layout(&state.view, &measure);
            state.layout = layout;
            let count = state.layout.buttons.len();
            state.over = state.over.filter(|&index| index < count);
            state.down = state.down.filter(|&index| index < count);
        });
        unsafe { ReleaseDC(Some(self.hwnd), dc) };
    }

    /// The timer runs while the picture moves.
    fn timer(&self) {
        let animated = with_state(false, |state| state.view.animated());
        unsafe {
            if animated {
                SetTimer(Some(self.hwnd), TIMER, FRAME_MS, None);
            } else {
                let _ = KillTimer(Some(self.hwnd), TIMER);
            }
        }
    }

    fn redraw(&self) {
        let _ = unsafe { InvalidateRect(Some(self.hwnd), None, false) };
    }
}

impl Drop for UpdateWindow {
    fn drop(&mut self) {
        unsafe {
            let _ = KillTimer(Some(self.hwnd), TIMER);
            let _ = DestroyWindow(self.hwnd);
        }
        if let Some(state) = STATE.with_borrow_mut(Option::take) {
            for (_, _, font) in state.fonts {
                let _ = unsafe { DeleteObject(HGDIOBJ(font.0)) };
            }
        }
        while take_action(self.hwnd).is_some() {}
    }
}

/// The mouse's place in the window from a mouse message.
fn mouse_at(lparam: LPARAM) -> (i32, i32) {
    (
        i32::from((lparam.0 & 0xFFFF) as u16 as i16),
        i32::from(((lparam.0 >> 16) & 0xFFFF) as u16 as i16),
    )
}

/// The button's command: the gold one or the other.
fn command_of(state: &State, index: usize) -> Option<u16> {
    let button = state.layout.buttons.get(index)?;
    Some(if button.main {
        ID_PRIMARY
    } else {
        ID_SECONDARY
    })
}

extern "system" fn update_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let redraw = || {
        let _ = unsafe { InvalidateRect(Some(hwnd), None, false) };
    };
    match message {
        WM_MOUSEMOVE => {
            let (x, y) = mouse_at(lparam);
            let (changed, track) = with_state((false, false), |state| {
                let shown = state.hot();
                state.over = state.button_at(x, y);
                let track = !state.tracking;
                state.tracking = true;
                (state.hot() != shown, track)
            });
            if track {
                let mut track = TRACKMOUSEEVENT {
                    cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                let _ = unsafe { TrackMouseEvent(&mut track) };
            }
            if changed {
                redraw();
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            with_state((), |state| {
                state.tracking = false;
                state.over = None;
            });
            redraw();
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let (x, y) = mouse_at(lparam);
            let down = with_state(false, |state| {
                state.over = state.button_at(x, y);
                state.down = state.over;
                state.down.is_some()
            });
            if down {
                unsafe { SetCapture(hwnd) };
                redraw();
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let (x, y) = mouse_at(lparam);
            let command = with_state(None, |state| {
                state.over = state.button_at(x, y);
                let down = state.down.take()?;
                if state.over == Some(down) {
                    command_of(state, down)
                } else {
                    None
                }
            });
            let _ = unsafe { ReleaseCapture() };
            if let Some(command) = command {
                push_action(hwnd, command);
            }
            redraw();
            LRESULT(0)
        }
        WM_CAPTURECHANGED => {
            with_state((), |state| state.down = None);
            redraw();
            LRESULT(0)
        }
        WM_SETCURSOR if (lparam.0 & 0xFFFF) as u32 == HTCLIENT => {
            let mut point = POINT::default();
            let over = unsafe { GetCursorPos(&mut point) }.is_ok()
                && unsafe { ScreenToClient(hwnd, &mut point) }.as_bool()
                && with_state(false, |state| state.button_at(point.x, point.y).is_some());
            let cursor = if over { IDC_HAND } else { IDC_ARROW };
            unsafe { SetCursor(LoadCursorW(None, cursor).ok()) };
            LRESULT(1)
        }
        WM_KEYDOWN if wparam.0 == VK_RETURN => {
            let command = with_state(None, |state| {
                let index = state.layout.buttons.iter().position(|button| button.main)?;
                command_of(state, index)
            });
            if let Some(command) = command {
                push_action(hwnd, command);
            }
            LRESULT(0)
        }
        WM_KEYDOWN if wparam.0 == VK_ESCAPE => {
            push_action(hwnd, ID_CANCEL);
            LRESULT(0)
        }
        WM_CLOSE => {
            push_action(hwnd, CLOSED);
            LRESULT(0)
        }
        WM_TIMER => {
            with_state((), |state| state.tick = state.tick.wrapping_add(1));
            redraw();
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            let mut paint = PAINTSTRUCT::default();
            let dc = unsafe { BeginPaint(hwnd, &mut paint) };
            let mut client = RECT::default();
            let _ = unsafe { GetClientRect(hwnd, &mut client) };
            // Drawn off screen first, then copied: the picture moves without flicker.
            unsafe {
                let memory = CreateCompatibleDC(Some(dc));
                let bitmap = CreateCompatibleBitmap(dc, client.right, client.bottom);
                let old = SelectObject(memory, bitmap.into());
                STATE.with_borrow(|state| {
                    if let Some(state) = state {
                        paint_window(memory, state);
                    }
                });
                let _ = BitBlt(
                    dc,
                    0,
                    0,
                    client.right,
                    client.bottom,
                    Some(memory),
                    0,
                    0,
                    SRCCOPY,
                );
                SelectObject(memory, old);
                let _ = DeleteObject(bitmap.into());
                let _ = DeleteDC(memory);
                let _ = EndPaint(hwnd, &paint);
            }
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, message, wparam, lparam) },
    }
}

/// The picture, then its words.
fn paint_window(dc: HDC, state: &State) {
    let Some(picture) = update_art::picture(
        &state.view,
        &state.layout,
        state.tick,
        state.scale as f32,
        state.hot(),
    ) else {
        return;
    };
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
    for label in &state.layout.labels {
        draw_label(dc, label, state);
    }
}

/// Words of the layout, at the window's scale: one line cut short with "…", or wrapped to two.
fn draw_label(dc: HDC, label: &Label, state: &State) {
    let s = state.scale as f32;
    let font = state.font(label.size, label.bold);
    let left = if label.centred {
        label.x - label.width / 2.0
    } else {
        label.x
    };
    let to = |value: f32| (value * s).round() as i32;
    let (left, right) = (to(left), to(left + label.width));
    if label.rows > 1 {
        let limit = to(label.size * 1.45 * f32::from(label.rows));
        let height = wrapped_height(dc, &label.text, font, right - left).min(limit);
        let top = to(label.y) - height / 2;
        let area = RECT {
            left,
            top,
            right,
            bottom: top + height,
        };
        let flags = WRAP | if label.centred { DT_CENTER } else { 0 };
        text(dc, &label.text, area, font, bgr(label.color), flags);
    } else {
        let half = to(label.size);
        let area = RECT {
            left,
            top: to(label.y) - half,
            right,
            bottom: to(label.y) + half,
        };
        let flags = if label.centred { CENTRED } else { LINE };
        text(dc, &label.text, area, font, bgr(label.color), flags);
    }
}

/// Tests: the window showing each of `views` in turn (on top, without the keyboard's focus), a picture of each saved in
/// `folder` as <name>.bmp.
pub(crate) fn save_pictures(
    views: &[(&str, UpdateView)],
    folder: &std::path::Path,
) -> std::io::Result<()> {
    let Some((_, first)) = views.first() else {
        return Ok(());
    };
    let window = UpdateWindow::open(first, false).map_err(std::io::Error::other)?;
    for (name, view) in views {
        window.set_view(view);
        let until = std::time::Instant::now() + std::time::Duration::from_millis(700);
        while std::time::Instant::now() < until {
            crate::forms::pump(20);
        }
        window.save_picture(&folder.join(format!("{name}.bmp")))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn colours_turn_into_gdis_order() {
        assert_eq!(super::bgr(0x11_2233), 0x33_2211);
    }
}
