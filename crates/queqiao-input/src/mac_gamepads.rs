//! Remote controllers on macOS. OpenJoystickDriver owns the virtual HID device and its Apple entitlement.
//! Its signed `ojd virtual feed` reads complete, newline-delimited states, one process per controller.

use queqiao_core::protocol::{GamepadState, gamepad};
use semver::Version;

// The released CLI and hybrid Xbox Bluetooth/GIP profile supported by this adapter.
const MIN_DRIVER: Version = Version::new(0, 7, 1);

fn status_ready(status: &str) -> bool {
    let running = status
        .lines()
        .filter_map(|line| line.strip_prefix("service\trunning\t"))
        .filter_map(|version| Version::parse(version.strip_prefix('v').unwrap_or(version)).ok())
        .any(|version| version.pre.is_empty() && version >= MIN_DRIVER);
    let virtual_output = status
        .lines()
        .filter_map(|line| line.strip_prefix("virtual-device\tenabled\t"))
        .any(|backend| !backend.is_empty() && backend != "off" && !backend.starts_with("error:"));
    running && virtual_output
}

fn frame(state: &GamepadState) -> String {
    const BUTTONS: [(u16, &str); 11] = [
        (gamepad::A, "South"),
        (gamepad::B, "East"),
        (gamepad::X, "West"),
        (gamepad::Y, "North"),
        (gamepad::LEFT_SHOULDER, "LeftShoulder"),
        (gamepad::RIGHT_SHOULDER, "RightShoulder"),
        (gamepad::LEFT_THUMB, "LeftStickClick"),
        (gamepad::RIGHT_THUMB, "RightStickClick"),
        (gamepad::START, "Start"),
        (gamepad::BACK, "Back"),
        (gamepad::GUIDE, "Guide"),
    ];
    const DPAD: [(u16, &str); 4] = [
        (gamepad::DPAD_UP, "DpadUp"),
        (gamepad::DPAD_DOWN, "DpadDown"),
        (gamepad::DPAD_LEFT, "DpadLeft"),
        (gamepad::DPAD_RIGHT, "DpadRight"),
    ];
    let pressed = |names: &[(u16, &str)]| {
        names
            .iter()
            .filter(|(bit, _)| state.buttons & bit != 0)
            .map(|(_, name)| format!("\"{name}\""))
            .collect::<Vec<_>>()
            .join(",")
    };
    let axis = |v: i16| f32::from(v) / if v < 0 { 32768.0 } else { 32767.0 };
    format!(
        concat!(
            "{{\"buttons\":[{}],\"dpad\":[{}],\"axes\":{{",
            "\"LeftStickX\":{},\"LeftStickY\":{},\"RightStickX\":{},\"RightStickY\":{},",
            "\"LeftTrigger\":{},\"RightTrigger\":{}}}}}\n"
        ),
        pressed(&BUTTONS),
        pressed(&DPAD),
        axis(state.left_x),
        -axis(state.left_y),
        axis(state.right_x),
        -axis(state.right_y),
        f32::from(state.left_trigger) / 255.0,
        f32::from(state.right_trigger) / 255.0
    )
}

mod host {
    use super::frame;
    use queqiao_core::protocol::GamepadState;
    use std::io::{self, Write};
    use std::process::{Child, Command, Stdio};
    use std::sync::mpsc::{SyncSender, sync_channel};
    use std::time::{Duration, Instant};
    #[cfg(target_os = "macos")]
    use {
        super::{MIN_DRIVER, status_ready},
        queqiao_core::protocol::MAX_GAMEPADS,
        std::os::unix::process::CommandExt,
    };

    #[cfg(target_os = "macos")]
    fn ojd() -> Command {
        let mut command =
            Command::new("/Applications/OpenJoystickDriver.app/Contents/MacOS/OpenJoystickDriver");
        // The signed app dispatches its CLI by argv[0], exactly as its optional `ojd` symlink does.
        command.arg0("ojd").stderr(Stdio::null());
        command
    }

    struct Feed {
        input: SyncSender<GamepadState>,
        child: Child,
    }

    impl Feed {
        fn start(command: &mut Command) -> io::Result<Self> {
            let mut child = command
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .spawn()?;
            let mut stdin = child.stdin.take().expect("requested a piped stdin");
            // Backpressure in a local driver must never delay the session's video or input loop.
            let (input, states) = sync_channel(64);
            if let Err(error) = std::thread::Builder::new()
                .name("gamepad input".into())
                .spawn(move || {
                    for state in states {
                        if stdin.write_all(frame(&state).as_bytes()).is_err() {
                            break;
                        }
                    }
                })
            {
                let _ = child.kill();
                let _ = child.wait();
                return Err(error);
            }
            Ok(Self { input, child })
        }

