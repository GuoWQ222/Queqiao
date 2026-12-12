//! What the viewer shows: a plain Win32 [`Window`] (which also collects the mouse and keyboard input
//! to send) and a [`Presenter`] that puts decoded NV12 pictures into it through a D3D11 swap chain (GPU
//! video processor, or the CPU on devices without one). Linux and macOS have the same API (crate::linux,
//! crate::mac), their own windows drawn by one shared egui code (crate::desktop).
//!
//! macOS: AppKit runs only on the program's first thread, so the programs' `main()` calls [`run_main_loop`] with the
//! program itself, which then runs on a worker while the first thread runs the event loop (crate::mac::main_loop).

/// Drawing on the controlled PC's screen (the viewer's pen strokes over it).
#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
mod annotation;
#[cfg(windows)]
mod control_center;
#[cfg(windows)]
mod cursor;
/// Queqiao's own windows drawn with egui, shared by Linux and macOS.
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod desktop;
#[cfg(windows)]
mod file_window;
#[cfg(windows)]
mod forms;
#[cfg(windows)]
mod icon;
#[cfg(target_os = "linux")]
mod linux;
/// What each system's part of the shared windows comes from (the tray icon, notices, the screen's size).
#[cfg(target_os = "linux")]
use linux as platform;
#[cfg(target_os = "macos")]
mod mac;
#[cfg(target_os = "macos")]
use mac as platform;
#[cfg(windows)]
mod login_window;
/// A Mac's keyboard options on the keys a session sends (pure: tested on every system).
#[cfg(any(target_os = "macos", test))]
mod mac_keys;
/// The main window's painting, on every platform.
mod main_art;
#[cfg(windows)]
mod main_window;
mod model;
#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
mod mapping;
#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
mod device_tools;
#[cfg(windows)]
mod mapping_window;
#[cfg(windows)]
mod overlay;
mod panel;
mod relay_picker;
pub use relay_picker::RelayMenu;
mod consent;
pub use consent::ConsentRequest;

/// A single error on a rejected invitation, separate from approval or network failures.
#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
pub fn show_help_error() {
    #[cfg(windows)]
    show_help_error_while(|| true);
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    desktop::dialogs::show_help_error();
}
/// An older viewer's error is retired when the main window submits a new invitation.
#[cfg(windows)]
pub fn show_help_error_while(current: impl Fn() -> bool) {
    consent_win::show_help_error(current);
}
#[cfg(windows)]
mod consent_win;
#[cfg(windows)]
mod presence;
#[cfg(windows)]
mod present;
#[cfg(windows)]
mod privacy;
/// That PC's pointer shape as premultiplied ARGB, for Linux's and macOS's cursors.
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod remote_cursor;
/// The scroll bars of a session window whose picture is at its own size and larger than the window.
#[cfg(windows)]
mod scroll_bars;
/// The session window's bar, card and tip on Linux and macOS: what they show and how they behave.
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod session_bar;
mod settings;
#[cfg(windows)]
mod setup_wizard;
#[cfg(windows)]
mod shortcuts;
#[cfg(windows)]
mod title_bar;
#[cfg(windows)]
mod toast;
mod tray;
/// The update window's picture and words, on every platform.
mod update_art;
#[cfg(windows)]
mod update_window;
/// Where the picture lies in its window: fitted, or at its own size and scrolled (pure: tested on every system).
mod view;
#[cfg(windows)]
mod window;
mod yuv;

