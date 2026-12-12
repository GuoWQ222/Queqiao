//! Localized Super Screen notice with native buttons and a solid background.
use std::cell::Cell;

use crate::forms::{Form, Kind, take_action};
use crate::main_window::{CENTRED, fill, font, text, text_width, wrapped_height};
use queqiao_core::text::tr;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::Controls::{DRAWITEMSTRUCT, ODS_FOCUS, ODS_NOFOCUSRECT, ODS_SELECTED};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{Result, w};

// Logical dimensions at 144 DPI.
const WIDTH: i32 = 622;
const HEIGHT: i32 = 469;
const BODY_WIDTH: i32 = 527;
const BODY_TOP: i32 = 192;
const BODY_ROOM: i32 = 116;
const LINE_ADVANCE: i32 = 47;
const NIGHT: u32 = 0x321915;
const WHITE: u32 = 0xf5f5f8;
const SS_OWNERDRAW: u32 = 13;
const HEADING: usize = 10;
const BODY: usize = 11;
const ACK: usize = 1;
const CLOSE: usize = 2;
thread_local! { static ACTIVE: Cell<Option<HWND>> = const { Cell::new(None) }; }

pub(crate) fn key_message(msg: &MSG) -> bool {
    (WM_KEYFIRST..=WM_KEYLAST).contains(&msg.message)
        && ACTIVE.get().is_some_and(|dialog| unsafe {
            (msg.hwnd == dialog || IsChild(dialog, msg.hwnd).as_bool())
                && IsDialogMessageW(dialog, msg).as_bool()
        })
}

struct NoticeFont(HFONT);
impl NoticeFont {
    fn new(pixels: i32, weight: i32, scale: f64) -> Self {
        Self(font(pixels, weight, w!("Microsoft YaHei UI"), scale))
    }
}
impl Drop for NoticeFont {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteObject(self.0.into());
        }
    }
}

fn scaled(value: i32, scale: f64) -> i32 {
    (f64::from(value) * scale).round() as i32
}

/// Measured paragraphs use the same line breaks and leading in layout and painting.
fn body_lines(
    dc: HDC,
    body: &str,
    width: i32,
    face: HFONT,
    scale: f64,
    mut top: i32,
    paint: bool,
) -> i32 {
    let previous_spacing = unsafe { SetTextCharacterExtra(dc, scaled(2, scale)) };
    for line in body.lines() {
        let height = wrapped_height(dc, line, face, width).max(scaled(LINE_ADVANCE, scale));
        if paint {
            text(
                dc,
                line,
                RECT {
                    left: 0,
                    top,
                    right: width,
                    bottom: top + height,
                },
                face,
                WHITE,
                DT_WORDBREAK.0,
            );
        }
        top += height;
    }
    unsafe {
        SetTextCharacterExtra(dc, previous_spacing);
    }
    top
}