        fn check(&mut self) -> io::Result<()> {
            if let Some(exit) = self.child.try_wait()? {
                return Err(io::Error::other(format!(
                    "OpenJoystickDriver feed exited ({exit})"
                )));
            }
            Ok(())
        }

        fn send(&mut self, state: &GamepadState) -> io::Result<()> {
            self.check()?;
            self.input.try_send(*state).map_err(io::Error::other)
        }

        fn close(mut self) {
            // EOF releases the virtual device. Reap asynchronously so a stopped driver cannot stall the session.
            drop(self.input);
            std::thread::spawn(move || {
                let deadline = Instant::now() + Duration::from_secs(3);
                while Instant::now() < deadline {
                    match self.child.try_wait() {
                        Ok(Some(_)) => return,
                        Ok(None) => std::thread::sleep(Duration::from_millis(20)),
                        Err(_) => break,
                    }
                }
                let _ = self.child.kill();
                let _ = self.child.wait();
            });
        }
    }

    #[cfg(target_os = "macos")]
    #[derive(Default)]
    pub struct Gamepads {
        feeds: [Option<Feed>; MAX_GAMEPADS as usize],
        retry_after: [Option<Instant>; MAX_GAMEPADS as usize],
    }

    #[cfg(target_os = "macos")]
    impl Gamepads {
        pub fn new() -> Self {
            Self::default()
        }

        pub fn available() -> Result<u8, String> {
            let output = ojd().args(["--timeout", "0.5", "--plain", "status"]).output()
                .map_err(|_| format!("Install and open OpenJoystickDriver {MIN_DRIVER} or later in /Applications on this Mac, then reconnect"))?;
            if output.status.success() && status_ready(&String::from_utf8_lossy(&output.stdout)) {
                Ok(MAX_GAMEPADS)
            } else {
                Err(format!(
                    "Open OpenJoystickDriver {MIN_DRIVER} or later on this Mac, finish setup and enable virtual gamepad output, then reconnect"
                ))
            }
        }

        pub fn state(&mut self, index: u8, state: &GamepadState) -> Result<(), String> {
            let slot = usize::from(index);
            let Some(feed) = self.feeds.get_mut(slot) else {
                return Err("invalid game controller slot".into());
            };
            if self.retry_after[slot].is_some_and(|at| at > Instant::now()) {
                return Err("OpenJoystickDriver is recovering".into());
            }
            let result = (|| {
                if feed.is_none() {
                    *feed = Some(Feed::start(ojd().args([
                        "--json",
                        "virtual",
                        "feed",
                        "--as",
                        "sdl-compatible",
                    ]))?);
                }
                feed.as_mut().unwrap().send(state)
            })();
            if let Err(error) = result {
                if let Some(failed) = feed.take() {
                    failed.close();
                }
                self.retry_after[slot] = Some(Instant::now() + Duration::from_secs(1));
                return Err(format!(
                    "OpenJoystickDriver could not accept controller {}: {error}",
                    slot + 1
                ));
            }
            Ok(())
        }

        pub fn gone(&mut self, index: u8) {
            let slot = usize::from(index);
            if let Some(retry) = self.retry_after.get_mut(slot) {
                *retry = None;
            }
            if let Some(feed) = self.feeds.get_mut(slot).and_then(Option::take) {
                feed.close();
            }
        }

        /// A driver may exit after accepting the first report, while the user is holding a button.
        pub fn take_failure(&mut self) -> Option<(u8, String)> {
            for (slot, feed) in self.feeds.iter_mut().enumerate() {
                if let Some(driver) = feed
                    && let Err(error) = driver.check()
                {
                    let failed = feed.take().expect("checked a live feed");
                    failed.close();
                    self.retry_after[slot] = Some(Instant::now() + Duration::from_secs(1));
                    return Some((slot as u8, error.to_string()));
                }
            }
            None
        }
    }

    #[cfg(target_os = "macos")]
    impl Drop for Gamepads {
        fn drop(&mut self) {
            for feed in self.feeds.iter_mut().filter_map(Option::take) {
                feed.close();
            }
        }
    }
    #[cfg(test)]
    mod tests {
        use super::*;
        use queqiao_core::protocol::gamepad;
        use std::io::Read;

        // Re-executed in a child process with a real stdin pipe by `delivers_states_and_closes`. In ordinary
        // test runs the child-only path is absent. A file written after EOF witnesses the device's lifetime.
        #[test]
        fn driver_reader() {
            let Some(path) = std::env::var_os("QQ_TEST_CONTROLLER_REPORTS") else {
                return;
            };
            let mut reports = String::new();
            std::io::stdin().read_to_string(&mut reports).unwrap();
            std::fs::write(path, reports).unwrap();
        }

