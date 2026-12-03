//! Security notices on Windows (a new device on the account, a device back with a new key, the password changed on
//! another device, this PC used remotely or reached through for port mapping): in a window of Queqiao's own at the
//! bottom right of the screen, above the taskbar's notification area. Not a Windows notification: "Do not disturb"
//! (Focus) holds those back, and they can be switched off altogether (the user, 2026-12-03: "can you still show
//! them when the controlled device opened 'do not disturb' on windows?"). The window stays on top without taking
//! the keyboard, and stays until Close is clicked; notices that come meanwhile are added to it, the newest first.
//! Its own thread makes and pumps it, so `show_alert` returns at once from any thread.

use std::sync::{OnceLock, mpsc};

use queqiao_core::text::tr;
use windows::Win32::Foundation::HWND;
use windows::core::Result;

use crate::forms::{CLOSED, Form, ID_CANCEL, Kind, set_text, show_info};

/// The window's drawing area: its width and the room around the text, in 96-DPI units.
const WIDTH: i32 = 380;
const MARGIN: i32 = 16;
const TEXT_TOP: i32 = 38;
const BUTTON: (i32, i32) = (88, 26);
/// The most text shown (older notices give way), and the most notices kept.
const MOST_TEXT: i32 = 320;
const MOST_NOTICES: usize = 6;

static NOTICES: OnceLock<mpsc::Sender<String>> = OnceLock::new();

/// Shows `text` as a security notice (see the module); returns at once.
pub fn show_alert(text: &str) {
    let notices = NOTICES.get_or_init(|| {
        let (sender, receiver) = mpsc::channel();
        // A thread that cannot start drops the receiver: the notice goes the other way below.
        let _ = std::thread::Builder::new()
            .name("queqiao-alerts".into())
            .spawn(move || run(&receiver));
        sender
    });
    if notices.send(text.to_string()).is_err() {
        let text = text.to_string();
        std::thread::spawn(move || show_info(tr("Queqiao security notice"), &text));
    }
}

/// The notice with the time it came ("2026-12-03 15:04  ...").
fn stamped(text: &str) -> String {
    format!("{}  {text}", queqiao_core::local_time_minutes())
}

fn run(notices: &mpsc::Receiver<String>) {
    while let Ok(first) = notices.recv() {
        let mut shown = vec![stamped(&first)];
        let window = match AlertWindow::new() {
            Ok(window) => window,
            Err(error) => {
                // No window of its own: a message box for each instead (also not held back).
                eprintln!("Queqiao: the security notice window: {error}");
                for text in shown
                    .into_iter()
                    .chain(notices.try_iter().map(|t| stamped(&t)))
                {
                    show_info(tr("Queqiao security notice"), &text);
                }
                continue;
            }
        };
        window.show(&mut shown);
        loop {
            if matches!(window.form.next_command(250), Some(ID_CANCEL | CLOSED)) {
                break;
            }
            let mut more = false;
            for text in notices.try_iter() {
                shown.insert(0, stamped(&text));
                more = true;
            }
            if more {
                window.show(&mut shown);
            }
        }
    }
}

struct AlertWindow {
    form: Form,
    text: HWND,
    close: HWND,
}

impl AlertWindow {
    fn new() -> Result<AlertWindow> {
        let inner = WIDTH - 2 * MARGIN;
        let form = Form::create(tr("Queqiao security notice"), WIDTH, 120, Kind::Corner)?;
        form.label(tr("Queqiao security notice"), [MARGIN, 12, inner, 20])?;
        let text = form.text("", [MARGIN, TEXT_TOP, inner, 20])?;
        let close = form.button(tr("Close"), ID_CANCEL, false, [0, 0, BUTTON.0, BUTTON.1])?;
        Ok(AlertWindow { form, text, close })
    }

    /// Shows `notices` (the newest first): as many as fit, the window sized to them and on top again.
    fn show(&self, notices: &mut Vec<String>) {
        notices.truncate(MOST_NOTICES);
        let inner = WIDTH - 2 * MARGIN;
        let (body, height) = loop {
            let body = notices.join("\r\n\r\n");
            let height = self.form.text_height(&body, inner);
            if height <= MOST_TEXT || notices.len() == 1 {
                break (body, height.clamp(20, MOST_TEXT));
            }
            notices.pop();
        };
        set_text(self.text, &body);
        self.form
            .set_place(self.text, [MARGIN, TEXT_TOP, inner, height]);
        let button_top = TEXT_TOP + height + 14;
        self.form.set_place(
            self.close,
            [WIDTH - MARGIN - BUTTON.0, button_top, BUTTON.0, BUTTON.1],
        );
        let _ = self.form.resize(WIDTH, button_top + BUTTON.1 + 12);
        self.form.show();
    }
}
