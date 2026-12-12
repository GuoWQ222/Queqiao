//! Branded remote help dialogs. Only consent decisions go through Presence.
//! The success and error notices only dismiss themselves.
use crate::overlay::{fill, fill_round, px, rect, text, text_width};
use crate::{
    ConsentRequest,
    forms::{CLOSED, Form, ID_CANCEL, ID_OK, Kind},
    presence::{ID_ALLOW, ID_DENY},
};
use queqiao_core::text::tr;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::Controls::{DRAWITEMSTRUCT, ODS_FOCUS, ODS_SELECTED};
use windows::Win32::UI::Input::KeyboardAndMouse::SetFocus;
use windows::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{Result, w};
const CONSENT_WIDTH: i32 = 484;
const NOTICE_WIDTH: i32 = 410;
const INK: u32 = 0x161D3C;
const WHITE: u32 = 0xFFFFFF;
const CAP: u16 = 301;
const TITLE: u16 = 302;
const DEVICE: u16 = 303;
const ACCOUNT: u16 = 304;
const NOTE: u16 = 305;
const TIMER: u16 = 306;
const ERROR_MESSAGE: u16 = 307;
const COPIED_MARK: u16 = 308;
const COPIED_TITLE: u16 = 309;
const COPIED_NOTE: u16 = 310;

// All dialogs have a native caption label and keyboard-accessible buttons.
fn frame(form: Form, title: &str, width: i32) -> Result<Form> {
    let hwnd = form.hwnd;
    unsafe {
        if !SetWindowSubclass(hwnd, Some(paint), 1, width as usize).as_bool() {
            return Err(windows::core::Error::from_thread());
        }
        let mut rc = RECT::default();
        GetClientRect(hwnd, &mut rc)?;
        let r = rc.right / 18;
        let region = CreateRoundRectRgn(0, 0, rc.right + 1, rc.bottom + 1, r, r);
        if !region.is_invalid() && SetWindowRgn(hwnd, Some(region), false) == 0 {
            let _ = DeleteObject(region.into());
        }
    }
    let cap = if width == NOTICE_WIDTH { 38 } else { 44 };
    label(&form, CAP, title, [cap + 7, 0, width - 2 * cap - 20, cap])?;
    button(
        &form,
        ID_CANCEL,
        tr("Close"),
        [width - cap - 2, 1, cap - 1, cap - 2],
    )?;
    Ok(form)
}

fn label(form: &Form, id: u16, value: &str, area: [i32; 4]) -> Result<HWND> {
    form.control(
        w!("STATIC"),
        value,
        13, /* SS_OWNERDRAW */
        Default::default(),
        id,
        area,
    )
}

fn button(form: &Form, id: u16, value: &str, area: [i32; 4]) -> Result<HWND> {
    form.control(
        w!("BUTTON"),
        value,
        WS_TABSTOP.0 | BS_OWNERDRAW as u32,
        Default::default(),
        id,
        area,
    )
}

fn error_form() -> Result<Form> {
    let title = tr("Queqiao  ·  Remote help");
    let form = Form::create(title, NOTICE_WIDTH, 180, Kind::Consent)?;
    let form = frame(form, title, NOTICE_WIDTH)?;
    label(
        &form,
        ERROR_MESSAGE,
        tr("wrong help ID or code"),
        [14, 52, 382, 56],
    )?;
    finish_notice(form)
}

/// The invitation is already on the clipboard. Keep this notice owned by
/// the main window so it never floats over the chat where the person pastes.
pub(super) fn invitation_copied(owner: HWND) -> Result<Form> {
    let title = tr("Queqiao  ·  Remote help");
    let form = Form::create_owned(title, NOTICE_WIDTH, 180, Kind::ScreenNotice, Some(owner))?;
    let form = frame(form, title, NOTICE_WIDTH)?;
    label(&form, COPIED_MARK, "", [22, 58, 48, 48])?;
    label(
        &form,
        COPIED_TITLE,
        tr("Invitation copied"),
        [84, 52, 306, 32],
    )?;
    label(
        &form,
        COPIED_NOTE,
        tr("Paste it in a chat with someone you trust."),
        [84, 85, 308, 23],
    )?;
    finish_notice(form)
}

