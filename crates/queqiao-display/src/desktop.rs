//! Queqiao's own windows on Linux and macOS, drawn the same way on both (docs/LINUX.md step 5): egui,
//! one GUI loop per process (gui.rs), each window a viewport of its own. The forms, the main window, the tray's
//! model, the banner and consent prompt, the dialogs, the control center (Linux'; macOS shows it as a native menu) and the file window are this one code; only
//! where the loop runs differs (Linux: a thread of its own; macOS: the program's main thread, which AppKit needs) and
//! what each system adds around it (the tray icon, notices, the session window), in `crate::linux` and `crate::mac`.

pub(crate) mod banner;
/// Linux' control center (macOS: a native menu, mac/control_menu.rs).
#[cfg(not(target_os = "macos"))]
pub(crate) mod control_center;
pub(crate) mod dialogs;
pub(crate) mod file_window;
pub(crate) mod gui;
pub(crate) mod icon;
pub(crate) mod lists;
pub(crate) mod login;
pub(crate) mod main_view;
pub(crate) mod mapping;
pub(crate) mod presence;
pub(crate) mod theme;
pub(crate) mod update;

/// A display error (Windows: `windows::core::Error`): its text, as `message()` gives Windows'.
#[derive(Clone, Debug)]
pub struct Error(String);

impl Error {
    pub fn message(&self) -> String {
        self.0.clone()
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Error {}

impl From<String> for Error {
    fn from(text: String) -> Error {
        Error(text)
    }
}

impl From<&str> for Error {
    fn from(text: &str) -> Error {
        Error(text.to_string())
    }
}

pub type Result<T> = std::result::Result<T, Error>;

/// A window, as Windows' HWND is passed around (`.0` its number): an X window on Linux, a session window's number on
/// macOS, or one of the GUI's windows (`gui::GUI_WINDOW` set).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hwnd(pub usize);

/// A rectangle in screen pixels (Windows: RECT).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

/// The aspect-preserving area of `output` that an `input`-sized picture fills, centred.
pub fn fit(input: (u32, u32), output: (u32, u32)) -> Rect {
    let scale =
        (f64::from(output.0) / f64::from(input.0)).min(f64::from(output.1) / f64::from(input.1));
    let width = ((f64::from(input.0) * scale).round() as i32).clamp(1, output.0 as i32);
    let height = ((f64::from(input.1) * scale).round() as i32).clamp(1, output.1 as i32);
    let left = (output.0 as i32 - width) / 2;
    let top = (output.1 as i32 - height) / 2;
    Rect {
        left,
        top,
        right: left + width,
        bottom: top + height,
    }
}

/// Yes or no, asked of the person (Windows: forms::confirm with its owner window).
pub fn confirm(_owner: Hwnd, title: &str, text: &str) -> bool {
    dialogs::confirm(title, text)
}
