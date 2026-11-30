//! A probe of macOS virtual screens for a Mac or a macOS CI runner: makes a virtual screen, finds it among the screens
//! with its modes, sets its scale both ways, takes one picture of it where Screen Recording is granted, and removes it;
//! with `--super`, also makes it the only screen (this Mac's own mirror it) and puts the layout back. Each step prints
//! a PASS, FAIL or SKIP line; the exit code is 1 when any step failed.
//!
//!   cargo run -p queqiao-vdisplay --example mac_vdisplay_probe [-- --super]
//!
//! Needs a logged-in GUI session (a WindowServer: hosted macOS runners have one, a plain SSH login to a Mac without a
//! signed-in person does not) and macOS 11 or later. The picture needs the Screen Recording permission for the program
//! that runs it (SKIP without it). `--super` changes the screen layout for a few seconds.

#[cfg(not(target_os = "macos"))]
fn main() {
    println!("SKIP mac_vdisplay_probe: macOS only");
}

#[cfg(target_os = "macos")]
fn main() {
    std::process::exit(mac::run(std::env::args().any(|arg| arg == "--super")));
}

#[cfg(target_os = "macos")]
mod mac {
    use std::time::{Duration, Instant};

    use objc2_core_graphics::{
        CGDisplayBounds, CGImage, CGMainDisplayID, CGPreflightScreenCaptureAccess,
    };
    use queqiao_capture::display_mode::{screen_index_of, screen_mode, screen_modes, set_scale};
    use queqiao_vdisplay::{Mode, MonitorConfig, VirtualDisplay, available, topology};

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
                "display {} online after {} ms, {} modes given",
                info.display_id,
                made.elapsed().as_millis(),
                info.mode_count
            ),
        );
        let bounds = CGDisplayBounds(info.display_id);
        report.check(
            "listed",
            topology::online().contains(&info.display_id),
            format!(
                "among the online screens at {},{} size {}x{} points",
                bounds.origin.x, bounds.origin.y, bounds.size.width, bounds.size.height
            ),
        );

        let modes = screen_modes(info.display_id);
        let flat = modes.iter().any(|m| m.pixels == (1920, 1080) && !m.hidpi());
        let hidpi = modes.iter().any(|m| m.pixels == (1920, 1080) && m.hidpi());
        report.check(
            "modes",
            flat && hidpi,
            format!(
                "{} modes; 1920x1080 at 1x: {flat}, as HiDPI: {hidpi}",
                modes.len()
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

        if CGPreflightScreenCaptureAccess() {
            // In a pool of its own, as the library's calls: nothing of the screen may wait in the thread's pool.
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
        } else {
            report.skip("picture", "Screen Recording is not granted to this program");
        }

        if with_super {
            super_screen(&mut report, &info);
        }

        // Its object's references just before (1: only ours, so the release takes the screen away).
        let id = info.display_id;
        let references = driver.references(info.monitor_id);
        let removing = Instant::now();
        let removed = driver.remove_monitor(info.monitor_id);
        let gone = !topology::is_online(id);
        report.check(
            "remove",
            removed.is_ok() && gone,
            format!(
                "display {id} {} {} ms after its release (references before: {references:?}){}",
                if gone { "offline" } else { "still online" },
                removing.elapsed().as_millis(),
                removed
                    .err()
                    .map(|e| format!("; {}", e.message()))
                    .unwrap_or_default()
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

    /// Super Screen's arrangement: the virtual screen made the only one and the layout put back with it still there.
    fn super_screen(report: &mut Report, info: &queqiao_vdisplay::MonitorInfo) {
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