fn finish_notice(form: Form) -> Result<Form> {
    let ok = button(&form, ID_OK, tr("OK"), [284, 126, 108, 36])?;
    form.show();
    unsafe {
        let _ = SetFocus(Some(ok));
    }
    Ok(form)
}

pub(super) fn show_help_error(current: impl Fn() -> bool) {
    if !current() {
        return;
    }
    let Ok(form) = error_form() else {
        crate::show_error(tr("Queqiao  ·  Remote help"), tr("wrong help ID or code"));
        return;
    };
    while !matches!(form.next_command(250), Some(ID_OK | ID_CANCEL | CLOSED)) && current() {}
}

pub(super) fn open(request: &ConsentRequest) -> Result<(Form, HWND)> {
    let title = request.title();
    let form = Form::create(title, CONSENT_WIDTH, 304, Kind::Consent)?;
    let form = frame(form, title, CONSENT_WIDTH)?;
    let label = |id, value: &str, area| label(&form, id, value, area);
    label(
        TITLE,
        tr("Allow control of this computer?"),
        [22, 53, 442, 41],
    )?;
    label(DEVICE, &request.device, [99, 107, 350, 31])?;
    label(ACCOUNT, &request.identity(), [99, 138, 350, 24])?;
    label(
        NOTE,
        tr("They can see your screen and use your keyboard and mouse."),
        [22, 176, 441, 29],
    )?;
    let timer = label(TIMER, "", [48, 207, 410, 25])?;
    let deny = button(&form, ID_DENY, tr("Deny"), [22, 245, 213, 41])?;
    button(&form, ID_ALLOW, tr("Allow"), [249, 245, 213, 41])?;
    form.show();
    unsafe {
        let _ = SetFocus(Some(deny));
    }
    Ok((form, timer))
}
#[test]
#[ignore = "requires an isolated Windows test desktop"]
fn help_error_on_test_desktop() {
    use crate::forms::{pump, save_window_picture, text_of};
    let mut help = crate::HelpForm::new().unwrap();
    help.fill("123456789", "ABCDE234");
    for (msg, key, expected) in [
        (WM_COMMAND, ID_OK, ID_OK),
        (WM_COMMAND, ID_CANCEL, ID_CANCEL),
        (WM_KEYDOWN, 13, ID_CANCEL),
        (WM_KEYDOWN, 27, ID_CANCEL),
        (WM_CLOSE, 0, CLOSED),
    ] {
        let form = error_form().unwrap();
        pump(20);
        let ok = unsafe { GetDlgItem(Some(form.hwnd), i32::from(ID_OK)) }.unwrap();
        let message = unsafe { GetDlgItem(Some(form.hwnd), i32::from(ERROR_MESSAGE)) }.unwrap();
        assert_eq!(text_of(ok), tr("OK"));
        assert_eq!(text_of(message), tr("wrong help ID or code"));
        if expected == ID_OK
            && let Some(path) = std::env::var_os("QUEQIAO_TEST_UI_DIR")
        {
            save_window_picture(form.hwnd, &std::path::Path::new(&path).join("E1.bmp")).unwrap();
        }
        let hwnd = if msg == WM_KEYDOWN { ok } else { form.hwnd };
        unsafe { PostMessageW(Some(hwnd), msg, WPARAM(key.into()), LPARAM(0)).unwrap() };
        assert_eq!(form.next_command(150), Some(expected));
        drop(form);
        help.press_connect();
        assert!(
            matches!(help.next(100), Some(crate::HelpAction::Submit { help_id, code })
            if help_id == "123456789" && code == "ABCDE234")
        );
    }
}

