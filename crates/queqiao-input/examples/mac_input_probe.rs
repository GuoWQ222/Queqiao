//! The macOS input and clipboard check for a CI runner or a test Mac: posts events through `Injector` and sees them
//! arrive with a listening event tap of its own (moves, a double click with its click count, the wheel, keys with
//! their modifier flags, typed text), checks the pointer's place and the test key's state, sets the local input
//! block and sees Queqiao's events still pass it, and sends text, an image and files from one `Clipboard` to another.
//! It types into whatever has the keyboard, so run it only where nothing else is open (a CI runner).
//!
//! Permissions: Accessibility for the process that runs it (posting events, the block's tap); the listening tap may
//! also need Input Monitoring. Without Accessibility it reports MAC_INPUT_SKIP, or fails with `--require`.
//! Usage: mac_input_probe [--require] [report file]. Last line: MAC_INPUT_PASS, MAC_INPUT_FAIL <what> or
//! MAC_INPUT_SKIP <why>.

#[cfg(not(target_os = "macos"))]
fn main() {
    println!("MAC_INPUT_SKIP macOS only");
}

#[cfg(target_os = "macos")]
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let require = args.iter().any(|arg| arg == "--require");
    let mut report = String::new();
    let verdict = probe::run(&mut report, require);
    report.push_str(&verdict);
    report.push('\n');
    if let Some(path) = args.iter().find(|arg| !arg.starts_with("--")) {
        let _ = std::fs::write(path, &report);
    }
    print!("{report}");
    if verdict.starts_with("MAC_INPUT_FAIL") {
        std::process::exit(1);
    }
}

#[cfg(target_os = "macos")]
mod probe {
    use std::ffi::c_void;
    use std::fmt::Write as _;
    use std::ptr::NonNull;
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    use objc2_core_foundation::{CFMachPort, CFRetained, CFRunLoop, kCFRunLoopCommonModes};
    use objc2_core_graphics::{
        CGEvent, CGEventField, CGEventTapLocation, CGEventTapOptions, CGEventTapPlacement,
        CGEventTapProxy, CGEventType,
    };
    use queqiao_core::protocol::{InputEvent, MouseButton};
    use queqiao_input::{
        ClipContent, Clipboard, INJECTED_MARK, Injector, LocalInputBlock, ScreenRect,
        accessibility_trusted, cursor_position, key_is_down, set_cursor_position,
    };

    /// What the listening tap saw: (event type, key code, click state, flags, user data, typed text, location).
    type Seen = (u32, i64, i64, u64, i64, String, (f64, f64));

    static SEEN: Mutex<Vec<Seen>> = Mutex::new(Vec::new());

    struct RunLoop(CFRetained<CFRunLoop>);
    unsafe impl Send for RunLoop {}

    unsafe extern "C-unwind" fn listen(
        _proxy: CGEventTapProxy,
        kind: CGEventType,
        event: NonNull<CGEvent>,
        _context: *mut c_void,
    ) -> *mut CGEvent {
        let e = Some(unsafe { event.as_ref() });
        let field = |f| CGEvent::integer_value_field(e, f);
        let mut units = [0u16; 8];
        let mut length = 0;
        unsafe {
            CGEvent::keyboard_get_unicode_string(
                e,
                units.len() as _,
                &mut length,
                units.as_mut_ptr(),
            )
        };
        let text = String::from_utf16_lossy(&units[..(length as usize).min(units.len())]);
        if let Ok(mut seen) = SEEN.lock() {
            seen.push((
                kind.0,
                field(CGEventField::KeyboardEventKeycode),
                field(CGEventField::MouseEventClickState),
                CGEvent::flags(e).0,
                field(CGEventField::EventSourceUserData),
                text,
                {
                    let at = CGEvent::location(e);
                    (at.x, at.y)
                },
            ));
        }
        event.as_ptr()
    }

