//! The privacy screen on macOS, with the API of Windows' (privacy.rs): a dark window over each of the Mac's screens
//! that the person at the Mac sees but the capture does not, so the controlling person still sees the desktop.
//!
//! - Each window is borderless, at the shielding level (CGShieldingWindowLevel: above every other window, the menu bar
//!   and the Dock), on every Space, and lets the mouse through (`ignoresMouseEvents`), so the viewer's clicks reach the
//!   programs underneath. The session banner stays above it only at a higher level ([`banner_level`]).
//! - Hidden from the capture: its window numbers go to the capture's content filter (ScreenCaptureKit leaves those
//!   windows out of the picture: `queqiao_capture::exclude_windows`), and the windows do not share their contents
//!   (NSWindowSharingNone, which older capture paths honour). Where the capture cannot leave them out, the privacy
//!   screen is refused, as on Windows.
//! - AppKit's windows live on the main thread: they are made and closed there (through the main dispatch queue,
//!   which the app's event loop runs), while this handle is held by the thread that asked.
//! - The Mac's own keyboard and mouse still work under it (the person there cannot see what they do): blocking them is
//!   the input crate's (an event tap that lets only Queqiao's own events through; macOS asks for Accessibility).
//! - Where a window cannot be hidden from the capture (macOS before 12.3 has no ScreenCaptureKit), the alternative is
//!   to turn the screens off: a Super Screen of the main screen's size (the agent's mac/super_screen.rs,
//!   `display_off`), whose mirrored screens go dark.

use std::cell::RefCell;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::time::Duration;

use dispatch2::DispatchQueue;
use objc2::rc::Retained;
use objc2::{AllocAnyThread, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSBackingStoreType, NSColor, NSFont, NSImage, NSImageScaling, NSImageView, NSScreen,
    NSTextAlignment, NSTextField, NSWindow, NSWindowAnimationBehavior, NSWindowCollectionBehavior,
    NSWindowSharingType, NSWindowStyleMask,
};
use objc2_core_graphics::CGShieldingWindowLevel;
use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};

use super::{Error, Hwnd, Rect, Result};

/// How long the asking thread waits for the main thread (the agent's UI thread waits 5 s for the answer).
const MAIN_WAIT: Duration = Duration::from_secs(3);

/// What the windows show.
enum Look {
    /// A fill colour (0x00BBGGRR, as Windows') and a text in its middle.
    Colour { color: u32, text: String },
    /// A picture (JPEG, PNG), scaled to fit on black.
    Picture(String),
}

thread_local! {
    /// The privacy screens' windows, on the main thread: each screen's own by its number.
    static SHOWN: RefCell<Vec<(u64, Vec<Retained<NSWindow>>)>> = const { RefCell::new(Vec::new()) };
}

/// Each privacy screen's number (its windows are found by it on the main thread).
static NEXT: AtomicU64 = AtomicU64::new(1);

pub struct PrivacyScreen {
    id: u64,
    /// The windows' numbers (CGWindowIDs), as the capture's filter takes them.
    windows: Vec<u32>,
}

/// The window level the session banner needs to stay above the privacy screen.
pub fn banner_level() -> isize {
    CGShieldingWindowLevel() as isize + 1
}

/// Runs `work` on the main thread (at once where this is it) and gives back its result; an error when the main thread
/// does not take it within MAIN_WAIT (its event loop not running). The main dispatch queue runs its work in order.
fn on_main<R: Send + 'static>(
    work: impl FnOnce(MainThreadMarker) -> R + Send + 'static,
) -> Result<R> {
    if let Some(mtm) = MainThreadMarker::new() {
        return Ok(work(mtm));
    }
    let (sender, answer) = mpsc::channel();
    DispatchQueue::main().exec_async(move || {
        // SAFETY: the main dispatch queue's work runs on the main thread.
        let mtm = unsafe { MainThreadMarker::new_unchecked() };
        let _ = sender.send(work(mtm));
    });
    answer.recv_timeout(MAIN_WAIT).map_err(|_| {
        Error::from("the main thread did not answer (the app's event loop is not running)")
    })
}

