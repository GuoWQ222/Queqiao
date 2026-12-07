//! The privacy screen on the controlled PC: a dark window over all its monitors that the person at the PC sees,
//! but screen capture does not (display affinity WDA_EXCLUDEFROMCAPTURE, Windows 10 version 2004 and later),
//! so the controlling person still sees the desktop. Clicks and keys go through it (layered and transparent
//! to input), so remote input reaches the programs underneath. Its text is in the middle of each monitor, at that
//! monitor's scale (a user, 2026-12-07: on two monitors it was in the middle of both together, split by their
//! edges), and the window follows the monitors when they change during the session.

use std::sync::Once;

use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, CreateFontW, CreateSolidBrush,
    DEFAULT_CHARSET, DT_CALCRECT, DT_CENTER, DT_WORDBREAK, DeleteObject, DrawTextW, EndPaint,
    EnumDisplayMonitors, FF_DONTCARE, FW_NORMAL, FillRect, HDC, HMONITOR, InvalidateRect,
    OUT_DEFAULT_PRECIS, PAINTSTRUCT, SelectObject, SetBkMode, SetTextColor, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForMonitor, MDT_EFFECTIVE_DPI,
    SetThreadDpiAwarenessContext,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, Result, s, w};

const CLASS: PCWSTR = w!("QueqiaoPrivacyScreen");
static REGISTER: Once = Once::new();

/// What the window shows: a fill colour (0x00BBGGRR) and a text in the middle of each monitor; `all`: it covers all
/// monitors (not a test square), and follows them when they change.
struct Look {
    color: u32,
    text: Vec<u16>,
    all: bool,
}

/// The text's height on a monitor at 100 % (96 DPI), in pixels; larger at a larger scale.
const TEXT_PIXELS: f32 = 32.0;
/// The widest the text's lines are on a monitor at 100 %, and at most this part of the monitor's width.
const TEXT_WIDTH: f32 = 1200.0;
const TEXT_SHARE: f32 = 0.8;

pub struct PrivacyScreen {
    hwnd: HWND,
}

impl PrivacyScreen {
    /// Covers all monitors in near-black with `text`. With `area` (screen pixels), covers only that rectangle in
    /// `color` instead: tests use a small square of an unusual colour and look for it in captured pictures.
    /// Fails where Windows cannot hide a window from capture (before Windows 10 version 2004): a dark screen
    /// that the controlling person also saw would be no use.
    pub fn show(text: &str, area: Option<RECT>, color: u32) -> Result<PrivacyScreen> {
        let instance = unsafe { GetModuleHandleW(None) }?;
        REGISTER.call_once(|| unsafe {
            let class = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(privacy_proc),
                hInstance: instance.into(),
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                lpszClassName: CLASS,
                ..Default::default()
            };
            RegisterClassExW(&class);
        });
        // Physical pixels, whatever the program's own DPI setting: the window must cover the screens exactly.
        let previous =
            unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
        let rect = area.unwrap_or_else(all_monitors);
        let look = Box::new(Look {
            color,
            text: text.encode_utf16().collect(),
            all: area.is_none(),
        });
        let created = unsafe {
            CreateWindowExW(
                WS_EX_TOPMOST
                    | WS_EX_TOOLWINDOW
                    | WS_EX_NOACTIVATE
                    | WS_EX_LAYERED
                    | WS_EX_TRANSPARENT,
                CLASS,
                w!("Queqiao privacy screen"),
                WS_POPUP,
                rect.left,
                rect.top,
                rect.right - rect.left,
                rect.bottom - rect.top,
                None,
                None,
                Some(instance.into()),
                None,
            )
        };
        if !previous.is_invalid() {
            unsafe { SetThreadDpiAwarenessContext(previous) };
        }
        let hwnd = created?;
        unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(look) as isize) };
        let screen = PrivacyScreen { hwnd };
        unsafe { SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA) }?;
        screen.set_excluded(true)?;
        let _ = unsafe { ShowWindow(hwnd, SW_SHOWNOACTIVATE) };
        Ok(screen)
    }

    /// Hidden from screen capture (true, normal) or not (tests: to see that the check would notice).
    pub fn set_excluded(&self, excluded: bool) -> Result<()> {
        let affinity = if excluded {
            WDA_EXCLUDEFROMCAPTURE
        } else {
            WDA_NONE
        };
        unsafe { SetWindowDisplayAffinity(self.hwnd, affinity) }
    }

    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    /// The window's z-order band (user32's GetWindowBand, not documented): 1 the desktop's, as other topmost
    /// windows (the shell's Task View, Start and taskbar go above it); 2 UIAccess (above them: the agent the service
    /// starts has UIAccess for this). None where Windows does not say.
    pub fn band(&self) -> Option<u32> {
        type GetWindowBand = unsafe extern "system" fn(HWND, *mut u32) -> i32;
        let user32 = unsafe { GetModuleHandleW(w!("user32.dll")) }.ok()?;
        let function = unsafe { GetProcAddress(user32, s!("GetWindowBand")) }?;
        // SAFETY: GetWindowBand(HWND, DWORD*) -> BOOL, as user32 exports it since Windows 8.
        let function: GetWindowBand = unsafe { std::mem::transmute(function) };
        let mut band = 0u32;
        (unsafe { function(self.hwnd, &mut band) } != 0).then_some(band)
    }
}

