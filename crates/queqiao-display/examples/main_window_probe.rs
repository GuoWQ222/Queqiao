//! The main window's pages for made-up accounts, pictured: the Devices page for a device online (with its recent
//! connections), one offline, one being controlled, this PC alone, logged out; then Help, Transfers and Settings.
//! Windows: painted off-screen (nothing shows); Linux: on the display in DISPLAY (a test X server). Prints
//! MAIN_PICTURES_PASS and the pictures' names, or MAIN_PICTURES_FAIL; then MAIN_FRAME_PASS, or MAIN_FRAME_FAIL and
//! what is wrong (Windows: the window without Windows' title bar, hidden, asked by message where its caption, buttons
//! and edge are). Usage: main_window_probe <folder for the pictures>.
//!
//! Windows, with the user's word only: `main_window_probe --live <folder>` uses the window's own title bar with the
//! real mouse, the window shown on top (run in the user's session, hidden: wscript). It does nothing unless nobody
//! has used the PC for 15 s. Writes <folder>\live.txt: a line per step, then LIVE_PASS, LIVE_FAIL or LIVE_SKIP.

fn main() {
    let mut arguments = std::env::args().skip(1).peekable();
    if arguments.peek().map(String::as_str) == Some("--live") {
        arguments.next();
        let folder = std::path::PathBuf::from(arguments.next().unwrap_or_else(|| ".".into()));
        let _ = std::fs::create_dir_all(&folder);
        let lines = live(&folder);
        let text = lines.join("\n") + "\n";
        print!("{text}");
        let _ = std::fs::write(folder.join("live.txt"), text);
        return;
    }
    let folder = std::path::PathBuf::from(arguments.next().unwrap_or_else(|| ".".into()));
    match queqiao_display::save_main_samples(&folder) {
        Ok(names) => println!("MAIN_PICTURES_PASS {}", names.join(" ")),
        Err(error) => {
            println!("MAIN_PICTURES_FAIL {error}");
            std::process::exit(1);
        }
    }
    match queqiao_display::check_main_frame() {
        Ok(problems) if problems.is_empty() => println!("MAIN_FRAME_PASS"),
        Ok(problems) => {
            println!("MAIN_FRAME_FAIL {}", problems.join("; "));
            std::process::exit(1);
        }
        Err(error) => {
            println!("MAIN_FRAME_FAIL {error}");
            std::process::exit(1);
        }
    }
    // Linux: the GUI thread's windows closed before the process ends (see gui::end).
    #[cfg(target_os = "linux")]
    queqiao_display::end_windows();
}

/// The live test's lines, the verdict last.
#[cfg(windows)]
fn live(folder: &std::path::Path) -> Vec<String> {
    use windows::Win32::System::SystemInformation::GetTickCount;
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
    let mut last = LASTINPUTINFO {
        cbSize: size_of::<LASTINPUTINFO>() as u32,
        dwTime: 0,
    };
    let idle = if unsafe { GetLastInputInfo(&mut last) }.as_bool() {
        unsafe { GetTickCount() }.wrapping_sub(last.dwTime) / 1000
    } else {
        0
    };
    if idle < 15 {
        return vec![format!("LIVE_SKIP the PC was used {idle} s ago")];
    }
    match queqiao_display::live_main_frame_test(folder) {
        Ok(mut lines) => {
            let pass = !lines.is_empty() && lines.iter().all(|line| line.starts_with("PASS"));
            lines.push(if pass { "LIVE_PASS" } else { "LIVE_FAIL" }.into());
            lines
        }
        Err(error) => vec![format!("LIVE_FAIL {error}")],
    }
}

#[cfg(not(windows))]
fn live(_folder: &std::path::Path) -> Vec<String> {
    vec!["LIVE_SKIP Windows only".into()]
}
