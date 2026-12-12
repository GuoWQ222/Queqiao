//! The macOS program (docs/MACOS.md): the agent with an account (account.rs, shared with Windows and Linux), or by IP
//! address (M2, `--connect` / `--listen` in a test build), with the session shared with them (session.rs). launchd
//! starts it from the package's LaunchAgent in each person's session, and at the login window, where it runs as root
//! and is the agent for the login window (the device the person handed over comes from the Queqiao service). Also
//! what the session and the account mode need from this system: the picture to encode, the error text, the privacy
//! test (not here yet), Finder, the viewer.
//!
//! AppKit wants the program's main thread: it runs the event loop there (queqiao_display's main loop, area 3's), and
//! the agent itself runs on a thread of its own.
//!
//! The capture's pictures are surfaces (IOSurface-backed pixel buffers) that go to VideoToolbox without a copy; capture
//! is never called from the main thread (the session runs on the program's own threads).

pub(crate) mod daemon;
pub(crate) mod keep_awake;
pub(crate) mod permissions;
pub(crate) mod session_state;

use std::ffi::{CString, c_void};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use queqiao_capture::{BgraImage, Context, Device, Duplicator, Frame, Surface};
use queqiao_transport::{Signal, Signaling};

use crate::options::{Options, parse};
use crate::service_link::{Links, ServiceLink};
use crate::session::{Permissions, session};
use crate::{autostart, lock_gate, ui, wol_check};

/// The exit code that has launchd start the agent again at once (its LaunchAgent keeps it alive unless it ends with
/// 0): a Screen Recording grant takes effect only in a process started after it.
const EXIT_RESTART: i32 = 5;
const PERMISSION_REOPEN_WATCH: &str = "--permission-reopen-watch";

/// This process's account name (from the user database, not the environment).
pub(crate) fn own_account() -> Option<String> {
    session_state::account_name(unsafe { libc::getuid() })
}

/// The picture to encode next: the capture's own surface (a retained CVPixelBuffer the encoder takes without a copy;
/// Windows: a texture on the screen's GPU, Linux: an image in memory).
pub(crate) type Latest = Surface;

/// A picture in memory (the first one before capture gives one, the desktop helper's) as a surface.
pub(crate) fn upload(_device: &Device, image: &BgraImage) -> Result<Latest, String> {
    Surface::from_bgra(image).map_err(describe)
}

/// Keeps a captured frame's picture past the frame: a retain of its surface, not a copy.
pub(crate) fn keep_frame(_context: &Context, latest: &mut Latest, frame: &Frame) {
    *latest = frame.surface().clone();
}

pub(crate) fn describe(error: impl std::fmt::Display) -> String {
    error.to_string()
}

/// The privacy test's colour (magenta, 0x00BBGGRR) and square, as on Windows.
pub(crate) const PRIVACY_TEST_COLOR: u32 = 0x00FF_00FF;

pub(crate) fn privacy_test_area(left: i32, top: i32) -> queqiao_display::Rect {
    queqiao_display::Rect {
        left: left + 100,
        top: top + 100,
        right: left + 420,
        bottom: top + 300,
    }
}

/// The privacy test's square in points (privacy_test_area): at least this many of the capture's pixels show it when
/// it is not hidden from capture (more on a Retina screen).
const PRIVACY_TEST_POINTS: usize = 320 * 200;

/// Pixels of `image` near the test colour (magenta): the capture's pictures come through NV12, which shifts it a little.
fn privacy_test_pixels(image: &BgraImage) -> usize {
    let (pixels, _) = image.pixels.as_chunks::<4>();
    pixels
        .iter()
        .filter(|pixel| pixel[0] >= 230 && pixel[1] <= 25 && pixel[2] >= 230)
        .count()
}