/// Smooth circular mark at the monitor's actual pixel size.
fn copied_mark(side: u32) -> Option<tiny_skia::Pixmap> {
    use tiny_skia::{
        Color, FillRule, LineCap, LineJoin, Paint, PathBuilder, Pixmap, Stroke, Transform,
    };

    let mut picture = Pixmap::new(side, side)?;
    picture.fill(Color::WHITE);
    let scale = Transform::from_scale(side as f32 / 48., side as f32 / 48.);
    let mut paint = Paint::default();
    for (radius, color) in [(24., [226, 246, 238]), (16., [21, 151, 109])] {
        let [r, g, b] = color;
        paint.set_color_rgba8(r, g, b, 255);
        let disc = PathBuilder::from_circle(24., 24., radius)?;
        picture.fill_path(&disc, &paint, FillRule::Winding, scale, None);
    }
    let mut check = PathBuilder::new();
    check.move_to(17., 24.);
    check.line_to(22., 29.);
    check.line_to(31.5, 19.);
    paint.set_color(Color::WHITE);
    let stroke = Stroke {
        width: 3.,
        line_cap: LineCap::Round,
        line_join: LineJoin::Round,
        ..Stroke::default()
    };
    picture.stroke_path(&check.finish()?, &paint, &stroke, scale, None);
    Some(picture)
}

