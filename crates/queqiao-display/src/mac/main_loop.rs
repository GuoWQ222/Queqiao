//! The program's threads on macOS. AppKit (windows, the menu bar's status item, cursors, the event loop) works only on
//! the process's first thread, where Linux runs nothing of the GUI (its GUI has a thread of its own, its session
//! windows one per session). So on macOS:
//!
//! - `main()` calls [`run_main_loop`] with the program. The program runs on a worker thread ("queqiao-main") exactly
//!   as `main()` runs it on Linux: its session threads, the agent's UI thread, everything that waits, as there.
//! - The first thread waits until something needs a window. The first window (any of the GUI's, or a session window)
//!   starts the GUI loop there (desktop/gui.rs: eframe and winit, which own NSApplication), and it runs until the
//!   process ends. A program that never opens a window (`--version`, `--list`) never starts AppKit at all.
//! - Work for AppKit is posted to that thread: [`on_main`] (fire and forget) and [`on_main_sync`] (waits for the
//!   result) run a closure there through the main dispatch queue, which the event loop serves; both run the closure at
//!   once when called on the main thread. The session windows (window.rs) keep their NSWindow there and only send it
//!   work, so a session's loop never waits on the GUI except where it needs an answer.
//! - The program's end ends the process (`std::process::exit` with its code), whatever the event loop does.
//!
//! The Dock: Queqiao starts as an accessory program (no Dock icon, no menu bar), and is a regular one while one of its
//! windows (not a banner or popup) is open, so the person can switch to it; the agent thus stays out of the Dock.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Sender};

use dispatch2::DispatchQueue;
use objc2::MainThreadMarker;
use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy};

use super::{Error, Result};

/// Work for the first thread before the event loop runs there (the GUI loop's start).
type Work = Box<dyn FnOnce() + Send>;

/// Where the first thread takes its work from while it waits (None: run_main_loop was not called).
static FIRST_THREAD: Mutex<Option<Sender<Work>>> = Mutex::new(None);
/// The event loop runs on the first thread (the main dispatch queue is served).
static LOOP_RUNNING: AtomicBool = AtomicBool::new(false);
/// Windows that put Queqiao in the Dock: the GUI's (counted by its loop) and the session windows.
static GUI_WINDOWS: AtomicUsize = AtomicUsize::new(0);
static SESSION_WINDOWS: AtomicUsize = AtomicUsize::new(0);
/// The Dock icon shows (a regular program), as last set.
static IN_DOCK: AtomicBool = AtomicBool::new(false);

/// Runs `program` on a worker thread and AppKit's event loop on this one (the process's first thread), for as long as
/// the program runs; its return value is the process's exit code. Call it from `main()`, before anything else touches
/// AppKit: winit, which the GUI loop runs on, must be the one to make NSApplication.
pub fn run_main_loop<F>(program: F) -> !
where
    F: FnOnce() -> i32 + Send + 'static,
{
    assert!(
        MainThreadMarker::new().is_some(),
        "run_main_loop: call it from main(), on the process's first thread"
    );
    let (sender, work) = mpsc::channel::<Work>();
    if let Ok(mut first) = FIRST_THREAD.lock() {
        *first = Some(sender);
    }
    // As much stack as the first thread has (8 MiB): the program ran there on Linux.
    let started = std::thread::Builder::new()
        .name("queqiao-main".into())
        .stack_size(8 << 20)
        .spawn(move || {
            let code =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(program)).unwrap_or(101);
            std::process::exit(code)
        });
    if let Err(error) = started {
        eprintln!("Queqiao: the program's thread did not start: {error}");
        std::process::exit(1);
    }
    // The GUI loop's start (it does not return while the process runs); then nothing more: the program ends it all.
    while let Ok(work) = work.recv() {
        work();
    }
    loop {
        std::thread::park();
    }
}

/// Runs the GUI loop's start (`run`) on the first thread (desktop/gui.rs). An error when no thread waits there:
/// `main()` did not call run_main_loop (a test of the library, a program not ported).
pub(crate) fn start_on_main(run: Work) -> Result<()> {
    if MainThreadMarker::new().is_some() {
        return Err(Error::from(
            "the GUI starts from the program's own thread, not the main one (run_main_loop)",
        ));
    }
    let first = FIRST_THREAD
        .lock()
        .map_err(|_| Error::from("poisoned"))?
        .clone()
        .ok_or_else(|| {
            Error::from(
                "no main thread for the GUI: main() must call queqiao_display::run_main_loop",
            )
        })?;
    LOOP_RUNNING.store(true, Ordering::SeqCst);
    first
        .send(run)
        .map_err(|_| Error::from("the main thread no longer waits"))
}

/// Makes sure the event loop runs on the first thread (it starts with the GUI), so that work posted there is done.
fn ensure_loop() -> Result<()> {
    if LOOP_RUNNING.load(Ordering::SeqCst) {
        return Ok(());
    }
    crate::desktop::gui::ensure_started().map_err(Error::from)
}

/// Runs `work` on the main thread: at once when called there, else posted to it (the call returns at once). An error
/// when there is no event loop to run it.
pub fn on_main<F>(work: F) -> Result<()>
where
    F: FnOnce(MainThreadMarker) + Send + 'static,
{
    if let Some(mtm) = MainThreadMarker::new() {
        work(mtm);
        return Ok(());
    }
    ensure_loop()?;
    DispatchQueue::main().exec_async(move || {
        // SAFETY: the main queue's work runs on the main thread.
        work(unsafe { MainThreadMarker::new_unchecked() })
    });
    Ok(())
}

/// Runs `work` on the main thread and waits for its result (at once when called there). Never call it while holding
/// something the main thread may wait for.
pub fn on_main_sync<F, R>(work: F) -> Result<R>
where
    F: FnOnce(MainThreadMarker) -> R + Send,
    R: Send,
{
    if let Some(mtm) = MainThreadMarker::new() {
        return Ok(work(mtm));
    }
    ensure_loop()?;
    Ok(dispatch2::run_on_main(work))
}

/// The GUI loop's count of its open windows that belong in the Dock (on the main thread, each frame).
pub(crate) fn set_gui_windows(count: usize) {
    let before = GUI_WINDOWS.swap(count, Ordering::SeqCst);
    if let Some(mtm) = MainThreadMarker::new() {
        apply_dock(mtm, count > before);
    }
}

/// A session window opened (true) or closed (false), on the main thread.
pub(crate) fn session_window(mtm: MainThreadMarker, opened: bool) {
    if opened {
        SESSION_WINDOWS.fetch_add(1, Ordering::SeqCst);
    } else {
        // Only the main thread changes it.
        let open = SESSION_WINDOWS.load(Ordering::SeqCst);
        SESSION_WINDOWS.store(open.saturating_sub(1), Ordering::SeqCst);
    }
    apply_dock(mtm, opened);
}

/// In the Dock while a window is open, out of it when none is; a window just opened brings Queqiao to the front (an
/// accessory program's windows do not come up by themselves).
fn apply_dock(mtm: MainThreadMarker, opened: bool) {
    let windows = GUI_WINDOWS.load(Ordering::SeqCst) + SESSION_WINDOWS.load(Ordering::SeqCst);
    let want = windows > 0;
    let app = NSApplication::sharedApplication(mtm);
    if want != IN_DOCK.swap(want, Ordering::SeqCst) {
        app.setActivationPolicy(if want {
            NSApplicationActivationPolicy::Regular
        } else {
            NSApplicationActivationPolicy::Accessory
        });
    }
    if want && opened {
        #[allow(deprecated)]
        app.activateIgnoringOtherApps(true);
    }
}