/// The privacy test (as on Windows): with the dark screen's test square up, the capture must not see it while it is
/// hidden from capture, and must see it once the exclusion is turned off for a moment (so the test proves the
/// exclusion, not a square that was never drawn).
pub(crate) fn privacy_check(duplicator: &mut Duplicator, ui: &ui::Ui) -> String {
    let look = |duplicator: &mut Duplicator| {
        std::thread::sleep(Duration::from_millis(400));
        let snapshot = duplicator
            .snapshot_image()
            .map_or(usize::MAX, |image| privacy_test_pixels(&image));
        let (mut frames, mut most) = (0, 0);
        let until = Instant::now() + Duration::from_millis(800);
        while Instant::now() < until {
            if let Ok(Some(frame)) = duplicator.acquire(50)
                && let Ok(image) = duplicator.copy_to_cpu(&frame)
            {
                frames += 1;
                most = most.max(privacy_test_pixels(&image));
            }
        }
        (snapshot, frames, most)
    };
    let hidden = look(duplicator);
    let shown = match ui.set_privacy_excluded(false) {
        Ok(()) => look(duplicator),
        Err(error) => return format!("privacy test: FAIL (turning the exclusion off: {error})"),
    };
    let _ = ui.set_privacy_excluded(true);
    let seen = |pixels: usize| pixels != usize::MAX && pixels * 100 >= PRIVACY_TEST_POINTS * 90;
    let unseen = |pixels: usize| pixels * 100 <= PRIVACY_TEST_POINTS;
    let passed =
        unseen(hidden.0) && unseen(hidden.2) && seen(shown.0) && (shown.1 == 0 || seen(shown.2));
    format!(
        "privacy test: {} (test colour pixels, the square {PRIVACY_TEST_POINTS} points: hidden from capture: \
         snapshot {}, capture {} in {} frames; not hidden: snapshot {}, capture {} in {} frames)",
        if passed { "PASS" } else { "FAIL" },
        hidden.0,
        hidden.2,
        hidden.1,
        shown.0,
        shown.2,
        shown.1
    )
}

/// `name` in the library at `path`, loaded if it is not yet (None: not there). For the private frameworks looked up at
/// run time: what this macOS lacks makes a feature say so, never a crash.
pub(crate) fn symbol(path: &str, name: &str) -> Option<*mut c_void> {
    let (path, name) = (CString::new(path).ok()?, CString::new(name).ok()?);
    let library = unsafe { libc::dlopen(path.as_ptr(), libc::RTLD_LAZY | libc::RTLD_LOCAL) };
    if library.is_null() {
        return None;
    }
    let found = unsafe { libc::dlsym(library, name.as_ptr()) };
    (!found.is_null()).then_some(found)
}

/// The permissions checklist to open again after a restart for Screen Recording: a mark in the person's private
/// temporary folder, taken by the next agent (`take_checklist_mark`).
fn checklist_mark() -> Option<std::path::PathBuf> {
    Some(queqiao_core::platform::runtime_folder()?.join("show_permissions"))
}

/// Restarts for a Screen Recording the person just allowed in the checklist (PresenceEvent::CheckScreenRecording):
/// the next agent opens the checklist again, every line ticked.
pub(crate) fn restart_for_checklist(lines: &mut Vec<String>) {
    if !autostart::launched_by_launchd() {
        return;
    }
    if let Some(mark) = checklist_mark() {
        let _ = std::fs::write(mark, b"");
    }
    restart_for_permission(lines);
}

/// Whether the agent before this one restarted for the checklist (the mark taken away).
fn take_checklist_mark() -> bool {
    checklist_mark().is_some_and(|mark| std::fs::remove_file(mark).is_ok())
}

/// Started by launchd at the login window: root, with nobody at the console.
fn login_window_agent() -> bool {
    autostart::launched_by_launchd()
        && unsafe { libc::geteuid() } == 0
        && session_state::at_login_window()
}

/// A Screen Recording grant waits for a new process: when launchd keeps this agent alive, it ends in a moment (after the
/// viewer has its answer) and launchd starts it again. Once: asked again meanwhile, it is under way already.
pub(crate) fn restart_for_permission(lines: &mut Vec<String>) -> bool {
    static RESTARTING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if !autostart::launched_by_launchd() {
        return false;
    }
    if RESTARTING.swap(true, std::sync::atomic::Ordering::SeqCst) {
        return true;
    }
    lines.push(
        "Screen Recording was granted since this agent started: restarting to put it in effect"
            .into(),
    );
    let _ = std::thread::Builder::new()
        .name("queqiao-restart".into())
        .spawn(|| {
            std::thread::sleep(Duration::from_secs(2));
            std::process::exit(EXIT_RESTART);
        });
    true
}

fn permission_enabled_after_restart(kind: &str) -> bool {
    match kind {
        "screen" => permissions::screen_recording() != permissions::ScreenAccess::Missing,
        "input" => permissions::input_monitoring_after_restart(),
        _ => false,
    }
}

/// Restores the main window if macOS stopped Queqiao for a permission change but did not reopen it.
fn watch_permission_reopen(kind: &str, parent_pid: u32) {
    match autostart::wait_for_agent_transition(parent_pid, Duration::from_secs(15 * 60)) {
        Some(autostart::AgentTransition::Replaced) => show_main_window_after_restart(),
        Some(autostart::AgentTransition::Stopped) if permission_enabled_after_restart(kind) => {
            show_main_window_after_restart();
        }
        Some(autostart::AgentTransition::Stopped) | None => {}
    }
}

