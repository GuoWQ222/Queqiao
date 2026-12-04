//! The update window on Windows (the user, 2026-12-05: "Redesign the updating GUI page, show the progress, make it
//! more beautiful and artistic"): the night sky and the magpies' bridge of update_art.rs, drawn with GDI as Queqiao's
//! other windows (double-buffered, scaled to the window's DPI), the bridge turning gold as the update comes down. A
//! timer moves the stars and the light on the bridge while there is something to wait for. Its two buttons are drawn
//! by the window; what they do follows the view (update_art::buttons). One update window per thread.

use std::cell::RefCell;
use std::ffi::c_void;
use std::sync::Once;

use queqiao_core::text::tr;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DWMWINDOWATTRIBUTE, DwmSetWindowAttribute};
use windows::Win32::Graphics::Gdi::{
    BS_SOLID, BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC,
    DeleteObject, DrawFocusRect, EndPaint, ExtCreatePen, GetMonitorInfoW, HDC, HFONT, HGDIOBJ,
    InvalidateRect, LOGBRUSH, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
    PAINTSTRUCT, PS_ENDCAP_ROUND, PS_GEOMETRIC, PS_JOIN_ROUND, PS_SOLID, Polyline, SRCCOPY,
    SelectObject,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::DRAWITEMSTRUCT;
use windows::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, Result, w};

use crate::forms::{CLOSED, ID_CANCEL, push_action, set_text, take_action};
use crate::main_window::{CENTRED, LINE, font, px, rect, rounded, text};
use crate::update_art::{
    self, GOLD, GOLD_DEEP, HEIGHT, MAGPIE_DIM, MAGPIES, MUTED, ON_GOLD, PANEL, PANEL_EDGE,
    SKY_BOTTOM, SKY_TOP, TEXT, UpdateAction, UpdateStage, UpdateView, WIDTH, WINGS, mix,
};

const CLASS: PCWSTR = w!("QueqiaoUpdate");
static REGISTER: Once = Once::new();

/// The gold button (right) and the outlined one left of it.
const ID_PRIMARY: u16 = 1;
const ID_SECONDARY: u16 = 3;
const PRIMARY: [i32; 4] = [416, 350, 112, 34];
const SECONDARY: [i32; 4] = [296, 350, 112, 34];
const TIMER: usize = 1;
/// 25 frames a second while it moves.
const FRAME_MS: u32 = 40;

const BS_OWNERDRAW: u32 = 0xB;
const ODS_FOCUS: u32 = 0x10;
const ODS_NOFOCUSRECT: u32 = 0x200;
const ODS_SELECTED: u32 = 0x1;
/// Centred, wrapped text (DT_CENTER | DT_WORDBREAK | DT_EDITCONTROL).
const WRAP_CENTRED: u32 = 0x1 | 0x0010 | 0x2000;
const DT_RIGHT_LINE: u32 = 0x2 | 0x20 | 0x4 | 0x8000; // DT_RIGHT | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS

const DWMWA_USE_IMMERSIVE_DARK_MODE: DWMWINDOWATTRIBUTE = DWMWINDOWATTRIBUTE(20);
const DWMWA_BORDER_COLOR: DWMWINDOWATTRIBUTE = DWMWINDOWATTRIBUTE(34);
const DWMWA_CAPTION_COLOR: DWMWINDOWATTRIBUTE = DWMWINDOWATTRIBUTE(35);
const DWMWA_TEXT_COLOR: DWMWINDOWATTRIBUTE = DWMWINDOWATTRIBUTE(36);

struct Fonts {
    centre: HFONT,
    heading: HFONT,
    body: HFONT,
    small: HFONT,
    bold: HFONT,
}