/// The windows of privacy screen `id` closed (on the main thread).
fn close(id: u64) {
    SHOWN.with(|shown| {
        let mut shown = shown.borrow_mut();
        if let Some(at) = shown.iter().position(|(of, _)| *of == id) {
            let (_, windows) = shown.remove(at);
            for window in windows {
                window.orderOut(None);
                window.close();
            }
        }
    });
}

/// 0x00BBGGRR as a colour.
fn colour(color: u32) -> Retained<NSColor> {
    let channel = |shift: u32| f64::from((color >> shift) & 0xFF) / 255.0;
    NSColor::colorWithSRGBRed_green_blue_alpha(channel(0), channel(8), channel(16), 1.0)
}

/// Where the windows go (AppKit's coordinates, points, the origin at the main screen's bottom left): each screen, or
/// `area` (CoreGraphics' desktop coordinates: points, the origin at the main screen's top left, as the capture and the
/// input give places).
fn frames(mtm: MainThreadMarker, area: Option<Rect>) -> Vec<NSRect> {
    let screens = NSScreen::screens(mtm);
    match area {
        None => screens.iter().map(|screen| screen.frame()).collect(),
        Some(area) => {
            let main_height = screens
                .firstObject()
                .map_or(0.0, |main| main.frame().size.height);
            let (width, height) = (
                f64::from((area.right - area.left).max(1)),
                f64::from((area.bottom - area.top).max(1)),
            );
            vec![NSRect::new(
                NSPoint::new(f64::from(area.left), main_height - f64::from(area.bottom)),
                NSSize::new(width, height),
            )]
        }
    }
}

/// One window over `frame` showing `look`, at the level above everything, letting the mouse through; not shown yet.
fn window(mtm: MainThreadMarker, frame: NSRect, look: &Look) -> Result<Retained<NSWindow>> {
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            frame,
            NSWindowStyleMask::Borderless,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    // Kept by us (closed and released when the privacy screen goes), not released by AppKit on close.
    unsafe { window.setReleasedWhenClosed(false) };
    window.setLevel(CGShieldingWindowLevel() as isize);
    window.setIgnoresMouseEvents(true);
    window.setOpaque(true);
    window.setHasShadow(false);
    window.setHidesOnDeactivate(false);
    window.setCanHide(false);
    window.setAnimationBehavior(NSWindowAnimationBehavior::None);
    window.setCollectionBehavior(
        NSWindowCollectionBehavior::CanJoinAllSpaces
            | NSWindowCollectionBehavior::Stationary
            | NSWindowCollectionBehavior::IgnoresCycle
            | NSWindowCollectionBehavior::FullScreenAuxiliary,
    );
    window.setSharingType(NSWindowSharingType::None);
    let content = window
        .contentView()
        .ok_or("the privacy screen's window has no content view")?;
    let bounds = content.bounds();
    match look {
        Look::Colour { color, text } => {
            window.setBackgroundColor(Some(&colour(*color)));
            if !text.is_empty() {
                let label = NSTextField::wrappingLabelWithString(&NSString::from_str(text), mtm);
                label.setTextColor(Some(&colour(0x00C8_C8C8)));
                label.setFont(Some(&NSFont::systemFontOfSize(24.0)));
                label.setAlignment(NSTextAlignment::Center);
                // The middle of the screen, a margin each side.
                let margin = (bounds.size.width * 0.15).max(20.0);
                label.setFrame(NSRect::new(
                    NSPoint::new(margin, bounds.size.height / 2.0 - 80.0),
                    NSSize::new((bounds.size.width - 2.0 * margin).max(1.0), 160.0),
                ));
                content.addSubview(&label);
            }
        }
        Look::Picture(path) => {
            window.setBackgroundColor(Some(&NSColor::blackColor()));
            let image =
                NSImage::initWithContentsOfFile(NSImage::alloc(), &NSString::from_str(path))
                    .ok_or_else(|| {
                        Error::from(format!("the privacy picture {path} could not be read"))
                    })?;
            let view = NSImageView::imageViewWithImage(&image, mtm);
            view.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
            view.setFrame(bounds);
            content.addSubview(&view);
        }
    }
    Ok(window)
}

