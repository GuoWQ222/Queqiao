//! Tests (Windows, started in the person's session by scripts\run_in_session.ps1): shows two security notices as the
//! agent does (`show_alert`, the second a moment after the first, to be added to the same window), then waits while
//! the test reads, pictures and closes the window. Ends when `seconds` have passed.
//!
//! Usage: `alert_probe [seconds=60]`. On other platforms it does nothing.

fn main() {
    #[cfg(windows)]
    {
        use windows::Win32::UI::HiDpi::{
            DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
        };
        // As the agent (its manifest): per-monitor DPI.
        let _ =
            unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
        let seconds = std::env::args()
            .nth(1)
            .and_then(|s| s.parse().ok())
            .unwrap_or(60u64);
        queqiao_display::show_alert(
            "A new device, ALERT-PROBE-1, logged in to your account. If that was not you, change your password and take it out of the account. (test)",
        );
        std::thread::sleep(std::time::Duration::from_secs(2));
        queqiao_display::show_alert(
            "ALERT-PROBE-2 logged in again with a new device key. If that was not you, change your password and take it out of the account. (test)",
        );
        println!("ALERT_SHOWN");
        std::thread::sleep(std::time::Duration::from_secs(seconds));
    }
}
