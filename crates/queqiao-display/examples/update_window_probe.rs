//! The update window in each of its stages (made-up figures), pictured: checking, downloading, its check, installing,
//! up to date, held back, failed. Windows: on top, without the keyboard's focus; Linux: on the display in DISPLAY (a
//! test X server). Prints UPDATE_PICTURES_PASS and the pictures' names, or UPDATE_PICTURES_FAIL. Usage:
//! update_window_probe <folder for the pictures>.

fn main() {
    let folder = std::path::PathBuf::from(std::env::args().nth(1).unwrap_or_else(|| ".".into()));
    match queqiao_display::save_update_pictures(&folder) {
        Ok(names) => println!("UPDATE_PICTURES_PASS {}", names.join(" ")),
        Err(error) => {
            println!("UPDATE_PICTURES_FAIL {error}");
            std::process::exit(1);
        }
    }
    // Linux: the GUI thread's windows closed before the process ends (see gui::end).
    #[cfg(target_os = "linux")]
    queqiao_display::end_windows();
}