impl Drop for PrivacyScreen {
    fn drop(&mut self) {
        let look = unsafe { SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0) } as *mut Look;
        let _ = unsafe { DestroyWindow(self.hwnd) };
        if !look.is_null() {
            drop(unsafe { Box::from_raw(look) });
        }
    }
}

extern "system" fn privacy_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        WM_PAINT => {
            let mut paint = PAINTSTRUCT::default();
            let dc = unsafe { BeginPaint(hwnd, &mut paint) };
            let look = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const Look;
            if let Some(look) = unsafe { look.as_ref() } {
                let mut area = RECT::default();
                let _ = unsafe { GetClientRect(hwnd, &mut area) };
                let brush = unsafe { CreateSolidBrush(COLORREF(look.color)) };
                unsafe { FillRect(dc, &area, brush) };
                let _ = unsafe { DeleteObject(brush.into()) };
                if !look.text.is_empty() {
                    // The monitors are in screen pixels, the window's own drawing from its top left corner.
                    let mut window = RECT::default();
                    let _ = unsafe { GetWindowRect(hwnd, &mut window) };
                    unsafe {
                        SetBkMode(dc, TRANSPARENT);
                        SetTextColor(dc, COLORREF(0x00C8C8C8));
                    }
                    for (monitor, dpi) in monitors() {
                        let place = RECT {
                            left: monitor.left - window.left,
                            top: monitor.top - window.top,
                            right: monitor.right - window.left,
                            bottom: monitor.bottom - window.top,
                        };
                        draw_text(dc, &look.text, place, dpi);
                    }
                }
            }
            let _ = unsafe { EndPaint(hwnd, &paint) };
            LRESULT(0)
        }
        // A monitor came or went, or one's size or scale changed (Super Screen too): all of them covered again, each
        // with its text. The window stays where it is among the others (the session banner above it).
        WM_DISPLAYCHANGE | WM_DPICHANGED => {
            let look = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const Look;
            if let Some(look) = unsafe { look.as_ref() }
                && look.all
            {
                let rect = all_monitors();
                let _ = unsafe {
                    SetWindowPos(
                        hwnd,
                        None,
                        rect.left,
                        rect.top,
                        rect.right - rect.left,
                        rect.bottom - rect.top,
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    )
                };
            }
            let _ = unsafe { InvalidateRect(Some(hwnd), None, false) };
            LRESULT(0)
        }
        // Never takes the focus or a click.
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
        _ => unsafe { DefWindowProcW(hwnd, message, wparam, lparam) },
    }
}

/// All monitors together (the virtual screen), in physical pixels: on a thread aware of each monitor's DPI (the
/// window's own while it handles a message).
fn all_monitors() -> RECT {
    unsafe {
        let (left, top) = (
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
        );
        RECT {
            left,
            top,
            right: left + GetSystemMetrics(SM_CXVIRTUALSCREEN),
            bottom: top + GetSystemMetrics(SM_CYVIRTUALSCREEN),
        }
    }
}

