//! Windows: whether the privacy screen stays over the shell's own surfaces that the phone's side rail opens: Task View
//! (Win+Tab), Show desktop (Win+D) and Start (the Windows key). A user's report, 2026-12-07: tapping the rail's buttons
//! uncovered the controlled PC's monitor. The privacy screen is a topmost window, and the shell draws those surfaces
//! in bands above the topmost windows; a process whose token has UIAccess (the on-screen keyboard's band) is above
//! them.
//!
//! Run as SYSTEM (a scheduled task): `privacy_band_probe launch <out folder>` starts this program in the console
//! session twice with the signed-in person's token at High integrity, as the service starts the agent: once as now,
//! once with UIAccess. Each run (`probe <out file> <label>`) shows the privacy screen, presses each key combination,
//! lists the windows over the privacy screen (visible, not cloaked, overlapping it, with their band) and undoes it.
//! Writes <out>\band_<label>.txt; prints them all.

#[cfg(not(windows))]
fn main() {}

#[cfg(windows)]
fn main() {
    let args: Vec<String> = std::env::args().collect();
    match args.get(1).map(String::as_str) {
        Some("launch") => win::launch(&args[2]),
        Some("probe") => win::probe(&args[2], &args[3]),
        _ => eprintln!("usage: privacy_band_probe launch <out folder> | probe <out file> <label>"),
    }
}

#[cfg(windows)]
mod win {
    use std::fmt::Write as _;
    use std::time::{Duration, Instant};

