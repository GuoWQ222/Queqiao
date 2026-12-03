//! The forms a viewer's session opens on macOS (Windows: forms.rs; the dialogs are the shared egui ones): the file
//! chooser (NSOpenPanel, without blocking the main thread), the menu, Finder at a file, the notification for the
//! agent, and pictures of windows for the tests.

use std::path::{Path, PathBuf};
use std::sync::mpsc;

use objc2::rc::Retained;
use objc2_app_kit::{NSModalResponseOK, NSOpenPanel, NSWorkspace};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGBitmapContextGetData, CGColorSpace, CGContext, CGImage,
    CGImageAlphaInfo, CGWindowImageOption, CGWindowListOption,
};
use objc2_foundation::{NSArray, NSString, NSURL};

use super::Hwnd;
use super::main_loop::on_main;
use crate::desktop::gui::{GUI_WINDOW, bitmap_file, save_picture_of};

/// The window a dialog belongs to, from its number as it was sent to another thread.
pub fn owner_from_raw(raw: isize) -> Hwnd {
    Hwnd(raw as usize)
}

/// Files (or folders) chosen to send: macOS's file chooser. None chosen when cancelled. The chooser is not modal to
/// the program: the session and the GUI go on while it is open; only this call waits.
pub fn pick_files(_owner: Option<Hwnd>, title: &str) -> Vec<PathBuf> {
    let (sender, chosen) = mpsc::channel::<Vec<PathBuf>>();
    let title = title.to_string();
    let posted = on_main(move |mtm| {
        let panel = NSOpenPanel::openPanel(mtm);
        panel.setCanChooseFiles(true);
        panel.setCanChooseDirectories(true);
        panel.setAllowsMultipleSelection(true);
        panel.setMessage(Some(&NSString::from_str(&title)));
        let answered = panel.clone();
        let done = block2::RcBlock::new(move |response: isize| {
            let paths = if response == NSModalResponseOK {
                answered
                    .URLs()
                    .iter()
                    .filter_map(|url| url.path())
                    .map(|path| PathBuf::from(path.to_string()))
                    .collect()
            } else {
                Vec::new()
            };
            let _ = sender.send(paths);
        });
        panel.beginWithCompletionHandler(&done);
        // Over the other windows: an accessory program's panel would otherwise open behind them.
        panel.makeKeyAndOrderFront(None);
    });
    if posted.is_err() {
        return Vec::new();
    }
    chosen.recv().unwrap_or_default()
}

/// A menu (Windows: at the pointer, owned by `owner`): the chosen item's id.
pub fn popup_menu(_owner: Hwnd, items: &[(u16, &str, bool)]) -> Option<u16> {
    crate::desktop::dialogs::menu(queqiao_core::text::tr("Queqiao"), items)
}

/// Finder at `path`: a folder opened, a file shown selected in its folder.
pub fn show_in_folder(path: &Path) {
    let folder = path.is_dir();
    let path = path.to_string_lossy().into_owned();
    let _ = on_main(move |_mtm| {
        let url: Retained<NSURL> = NSURL::fileURLWithPath(&NSString::from_str(&path));
        let workspace = NSWorkspace::sharedWorkspace();
        if folder {
            workspace.openURL(&url);
        } else {
            workspace.activateFileViewerSelectingURLs(&NSArray::from_retained_slice(&[url]));
        }
    });
}

/// A notice in macOS's notification center (Script Editor's notifications: a program outside an app bundle has none
/// of its own): Queqiao's name, the heading under it, then the text; false when it could not be shown. The texts go
/// as arguments, never as script.
pub(crate) fn notify(notice: &crate::model::Notice) -> bool {
    std::process::Command::new("/usr/bin/osascript")
        .args([
            "-e",
            "on run argv",
            "-e",
            "display notification (item 2 of argv) with title (item 1 of argv) subtitle (item 3 of argv)",
            "-e",
            "end run",
            queqiao_core::text::tr("Queqiao"),
            notice.text.as_str(),
            notice.title.as_str(),
        ])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

/// The window's picture (Windows: without what lies on top; here the window's own contents either way).
pub fn save_window_picture(window: Hwnd, path: &Path) -> std::io::Result<()> {
    save_screen_picture(window, path)
}

/// The picture of one of Queqiao's windows as a bitmap file (32-bit, bottom-up): an egui window as egui draws it, a
/// session window as the window server has it (its own windows need no Screen Recording permission).
pub fn save_screen_picture(window: Hwnd, path: &Path) -> std::io::Result<()> {
    if window.0 & GUI_WINDOW != 0 {
        return save_picture_of((window.0 & !GUI_WINDOW) as u64, path);
    }
    let failed = |what: &str| std::io::Error::other(format!("the window's picture: {what}"));
    let number = u32::try_from(window.0).map_err(|_| failed("not a window number"))?;
    #[allow(deprecated)]
    let image = objc2_core_graphics::CGWindowListCreateImage(
        // CGRectNull: the window's own bounds.
        CGRect::new(
            CGPoint::new(f64::INFINITY, f64::INFINITY),
            CGSize::new(0.0, 0.0),
        ),
        CGWindowListOption::OptionIncludingWindow,
        number,
        CGWindowImageOption::BoundsIgnoreFraming | CGWindowImageOption::BestResolution,
    )
    .ok_or_else(|| failed("the window server gave none"))?;
    let (width, height, bgrx) = image_pixels(&image).ok_or_else(|| failed("unreadable"))?;
    std::fs::write(path, bitmap_file(width, height, &bgrx))
}

/// An image's pixels: width, height, rows from the top, 4 bytes each (blue, green, red, unused).
pub(super) fn image_pixels(image: &CGImage) -> Option<(usize, usize, Vec<u8>)> {
    let (width, height) = (CGImage::width(Some(image)), CGImage::height(Some(image)));
    if width == 0 || height == 0 {
        return None;
    }
    let mut pixels = vec![0u8; width * height * 4];
    let space = CGColorSpace::new_device_rgb()?;
    // SAFETY: the context draws into `pixels`, which holds width * 4 bytes for each of its rows and outlives it.
    let context = unsafe {
        CGBitmapContextCreate(
            pixels.as_mut_ptr().cast(),
            width,
            height,
            8,
            width * 4,
            Some(&space),
            // Blue, green, red, unused: 32-bit little-endian, alpha skipped first.
            CGImageAlphaInfo::NoneSkipFirst.0
                | objc2_core_graphics::CGImageByteOrderInfo::Order32Little.0,
        )
    }?;
    let bounds = CGRect::new(
        CGPoint::new(0.0, 0.0),
        CGSize::new(width as f64, height as f64),
    );
    CGContext::draw_image(Some(&context), bounds, Some(image));
    debug_assert!(!CGBitmapContextGetData(Some(&context)).is_null());
    drop(context);
    Some((width, height, pixels))
}
