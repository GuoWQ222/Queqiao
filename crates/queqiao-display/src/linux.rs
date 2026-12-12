//! What the display crate gives on Linux (docs/LINUX.md), with the API of Windows' modules:
//! - the viewer's session window (window.rs, present.rs, cursor.rs): X11 through x11rb (on Wayland desktops through
//!   XWayland), a connection and window per session thread as on Windows, which a single toolkit event loop would not
//!   allow;
//! - Queqiao's own windows, shared with macOS (crate::desktop: egui on one GUI thread): the main window and the tray's
//!   menu (presence.rs), the session banner and consent prompt (banner.rs), dialogs (dialogs.rs); here the tray icon
//!   itself (status_icon.rs) and the desktop's notices;
//! - what is not on Linux yet (the privacy screen) is refused with a message.

/// Drawing on the controlled PC's screen: its X11 window (crate::annotation has the rest).
pub(crate) mod annotation;
mod cursor;
mod forms;
mod gl;
mod overlay;
mod present;
pub use present::{PresentGeometry, PresenterTarget};
mod status_icon;
mod title_bar;
mod window;

pub use crate::desktop::banner::{ConsentPrompt, SessionBanner};
pub use crate::desktop::dialogs::{ask_secret, ask_text, confirm_take_over, show_error, show_info};
pub use crate::desktop::file_window::FileWindow;
pub use crate::desktop::gui::end as end_windows;
pub use crate::desktop::lists::{
    DeviceList, HelpForm, PICK_CLOSED, PasswordAction, PasswordForm, PickList,
};
pub use crate::desktop::login::LoginForm;
pub use crate::desktop::presence::{Presence, show_running_main};
pub use crate::desktop::{Error, Result, confirm, fit};
pub use cursor::RemoteCursor;
pub use forms::{owner_from_raw, pick_files, popup_menu, save_screen_picture, save_window_picture};
pub use overlay::SessionOverlay;
pub use present::Presenter;
pub(crate) use status_icon::StatusIcon;
pub use window::{Hwnd, Rect, Window};

fn x11_error(error: impl std::fmt::Display) -> Error {
    Error::from(format!("X11: {error}"))
}

/// The width of the screen the windows open on (X11's root window), in the GUI's points (X11 draws Queqiao's windows
/// at 100 %): for placing the banner.
pub(crate) fn screen_width() -> Option<f32> {
    use x11rb::connection::Connection;
    let (connection, screen) = x11rb::connect(None).ok()?;
    Some(f32::from(connection.setup().roots[screen].width_in_pixels))
}

/// A notice from the desktop (org.freedesktop.Notifications, through notify-send where it is there), with Queqiao's
/// name and icon and the heading as its summary; an account notice is critical (GNOME keeps it until dismissed and
/// shows it in Do not disturb too). False when none could be shown.
pub(crate) fn notify(notice: &crate::model::Notice) -> bool {
    let summary = if notice.title.is_empty() {
        queqiao_core::text::tr("Queqiao")
    } else {
        notice.title.as_str()
    };
    let urgency = if notice.kind == crate::model::NoticeKind::Account {
        "--urgency=critical"
    } else {
        "--urgency=normal"
    };
    std::process::Command::new("notify-send")
        .arg(format!("--app-name={}", queqiao_core::text::tr("Queqiao")))
        .args([
            "--icon=queqiao",
            "--hint=string:desktop-entry:queqiao",
            urgency,
            "--",
        ])
        .arg(markup_text(summary))
        .arg(markup_text(&notice.text))
        .stdin(std::process::Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

/// Text as the notification servers take it: the body may be read as markup, so a device name with `<` or `&` is
/// shown as typed.
fn markup_text(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// Opens the file manager at the folder of `path` (a file or folder that arrived, or one sent).
pub fn show_in_folder(path: &std::path::Path) {
    let _ = std::process::Command::new("xdg-open")
        .arg(crate::desktop::file_window::folder_of(path))
        .spawn();
}

/// The privacy screen on Linux: not yet (an X11 window over the screen would be captured too; docs/LINUX.md).
pub struct PrivacyScreen {
    never: std::convert::Infallible,
}

impl PrivacyScreen {
    pub fn show(_text: &str, _area: Option<Rect>, _color: u32) -> Result<PrivacyScreen> {
        Err(Error::from(
            "the privacy screen: not on Linux yet (docs/LINUX.md step 5)",
        ))
    }

    pub fn hwnd(&self) -> Hwnd {
        match self.never {}
    }

    pub fn set_excluded(&self, _excluded: bool) -> Result<()> {
        match self.never {}
    }
}
