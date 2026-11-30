//! A probe of macOS virtual screens for a Mac or a macOS CI runner. Each step prints a PASS, FAIL or SKIP line; the
//! exit code is 1 when any step failed.
//!
//!   cargo run -p queqiao-vdisplay --example mac_vdisplay_probe [-- --super] [--bare]
//!
//! The steps: a 1920x1080 virtual screen made (held by a helper process: this program started again with
//! `--virtual-screen`), found among the screens with its 1x and HiDPI modes, its scale set both ways, one picture of
//! it where Screen Recording is granted (SKIP without it); with `--super` it is made the only screen (this Mac's own
//! mirror it), darkened and put back; a second screen beside it; one removed; one whose helper is killed, as a crash
//! would end it; the first removed. Each removal is checked here and in a fresh process (`--list-screens`), which
//! knows nothing of this one.
//!
//! The steps run on a worker thread while the main thread runs AppKit's event loop, as in the agent (its session
//! threads and the GUI's loop); `--bare` runs them on the main thread with no event loop instead.
//!
//! Needs a logged-in GUI session (a WindowServer: hosted macOS runners have one, a plain SSH login to a Mac without a
//! signed-in person does not) and macOS 11 or later. `--super` changes the screen layout for a few seconds.

#[cfg(not(target_os = "macos"))]
fn main() {
    println!("SKIP mac_vdisplay_probe: macOS only");
}

#[cfg(target_os = "macos")]
fn main() {
    // The helpers are this program: they never get past this line.
    queqiao_vdisplay::run_helper_if_asked();
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|arg| arg == "--list-screens") {
        mac::list_screens();
        return;
    }
    let with_super = args.iter().any(|arg| arg == "--super");
    if args.iter().any(|arg| arg == "--bare") {
        println!("INFO the steps run on the main thread, with no event loop");
        std::process::exit(mac::run(with_super));
    }
    println!(
        "INFO the steps run on a worker thread while the main thread runs AppKit's event loop"
    );
    std::thread::spawn(move || std::process::exit(mac::run(with_super)));
    mac::run_event_loop();
}

