//! Notices as Windows notifications of Queqiao's own (toasts; the user, 2026-12-03: "security notices go back to
//! window, linux, android system's notification ... You can redesign the UI for them to make it more pretty"):
//! Queqiao's name and logo at the top, the heading in bold, then the text; an account notice (a new device, a device's
//! new key) has the buttons "Change password" and "It was me". A click opens the main window; "Change password"
//! starts the change as Settings does. Shown under Queqiao's own app ID, registered for this user as programs without
//! an app package do (HKCU\Software\Classes\AppUserModelId: its name and logo, so Windows' notification settings list
//! Queqiao and the person can let it through Do not disturb there). The tray icon's balloon remains for when this
//! fails (presence.rs).

use std::cell::RefCell;
use std::collections::VecDeque;
use std::ffi::c_void;
use std::path::PathBuf;

use queqiao_core::text::tr;
use windows::Data::Xml::Dom::XmlDocument;
use windows::Foundation::TypedEventHandler;
use windows::UI::Notifications::{
    ToastActivatedEventArgs, ToastNotification, ToastNotificationManager,
};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_SZ, RegCloseKey,
    RegCreateKeyExW, RegSetValueExW,
};
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_APP};
use windows::core::{HSTRING, IInspectable, Interface, PCWSTR};

use crate::model::{Notice, NoticeKind};

/// Queqiao's app ID for its notifications.
const APP_ID: &str = "Queqiao.Notices";
/// To the tray window, from a click on a notification: `wparam` says which (NOTICE_OPEN, NOTICE_PASSWORD).
pub(crate) const NOTICE_ACTION: u32 = WM_APP + 2;
pub(crate) const NOTICE_OPEN: usize = 1;
pub(crate) const NOTICE_PASSWORD: usize = 2;
/// The most notifications kept (for their clicks); older ones are in the notification center without them.
const KEPT: usize = 20;
/// The logo: the program icon's largest picture (queqiao.ico keeps each size as a PNG).
static ICON: &[u8] = include_bytes!("../../../assets/queqiao.ico");

thread_local! {
    /// The notifications shown lately, kept so a click on one still reaches this program.
    static SHOWN: RefCell<VecDeque<ToastNotification>> = const { RefCell::new(VecDeque::new()) };
    /// The logo's file, once the app ID is registered in this run.
    static LOGO: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// Shows `notice`; what the person clicks comes to `tray` as NOTICE_ACTION.
pub(crate) fn show(notice: &Notice, tray: HWND) -> Result<(), String> {
    let logo = registered()?;
    toast(notice, &logo, tray).map_err(|e| e.message())
}

/// Shows `notice` with no tray behind it (tests, notice_probe: a click reaches nothing).
pub fn show_alone(notice: &Notice) -> Result<(), String> {
    show(notice, HWND::default())
}

fn toast(notice: &Notice, logo: &str, tray: HWND) -> windows::core::Result<()> {
    // WinRT on this thread: the UI thread has COM already (its file dialogs), which leaves this a no-op.
    let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    let document = XmlDocument::new()?;
    document.LoadXml(&HSTRING::from(content(notice, logo)))?;
    let toast = ToastNotification::CreateToastNotification(&document)?;
    let tray = tray.0 as isize;
    let clicked = TypedEventHandler::<ToastNotification, IInspectable>::new(move |_, args| {
        let what = args
            .ok()?
            .cast::<ToastActivatedEventArgs>()?
            .Arguments()?
            .to_string();
        // "It was me" only closes it; with no tray (tests) nothing goes anywhere.
        if tray == 0 || what == "dismiss" {
            return Ok(());
        }
        let action = if what == "password" {
            NOTICE_PASSWORD
        } else {
            NOTICE_OPEN
        };
        unsafe {
            PostMessageW(
                Some(HWND(tray as *mut c_void)),
                NOTICE_ACTION,
                WPARAM(action),
                LPARAM(0),
            )
        }
    });
    toast.Activated(&clicked)?;
    ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(APP_ID))?.Show(&toast)?;
    SHOWN.with_borrow_mut(|shown| {
        shown.push_back(toast);
        while shown.len() > KEPT {
            shown.pop_front();
        }
    });
    Ok(())
}