unsafe extern "system" fn paint(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    _: usize,
    width: usize,
) -> LRESULT {
    let mut client = RECT::default();
    unsafe {
        let _ = GetClientRect(hwnd, &mut client);
    }
    let compact = width == NOTICE_WIDTH as usize;
    let scale = client.right.max(1) as f64 / width as f64;
    let p = |n| px(n, scale);
    let area = |x, y, w, h| rect(p(x), p(y), p(w), p(h));
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT | WM_PRINTCLIENT => unsafe {
            let mut ps = PAINTSTRUCT::default();
            let dc = if msg == WM_PRINTCLIENT {
                HDC(wp.0 as *mut _)
            } else {
                BeginPaint(hwnd, &mut ps)
            };
            // The popup has no system frame. Follow the same arc as SetWindowRgn,
            // including a device-pixel stroke on white desktops.
            let edge = p(1).max(1);
            fill(dc, 0, 0, client.right, client.bottom, 0x66799D);
            let body = rect(
                edge,
                edge,
                client.right - 2 * edge,
                client.bottom - 2 * edge,
            );
            fill_round(dc, &body, (client.right / 18 - 2 * edge).max(1), WHITE);
            let (cap, side) = if compact { (38, 23) } else { (44, 28) };
            fill(dc, 0, 0, client.right, p(cap), INK);
            let icon = crate::icon::app_icon(p(side));
            let _ = DrawIconEx(
                dc,
                p(15),
                p((cap - side) / 2),
                icon,
                p(side),
                p(side),
                0,
                None,
                DI_NORMAL,
            );
            let _ = DestroyIcon(icon);
            if !compact {
                let card = 0xE9EFF9;
                fill_round(dc, &area(22, 99, 440, 71), p(14), card);
                let blue = 0x30477E;
                fill_round(dc, &area(40, 121, 33, 22), p(5), blue);
                fill_round(dc, &area(42, 123, 29, 18), p(3), card);
                fill(dc, p(55), p(142), p(3), p(5), blue);
                fill(dc, p(48), p(146), p(17), p(2), blue);
                fill(dc, p(84), p(115), 1, p(39), 0xCBD4E5);
                fill_round(dc, &area(23, 211, 17, 17), p(17), 0x59637D);
                fill_round(dc, &area(25, 213, 13, 13), p(13), WHITE);
                fill(dc, p(31), p(215), p(1).max(1), p(5), INK);
                fill(dc, p(31), p(219), p(4), p(1).max(1), INK);
            }
            if msg == WM_PAINT {
                let _ = EndPaint(hwnd, &ps);
            }
            LRESULT(0)
        },
        WM_DRAWITEM if lp.0 != 0 => unsafe {
            let item = &*(lp.0 as *const DRAWITEMSTRUCT);
            let id = item.CtlID as u16;
            let dc = item.hDC;
            let mut box_ = item.rcItem;
            let mut value = crate::forms::text_of(item.hwndItem);
            let (mut size, weight, color, bg) = match id {
                CAP => (if compact { 15 } else { 16 }, 600, WHITE, INK),
                ERROR_MESSAGE | COPIED_TITLE => (21, 700, INK, WHITE),
                COPIED_NOTE => (14, 400, 0x4D5C79, WHITE),
                TITLE => (23, 700, INK, WHITE),
                DEVICE => (21, 600, INK, 0xE9EFF9),
                ACCOUNT => (14, 400, 0x3B4660, 0xE9EFF9),
                NOTE => (14, 400, 0x303A51, WHITE),
                TIMER => (14, 500, 0x745318, WHITE),
                ID_CANCEL => {
                    value = "×".into();
                    (23, 400, WHITE, INK)
                }
                _ => (17, 600, INK, WHITE),
            };
            fill(dc, 0, 0, box_.right, box_.bottom, bg);
            if id == COPIED_MARK {
                if let Some(mark) = copied_mark(box_.right.max(1) as u32) {
                    crate::overlay::draw_pixmap(dc, mark);
                }
                return LRESULT(1);
            }
            if matches!(id, ID_DENY | ID_ALLOW | ID_OK) {
                let pressed = item.itemState.0 & ODS_SELECTED.0 != 0;
                let focused = item.itemState.0 & ODS_FOCUS.0 != 0;
                let border = if focused { 0x2B4FAD } else { 0x64779F };
                let color = match (id, pressed) {
                    (ID_DENY, _) => border,
                    (_, true) => 0xD7A747,
                    _ => 0xE4B75B,
                };
                fill_round(dc, &box_, p(14), color);
                if id == ID_DENY {
                    let edge = p(if focused { 2 } else { 1 }).max(1);
                    let _ = InflateRect(&mut box_, -edge, -edge);
                    fill_round(dc, &box_, p(11), if pressed { 0xE4EDFF } else { WHITE });
                } else if focused && id != ID_OK {
                    let mut focus = box_;
                    let _ = InflateRect(&mut focus, -p(5), -p(5));
                    let _ = DrawFocusRect(dc, &focus);
                }
            }
            let align = if matches!(id, ID_DENY | ID_ALLOW | ID_CANCEL | ID_OK) {
                DT_CENTER
            } else {
                DT_LEFT
            };
            loop {
                let face = crate::main_window::font(size, weight, w!("Microsoft YaHei UI"), scale);
                let message_width = text_width(dc, &value, face);
                let inset = if id == ERROR_MESSAGE { p(44) } else { 0 };
                let fits = size <= 12 || message_width + inset <= box_.right - box_.left;
                if fits {
                    if id == ERROR_MESSAGE {
                        let x = (box_.right - message_width - inset).max(0) / 2;
                        let y = (box_.bottom - p(30)) / 2;
                        let badge = rect(x, y, p(30), p(30));
                        fill_round(dc, &badge, p(30), 0xEF7D67);
                        // Geometric centre stays fixed across fonts and DPI settings.
                        let pen = CreatePen(PS_SOLID, p(3), crate::overlay::colorref(WHITE));
                        let prev = SelectObject(dc, pen.into());
                        for (a, b) in [(10, 20), (20, 10)] {
                            let _ = MoveToEx(dc, x + p(10), y + p(a), None);
                            let _ = LineTo(dc, x + p(20), y + p(b));
                        }
                        SelectObject(dc, prev);
                        let _ = DeleteObject(pen.into());
                        box_.left = x + inset;
                    }
                    text(dc, &value, box_, face, color, align.0);
                }
                let _ = DeleteObject(face.into());
                if fits {
                    break;
                }
                size -= 1;
            }
            LRESULT(1)
        },
        _ => unsafe { DefSubclassProc(hwnd, msg, wp, lp) },
    }
}