/// Opens the app and retries until its local show-window endpoint is ready.
fn show_main_window_after_restart() {
    let until = Instant::now() + Duration::from_secs(30);
    let mut next_open = Instant::now();
    let mut open_attempts = 0;
    while Instant::now() < until {
        if queqiao_display::show_running_main() {
            return;
        }
        if open_attempts < 3 && Instant::now() >= next_open {
            let _ = Command::new("/usr/bin/open")
                .args(["-b", "com.queqiao.mac"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
            open_attempts += 1;
            next_open = Instant::now() + Duration::from_secs(2);
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    eprintln!("Queqiao: could not reopen the main window after a permission restart");
}

pub(crate) fn main() {
    // A copy started to hold one of Super Screen's virtual screens (queqiao_vdisplay's helper): it never gets past
    // this line, and does nothing else of the agent's.
    queqiao_vdisplay::run_helper_if_asked();
    // Permission reopen watchers finish without starting another copy of Queqiao.
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.len() == 3 && args[0] == PERMISSION_REOPEN_WATCH {
        if let Ok(parent_pid) = args[2].parse() {
            watch_permission_reopen(&args[1], parent_pid);
        }
        std::process::exit(0);
    }
    // A fresh copy asked what this program may do (permissions.rs): it answers and ends, before anything else.
    if args == [permissions::PROBE_OPTION] {
        println!("{}", permissions::answer_probe());
        std::process::exit(0);
    }
    queqiao_core::platform::install_crash_log("queqiao-agent");
    // launchd's start at sign-in, which this person turned off.
    if autostart::turned_off_for_this_start() {
        std::process::exit(0);
    }
    // The command line first, without AppKit (--version answers anywhere, also without a window server).
    let banner = queqiao_core::banner(env!("CARGO_PKG_NAME"));
    let Some(options) = parse(std::env::args().skip(1)) else {
        println!("{banner}");
        if cfg!(feature = "test-switches") {
            println!(
                "usage: queqiao-agent [--server <host:port> --pin <fingerprint> --user <name> --password <password>] [--sessions N]"
            );
            println!("       queqiao-agent --connect <viewer-ip:port> | --listen <ip:port>");
            println!("       common: [--seconds N] [--fps N] [--report <file>] [--verify-input]");
        } else {
            println!("usage: queqiao-agent (started at sign-in; it takes no options)");
        }
        let asked_version = std::env::args().nth(1).as_deref() == Some("--version");
        std::process::exit(if asked_version { 0 } else { 2 });
    };
    queqiao_display::run_main_loop(move || agent_main(options, banner))
}

/// The agent, on its own thread: what Linux' main does; the exit code.
fn agent_main(mut options: Options, banner: String) -> i32 {
    // The login window's agent: launchd says so, not an option.
    options.logon = login_window_agent();
    let mut lines = vec![banner];
    let mut already_running = false;
    let passed = match run(&options, &mut lines) {
        Ok(passed) => passed,
        Err(error) => {
            already_running = error == autostart::ALREADY_RUNNING;
            lines.push(format!("ERROR {error}"));
            false
        }
    };
    lines.push(format!("RESULT {}", if passed { "PASS" } else { "FAIL" }));
    match &options.report {
        Some(path) => {
            let _ = std::fs::write(path, lines.join("\n") + "\n");
        }
        None => lines.iter().for_each(|line| println!("{line}")),
    }
    // 4: another agent runs for this user (as on Windows). launchd's start then ends as the person's quit does (0), or
    // launchd would start it again and again.
    if passed || (already_running && autostart::launched_by_launchd()) {
        0
    } else if already_running {
        4
    } else {
        1
    }
}

fn run(options: &Options, lines: &mut Vec<String>) -> Result<bool, String> {
    lines.extend(queqiao_core::platform::prepare_process());
    // A screen's resolution an earlier session changed, or the screens' places Super Screen moved, and could not put
    // back (it ended unexpectedly): back now.
    if !options.logon {
        lines.extend(queqiao_capture::display_mode::pending_restore());
        lines.extend(crate::super_screen::pending_restore());
    }
    if options.wol_check {
        let check = wol_check::check();
        lines.extend(wol_check::report(&check));
        lines.push("--- the advice shown in the tray:".into());
        lines.extend(wol_check::advice(&check).lines().map(str::to_string));
        return Ok(true);
    }
    // Windows' own (integrity levels): refused by name rather than left unheeded.
    if options.test_start_program {
        return Err("not on macOS: --test-start-program".into());
    }
    // Pipes the service hands over exist on Windows and Linux only: launchd starts this agent, which connects to the
    // service's socket itself.
    if options.service_channel.is_some() || options.desktop_channel.is_some() {
        return Err("not on macOS: --service-channel, --desktop-channel (the agent connects to the Queqiao service itself)".into());
    }
    // The LaunchAgent must claim this before it opens permission prompts. The installer also opens Queqiao by bundle
    // id, and that launch must join the LaunchAgent process rather than win the lock while the prompt is on screen.
    if !options.logon
        && options.server.is_none()
        && options.connect.is_none()
        && options.listen.is_none()
        && let Err(error) = autostart::claim_single_instance()
    {
        if !autostart::launched_by_launchd() && queqiao_display::show_running_main() {
            lines.push("Queqiao runs already here: its main window is shown".into());
            return Ok(true);
        }
        return Err(error);
    }
    let mut links = Links::default();
    match ServiceLink::connect_service() {
        Ok(service) => {
            links.service = Some(service);
            lines.push("connected to the Queqiao service".into());
        }
        // Running but not answering this agent (its socket's folder or owner not the service's, an old service) is
        // told apart from not installed.
        Err(error) if daemon::runs() => lines.push(format!(
            "without the Queqiao service, which runs but was not reached: {error}"
        )),
        Err(error) => lines.push(format!("without the Queqiao service: {error}")),
    }
    session_state::watch();
    lines.push(permissions::report());
    let handed = if options.logon {
        let service = links
            .service
            .as_mut()
            .ok_or("the agent for the login window needs the Queqiao service")?;
        // Nothing handed over (the person does not allow control at the login window): nothing to do here until the
        // next login window (exit 0, which launchd does not repeat).
        let identity = match service.identity(Duration::from_secs(10)) {
            Ok(identity) => identity,
            Err(error) => {
                lines.push(format!(
                    "the login window: not set up for control ({error})"
                ));
                return Ok(true);
            }
        };
        // Nobody is signed in: a viewer gives the password of the one who set this up.
        lock_gate::set_sign_in_owner(&identity.owner_account);
        lines.push(format!(
            "the agent for the login window, as {} ({})",
            identity.device_name, identity.device_id
        ));
        Some(identity)
    } else {
        None
    };
    let end = options
        .seconds
        .map(|s| Instant::now() + Duration::from_secs(s));
    // Nothing happens unseen: the menu bar icon (or the main window) whenever the agent runs, a banner during every
    // session. At the login window: only what the person allowed (sessions from the account's devices without asking),
    // nothing that needs someone signed in (clipboard, files, command lines).
    let settings = match &handed {
        Some(handed) => ui::Settings {
            allow_account_control: handed.allow_account_control,
            ask_before_session: false,
            share_clipboard: false,
            receive_files: false,
            allow_terminal: false,
            ..ui::Settings::default()
        },
        None => ui::Settings::load(),
    };
    // "Keep this Mac awake" as the person chose it, made the system's again (it may have been changed meanwhile).
    if handed.is_none() && !settings.keep_awake.is_empty() {
        let mode = keep_awake::mode_from_word(&settings.keep_awake);
        lines.push(match keep_awake::set_mode(mode) {
            Ok(done) => done,
            Err(error) => format!("keep awake: {error}"),
        });
    }
    let mut shown = settings.clone();
    shown.ask_before_session |= options.ask;
    // What this Mac needs allowed, missing: the main window's checklist (Settings > System permissions) opens, rather
    // than the system's prompts one after another (the user, 2026-12-06: "dealing with them one by one is
    // exhausting"); its "Allow all" goes through the lists. Missing again after an update signed ad hoc; signed with
    // the same certificate, kept. Also after a restart for Screen Recording allowed there. Not in tests (--seconds).
    // Entries kept for an earlier signature (switched on, no longer counting) go first: the checklist then asks anew.
    if !options.logon && options.seconds.is_none() {
        permissions::forget_stale_grants(lines);
    }
    let restarted_for_checklist = !options.logon && take_checklist_mark();
    let screen = if options.logon {
        permissions::ScreenAccess::Granted
    } else {
        permissions::screen_recording()
    };
    let checklist = !options.logon
        && options.seconds.is_none()
        && (restarted_for_checklist
            || screen != permissions::ScreenAccess::Granted
            || !permissions::accessibility());
    if checklist {
        lines.push(format!(
            "permissions: Screen Recording {screen:?}, Accessibility {}: the checklist opens{}",
            permissions::accessibility(),
            if restarted_for_checklist {
                " (again, after the restart for Screen Recording)"
            } else {
                ""
            }
        ));
    }
    let ui = if options.logon {
        ui::Ui::headless()?
    } else {
        ui::Ui::start(&shown, options.ui_pictures.clone())?
    };
    // The first start of this version for the person (an update or installation finished): the main window opens, so
    // they see it is done. Not at the sign-in screen, not in tests (--seconds).
    let first_start = !options.logon
        && handed.is_none()
        && options.seconds.is_none()
        && ui::first_start_of_this_version();
    if first_start {
        lines.push(format!(
            "the first start of {} for this person: the main window opens",
            queqiao_core::VERSION
        ));
    }
    if checklist {
        ui.show_permissions();
    } else if (options.show || first_start) && !options.logon {
        ui.show_main(None);
    }
    lines.push(format!(
        "menu bar icon {}; this account's devices may control this Mac: {}; ask first: {}",
        if ui.tray_shown { "shown" } else { "not shown" },
        if settings.allow_account_control {
            "yes"
        } else {
            "no"
        },
        if shown.ask_before_session {
            "yes"
        } else {
            "no"
        }
    ));
    lines.push(format!(
        "clipboard {}, files {}, command lines {}",
        if settings.share_clipboard {
            "shared"
        } else {
            "not shared"
        },
        if settings.receive_files {
            "accepted"
        } else {
            "refused"
        },
        if settings.allow_terminal {
            "allowed"
        } else {
            "refused"
        },
    ));
    if options.connect.is_none() && options.listen.is_none() {
        return crate::account::run_account(options, end, &ui, settings, &mut links, handed, lines);
    }
    let mut signal = match (&options.connect, &options.listen) {
        (Some(address), _) => Signal::connect(address, Duration::from_secs(60)),
        (None, Some(address)) => Signal::listen(address, Duration::from_secs(120)),
        (None, None) => unreachable!("checked above"),
    }
    .map_err(|e| e.to_string())?;
    let hello = signal.hello("agent").map_err(|e| e.to_string())?;
    let viewer = signal.peer_address().map_err(|e| e.to_string())?;
    // The precise reason when this Mac cannot be seen (as the account mode tells its viewers).
    if let Some(reason) = permissions::capture_refusal(false) {
        lines.push(format!("refused the viewer: {reason}"));
        let _ = signal.send("error", &reason);
        return Ok(false);
    }
    let mut deferred = Vec::new();
    let outcome = session(
        options,
        &mut signal,
        &viewer.to_string(),
        "direct",
        end,
        &ui,
        Permissions {
            clipboard: settings.share_clipboard,
            files: settings.receive_files,
            terminal: settings.allow_terminal,
            helper: false,
            fec: hello.fec,
            codec_first: hello.codec,
            shapes_again: hello.shapes,
            controller: viewer.to_string(),
            help: None,
        },
        &mut links,
        &mut deferred,
        lines,
    )?;
    Ok(outcome.passed)
}

/// Opens a folder in Finder (the received files).
pub(crate) fn open_folder(folder: &std::path::Path) {
    if let Ok(child) = Command::new("/usr/bin/open")
        .arg(folder)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        reap(child);
    }
}

/// The viewer beside this program (Queqiao.app/Contents/MacOS holds both).
fn viewer_program() -> Option<PathBuf> {
    let here = std::env::current_exe()
        .ok()?
        .with_file_name("queqiao-viewer");
    here.is_file().then_some(here)
}

/// Starts the viewer for the main window (a session to a device, or helping someone). The arguments go to it as they
/// are (no shell in between).
pub(crate) fn open_viewer(arguments: &[&str], lines: &mut Vec<String>) {
    let Some(program) = viewer_program() else {
        queqiao_display::show_error(
            queqiao_core::text::tr("Queqiao"),
            queqiao_core::text::tr("The Queqiao viewer is not installed for you on this PC."),
        );
        return;
    };
    match Command::new(&program)
        .args(arguments)
        .stdin(Stdio::null())
        .spawn()
    {
        Ok(child) => {
            lines.push(format!("main window: the viewer started ({})", child.id()));
            reap(child);
        }
        Err(error) => lines.push(format!("main window: the viewer did not start: {error}")),
    }
}

/// Waits for a started program on a thread of its own, so it leaves no zombie behind when it ends.
fn reap(mut child: Child) {
    let _ = std::thread::Builder::new()
        .name("queqiao-reap".into())
        .spawn(move || {
            let _ = child.wait();
        });
}
