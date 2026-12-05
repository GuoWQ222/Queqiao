//! The Linux program (docs/LINUX.md steps 3, 5 and 6): the agent with an account (account.rs, shared with Windows), or
//! by IP address (M2, `--connect` / `--listen` in a test build), with the session shared with Windows (session.rs);
//! started by the Queqiao service it has its channels, and as the system user `queqiao` it is the agent for the
//! sign-in screen. Also what the session and the account mode need from this system: the picture to encode (in
//! memory), the error text, the privacy test (not here yet), the file manager, the viewer.

use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use queqiao_capture::{BgraImage, Context, Device, Duplicator, Frame};
use queqiao_transport::{Signal, Signaling};

use crate::options::{Options, parse};
use crate::service_link::Links;
use crate::session::{Permissions, session};
use crate::{autostart, lock_gate, ui, wol_check};

/// The system user the Queqiao service runs the agent for the sign-in screen as (made by the package).
const SIGN_IN_USER: &str = "queqiao";

/// This process's account name (from the user database, not the environment).
pub(crate) fn own_account() -> Option<String> {
    let mut entry: libc::passwd = unsafe { std::mem::zeroed() };
    let mut buffer = vec![0 as libc::c_char; 16384];
    let mut found = std::ptr::null_mut();
    unsafe {
        libc::getpwuid_r(
            libc::getuid(),
            &mut entry,
            buffer.as_mut_ptr(),
            buffer.len(),
            &mut found,
        )
    };
    (!found.is_null() && !entry.pw_name.is_null()).then(|| {
        unsafe { std::ffi::CStr::from_ptr(entry.pw_name) }
            .to_string_lossy()
            .into_owned()
    })
}

/// The picture to encode next: an image in memory, or a texture on the GPU where the desktop's pictures come as
/// DMA-BUFs (Windows: a texture on the screen's GPU).
pub(crate) type Latest = queqiao_capture::Picture;

pub(crate) fn upload(_device: &Device, image: &BgraImage) -> Result<Latest, String> {
    Ok(queqiao_capture::Picture::Memory(BgraImage {
        width: image.width,
        height: image.height,
        pixels: image.pixels.clone(),
    }))
}