    /// A listening tap at the session level (after the HID level, where the block's tap sits).
    fn start_listening() -> Option<RunLoop> {
        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mask = [1u32, 2, 5, 6, 10, 11, 12, 22]
                .iter()
                .fold(0u64, |mask, kind| mask | (1 << kind));
            let tap = unsafe {
                CGEvent::tap_create(
                    CGEventTapLocation::SessionEventTap,
                    CGEventTapPlacement::TailAppendEventTap,
                    CGEventTapOptions::ListenOnly,
                    mask,
                    Some(listen),
                    std::ptr::null_mut(),
                )
            };
            let Some(tap) = tap else {
                let _ = sender.send(None);
                return;
            };
            let (Some(source), Some(run_loop)) = (
                CFMachPort::new_run_loop_source(None, Some(&tap), 0),
                CFRunLoop::current(),
            ) else {
                let _ = sender.send(None);
                return;
            };
            run_loop.add_source(Some(&source), unsafe { kCFRunLoopCommonModes });
            CGEvent::tap_enable(&tap, true);
            let _ = sender.send(Some(RunLoop(run_loop.clone())));
            CFRunLoop::run();
            tap.invalidate();
        });
        receiver.recv().ok().flatten()
    }

    /// What a clipboard reported, short.
    fn shown(content: &Option<ClipContent>) -> String {
        match content {
            None => "nothing".into(),
            Some(ClipContent::Text(text)) => format!("text {text:?}"),
            Some(ClipContent::Image(bytes)) => format!("an image of {} bytes", bytes.len()),
            Some(ClipContent::Files(paths)) => format!("files {paths:?}"),
        }
    }

    fn settle() {
        std::thread::sleep(Duration::from_millis(150));
    }

    fn take_seen() -> Vec<Seen> {
        SEEN.lock()
            .map(|mut seen| std::mem::take(&mut *seen))
            .unwrap_or_default()
    }

    pub fn run(report: &mut String, require: bool) -> String {
        if !accessibility_trusted(false) {
            let why = "no Accessibility permission for this process";
            return if require {
                format!("MAC_INPUT_FAIL {why}")
            } else {
                format!("MAC_INPUT_SKIP {why}")
            };
        }
        let mut failures: Vec<String> = Vec::new();
        let mut check = |ok: bool, what: &str, report: &mut String| {
            let _ = writeln!(report, "{} {what}", if ok { "ok  " } else { "FAIL" });
            if !ok {
                failures.push(what.to_string());
            }
        };
        let listening = start_listening();
        let _ = writeln!(
            report,
            "listening tap: {}",
            if listening.is_some() {
                "set"
            } else {
                "refused (Input Monitoring?)"
            }
        );
        let start = cursor_position();
        // The main screen at 0,0; its size in points from the system, given here as the agent gives a capture's.
        let main = objc2_core_graphics::CGDisplayBounds(objc2_core_graphics::CGMainDisplayID());
        let screen = ScreenRect {
            left: 0,
            top: 0,
            width: main.size.width as u32,
            height: main.size.height as u32,
        };
        let injector = Injector::new(screen);
        let _ = writeln!(
            report,
            "input through {}; screen {:?}",
            injector.describe(),
            injector.screen()
        );

        // The pointer goes where the protocol says.
        let _ = injector.inject(&InputEvent::MouseMove { x: 16384, y: 16384 });
        settle();
        let expected = injector.screen().desktop_point(16384, 16384);
        let actual = cursor_position();
        check(
            (expected.0 - actual.0).abs() <= 2 && (expected.1 - actual.1).abs() <= 2,
            &format!("pointer at {actual:?}, expected {expected:?}"),
            report,
        );
        let _ = injector.inject(&InputEvent::MouseDelta { dx: 20, dy: 10 });
        settle();
        let moved = cursor_position();
        check(
            moved.0 > actual.0 && moved.1 > actual.1,
            &format!("relative move to {moved:?}"),
            report,
        );

        // A double click: the second press carries click state 2.
        take_seen();
        for _ in 0..2 {
            let _ = injector.inject(&InputEvent::MouseButton {
                button: MouseButton::Left,
                down: true,
            });
            let _ = injector.inject(&InputEvent::MouseButton {
                button: MouseButton::Left,
                down: false,
            });
        }
        let _ = injector.inject(&InputEvent::Wheel {
            delta: 120,
            horizontal: false,
        });
        settle();
        let seen = take_seen();
        if listening.is_some() {
            let presses: Vec<i64> = seen.iter().filter(|s| s.0 == 1).map(|s| s.2).collect();
            check(
                presses == [1, 2],
                &format!("double click states {presses:?}"),
                report,
            );
            check(seen.iter().any(|s| s.0 == 22), "wheel event seen", report);
            check(
                seen.iter().all(|s| s.4 == INJECTED_MARK),
                "every event marked as Queqiao's",
                report,
            );
        }

        // A click sent at once after its move lands where the move went, not where the pointer was (posted events
        // are queued: the session test's click once missed its window so).
        take_seen();
        let _ = injector.inject(&InputEvent::MouseMove { x: 49152, y: 49152 });
        for down in [true, false] {
            let _ = injector.inject(&InputEvent::MouseButton {
                button: MouseButton::Left,
                down,
            });
        }
        settle();
        let seen = take_seen();
        if listening.is_some() {
            let target = injector.screen().desktop_point(49152, 49152);
            let press = seen.iter().find(|s| s.0 == 1).map(|s| (s.6, s.2));
            check(
                press.is_some_and(|((x, y), clicks)| {
                    (x - f64::from(target.0)).abs() <= 2.0
                        && (y - f64::from(target.1)).abs() <= 2.0
                        && clicks == 1
                }),
                &format!(
                    "a click right after its move: {press:?} (place, click state), expected {target:?}"
                ),
                report,
            );
        }

        // Shift+A: a flags change, then A carrying Shift's flag; the test key's state.
        let key = |scancode, extended, down| InputEvent::Key {
            scancode,
            extended,
            down,
        };
        for event in [
            key(0x2A, false, true),
            key(0x1E, false, true),
            key(0x1E, false, false),
            key(0x2A, false, false),
        ] {
            let _ = injector.inject(&event);
        }
        let _ = injector.inject(&key(0x76, false, true));
        settle();
        check(key_is_down(0x87), "test key down", report);
        let _ = injector.inject(&key(0x76, false, false));
        settle();
        check(!key_is_down(0x87), "test key up", report);
        let _ = injector.type_text("é中😀\n");
        settle();
        let seen = take_seen();
        if listening.is_some() {
            let a = seen.iter().find(|s| s.0 == 10 && s.1 == 0x00);
            check(
                a.is_some_and(|s| s.3 & 0x2_0000 != 0),
                "A down with Shift's flag",
                report,
            );
            check(
                seen.iter().any(|s| s.0 == 12),
                "Shift as a flags change",
                report,
            );
            let typed: String = seen
                .iter()
                .filter(|s| s.0 == 10)
                .map(|s| s.5.clone())
                .collect();
            check(
                typed.contains("é中😀"),
                &format!("typed text arrived ({typed:?})"),
                report,
            );
        }

        // The local input block lets Queqiao's events through.
        match LocalInputBlock::start() {
            Ok(block) => {
                let _ = injector.inject(&InputEvent::MouseMove { x: 30000, y: 30000 });
                settle();
                let expected = injector.screen().desktop_point(30000, 30000);
                let actual = cursor_position();
                check(
                    (expected.0 - actual.0).abs() <= 2 && (expected.1 - actual.1).abs() <= 2,
                    "pointer moves with the local input blocked",
                    report,
                );
                let _ = writeln!(report, "local events swallowed: {}", block.swallowed());
            }
            Err(error) => check(false, &format!("local input block: {error}"), report),
        }
        drop(injector);
        set_cursor_position(start.0, start.1);
        if let Some(run_loop) = listening {
            run_loop.0.stop();
        }

        // The clipboard: what one sets, another one reports.
        match (Clipboard::start(), Clipboard::start()) {
            (Ok(writer), Ok(reader)) => {
                let wait = |reader: &Clipboard| {
                    let until = Instant::now() + Duration::from_secs(3);
                    while Instant::now() < until {
                        if let Some(content) = reader.changed() {
                            return Some(content);
                        }
                        std::thread::sleep(Duration::from_millis(50));
                    }
                    None
                };
                writer.set_text("Queqiao clipboard 中文".into());
                let came = wait(&reader);
                check(
                    came == Some(ClipContent::Text("Queqiao clipboard 中文".into())),
                    &format!(
                        "text from one clipboard to another (came: {})",
                        shown(&came)
                    ),
                    report,
                );
                check(
                    writer.changed().is_none(),
                    "its own text not reported back",
                    report,
                );
                // A 2x2 32-bit bitmap, bottom-up: blue, white / red, green.
                let mut dib = Vec::new();
                for value in [40u32, 2, 2] {
                    dib.extend_from_slice(&value.to_le_bytes());
                }
                dib.extend_from_slice(&1u16.to_le_bytes());
                dib.extend_from_slice(&32u16.to_le_bytes());
                for value in [0u32, 16, 0, 0, 0, 0] {
                    dib.extend_from_slice(&value.to_le_bytes());
                }
                dib.extend_from_slice(&[
                    255, 0, 0, 255, 255, 255, 255, 255, 0, 0, 255, 255, 0, 255, 0, 255,
                ]);
                writer.set(ClipContent::Image(dib.clone()));
                let came = wait(&reader);
                check(
                    came == Some(ClipContent::Image(dib)),
                    &format!(
                        "image from one clipboard to another (came: {})",
                        shown(&came)
                    ),
                    report,
                );
                let file = std::env::temp_dir().join("queqiao probe.txt");
                let _ = std::fs::write(&file, b"probe");
                let file = file.canonicalize().unwrap_or(file);
                writer.set(ClipContent::Files(vec![file.clone()]));
                let came = wait(&reader);
                check(
                    came == Some(ClipContent::Files(vec![file.clone()])),
                    &format!(
                        "files from one clipboard to another (came: {})",
                        shown(&came)
                    ),
                    report,
                );
                check(
                    queqiao_input::clipboard_files(None) == Some(vec![file]),
                    "files read once",
                    report,
                );
            }
            _ => check(false, "clipboard did not start", report),
        }
        if failures.is_empty() {
            "MAC_INPUT_PASS".into()
        } else {
            format!("MAC_INPUT_FAIL {}", failures.join("; "))
        }
    }
}