#[cfg(target_os = "macos")]
mod mac {
    use std::time::{Duration, Instant};

    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy};
    use objc2_core_graphics::{
        CGDisplayBounds, CGImage, CGMainDisplayID, CGPreflightScreenCaptureAccess,
    };
    use queqiao_capture::display_mode::{screen_index_of, screen_mode, screen_modes, set_scale};
    use queqiao_vdisplay::{
        INFO_TERMINATED, Mode, MonitorConfig, MonitorInfo, VirtualDisplay, available, topology,
    };

    #[derive(Default)]
    struct Report {
        failed: bool,
    }

    impl Report {
        fn pass(&mut self, step: &str, detail: impl AsRef<str>) {
            println!("PASS {step}: {}", detail.as_ref());
        }

        fn fail(&mut self, step: &str, detail: impl AsRef<str>) {
            self.failed = true;
            println!("FAIL {step}: {}", detail.as_ref());
        }

        fn skip(&mut self, step: &str, detail: impl AsRef<str>) {
            println!("SKIP {step}: {}", detail.as_ref());
        }

        fn check(&mut self, step: &str, ok: bool, detail: impl AsRef<str>) {
            if ok {
                self.pass(step, detail)
            } else {
                self.fail(step, detail)
            }
        }
    }

    /// AppKit's event loop on this (the main) thread, as the agent's GUI runs it; the steps end the process.
    pub fn run_event_loop() {
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        let app = NSApplication::sharedApplication(mtm);
        app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
        app.run();
    }

    /// `--list-screens`: this fresh process' view of the online screens.
    pub fn list_screens() {
        let ids: Vec<String> = topology::online().iter().map(u32::to_string).collect();
        println!("online {}", ids.join(","));
    }

    /// The online screens as a fresh process sees them.
    fn fresh_online() -> Option<Vec<u32>> {
        let program = std::env::current_exe().ok()?;
        let out = std::process::Command::new(program)
            .arg("--list-screens")
            .output()
            .ok()?;
        let text = String::from_utf8_lossy(&out.stdout);
        let line = text.lines().find_map(|line| line.strip_prefix("online"))?;
        Some(
            line.trim()
                .split(',')
                .filter_map(|id| id.trim().parse().ok())
                .collect(),
        )
    }

    fn wait(limit: Duration, mut done: impl FnMut() -> bool) -> bool {
        let started = Instant::now();
        while started.elapsed() < limit {
            if done() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        done()
    }

    fn system() -> String {
        std::process::Command::new("sw_vers")
            .arg("-productVersion")
            .output()
            .ok()
            .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_string())
            .unwrap_or_else(|| "unknown".into())
    }

    /// Display `id` gone, here (within `limit`) and in a fresh process: whether it is, and the line saying so.
    fn gone(id: u32, started: Instant, limit: Duration) -> (bool, String) {
        let here = wait(limit, || !topology::is_online(id));
        let fresh = fresh_online();
        let fresh_gone = fresh.as_ref().is_some_and(|ids| !ids.contains(&id));
        (
            here && fresh_gone,
            format!(
                "display {id} here {} after {} ms; a fresh process sees online {fresh:?}",
                if here { "offline" } else { "still online" },
                started.elapsed().as_millis()
            ),
        )
    }

    pub fn run(with_super: bool) -> i32 {
        let mut report = Report::default();
        println!(
            "INFO macOS {} on {}; screens online {:?}, main {}",
            system(),
            std::env::consts::ARCH,
            topology::online(),
            CGMainDisplayID()
        );
        for line in topology::pending_restore() {
            println!("INFO {line}");
        }
        if let Err(error) = available() {
            report.fail("classes", error.message());
            return 1;
        }
        report.pass(
            "classes",
            "CGVirtualDisplay and its descriptor, mode and settings classes answer",
        );
        let driver = match VirtualDisplay::open() {
            Ok(driver) => driver,
            Err(error) => {
                report.fail("open", error.message());
                return 1;
            }
        };
        let config = MonitorConfig::new(7, Mode::new(1920, 1080, 60))
            .hidpi(true)
            .dpi(96);
        let made = Instant::now();
        let info = match driver.add_monitor(&config) {
            Ok(info) => info,
            Err(error) => {
                report.fail("make", error.message());
                return 1;
            }
        };
        report.pass(
            "make",
            format!(
                "display {} online after {} ms, {} modes given, held by helper process {:?}",
                info.display_id,
                made.elapsed().as_millis(),
                info.mode_count,
                driver.helper_pid(info.monitor_id)
            ),
        );
        let bounds = CGDisplayBounds(info.display_id);
        let fresh = fresh_online();
        report.check(
            "listed",
            topology::online().contains(&info.display_id)
                && fresh
                    .as_ref()
                    .is_some_and(|ids| ids.contains(&info.display_id)),
            format!(
                "online here at {},{} size {}x{} points; a fresh process sees online {fresh:?}",
                bounds.origin.x, bounds.origin.y, bounds.size.width, bounds.size.height
            ),
        );
        modes_and_scale(&mut report, &info);
        picture(&mut report, &info);
        if with_super {
            super_screen(&mut report, &info);
        }
        second_screen(&mut report, &driver);
        killed_helper(&mut report, &driver);

        let id = info.display_id;
        let started = Instant::now();
        let removed = driver.remove_monitor(info.monitor_id);
        let (is_gone, line) = gone(id, started, Duration::from_secs(2));
        report.check(
            "remove",
            removed.is_ok() && is_gone,
            format!(
                "{line}; remove_monitor: {:?}",
                removed.map_err(|e| e.message())
            ),
        );
        if with_super {
            let back = topology::restore();
            topology::forget();
            report.check(
                "layout after",
                back.is_ok() && !topology::online().contains(&id),
                format!(
                    "{back:?}; main {}, online {:?}",
                    CGMainDisplayID(),
                    topology::online()
                ),
            );
        }
        i32::from(report.failed)
    }

    /// The screen's modes (1x and HiDPI of 1920x1080) and its scale set both ways with the same pixels.
    fn modes_and_scale(report: &mut Report, info: &MonitorInfo) {
        let modes = screen_modes(info.display_id);
        let flat = modes.iter().any(|m| m.pixels == (1920, 1080) && !m.hidpi());
        let hidpi = modes.iter().any(|m| m.pixels == (1920, 1080) && m.hidpi());
        report.check(
            "modes",
            flat && hidpi,
            format!(
                "{} modes; 1920x1080 at 1x: {flat}, as HiDPI: {hidpi}; now {:?}",
                modes.len(),
                screen_mode(info.display_id)
            ),
        );
        for (scale, wanted) in [(200u16, 200u16), (100, 100)] {
            match set_scale(info.display_id, (1920, 1080), scale) {
                Ok(taken) => {
                    let now = screen_mode(info.display_id);
                    report.check(
                        &format!("scale {scale} %"),
                        taken == wanted && now.is_some_and(|m| m.pixels == (1920, 1080)),
                        format!("took {taken} %, mode now {now:?}"),
                    );
                }
                Err(error) => report.fail(&format!("scale {scale} %"), error),
            }
        }
    }

    /// One picture of the screen, where Screen Recording is granted.
    fn picture(report: &mut Report, info: &MonitorInfo) {
        if !CGPreflightScreenCaptureAccess() {
            report.skip("picture", "Screen Recording is not granted to this program");
            return;
        }
        #[allow(deprecated)]
        let picture = objc2::rc::autoreleasepool(|_| {
            objc2_core_graphics::CGDisplayCreateImage(info.display_id)
        });
        match picture {
            Some(image) => {
                let size = (CGImage::width(Some(&image)), CGImage::height(Some(&image)));
                report.check(
                    "picture",
                    size.0 > 0 && size.1 > 0,
                    format!("{}x{} pixels", size.0, size.1),
                );
            }
            None => report.fail("picture", "Screen Recording is granted but no picture came"),
        }
    }

    /// A second screen beside the first (its own helper), then removed.
    fn second_screen(report: &mut Report, driver: &VirtualDisplay) {
        let config = MonitorConfig::new(8, Mode::new(1280, 720, 60));
        let info = match driver.add_monitor(&config) {
            Ok(info) => info,
            Err(error) => {
                report.fail("second screen", error.message());
                return;
            }
        };
        report.check(
            "second screen",
            driver.list().is_ok_and(|list| list.len() == 2),
            format!(
                "display {} online beside the first; online {:?}",
                info.display_id,
                topology::online()
            ),
        );
        let started = Instant::now();
        let removed = driver.remove_monitor(info.monitor_id);
        let (is_gone, line) = gone(info.display_id, started, Duration::from_secs(2));
        report.check(
            "second removed",
            removed.is_ok() && is_gone,
            format!(
                "{line}; remove_monitor: {:?}",
                removed.map_err(|e| e.message())
            ),
        );
    }

    /// A screen whose helper is killed, as a crash would end it: the screen goes, and the list says it ended.
    fn killed_helper(report: &mut Report, driver: &VirtualDisplay) {
        let config = MonitorConfig::new(9, Mode::new(1280, 800, 60));
        let info = match driver.add_monitor(&config) {
            Ok(info) => info,
            Err(error) => {
                report.fail("helper killed", error.message());
                return;
            }
        };
        let Some(pid) = driver.helper_pid(info.monitor_id) else {
            report.fail("helper killed", "no helper process");
            return;
        };
        let started = Instant::now();
        let killed = std::process::Command::new("kill")
            .args(["-9", &pid.to_string()])
            .status()
            .is_ok_and(|status| status.success());
        let (is_gone, line) = gone(info.display_id, started, Duration::from_secs(5));
        let noticed = wait(Duration::from_secs(2), || {
            driver.list().is_ok_and(|list| {
                list.iter()
                    .any(|m| m.monitor_id == 9 && m.flags & INFO_TERMINATED != 0)
            })
        });
        report.check(
            "helper killed",
            killed && is_gone && noticed,
            format!("helper {pid} killed: {killed}; {line}; noticed as ended: {noticed}"),
        );
        let removed = driver.remove_monitor(info.monitor_id);
        report.check(
            "killed removed",
            removed.is_ok(),
            format!(
                "remove_monitor afterwards: {:?}",
                removed.map_err(|e| e.message())
            ),
        );
    }

    /// Super Screen's arrangement: the virtual screen made the only one and the layout put back with it still there.
    fn super_screen(report: &mut Report, info: &MonitorInfo) {
        let before_main = CGMainDisplayID();
        let only = wait(Duration::from_secs(8), || topology::only(info).is_ok());
        if !only {
            report.fail("only", format!("{:?}", topology::only(info)));
            return;
        }
        let settled = queqiao_vdisplay::settle::keep_only(
            queqiao_vdisplay::settle::Settle::default(),
            || topology::others_active(info).map_err(|e| e.message()),
            || topology::only(info).map_err(|e| e.message()),
        );
        report.check(
            "only",
            settled.is_ok() && CGMainDisplayID() == info.display_id,
            format!(
                "{settled:?}; main {} (was {before_main}), capture index {:?}",
                CGMainDisplayID(),
                screen_index_of(info.display_id)
            ),
        );
        report.check(
            "saved layout",
            topology::saved_layout(),
            "the layout before is in its file",
        );
        let dark = topology::set_dark(info, true).and_then(|()| topology::set_dark(info, false));
        report.check("dark", dark.is_ok(), format!("{dark:?}"));
        let back = topology::restore();
        report.check(
            "restore",
            back.is_ok() && CGMainDisplayID() == before_main,
            format!("{back:?}; main {} (was {before_main})", CGMainDisplayID()),
        );
    }
}
