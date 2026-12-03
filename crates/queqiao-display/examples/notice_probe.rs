//! Tests (Windows, in the person's session through scripts\run_in_session.ps1): shows two notices as Queqiao's
//! notifications (toast.rs), an account notice with its buttons and then a security notice, as the agent would for a
//! new device and for port mapping, with test names. Prints NOTICE_SHOWN, or NOTICE_FAIL and why; then waits `seconds`
//! while the test takes its picture. Clicks reach nothing here (no tray).
//!
//! Usage: `notice_probe [seconds=20]`. On other platforms it does nothing.

fn main() {
    #[cfg(windows)]
    {
        use queqiao_core::text::{tr, trf};
        use queqiao_display::Notice;
        use windows::Win32::UI::HiDpi::{
            DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
        };
        let _ =
            unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
        let seconds = std::env::args()
            .nth(1)
            .and_then(|s| s.parse().ok())
            .unwrap_or(20u64);
        let account = Notice::account(
            tr("New device on your account"),
            &trf(
                "A new device, {name}, logged in to your account. If that was not you, change your password and take it out of the account.",
                &[("name", "NOTICE-PROBE (test)")],
            ),
        );
        let security = Notice::security(
            tr("Port mapping"),
            &trf(
                "{device} reaches {target} from this PC through port mapping.",
                &[
                    ("device", "NOTICE-PROBE (test)"),
                    ("target", "192.0.2.1:80"),
                ],
            ),
        );
        for notice in [account, security] {
            if let Err(error) = queqiao_display::show_notification(&notice) {
                println!("NOTICE_FAIL {error}");
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(800));
        }
        println!("NOTICE_SHOWN");
        std::thread::sleep(std::time::Duration::from_secs(seconds));
    }
}