/// Copies a captured frame into `latest`, which outlives the frame (a frame is valid until the next capture): on the
/// GPU where the frame is.
pub(crate) fn keep_frame(_context: &Context, latest: &mut Latest, frame: &Frame) {
    queqiao_capture::keep_frame(latest, frame);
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

pub(crate) fn privacy_check(_duplicator: &mut Duplicator, _ui: &ui::Ui) -> String {
    "privacy test: not on Linux yet (no privacy screen)".into()
}

pub(crate) fn main() {
    queqiao_core::platform::install_crash_log("queqiao-agent");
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
    // Its windows' loop ended first: exiting under it crashes some graphics drivers (queqiao_display::end_windows).
    queqiao_display::end_windows();
    // 4: another agent runs for this user (as on Windows).
    std::process::exit(if passed {
        0
    } else if already_running {
        4
    } else {
        1
    });
}

fn run(options: &Options, lines: &mut Vec<String>) -> Result<bool, String> {
    lines.extend(queqiao_core::platform::prepare_process());
    // A screen's resolution an earlier session changed and could not put back (it ended unexpectedly): back now.
    if !options.logon {
        lines.extend(queqiao_capture::display_mode::pending_restore());
    }
    if options.wol_check {
        let check = wol_check::check();
        lines.extend(wol_check::report(&check));
        lines.push("--- the advice shown in the tray:".into());
        lines.extend(wol_check::advice(&check).lines().map(str::to_string));
        return Ok(true);
    }
    // Windows' own (integrity levels): refused by name rather than left unheeded.
    let unsupported = [("--test-start-program", options.test_start_program)];
    let refused: Vec<&str> = unsupported
        .iter()
        .filter(|(_, given)| *given)
        .map(|(name, _)| *name)
        .collect();
    if !refused.is_empty() {
        return Err(format!("not on Linux: {}", refused.join(" ")));
    }
    let mut links = Links::open(
        options.service_channel.as_deref(),
        options.desktop_channel.as_deref(),
    )?;
    if links.service.is_some() {
        // Started by the service, not by the person: nothing of theirs (a debugger, another program of theirs) may
        // read or change this process (its keys, the session); the agent at High integrity on Windows.
        unsafe { libc::prctl(libc::PR_SET_DUMPABLE, 0, 0, 0, 0) };
        lines.push(
            "started by the Queqiao service: the sign-in and lock screens come through its desktop helper".into(),
        );
    }
    let handed = if options.logon {
        // The service starts this agent as its system user, which no program of a person can be: started otherwise,
        // a program could hand it a login of its own over pipes it made and have it run unseen (as on Windows).
        if own_account().as_deref() != Some(SIGN_IN_USER) {
            return Err(format!(
                "the agent for the sign-in screen runs as the system user {SIGN_IN_USER} only (the Queqiao service starts it)"
            ));
        }
        let service = links
            .service
            .as_mut()
            .ok_or("--logon is for the Queqiao service only")?;
        let identity = service.identity(Duration::from_secs(10))?;
        // Nobody is signed in: a viewer gives the password of the one who set this up.
        lock_gate::set_sign_in_owner(&identity.owner_account);
        lines.push(format!(
            "the agent for the sign-in screen, as {} ({})",
            identity.device_name, identity.device_id
        ));
        Some(identity)
    } else {
        None
    };
    // Started without options (at sign-in, or by hand): one agent per user; opened again, it shows the running one.
    if !options.logon
        && options.server.is_none()
        && options.connect.is_none()
        && options.listen.is_none()
    {
        // With the Queqiao service running, Queqiao for the person signed in is the one it starts (the copy started
        // at sign-in leaves).
        if options.service_channel.is_none() && autostart::service_runs() {
            // Opened by the person (the menu, a desktop icon: --show): never without a word (2026-11-27: a click in a
            // remote desktop did nothing at all). The Queqiao of this session shows its window (one just starting gets
            // 3 s). The service runs Queqiao for the session at this PC's screen only (seat0): another session (xrdp
            // and other remote desktops, which have no seat) is told so; at the screen none running means it was
            // quit, and the service starts it again at the next sign-in.
            if options.show && !queqiao_display::show_running_main() {
                let at_screen = std::env::var("XDG_SEAT").is_ok_and(|seat| seat == "seat0");
                let shown = at_screen
                    && (0..12).any(|_| {
                        std::thread::sleep(Duration::from_millis(250));
                        queqiao_display::show_running_main()
                    });
                if !shown {
                    let text = if at_screen {
                        "Queqiao was quit in this session. It starts again the next time you sign in."
                    } else {
                        "Queqiao runs for the person at this PC's screen, not in Remote Desktop sessions."
                    };
                    lines.push(format!(
                        "no Queqiao in this session: told the person: {text}"
                    ));
                    queqiao_display::show_info(
                        queqiao_core::text::tr("Queqiao"),
                        queqiao_core::text::tr(text),
                    );
                    return Ok(true);
                }
            }
            lines.push("the Queqiao service runs Queqiao on this PC: this copy leaves".into());
            return Ok(true);
        }
        // Not for the agent the service started: a program of the person that took the lock first would otherwise
        // keep it from running.
        if options.service_channel.is_none()
            && let Err(error) = autostart::claim_single_instance()
        {
            if options.show && queqiao_display::show_running_main() {
                lines.push("Queqiao runs already here: its main window is shown".into());
                return Ok(true);
            }
            return Err(error);
        }
    }
    let end = options
        .seconds
        .map(|s| Instant::now() + Duration::from_secs(s));
    // Nothing happens unseen: the tray icon (or the main window) whenever the agent runs, a banner during every
    // session.
    // At the sign-in screen: only what the person allowed (sessions from the account's devices without asking),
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
    let mut shown = settings.clone();
    shown.ask_before_session |= options.ask;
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
    if (options.show || first_start) && !options.logon {
        ui.show_main(None);
    }
    lines.push(format!(
        "tray icon {}; this account's devices may control this PC: {}; ask first: {}",
        if ui.tray_shown {
            "shown"
        } else {
            "not shown (no StatusNotifierItem tray on this desktop: the main window is open instead)"
        },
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
            server: None,
        },
        &mut links,
        &mut deferred,
        lines,
    )?;
    Ok(outcome.passed)
}

/// Opens a folder in the desktop's file manager (the received files).
pub(crate) fn open_folder(folder: &std::path::Path) {
    if let Ok(child) = Command::new("xdg-open")
        .arg(folder)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        reap(child);
    }
}

/// The viewer beside this program, or the system's (a package puts both in /usr/bin).
fn viewer_program() -> Option<PathBuf> {
    let here = std::env::current_exe()
        .ok()?
        .with_file_name("queqiao-viewer");
    if here.is_file() {
        return Some(here);
    }
    ["/usr/bin/queqiao-viewer", "/usr/local/bin/queqiao-viewer"]
        .into_iter()
        .map(PathBuf::from)
        .find(|path| path.is_file())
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