/// Each monitor's area in screen pixels and its DPI (96 at 100 %).
fn monitors() -> Vec<(RECT, u32)> {
    unsafe extern "system" fn each(
        monitor: HMONITOR,
        _dc: HDC,
        area: *mut RECT,
        list: LPARAM,
    ) -> windows::core::BOOL {
        let list = unsafe { &mut *(list.0 as *mut Vec<(RECT, u32)>) };
        let (mut dpi, mut unused) = (96u32, 96u32);
        if unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut unused) }.is_err() {
            dpi = 96;
        }
        if let Some(area) = unsafe { area.as_ref() } {
            list.push((*area, dpi));
        }
        true.into()
    }
    let mut list: Vec<(RECT, u32)> = Vec::new();
    let _ = unsafe {
        EnumDisplayMonitors(
            None,
            None,
            Some(each),
            LPARAM(&mut list as *mut Vec<(RECT, u32)> as isize),
        )
    };
    list
}

/// `text` in the middle of `monitor` (the window's pixels), in lines no wider than [`line_width`], at the monitor's
/// scale.
fn draw_text(dc: HDC, text: &[u16], monitor: RECT, dpi: u32) {
    let scale = dpi.max(96) as f32 / 96.0;
    let font = unsafe {
        CreateFontW(
            -(TEXT_PIXELS * scale).round() as i32,
            0,
            0,
            0,
            FW_NORMAL.0 as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            CLEARTYPE_QUALITY,
            FF_DONTCARE.0 as u32,
            w!("Segoe UI"),
        )
    };
    let previous = unsafe { SelectObject(dc, font.into()) };
    let width = line_width(monitor.right - monitor.left, scale);
    let mut text = text.to_vec();
    let mut measured = RECT {
        right: width,
        ..Default::default()
    };
    unsafe {
        DrawTextW(
            dc,
            &mut text,
            &mut measured,
            DT_CENTER | DT_WORDBREAK | DT_CALCRECT,
        )
    };
    let mut place = centered(monitor, width, measured.bottom - measured.top);
    unsafe { DrawTextW(dc, &mut text, &mut place, DT_CENTER | DT_WORDBREAK) };
    unsafe { SelectObject(dc, previous) };
    let _ = unsafe { DeleteObject(font.into()) };
}

/// How wide the text's lines may be on a monitor `width` pixels wide at `scale` (1.0 at 100 %).
fn line_width(width: i32, scale: f32) -> i32 {
    ((width as f32 * TEXT_SHARE) as i32)
        .min((TEXT_WIDTH * scale) as i32)
        .max(1)
}

/// A box of `width` by `height` in the middle of `area`.
fn centered(area: RECT, width: i32, height: i32) -> RECT {
    let left = area.left + (area.right - area.left - width) / 2;
    let top = area.top + (area.bottom - area.top - height) / 2;
    RECT {
        left,
        top,
        right: left + width,
        bottom: top + height,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(left: i32, top: i32, right: i32, bottom: i32) -> RECT {
        RECT {
            left,
            top,
            right,
            bottom,
        }
    }

    #[test]
    fn the_text_is_in_the_middle_of_each_monitor() {
        // Two 1920x1080 monitors side by side (the user's photo, 2026-12-07), the window over both from 0,0: each
        // text box is in the middle of its own monitor, none across the edge at 1920.
        let left = rect(0, 0, 1920, 1080);
        let right = rect(1920, 0, 3840, 1080);
        let width = line_width(1920, 1.0);
        assert_eq!(width, 1200);
        assert_eq!(centered(left, width, 80), rect(360, 500, 1560, 580));
        assert_eq!(centered(right, width, 80), rect(2280, 500, 3480, 580));
        // A monitor left of the main one and higher up: the window starts there, so its pixels are shifted.
        let window = rect(-1280, -200, 1920, 1080);
        let upper = rect(
            -1280 - window.left,
            -200 - window.top,
            0 - window.left,
            824 - window.top,
        );
        let width = line_width(1280, 1.0);
        assert_eq!(width, 1024);
        assert_eq!(centered(upper, width, 80), rect(128, 472, 1152, 552));
    }

    #[test]
    fn lines_grow_with_the_scale_but_stay_on_the_monitor() {
        assert_eq!(line_width(3840, 1.5), 1800);
        assert_eq!(line_width(3840, 2.0), 2400);
        assert_eq!(line_width(1280, 1.0), 1024);
        assert_eq!(line_width(800, 1.25), 640);
        assert_eq!(line_width(0, 1.0), 1);
    }
}
