//! The service's log: standard error, which launchd writes to `/Library/Logs/Queqiao/service.log` (the LaunchDaemon's
//! StandardErrorPath; Console.app shows it). The service and its update step write to it at once, so each line goes
//! in one write. Nothing secret goes in it.

use std::io::Write;

pub fn line(text: &str) {
    let line = format!(
        "[{} {}] {text}\n",
        queqiao_core::local_time_minutes(),
        std::process::id()
    );
    let _ = std::io::stderr().lock().write_all(line.as_bytes());
}