pub struct ScreenNotice {
    form: Form,
}
impl ScreenNotice {
    pub fn open(owner: usize, body: &str) -> Result<Self> {
        let owner = HWND(owner as *mut _);
        let scale = f64::from(unsafe { GetDpiForWindow(owner) }.max(96)) / 144.0;
        let px = |v| scaled(v, scale);
        let face = NoticeFont::new(32, 400, scale);
        let dc = unsafe { GetDC(Some(owner)) };
        let measured = body_lines(dc, body, px(BODY_WIDTH), face.0, scale, 0, false);
        unsafe {
            ReleaseDC(Some(owner), dc);
        }
        let extra = (measured - px(BODY_ROOM)).max(0);
        let (width, height) = (px(WIDTH), px(HEIGHT) + extra);
        let title = tr("Super Screen switch failed");
        let form = Form::create_owned(title, 415, 313, Kind::ScreenNotice, Some(owner))?;
        let hwnd = form.hwnd;
        unsafe {
            if !SetWindowSubclass(hwnd, Some(paint), 1, 0).as_bool() {
                return Err(windows::core::Error::from_thread());
            }
            let mut owner_rect = RECT::default();
            GetWindowRect(owner, &mut owner_rect)?;
            let mut monitor = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            let _ = GetMonitorInfoW(
                MonitorFromWindow(owner, MONITOR_DEFAULTTONEAREST),
                &mut monitor,
            );
            let work = monitor.rcWork;
            let x = (owner_rect.left + (owner_rect.right - owner_rect.left - width) / 2)
                .clamp(work.left, (work.right - width).max(work.left));
            let y = (owner_rect.top + (owner_rect.bottom - owner_rect.top - height) / 2)
                .clamp(work.top, (work.bottom - height).max(work.top));
            SetWindowPos(hwnd, None, x, y, width, height, SWP_NOZORDER)?;
            let region = CreateRoundRectRgn(0, 0, width + 1, height + 1, px(33), px(33));
            if !region.is_invalid() && SetWindowRgn(hwnd, Some(region), false) == 0 {
                let _ = DeleteObject(region.into());
            }
        }
        let child =
            |id: usize, label: &str, x: i32, y: i32, w: i32, h: i32, down: i32| -> Result<HWND> {
                let button = matches!(id, ACK | CLOSE);
                let (class, style) = if button {
                    (w!("BUTTON"), WS_TABSTOP.0 | BS_OWNERDRAW as u32)
                } else {
                    (w!("STATIC"), SS_OWNERDRAW)
                };
                let child =
                    form.control(class, label, style, Default::default(), id as u16, [0; 4])?;
                unsafe {
                    SetWindowPos(child, None, px(x), px(y) + down, px(w), h, SWP_NOZORDER)?;
                }
                Ok(child)
            };
        child(HEADING, title, 49, 77, BODY_WIDTH, px(77), 0)?;
        child(
            BODY,
            body,
            49,
            BODY_TOP,
            BODY_WIDTH,
            px(BODY_ROOM) + extra,
            0,
        )?;
        let ack = child(ACK, tr("Got it"), 398, 380, 200, px(65), extra)?;
        child(CLOSE, tr("Close"), 560, 6, 50, px(49), 0)?;
        ACTIVE.set(Some(hwnd));
        form.show();
        unsafe {
            let _ = windows::Win32::UI::Input::KeyboardAndMouse::SetFocus(Some(ack));
        }
        Ok(Self { form })
    }
    pub fn dismissed(&self) -> bool {
        take_action(self.form.hwnd).is_some()
    }
}
impl Drop for ScreenNotice {
    fn drop(&mut self) {
        if ACTIVE.get() == Some(self.form.hwnd) {
            ACTIVE.set(None);
        }
    }
}

fn label(hwnd: HWND) -> String {
    unsafe {
        let mut utf16 = vec![0; GetWindowTextLengthW(hwnd) as usize + 1];
        let n = GetWindowTextW(hwnd, &mut utf16);
        String::from_utf16_lossy(&utf16[..n as usize])
    }
}
unsafe extern "system" fn paint(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    _: usize,
    _: usize,
) -> LRESULT {
    match msg {
        WM_PAINT => unsafe {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(hwnd, &mut ps);
            let mut area = RECT::default();
            let _ = GetClientRect(hwnd, &mut area);
            fill(dc, &area, NIGHT);
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        },
        WM_DRAWITEM if lp.0 != 0 => unsafe {
            let item = &*(lp.0 as *const DRAWITEMSTRUCT);
            let dc = item.hDC;
            let area = item.rcItem;
            let mut parent = RECT::default();
            let _ = GetClientRect(hwnd, &mut parent);
            let scale = f64::from(parent.right) / f64::from(WIDTH);
            fill(dc, &area, NIGHT);
            let value = label(item.hwndItem);
            match item.CtlID as usize {
                HEADING => {
                    let mut size = 44;
                    let mut face = NoticeFont::new(size, 700, scale);
                    while size > 21 && text_width(dc, &value, face.0) > area.right {
                        size -= 1;
                        face = NoticeFont::new(size, 700, scale);
                    }
                    text(
                        dc,
                        &value,
                        area,
                        face.0,
                        WHITE,
                        (DT_VCENTER | DT_LEFT | DT_SINGLELINE).0,
                    );
                }
                BODY => {
                    let face = NoticeFont::new(32, 400, scale);
                    body_lines(dc, &value, area.right, face.0, scale, 0, true);
                }
                CLOSE => {
                    let face = NoticeFont::new(33, 600, scale);
                    text(dc, "×", area, face.0, WHITE, CENTRED);
                }
                ACK => {
                    fill(dc, &area, WHITE);
                    let face = NoticeFont::new(31, 600, scale);
                    let mut target = area;
                    if item.itemState.0 & ODS_SELECTED.0 != 0 {
                        target.top += scaled(3, scale);
                    }
                    text(dc, &value, target, face.0, NIGHT, CENTRED);
                }
                _ => {}
            }
            if item.itemState.0 & ODS_FOCUS.0 != 0 && item.itemState.0 & ODS_NOFOCUSRECT.0 == 0 {
                let mut focus = area;
                let inset = scaled(6, scale);
                let _ = InflateRect(&mut focus, -inset, -inset);
                let _ = DrawFocusRect(dc, &focus);
            }
            LRESULT(1)
        },
        _ => unsafe { DefSubclassProc(hwnd, msg, wp, lp) },
    }
}
