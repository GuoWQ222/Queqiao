//! What the display crate gives on macOS, with the API of the Linux and Windows modules:
//! - the program's threads (main_loop.rs): AppKit's event loop on the first thread, the program on a worker, and work
//!   posted to the first thread ([`run_main_loop`], [`on_main`], [`on_main_sync`]);
//! - the viewer's session window (window.rs: an NSWindow per session, its input as [`crate::WindowEvent`]s; keys
//!   through queqiao_input's macOS key-code table and the keyboard options of crate::mac_keys; system shortcuts
//!   through an event tap, event_tap.rs), its pictures (present.rs: Metal, with the CPU into a Core Animation layer
//!   as the fallback), that PC's pointer shape (cursor.rs) and the session bar (overlay.rs);
//! - Queqiao's own windows, shared with Linux (crate::desktop: egui), on the main thread here; the menu bar's status
//!   item with the tray menu (status_item.rs), notices, file choosers and Finder (forms.rs), the system permissions
//!   Queqiao needs (permissions.rs), and the drawing over the screen in help sessions (annotation.rs).

pub(crate) mod annotation;
pub(crate) mod app_events;
/// The control center as a native menu, its groups cascading.
mod control_menu;
mod cursor;
mod event_tap;
mod forms;
pub(crate) mod main_loop;
mod metal;
mod overlay;
pub(crate) mod permissions;
mod present;
pub use present::{PresentGeometry, PresenterTarget};
mod privacy;
mod status_item;
mod window;

pub use crate::desktop::banner::{ConsentPrompt, SessionBanner};
pub use crate::desktop::dialogs::{ask_secret, ask_text, confirm_take_over, show_error, show_info};
pub use crate::desktop::file_window::FileWindow;
pub use crate::desktop::lists::{
    DeviceList, HelpForm, PICK_CLOSED, PasswordAction, PasswordForm, PickList,
};
pub use crate::desktop::login::LoginForm;
pub use crate::desktop::presence::{Presence, show_running_main};
pub use crate::desktop::{Error, Hwnd, Rect, Result, confirm, fit};
pub use cursor::RemoteCursor;
pub(crate) use forms::notify;
pub use forms::{
    owner_from_raw, pick_files, popup_menu, save_screen_picture, save_window_picture,
    show_in_folder,
};
pub use main_loop::{on_main, on_main_sync, run_main_loop};
pub use overlay::SessionOverlay;
pub use present::Presenter;
pub use privacy::PrivacyScreen;
pub(crate) use status_item::StatusIcon;
pub use window::Window;

/// Puts the session banner (the GUI's borderless window of `size` points, drawn on this, the main thread) above
/// every other window, the privacy screen's included, on every space and over full-screen programs. egui cannot name
/// a window level of its own, so the banner is found among the program's windows by its look.
pub(crate) fn lift_banner(size: [f32; 2]) {
    use objc2_app_kit::{NSApplication, NSWindowCollectionBehavior, NSWindowStyleMask};
    let Some(mtm) = objc2::MainThreadMarker::new() else {
        return;
    };
    let level = PrivacyScreen::banner_level();
    for window in NSApplication::sharedApplication(mtm).windows() {
        let frame = window.frame().size;
        let banner = !window.styleMask().contains(NSWindowStyleMask::Titled)
            && (frame.width - f64::from(size[0])).abs() < 1.0
            && (frame.height - f64::from(size[1])).abs() < 1.0;
        if banner && window.level() != level {
            window.setLevel(level);
            window.setCollectionBehavior(
                NSWindowCollectionBehavior::CanJoinAllSpaces
                    | NSWindowCollectionBehavior::FullScreenAuxiliary
                    | NSWindowCollectionBehavior::Stationary,
            );
            window.orderFrontRegardless();
        }
    }
}

/// The main screen's width in points (the GUI's units), for placing the banner. CoreGraphics answers on any thread.
pub(crate) fn screen_width() -> Option<f32> {
    let bounds = objc2_core_graphics::CGDisplayBounds(objc2_core_graphics::CGMainDisplayID());
    (bounds.size.width > 0.0).then_some(bounds.size.width as f32)
}