/// The notification's content (Windows' toast schema); every text escaped.
fn content(notice: &Notice, logo: &str) -> String {
    let title = if notice.title.is_empty() {
        String::new()
    } else {
        format!("<text>{}</text>", escape(&notice.title))
    };
    let actions = if notice.kind == NoticeKind::Account {
        format!(
            r#"<actions><action content="{}" arguments="password"/><action content="{}" arguments="dismiss"/></actions>"#,
            escape(tr("Change password")),
            escape(tr("It was me")),
        )
    } else {
        String::new()
    };
    format!(
        r#"<toast launch="open"><visual><binding template="ToastGeneric"><image placement="appLogoOverride" src="{}"/>{title}<text>{}</text></binding></visual>{actions}</toast>"#,
        escape(logo),
        escape(&notice.text),
    )
}

fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            // Control characters are not allowed in XML (a device name could carry one).
            c if c.is_control() && c != '\n' => out.push(' '),
            c => out.push(c),
        }
    }
    out
}

/// Queqiao's app ID registered for this user (once a run), with its name in the person's language and its logo; the
/// logo's file.
fn registered() -> Result<String, String> {
    if let Some(logo) = LOGO.with_borrow(Clone::clone) {
        return Ok(logo);
    }
    let folder = std::env::var_os("LOCALAPPDATA")
        .or_else(|| std::env::var_os("APPDATA"))
        .map(PathBuf::from)
        .ok_or("no folder for the notifications' logo")?
        .join("Queqiao");
    let path = folder.join("notice-logo.png");
    let png = logo_png().ok_or("no logo in the program's icon")?;
    if std::fs::read(&path).ok().as_deref() != Some(png) {
        std::fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
        std::fs::write(&path, png).map_err(|e| e.to_string())?;
    }
    let logo = path.to_string_lossy().into_owned();
    let key = format!(r"Software\Classes\AppUserModelId\{APP_ID}");
    write(&key, "DisplayName", tr("Queqiao"))?;
    write(&key, "IconUri", &logo)?;
    LOGO.set(Some(logo.clone()));
    Ok(logo)
}

/// The largest PNG picture in queqiao.ico.
fn logo_png() -> Option<&'static [u8]> {
    let count = usize::from(u16::from_le_bytes([*ICON.get(4)?, *ICON.get(5)?]));
    (0..count)
        .filter_map(|index| {
            let entry = ICON.get(6 + 16 * index..6 + 16 * index + 16)?;
            let width = if entry[0] == 0 {
                256
            } else {
                u32::from(entry[0])
            };
            let size = u32::from_le_bytes(entry[8..12].try_into().ok()?) as usize;
            let offset = u32::from_le_bytes(entry[12..16].try_into().ok()?) as usize;
            let data = ICON.get(offset..offset.checked_add(size)?)?;
            data.starts_with(b"\x89PNG").then_some((width, data))
        })
        .max_by_key(|(width, _)| *width)
        .map(|(_, data)| data)
}

fn write(key: &str, value: &str, data: &str) -> Result<(), String> {
    let wide = |text: &str| -> Vec<u16> { text.encode_utf16().chain(Some(0)).collect() };
    let (key, value, data) = (wide(key), wide(value), wide(data));
    let mut handle = HKEY::default();
    unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(key.as_ptr()),
            None,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_SET_VALUE,
            None,
            &mut handle,
            None,
        )
    }
    .ok()
    .map_err(|e| e.message())?;
    let bytes = unsafe { std::slice::from_raw_parts(data.as_ptr().cast::<u8>(), data.len() * 2) };
    let result =
        unsafe { RegSetValueExW(handle, PCWSTR(value.as_ptr()), None, REG_SZ, Some(bytes)) };
    let _ = unsafe { RegCloseKey(handle) };
    result.ok().map_err(|e| e.message())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_logo_is_a_png_and_texts_are_escaped() {
        assert!(logo_png().is_some_and(|png| png.len() > 10_000));
        let notice = Notice::account("New <device>", "A & B \"x\" 'y'\u{7}");
        let xml = content(&notice, r"C:\Users\a\notice-logo.png");
        assert!(xml.contains("<text>New &lt;device&gt;</text>"));
        assert!(xml.contains("<text>A &amp; B &quot;x&quot; &apos;y&apos; </text>"));
        assert!(xml.contains(r#"arguments="password""#));
        assert!(!content(&Notice::plain("hi"), "logo").contains("<actions>"));
    }
}