    use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND, RECT};
    use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
    use windows::Win32::Graphics::Gdi::{GetDC, GetPixel, ReleaseDC};
    use windows::Win32::Security::{
        DuplicateTokenEx, GetTokenInformation, SecurityImpersonation, SetTokenInformation,
        TOKEN_ALL_ACCESS, TOKEN_QUERY, TokenPrimary, TokenUIAccess,
    };
    use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
    use windows::Win32::System::RemoteDesktop::{WTSGetActiveConsoleSessionId, WTSQueryUserToken};
    use windows::Win32::System::Threading::{
        CreateProcessAsUserW, GetCurrentProcess, OpenProcessToken, PROCESS_INFORMATION,
        STARTUPINFOW, WaitForSingleObject,
    };
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY,
        KEYEVENTF_KEYUP, SendInput, VIRTUAL_KEY, VK_ESCAPE, VK_LWIN, VK_TAB,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        DispatchMessageW, GW_HWNDFIRST, GW_HWNDNEXT, GW_HWNDPREV, GetClassNameW,
        GetForegroundWindow, GetWindow, GetWindowRect, GetWindowTextW, IsIconic, IsWindowVisible,
        MSG, PM_REMOVE, PeekMessageW, TranslateMessage,
    };
    use windows::core::{PCWSTR, PWSTR, s, w};

    pub fn launch(out: &str) {
        let exe = std::env::current_exe().expect("own path");
        let session = unsafe { WTSGetActiveConsoleSessionId() };
        let _ = std::fs::create_dir_all(out);
        for (label, ui_access) in [("high", false), ("high_uiaccess", true)] {
            let file = format!("{out}\\band_{label}.txt");
            let _ = std::fs::remove_file(&file);
            match start(&exe, session, ui_access, &file, label) {
                Ok(()) => {}
                Err(error) => println!("{label}: {error}"),
            }
            match std::fs::read_to_string(&file) {
                Ok(text) => print!("{text}"),
                Err(error) => println!("{label}: no report ({error})"),
            }
        }
    }

    fn start(
        exe: &std::path::Path,
        session: u32,
        ui_access: bool,
        file: &str,
        label: &str,
    ) -> Result<(), String> {
        let mut user = HANDLE::default();
        unsafe { WTSQueryUserToken(session, &mut user) }
            .map_err(|e| format!("no one signed in to session {session}: {e}"))?;
        let mut copy = HANDLE::default();
        let duplicated = unsafe {
            DuplicateTokenEx(
                user,
                TOKEN_ALL_ACCESS,
                None,
                SecurityImpersonation,
                TokenPrimary,
                &mut copy,
            )
        };
        let _ = unsafe { CloseHandle(user) };
        duplicated.map_err(|e| format!("DuplicateTokenEx: {e}"))?;
        let high = queqiao_core::platform::HIGH_INTEGRITY;
        if queqiao_core::platform::integrity_level(copy).is_some_and(|level| level < high) {
            queqiao_core::platform::set_integrity_level(copy, high)
                .map_err(|e| format!("integrity: {e}"))?;
        }
        if ui_access {
            let on: u32 = 1;
            unsafe {
                SetTokenInformation(
                    copy,
                    TokenUIAccess,
                    (&raw const on).cast(),
                    size_of::<u32>() as u32,
                )
            }
            .map_err(|e| format!("SetTokenInformation(TokenUIAccess): {e}"))?;
        }
        let mut command: Vec<u16> = format!("\"{}\" probe \"{file}\" {label}", exe.display())
            .encode_utf16()
            .chain([0])
            .collect();
        let mut desktop: Vec<u16> = "winsta0\\default".encode_utf16().chain([0]).collect();
        let startup = STARTUPINFOW {
            cb: size_of::<STARTUPINFOW>() as u32,
            lpDesktop: PWSTR(desktop.as_mut_ptr()),
            ..Default::default()
        };
        let mut process = PROCESS_INFORMATION::default();
        let created = unsafe {
            CreateProcessAsUserW(
                Some(copy),
                PCWSTR::null(),
                Some(PWSTR(command.as_mut_ptr())),
                None,
                None,
                false,
                Default::default(),
                None,
                PCWSTR::null(),
                &startup,
                &mut process,
            )
        };
        let _ = unsafe { CloseHandle(copy) };
        created.map_err(|e| format!("CreateProcessAsUserW: {e}"))?;
        unsafe {
            WaitForSingleObject(process.hProcess, 90_000);
            let _ = CloseHandle(process.hProcess);
            let _ = CloseHandle(process.hThread);
        }
        Ok(())
    }

    pub fn probe(file: &str, label: &str) {
        let mut report = String::new();
        let mut ui_access: u32 = 0;
        unsafe {
            let mut token = HANDLE::default();
            if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_ok() {
                let mut length = 0;
                let _ = GetTokenInformation(
                    token,
                    TokenUIAccess,
                    Some((&raw mut ui_access).cast()),
                    size_of::<u32>() as u32,
                    &mut length,
                );
                let _ = CloseHandle(token);
            }
        }
        // The programs the agent starts must not keep UIAccess: can a process without SeTcbPrivilege clear it on a
        // copy of its own token?
        let cleared = unsafe {
            let mut own = HANDLE::default();
            let mut copy = HANDLE::default();
            let result = OpenProcessToken(GetCurrentProcess(), TOKEN_ALL_ACCESS, &mut own)
                .and_then(|()| {
                    DuplicateTokenEx(
                        own,
                        TOKEN_ALL_ACCESS,
                        None,
                        SecurityImpersonation,
                        TokenPrimary,
                        &mut copy,
                    )
                })
                .and_then(|()| {
                    let off: u32 = 0;
                    SetTokenInformation(
                        copy,
                        TokenUIAccess,
                        (&raw const off).cast(),
                        size_of::<u32>() as u32,
                    )
                });
            let mut after: u32 = 9;
            let mut length = 0;
            let _ = GetTokenInformation(
                copy,
                TokenUIAccess,
                Some((&raw mut after).cast()),
                4,
                &mut length,
            );
            let _ = CloseHandle(own);
            let _ = CloseHandle(copy);
            format!("{result:?}, the copy's UIAccess now {after}")
        };
        // Magenta: GDI capture of the screen's centre must not see it (hidden from capture in this band too).
        let screen =
            match queqiao_display::PrivacyScreen::show("privacy band probe", None, 0x00FF_00FF) {
                Ok(screen) => screen,
                Err(error) => {
                    let _ = std::fs::write(file, format!("{label}: no privacy screen: {error}\n"));
                    return;
                }
            };
        let hwnd = screen.hwnd();
        let _ = writeln!(
            report,
            "== {label}: token UIAccess {ui_access}; privacy screen band {}",
            band(hwnd)
        );
        pump(Duration::from_millis(1500));
        let _ = writeln!(
            report,
            "clearing UIAccess on a copy of this token: {cleared}"
        );
        let mut own = RECT::default();
        let _ = unsafe { GetWindowRect(hwnd, &mut own) };
        let pixel = unsafe {
            let dc = GetDC(None);
            let pixel = GetPixel(dc, (own.left + own.right) / 2, (own.top + own.bottom) / 2);
            ReleaseDC(None, dc);
            pixel.0
        };
        let _ = writeln!(
            report,
            "GDI capture at the centre: 0x{pixel:06X} (magenta 0xFF00FF would mean the privacy screen is captured)"
        );
        check(&mut report, hwnd, "before");
        let d = VIRTUAL_KEY(u16::from(b'D'));
        let steps: [(&str, Vec<VIRTUAL_KEY>, Vec<VIRTUAL_KEY>); 3] = [
            (
                "Win+Tab (Task View)",
                vec![VK_LWIN, VK_TAB],
                vec![VK_ESCAPE],
            ),
            ("Win+D (Show desktop)", vec![VK_LWIN, d], vec![VK_LWIN, d]),
            ("Win (Start)", vec![VK_LWIN], vec![VK_ESCAPE]),
        ];
        for (name, keys, undo) in steps {
            press(&keys);
            pump(Duration::from_millis(2500));
            check(&mut report, hwnd, name);
            press(&undo);
            pump(Duration::from_millis(1500));
        }
        check(&mut report, hwnd, "after");
        drop(screen);
        let _ = std::fs::write(file, report);
    }

    fn press(keys: &[VIRTUAL_KEY]) {
        let input = |key: VIRTUAL_KEY, up: bool| {
            let mut flags = if up {
                KEYEVENTF_KEYUP
            } else {
                KEYBD_EVENT_FLAGS(0)
            };
            if key == VK_LWIN {
                flags |= KEYEVENTF_EXTENDEDKEY;
            }
            INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: key,
                        dwFlags: flags,
                        ..Default::default()
                    },
                },
            }
        };
        let mut inputs: Vec<INPUT> = keys.iter().map(|&key| input(key, false)).collect();
        inputs.extend(keys.iter().rev().map(|&key| input(key, true)));
        unsafe { SendInput(&inputs, size_of::<INPUT>() as i32) };
    }

    fn pump(time: Duration) {
        let end = Instant::now() + time;
        while Instant::now() < end {
            let mut message = MSG::default();
            while unsafe { PeekMessageW(&mut message, None, 0, 0, PM_REMOVE) }.as_bool() {
                unsafe {
                    let _ = TranslateMessage(&message);
                    DispatchMessageW(&message);
                }
            }
            std::thread::sleep(Duration::from_millis(15));
        }
    }

    /// The privacy screen's state and the windows over it: visible, not cloaked, overlapping it.
    fn check(report: &mut String, hwnd: HWND, moment: &str) {
        let visible = unsafe { IsWindowVisible(hwnd) }.as_bool();
        let iconic = unsafe { IsIconic(hwnd) }.as_bool();
        let mut own = RECT::default();
        let _ = unsafe { GetWindowRect(hwnd, &mut own) };
        let mut over = Vec::new();
        let mut next = unsafe { GetWindow(hwnd, GW_HWNDPREV) }.ok();
        while let Some(window) = next.filter(|window| !window.is_invalid()) {
            let mut rect = RECT::default();
            let _ = unsafe { GetWindowRect(window, &mut rect) };
            let overlaps = rect.left < own.right
                && rect.right > own.left
                && rect.top < own.bottom
                && rect.bottom > own.top
                && rect.right > rect.left
                && rect.bottom > rect.top;
            if unsafe { IsWindowVisible(window) }.as_bool() && !cloaked(window) && overlaps {
                over.push(format!(
                    "{} \"{}\" band {} at {},{} {}x{}",
                    class(window),
                    title(window),
                    band(window),
                    rect.left,
                    rect.top,
                    rect.right - rect.left,
                    rect.bottom - rect.top
                ));
            }
            next = unsafe { GetWindow(window, GW_HWNDPREV) }.ok();
        }
        let _ = writeln!(
            report,
            "{moment}: privacy screen visible {visible}, minimized {iconic}; over it: {}",
            if over.is_empty() {
                "nothing".to_string()
            } else {
                over.join(" | ")
            }
        );
        // What the shell showed (to tell that the key did something): the window in front, and every window on the
        // screen outside the desktop's band (0, 1) other than the privacy screen.
        let front = unsafe { GetForegroundWindow() };
        let mut shown = Vec::new();
        let mut next = unsafe { GetWindow(hwnd, GW_HWNDFIRST) }.ok();
        while let Some(window) = next.filter(|window| !window.is_invalid()) {
            let band_of = band(window);
            if window != hwnd
                && unsafe { IsWindowVisible(window) }.as_bool()
                && !cloaked(window)
                && band_of != "0"
                && band_of != "1"
            {
                shown.push(format!("{} band {band_of}", class(window)));
            }
            next = unsafe { GetWindow(window, GW_HWNDNEXT) }.ok();
        }
        let _ = writeln!(
            report,
            "    in front: {} band {}; outside the desktop band (top first): {}",
            class(front),
            band(front),
            shown.join(", ")
        );
    }

    fn cloaked(hwnd: HWND) -> bool {
        let mut value: u32 = 0;
        unsafe {
            DwmGetWindowAttribute(
                hwnd,
                DWMWA_CLOAKED,
                (&raw mut value).cast(),
                size_of::<u32>() as u32,
            )
        }
        .is_ok()
            && value != 0
    }

    fn class(hwnd: HWND) -> String {
        let mut buffer = [0u16; 128];
        let n = unsafe { GetClassNameW(hwnd, &mut buffer) };
        String::from_utf16_lossy(&buffer[..n.max(0) as usize])
    }

    fn title(hwnd: HWND) -> String {
        let mut buffer = [0u16; 64];
        let n = unsafe { GetWindowTextW(hwnd, &mut buffer) };
        String::from_utf16_lossy(&buffer[..n.max(0) as usize])
    }

    /// The window's z-order band (user32's undocumented GetWindowBand; 1 = the desktop's, 2 = UIAccess).
    fn band(hwnd: HWND) -> String {
        type GetWindowBand = unsafe extern "system" fn(HWND, *mut u32) -> i32;
        let Ok(user32) = (unsafe { GetModuleHandleW(w!("user32.dll")) }) else {
            return "?".into();
        };
        let Some(function) = (unsafe { GetProcAddress(user32, s!("GetWindowBand")) }) else {
            return "?".into();
        };
        let function: GetWindowBand = unsafe { std::mem::transmute(function) };
        let mut value = 0u32;
        if unsafe { function(hwnd, &mut value) } != 0 {
            value.to_string()
        } else {
            "?".into()
        }
    }
}