#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
pub use annotation::{BannerPlace, DrawingArea, DrawingOverlay, POINTS_A_SECOND, STROKES_A_SECOND};
#[cfg(windows)]
pub use cursor::RemoteCursor;
#[cfg(windows)]
pub use file_window::{FileWindow, show_in_folder};
#[cfg(windows)]
mod screen_notice;
#[cfg(windows)]
pub use screen_notice::ScreenNotice;
#[cfg(windows)]
pub use forms::{
    DeviceList, HelpForm, PICK_CLOSED, PasswordAction, PasswordForm, PickList, ask_secret,
    ask_text, confirm, confirm_take_over, copy_text, owner_from_raw, pick_files, popup_menu,
    save_screen_picture, save_window_picture, show_error, show_info,
};
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub use desktop::mapping::MappingWindow;
#[cfg(windows)]
pub use mapping_window::MappingWindow;
#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
pub use mapping::{MappingAction, MappingDraft, MappingRow};
#[cfg(windows)]
pub use icon::app_icon;
#[cfg(target_os = "linux")]
pub use linux::{
    ConsentPrompt, DeviceList, Error, FileWindow, HelpForm, Hwnd, LoginForm, PICK_CLOSED,
    PasswordAction, PasswordForm, PickList, Presence, Presenter, PrivacyScreen, Rect, RemoteCursor,
    SessionBanner, SessionOverlay, Window, ask_secret, ask_text, confirm, confirm_take_over,
    end_windows, fit, owner_from_raw, pick_files, popup_menu, save_screen_picture,
    save_window_picture, show_error, show_in_folder, show_info, show_running_main,
};
#[cfg(windows)]
pub use login_window::LoginForm;
#[cfg(target_os = "macos")]
pub use mac::{
    ConsentPrompt, DeviceList, Error, FileWindow, HelpForm, Hwnd, LoginForm, PICK_CLOSED,
    PasswordAction, PasswordForm, PickList, Presence, Presenter, PrivacyScreen, Rect, RemoteCursor,
    SessionBanner, SessionOverlay, Window, ask_secret, ask_text, confirm, confirm_take_over, fit,
    on_main, on_main_sync, owner_from_raw, pick_files, popup_menu, run_main_loop,
    save_screen_picture, save_window_picture, show_error, show_in_folder, show_info,
    show_running_main,
};
pub use model::{
    AccountState, BAR_END, BAR_MORE, BarButton, ButtonLook, ConnectionRow, DeviceRow, Figures,
    FileItem, FileKind, FilePane, FileWindowEvent, HelpAction, HelpMode, JobCommand, JobRow,
    JobRowState, ListAction, LoginAction, LoginFields, MainDevice, Notice, NoticeKind, Page,
    PasswordCheck, PresenceEvent, ScreenAction, ScreenTab, TabKind, TransferRow, WindowEvent,
    controlled_banner, missing_login_field, normalize_code, sign_up_problem, size_text,
    take_over_question,
};
#[cfg(windows)]
pub use overlay::SessionOverlay;
pub use panel::{Mark, PanelIcon, PanelItem};
#[cfg(windows)]
pub use presence::{Presence, SessionBanner, let_come_forward, show_running_main};
#[cfg(windows)]
pub use present::{Presenter, fit};
#[cfg(windows)]
pub use privacy::PrivacyScreen;
#[cfg(windows)]
pub use setup_wizard::{SetupWizard, WizardAction, WizardPage, WizardSetup};
#[cfg(windows)]
pub use toast::show_alone as show_notification;
pub use tray::{TEST_MENU_LOGIN, TEST_MENU_TERMINAL, TEST_MENU_UPDATE_CHECK};
pub use update_art::{UpdateAction, UpdateStage, UpdateView};

/// Tests: pictures of the update window in each of its stages (made-up figures), saved in `folder` as <name>.bmp; the
/// names.
#[doc(hidden)]
pub fn save_update_pictures(folder: &std::path::Path) -> std::io::Result<Vec<&'static str>> {
    let samples = update_art::samples();
    #[cfg(windows)]
    update_window::save_pictures(&samples, folder)?;
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    desktop::update::save_pictures(&samples, folder)?;
    Ok(samples.iter().map(|(name, _)| *name).collect())
}
/// Tests: pictures of the main window's Devices page for made-up accounts (main_art.rs) saved in `folder` as
/// <name>.bmp; their names.
#[doc(hidden)]
pub fn save_main_samples(folder: &std::path::Path) -> std::io::Result<Vec<&'static str>> {
    #[cfg(windows)]
    return main_window::save_samples(folder);
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    return desktop::main_view::save_samples(folder);
    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    {
        let _ = folder;
        Err(std::io::Error::other("no main window on this system"))
    }
}
/// Tests: the main window's frame without Windows' title bar (Windows; elsewhere the system's own title bar stays):
/// what is wrong, one line each.
#[doc(hidden)]
pub fn check_main_frame() -> std::io::Result<Vec<String>> {
    #[cfg(windows)]
    return main_window::check_frame();
    #[cfg(not(windows))]
    Ok(Vec::new())
}
/// Tests, with the user's word only (real mouse input on the PC's screen): the main window's own title bar used
/// with the mouse (main_window.rs `live_frame_test`): one line per step, PASS or FAIL; pictures in `folder`.
#[cfg(windows)]
#[doc(hidden)]
pub fn live_main_frame_test(folder: &std::path::Path) -> std::io::Result<Vec<String>> {
    main_window::live_frame_test(folder)
}
pub use view::{
    Axis, BarPress, PictureScale, Placement, SCROLL_BAR_INSET, SCROLL_BAR_THICKNESS,
    SCROLL_BAR_THUMB, SCROLL_BAR_THUMB_DRAGGED, SCROLL_BAR_THUMB_HOVER, SCROLL_BAR_TRACK,
    SCROLL_BAR_WHEEL_STEP, ScrollBar, ScrollBars, Span, fit_span, place, scroll_bars, scroll_range,
};
#[cfg(windows)]
pub use window::Window;
pub use yuv::{Layout, nv12_to_bgra, picture_to_bgra, picture_to_bgra_placed};

#[cfg(target_os = "linux")]
pub use linux::{PresentGeometry, PresenterTarget};
#[cfg(target_os = "macos")]
pub use mac::{PresentGeometry, PresenterTarget};
