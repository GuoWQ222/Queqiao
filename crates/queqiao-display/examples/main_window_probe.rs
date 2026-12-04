//! The main window's Devices page for made-up accounts, pictured: a device online (with its recent connections), one
//! offline, one being controlled, this PC alone, logged out. Windows: painted off-screen (nothing shows); Linux: on
//! the display in DISPLAY (a test X server). Prints MAIN_PICTURES_PASS and the pictures' names, or
//! MAIN_PICTURES_FAIL. Usage: main_window_probe <folder for the pictures>.

fn main() {
    let folder = std::path::PathBuf::from(std::env::args().nth(1).unwrap_or_else(|| ".".into()));
    match queqiao_display::save_main_samples(&folder) {
        Ok(names) => println!("MAIN_PICTURES_PASS {}", names.join(" ")),
        Err(error) => {
            println!("MAIN_PICTURES_FAIL {error}");
            std::process::exit(1);
        }
    }
    // Linux: the GUI thread's windows closed before the process ends (see gui::end).
    #[cfg(target_os = "linux")]
    queqiao_display::end_windows();
}