        #[test]
        fn detects_a_driver_exit_without_another_input() {
            let mut command = Command::new(std::env::current_exe().unwrap());
            command
                .args(["--exact", "mac_gamepads::host::tests::driver_reader"])
                .env_remove("QQ_TEST_CONTROLLER_REPORTS");
            let mut feed = Feed::start(&mut command).unwrap();
            let deadline = Instant::now() + Duration::from_secs(5);
            while feed.check().is_ok() {
                assert!(Instant::now() < deadline, "driver exit was not reported");
                std::thread::sleep(Duration::from_millis(10));
            }
            feed.close();
        }

        #[test]
        fn delivers_states_and_closes() {
            let root = std::env::temp_dir().join(format!(
                "queqiao-gamepad-feed-{}-{:?}",
                std::process::id(),
                std::thread::current().id()
            ));
            std::fs::create_dir(&root).unwrap();
            let spawn = |slot: &str| {
                let mut cmd = Command::new(std::env::current_exe().unwrap());
                cmd.args(["--exact", "mac_gamepads::host::tests::driver_reader"])
                    .env("QQ_TEST_CONTROLLER_REPORTS", root.join(slot));
                Feed::start(&mut cmd).unwrap()
            };
            let wait_for = |slot: &str, body: &str| {
                let deadline = Instant::now() + Duration::from_secs(5);
                loop {
                    if std::fs::read_to_string(root.join(slot)).ok().as_deref() == Some(body) {
                        break;
                    }
                    assert!(
                        Instant::now() < deadline,
                        "feed {slot} did not close with the expected reports"
                    );
                    std::thread::sleep(Duration::from_millis(10));
                }
            };
            let mut first = spawn("first");
            let mut second = spawn("second");
            let pressed = GamepadState {
                buttons: gamepad::A,
                ..Default::default()
            };
            let rest = GamepadState::default();
            first.send(&pressed).unwrap();
            first.send(&rest).unwrap();
            first.close();
            wait_for("first", &(frame(&pressed) + &frame(&rest)));
            assert!(!root.join("second").exists());
            second.send(&rest).unwrap();
            second.close();
            wait_for("second", &frame(&rest));
            for slot in ["first", "second"] {
                std::fs::remove_file(root.join(slot)).unwrap();
            }
            std::fs::remove_dir(root).unwrap();
        }
    }
}

#[cfg(target_os = "macos")]
pub use host::Gamepads;

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn requires_running_service_and_virtual_output() {
        let ready = "service\trunning\t0.7.1\nvirtual-device\tenabled\tautomatic";
        assert!(status_ready(ready));
        for (old, new) in [
            ("running", "stopped"),
            ("enabled", "disabled"),
            ("automatic", "off"),
            ("automatic", "error: device unavailable"),
        ] {
            assert!(!status_ready(&ready.replace(old, new)));
        }
        for version in ["0.7.1+build.1.7.sha.0123ab", "v0.7.1", "0.10.0", "1.0.0"] {
            assert!(status_ready(&ready.replace("0.7.1", version)), "{version}");
        }
        for version in [
            "",
            "unknown",
            "0.7.0",
            "0.7.1-alpha.2",
            "1.0.0-rc.1",
            "0.7.1+",
            "0.7.1 extra",
        ] {
            assert!(!status_ready(&ready.replace("0.7.1", version)), "{version}");
        }
    }
    #[test]
    fn maps_face_buttons_diagonal_triggers_and_signed_stick_limits() {
        let state = GamepadState {
            buttons: gamepad::A
                | gamepad::X
                | gamepad::GUIDE
                | gamepad::DPAD_UP
                | gamepad::DPAD_LEFT,
            left_x: i16::MIN,
            left_y: i16::MAX,
            right_x: i16::MAX,
            right_y: i16::MIN,
            left_trigger: 0,
            right_trigger: 255,
        };
        assert_eq!(
            frame(&state),
            "{\"buttons\":[\"South\",\"West\",\"Guide\"],\"dpad\":[\"DpadUp\",\"DpadLeft\"],\"axes\":{\"LeftStickX\":-1,\"LeftStickY\":-1,\"RightStickX\":1,\"RightStickY\":1,\"LeftTrigger\":0,\"RightTrigger\":1}}\n"
        );
        assert!(frame(&GamepadState::default()).starts_with("{\"buttons\":[],\"dpad\":[]"));
    }
}