struct State {
    scale: f64,
    view: UpdateView,
    tick: u32,
    stars: Vec<update_art::Star>,
    fonts: Fonts,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

fn with_state<R>(default: R, f: impl FnOnce(&mut State) -> R) -> R {
    STATE.with_borrow_mut(|state| state.as_mut().map_or(default, f))
}

/// The words' face: Microsoft YaHei UI where Queqiao speaks Chinese (a bold of its own, where Segoe UI's stand-in for
/// Chinese is made bold by smearing it: blurred at 12 px), Segoe UI otherwise.
fn face() -> PCWSTR {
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

/// The sky's colour at height `y` (96 DPI units).
fn sky_at(y: f64) -> u32 {
    mix(SKY_TOP, SKY_BOTTOM, y / f64::from(HEIGHT))
}

pub(crate) struct UpdateWindow {
    pub(crate) hwnd: HWND,
    primary: HWND,
    secondary: HWND,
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
        let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_CLIPCHILDREN;
        let ex_style = WS_EX_CONTROLPARENT;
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
                (DWMWA_CAPTION_COLOR, bgr(SKY_TOP)),
                (DWMWA_BORDER_COLOR, bgr(SKY_TOP)),
                (DWMWA_TEXT_COLOR, bgr(TEXT)),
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
        STATE.with_borrow_mut(|state| {
            *state = Some(State {
                scale,
                view: view.clone(),
                tick: 0,
                stars: update_art::stars(),
                fonts: Fonts {
                    centre: font(40, 700, face(), scale),
                    heading: font(19, 600, face(), scale),
                    body: font(13, 400, face(), scale),
                    small: font(12, 400, face(), scale),
                    bold: font(12, 700, face(), scale),
                },
            })
        });
        let body = with_state(HFONT::default(), |state| state.fonts.body);
        let button = |id: u16| -> Result<HWND> {
            let control = unsafe {
                CreateWindowExW(
                    WINDOW_EX_STYLE::default(),
                    w!("BUTTON"),
                    w!(""),
                    WINDOW_STYLE(WS_CHILD.0 | WS_TABSTOP.0 | BS_OWNERDRAW),
                    0,
                    0,
                    10,
                    10,
                    Some(hwnd),
                    Some(HMENU(usize::from(id) as *mut c_void)),
                    Some(instance.into()),
                    None,
                )
            }?;
            unsafe {
                SendMessageW(
                    control,
                    WM_SETFONT,
                    Some(WPARAM(body.0 as usize)),
                    Some(LPARAM(1)),
                )
            };
            Ok(control)
        };
        let window = UpdateWindow {
            hwnd,
            primary: button(ID_PRIMARY)?,
            secondary: button(ID_SECONDARY)?,
        };
        window.place_buttons();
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

    /// Shows `view` (only what changed is drawn again).
    pub(crate) fn set_view(&self, view: &UpdateView) {
        let changed = with_state(false, |state| {
            let changed = state.view != *view;
            state.view = view.clone();
            changed
        });
        if changed {
            self.place_buttons();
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

    /// Its picture (tests).
    pub(crate) fn save_picture(&self, path: &std::path::Path) -> std::io::Result<()> {
        crate::forms::save_window_picture(self.hwnd, path)
    }

    fn place_buttons(&self) {
        let (scale, (primary, secondary)) = with_state((1.0, (None, None)), |state| {
            (state.scale, update_art::buttons(&state.view))
        });
        for (control, place, action) in [
            (self.primary, PRIMARY, primary),
            (self.secondary, SECONDARY, secondary),
        ] {
            let area = rect(place[0], place[1], place[2], place[3], scale);
            if let Some(action) = action {
                set_text(control, action.label());
            }
            unsafe {
                let _ = SetWindowPos(
                    control,
                    None,
                    area.left,
                    area.top,
                    area.right - area.left,
                    area.bottom - area.top,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
                let _ = ShowWindow(control, if action.is_some() { SW_SHOW } else { SW_HIDE });
                let _ = InvalidateRect(Some(control), None, false);
            }
        }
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
            let f = state.fonts;
            for font in [f.centre, f.heading, f.body, f.small, f.bold] {
                let _ = unsafe { DeleteObject(HGDIOBJ(font.0)) };
            }
        }
        while take_action(self.hwnd).is_some() {}
    }
}

extern "system" fn update_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        WM_COMMAND => {
            let id = (wparam.0 & 0xFFFF) as u16;
            let code = ((wparam.0 >> 16) & 0xFFFF) as u16;
            if id != 0 && matches!(code, 0 | 1) {
                push_action(hwnd, id);
            }
            LRESULT(0)
        }
        WM_KEYDOWN if wparam.0 == 0x1B => {
            // Esc.
            push_action(hwnd, ID_CANCEL);
            LRESULT(0)
        }
        WM_CLOSE => {
            push_action(hwnd, CLOSED);
            LRESULT(0)
        }
        WM_TIMER => {
            with_state((), |state| state.tick = state.tick.wrapping_add(1));
            let _ = unsafe { InvalidateRect(Some(hwnd), None, false) };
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
                        paint_window(memory, &client, state);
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
        WM_DRAWITEM => {
            let item = unsafe { &*(lparam.0 as *const DRAWITEMSTRUCT) };
            STATE.with_borrow(|state| {
                if let Some(state) = state {
                    draw_button(item, state);
                }
            });
            LRESULT(1)
        }
        _ => unsafe { DefWindowProcW(hwnd, message, wparam, lparam) },
    }
}

/// A filled circle of `radius` (96 DPI units) around (x, y).
fn disc(dc: HDC, x: f64, y: f64, radius: f64, color: u32, s: f64) {
    let size = (2.0 * radius * s).round().max(1.0) as i32;
    let left = (x * s).round() as i32 - size / 2;
    let top = (y * s).round() as i32 - size / 2;
    let area = RECT {
        left,
        top,
        right: left + size,
        bottom: top + size,
    };
    rounded(dc, &area, size, bgr(color));
}

/// A line through `points` (96 DPI units), `width` wide with round ends.
fn stroke(dc: HDC, points: &[(f64, f64)], width: f64, color: u32, s: f64) {
    let points: Vec<POINT> = points
        .iter()
        .map(|&(x, y)| POINT {
            x: (x * s).round() as i32,
            y: (y * s).round() as i32,
        })
        .collect();
    unsafe {
        let brush = LOGBRUSH {
            lbStyle: BS_SOLID,
            lbColor: COLORREF(bgr(color)),
            lbHatch: 0,
        };
        let pen = ExtCreatePen(
            PS_GEOMETRIC | PS_SOLID | PS_ENDCAP_ROUND | PS_JOIN_ROUND,
            (width * s).round().max(1.0) as u32,
            &brush,
            None,
        );
        let old = SelectObject(dc, pen.into());
        let _ = Polyline(dc, &points);
        SelectObject(dc, old);
        let _ = DeleteObject(pen.into());
    }
}

/// The sky, the stars, the bridge and its magpies, the words.
fn paint_window(dc: HDC, client: &RECT, state: &State) {
    let s = state.scale;
    let f = &state.fonts;
    let view = &state.view;
    let tick = state.tick;
    crate::setup_wizard::gradient(dc, client, bgr(SKY_TOP), bgr(SKY_BOTTOM));
    for star in &state.stars {
        disc(
            dc,
            star.x,
            star.y,
            star.radius,
            mix(sky_at(star.y), 0xFF_FFFF, star.at(tick)),
            s,
        );
    }
    // Altair and Vega: a soft halo, a four-pointed glint, brighter once the bridge is complete.
    let met = update_art::met(view);
    for (x, y, color) in update_art::legend_stars() {
        let sky = sky_at(y);
        let (halo, arm) = if met { (11.0, 12.0) } else { (7.0, 8.0) };
        disc(dc, x, y, halo, mix(sky, color, 0.18), s);
        disc(dc, x, y, halo * 0.55, mix(sky, color, 0.35), s);
        stroke(
            dc,
            &[(x - arm, y), (x + arm, y)],
            1.0,
            mix(sky, color, 0.8),
            s,
        );
        stroke(
            dc,
            &[(x, y - arm), (x, y + arm)],
            1.0,
            mix(sky, color, 0.8),
            s,
        );
        disc(dc, x, y, if met { 3.2 } else { 2.4 }, color, s);
    }
    // The bridge: a faint arc through the magpies, gold where they are lit.
    let places: Vec<(f64, f64)> = (0..MAGPIES).map(update_art::magpie).collect();
    stroke(dc, &places, 1.0, mix(sky_at(160.0), MAGPIE_DIM, 0.7), s);
    let lit = (0..MAGPIES)
        .take_while(|&i| update_art::magpie_glow(view, i, tick) >= 1.0)
        .count();
    if lit > 1 {
        stroke(dc, &places[..lit], 1.5, GOLD_DEEP, s);
    }
    for (index, &(x, y)) in places.iter().enumerate() {
        let glow = update_art::magpie_glow(view, index, tick);
        let shine = update_art::magpie_shine(view, index, tick);
        let sky = sky_at(y);
        if glow > 0.25 {
            disc(dc, x, y - 1.0, 9.0, mix(sky, GOLD_DEEP, glow * 0.22), s);
        }
        let color = mix(mix(MAGPIE_DIM, GOLD, glow), 0xFF_FFFF, shine * 0.6);
        let wings: Vec<(f64, f64)> = WINGS.iter().map(|&(dx, dy)| (x + dx, y + dy)).collect();
        stroke(dc, &wings, 1.8, color, s);
        disc(dc, x, y, 2.4, color, s);
    }
    // The words in the arch, the top line, the heading and its line.
    let centre = update_art::centre(view);
    text(
        dc,
        &centre,
        rect(150, 124, 260, 56, s),
        f.centre,
        bgr(GOLD),
        CENTRED,
    );
    let icon = px(20, s);
    let _ = unsafe {
        DrawIconEx(
            dc,
            px(20, s),
            px(14, s),
            crate::icon::app_icon(32),
            icon,
            icon,
            0,
            None,
            DI_NORMAL,
        )
    };
    text(
        dc,
        tr("Queqiao"),
        rect(48, 12, 200, 24, s),
        f.bold,
        bgr(TEXT),
        LINE,
    );
    text(
        dc,
        &update_art::versions(view),
        rect(280, 12, 260, 24, s),
        f.small,
        bgr(MUTED),
        DT_RIGHT_LINE,
    );
    text(
        dc,
        &update_art::heading(view),
        rect(30, 226, 500, 30, s),
        f.heading,
        bgr(TEXT),
        CENTRED,
    );
    let failed = view.stage == UpdateStage::Failed;
    text(
        dc,
        &update_art::detail(view),
        rect(40, 258, 480, 36, s),
        f.body,
        bgr(if failed { update_art::ERROR } else { MUTED }),
        WRAP_CENTRED,
    );
    // What changed, on a panel.
    if let Some((title, notes)) = update_art::notes(view) {
        let panel = rect(40, 298, 480, 44, s);
        rounded(dc, &panel, px(12, s), bgr(PANEL_EDGE));
        let inner = RECT {
            left: panel.left + 1,
            top: panel.top + 1,
            right: panel.right - 1,
            bottom: panel.bottom - 1,
        };
        rounded(dc, &inner, px(10, s), bgr(PANEL));
        text(
            dc,
            title,
            rect(54, 302, 452, 16, s),
            f.bold,
            bgr(GOLD),
            LINE,
        );
        text(
            dc,
            &notes,
            rect(54, 319, 452, 18, s),
            f.small,
            bgr(TEXT),
            LINE,
        );
    }
}

/// The gold button, and the outlined one, on the sky.
fn draw_button(item: &DRAWITEMSTRUCT, state: &State) {
    let s = state.scale;
    let dc = item.hDC;
    let area = item.rcItem;
    let label = crate::forms::text_of(item.hwndItem);
    let pressed = item.itemState.0 & ODS_SELECTED != 0;
    // The sky behind it, as the window has it there.
    let place = if item.CtlID as u16 == ID_PRIMARY {
        PRIMARY
    } else {
        SECONDARY
    };
    let middle = f64::from(place[1]) + f64::from(place[3]) / 2.0;
    crate::main_window::fill(dc, &area, bgr(sky_at(middle)));
    if item.CtlID as u16 == ID_PRIMARY {
        rounded(
            dc,
            &area,
            px(17, s),
            bgr(if pressed { GOLD_DEEP } else { GOLD }),
        );
        text(dc, &label, area, state.fonts.bold, bgr(ON_GOLD), CENTRED);
    } else {
        rounded(dc, &area, px(17, s), bgr(MUTED));
        let inner = RECT {
            left: area.left + 1,
            top: area.top + 1,
            right: area.right - 1,
            bottom: area.bottom - 1,
        };
        rounded(
            dc,
            &inner,
            px(15, s),
            bgr(if pressed { PANEL_EDGE } else { sky_at(middle) }),
        );
        text(dc, &label, area, state.fonts.body, bgr(TEXT), CENTRED);
    }
    if item.itemState.0 & ODS_FOCUS != 0 && item.itemState.0 & ODS_NOFOCUSRECT == 0 {
        let inner = RECT {
            left: area.left + px(5, s),
            top: area.top + px(5, s),
            right: area.right - px(5, s),
            bottom: area.bottom - px(5, s),
        };
        let _ = unsafe { DrawFocusRect(dc, &inner) };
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