/// The windows of privacy screen `id` brought to the front (on the main thread).
fn bring_up(id: u64) {
    SHOWN.with(|shown| {
        for (_, windows) in shown.borrow().iter().filter(|(of, _)| *of == id) {
            for window in windows {
                window.orderFrontRegardless();
            }
        }
    });
}

/// The windows made and kept under `id` (on the main thread), not shown yet; their numbers.
fn make(mtm: MainThreadMarker, id: u64, area: Option<Rect>, look: &Look) -> Result<Vec<u32>> {
    let mut made = Vec::new();
    for frame in frames(mtm, area) {
        match window(mtm, frame, look) {
            Ok(window) => made.push(window),
            Err(error) => {
                for window in made {
                    window.close();
                }
                return Err(error);
            }
        }
    }
    if made.is_empty() {
        return Err("this Mac shows no screen to cover".into());
    }
    let numbers = made
        .iter()
        .map(|window| window.windowNumber() as u32)
        .collect();
    SHOWN.with(|shown| shown.borrow_mut().push((id, made)));
    Ok(numbers)
}

impl PrivacyScreen {
    /// Covers every screen in `color` (0x00BBGGRR) with `text` in the middle. With `area` (CoreGraphics' desktop
    /// coordinates), covers only that rectangle instead: tests use a small square of an unusual colour and look for it
    /// in captured pictures.
    pub fn show(text: &str, area: Option<Rect>, color: u32) -> Result<PrivacyScreen> {
        Self::shown(
            area,
            Look::Colour {
                color,
                text: text.to_string(),
            },
        )
    }

    /// Covers every screen with a picture (JPEG or PNG), scaled to fit on black.
    pub fn show_picture(path: &Path) -> Result<PrivacyScreen> {
        Self::shown(None, Look::Picture(path.to_string_lossy().into_owned()))
    }

    fn shown(area: Option<Rect>, look: Look) -> Result<PrivacyScreen> {
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let windows = match on_main(move |mtm| make(mtm, id, area, &look)) {
            Ok(made) => made?,
            Err(error) => {
                // Should the main thread make them after all, they are closed right after (its queue keeps order).
                DispatchQueue::main().exec_async(move || close(id));
                return Err(error);
            }
        };
        let screen = PrivacyScreen { id, windows };
        // Left out of the picture before they show, so that no dark frame reaches the viewer.
        screen.set_excluded(true)?;
        on_main(move |_| bring_up(id))?;
        Ok(screen)
    }

    /// Hidden from screen capture (true, normal) or not (tests: to see that the check would notice).
    /// Fails where the capture cannot leave windows out (before macOS 12.3): a dark screen that the controlling person
    /// also saw would be no use (as on Windows before version 2004).
    pub fn set_excluded(&self, excluded: bool) -> Result<()> {
        if !queqiao_capture::exclude_windows(&self.windows, excluded) && excluded {
            return Err(
                "this Mac's screen capture cannot leave the privacy screen out of the picture (macOS 12.3 or later can)"
                    .into(),
            );
        }
        let id = self.id;
        let sharing = if excluded {
            NSWindowSharingType::None
        } else {
            NSWindowSharingType::ReadOnly
        };
        on_main(move |_| {
            SHOWN.with(|shown| {
                for (_, windows) in shown.borrow().iter().filter(|(of, _)| *of == id) {
                    for window in windows {
                        window.setSharingType(sharing);
                    }
                }
            })
        })
    }

    /// The first window's number (the main screen's), as Windows gives its window.
    pub fn hwnd(&self) -> Hwnd {
        Hwnd(self.windows.first().copied().unwrap_or(0) as usize)
    }

    /// Every window's number (CGWindowID), one per screen.
    pub fn window_numbers(&self) -> &[u32] {
        &self.windows
    }
}

impl Drop for PrivacyScreen {
    fn drop(&mut self) {
        let _ = queqiao_capture::exclude_windows(&self.windows, false);
        let id = self.id;
        if MainThreadMarker::new().is_some() {
            close(id);
        } else {
            // Not waited for: the screen comes back as soon as the main thread gets to it.
            DispatchQueue::main().exec_async(move || close(id));
        }
    }
}
