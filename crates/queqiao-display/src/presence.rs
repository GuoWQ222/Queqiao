//! What the person at the controlled PC sees and can do (security point 2: nothing happens unseen):
//! - a tray icon whenever the agent runs, with a menu: end the session, let this account's devices control
//!   the PC, ask before each session, quit;
//! - a banner at the top of the screen when a session starts, naming who controls the PC, for 3 s and then gone (no
//!   buttons: it covered what the person was doing, 2026-12-05; the tray icon shows the session all along and its
//!   menu ends it);
//! - a prompt (Allow / Deny, denied after a countdown) before a session when the PC asks first.
//!
//! All on one thread (the agent's UI thread), polled with [`Presence::next`].

use std::time::{Duration, Instant};

use queqiao_core::text::{tr, trf};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW,
    Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, Result, w};

use crate::forms::{Form, Kind, set_text};
use crate::main_window::{MainAction, MainWindow};
use crate::model::{
    AccountState, ConnectionRow, HelpMode, MainDevice, Notice, NoticeKind, Page, PasswordCheck,
    PresenceEvent, TransferRow,
};
use crate::settings::Shown;
use crate::tray::*;

const TRAY_CALLBACK: u32 = WM_APP + 1;
const TRAY_ID: u32 = 1;
// The window's own ids (the menu's are in tray.rs).
/// End on the service helper's banner: only pressed by tests now (the banner has no buttons).
const ID_END: u16 = 210;
/// The banner: its size, and where its text goes.
const BANNER_SIZE: (i32, i32) = (400, 40);
const BANNER_TEXT: [i32; 4] = [16, 11, 368, 20];
/// How long the banner shows when a session starts (the user's call, 2026-12-05).
pub(crate) const BANNER_SHOWN: Duration = Duration::from_secs(3);
pub(crate) const ID_NEW_CODE: u16 = 213;
pub(crate) const ID_HELP_CLOSE: u16 = 214;
const ID_COPY_INVITATION: u16 = 218;
pub(crate) const ID_ALLOW: u16 = 211;
pub(crate) const ID_DENY: u16 = 212;
/// The tray window asks for its menu (not a control id).
const SHOW_MENU: u16 = 0xFFFE;
/// A left click on the tray icon: the main window (not a control id).
const SHOW_MAIN: u16 = 0xFFFC;
/// "Change password" clicked on a notification (not a control id).
const NOTICE_PASSWORD: u16 = 0xFFFB;

static REGISTER: std::sync::Once = std::sync::Once::new();
const TRAY_CLASS: PCWSTR = w!("QueqiaoPresence");

thread_local! {
    static TASKBAR_CREATED: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

struct Prompt {
    form: Form,
    countdown: HWND,
    deadline: Instant,
}

pub struct Presence {
    /// The menu: the settings it shows and changes, how things stand.
    menu: Tray,
    tray: HWND,
    tray_shown: bool,
    banner: Option<Form>,
    /// The banner's 3 s are over: not shown again in this session.
    banner_hidden: bool,
    /// When the banner goes (BANNER_SHOWN after the session started).
    banner_until: Option<Instant>,
    /// The help window (help ID and code), while help requests are open.
    help: Option<Form>,
    /// The help window's invitation text and its status line.
    help_invitation: String,
    help_status: Option<HWND>,
    help_hint: Option<HWND>,
    /// The copy confirmation never blocks the UI thread or decides a request.
    copied: Option<Form>,
    prompt: Option<Prompt>,
    /// The main window, made when it is first opened.
    tools: Option<crate::mapping_window::DeviceTools>,
    main: Option<MainWindow>,
    /// What it shows, kept also while it is closed.
    user: String,
    devices: Vec<MainDevice>,
    transfers: Vec<TransferRow>,
    connections: Vec<ConnectionRow>,
    /// This PC's help ID and code while help is open.
    help_now: Option<(String, String)>,
    version: String,
    /// Queqiao's own icon, for the tray.
    icon: HICON,
    /// The update window, while an update the person asked for is shown.
    update: Option<crate::update_window::UpdateWindow>,
}

#[cfg(test)]
#[test]
#[ignore = "uses the isolated Windows test desktop and its clipboard"]
fn invitation_copied_on_test_desktop() {
    use crate::forms::{ID_CANCEL, ID_OK, pump, save_window_picture};
    let mut ui = Presence::new(true, false, true, true, true, false, false).unwrap();
    ui.show_main(Some(Page::Help)).unwrap();
    assert!(ui.main_event(MainAction::CopyInvitation).is_none());
    assert!(ui.copied.is_none());
    ui.show_help("123456789", "K7Q2M9XD").unwrap();
    let owner = ui.main_window().unwrap();
    for (msg, key) in [
        (WM_COMMAND, ID_OK),
        (WM_COMMAND, ID_CANCEL),
        (WM_KEYDOWN, 13),
        (WM_KEYDOWN, 27),
        (WM_CLOSE, 0),
    ] {
        assert!(ui.main_event(MainAction::CopyInvitation).is_none());
        pump(25);
        let notice = ui.copied.as_ref().unwrap().hwnd;
        let ok = unsafe { GetDlgItem(Some(notice), i32::from(ID_OK)) }.unwrap();
        assert_eq!(unsafe { GetWindow(notice, GW_OWNER) }.unwrap(), owner);
        assert_eq!(crate::forms::text_of(ok), tr("OK"));
        assert_eq!(queqiao_input::clipboard_text(Some(owner)).as_deref(), Some(ui.help_invitation.as_str()));
        if msg == WM_COMMAND && key == ID_OK
            && let Some(path) = std::env::var_os("QUEQIAO_TEST_UI_DIR")
        {
            save_window_picture(notice, &std::path::Path::new(&path).join("copied.bmp")).unwrap();
        }
        let target = if msg == WM_KEYDOWN { ok } else { notice };
        unsafe { PostMessageW(Some(target), msg, WPARAM(key.into()), LPARAM(0)).unwrap() };
        assert_eq!(ui.next(100), None);
        assert!(ui.copied.is_none(), "message {msg}, key {key}");
    }
    // The helper may connect before the invitation sender dismisses the notice.
    ui.main_event(MainAction::CopyInvitation);
    ui.copied.as_ref().unwrap().post(ID_CANCEL);
    ui.ask_consent("Incoming request", 25).unwrap();
    assert!(ui.copied.is_none());
    assert!(ui.next(10).is_none());
    assert!(ui.prompt_window().is_some());
    ui.main_event(MainAction::CopyInvitation);
    assert!(ui.copied.is_none());
    ui.press_consent(false);
    assert_eq!(ui.next(50), Some(PresenceEvent::Consent(false)));
    ui.main_event(MainAction::CopyInvitation);
    ui.hide_help();
    assert!(ui.copied.is_none());
}

#[cfg(test)]
#[test]
#[ignore = "shows native consent prompts"]
fn only_allow_accepts_a_consent_prompt() {
    let mut ui = Presence::new(true, false, true, true, true, false, false).unwrap();
    for allow in [false, true] {
        ui.ask_consent("Test request", 25).unwrap();
        ui.press_consent(allow);
        assert_eq!(ui.next(50), Some(PresenceEvent::Consent(allow)));
        assert!(ui.prompt_window().is_none());
    }
    ui.ask_consent("Test close", 25).unwrap();
    unsafe { SendMessageW(ui.prompt_window().unwrap(), WM_CLOSE, None, None) };
    assert_eq!(ui.next(50), Some(PresenceEvent::Consent(false)));
    ui.ask_consent("Test timeout", 0).unwrap();
    assert_eq!(ui.next(50), Some(PresenceEvent::Consent(false)));
    assert!(ui.prompt_window().is_none());
}

impl Presence {
    /// The tray icon, with the current settings.
    pub fn new(
        allow: bool,
        ask: bool,
        clipboard: bool,
        files: bool,
        terminal: bool,
        autostart: bool,
        lock_after: bool,
    ) -> Result<Presence> {
        let instance = unsafe { GetModuleHandleW(None) }?;
        REGISTER.call_once(|| unsafe {
            let class = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(tray_proc),
                hInstance: instance.into(),
                lpszClassName: TRAY_CLASS,
                ..Default::default()
            };
            RegisterClassExW(&class);
            TASKBAR_CREATED.set(RegisterWindowMessageW(w!("TaskbarCreated")));
        });
        if TASKBAR_CREATED.get() == 0 {
            TASKBAR_CREATED.set(unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) });
        }
        // A hidden window that owns the icon and gets its clicks.
        let tray = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                TRAY_CLASS,
                w!("Queqiao"),
                WINDOW_STYLE::default(),
                0,
                0,
                0,
                0,
                None,
                None,
                Some(instance.into()),
                None,
            )
        }?;
        // Started by the service, the person's agent runs at High integrity: of what the person's programs (Medium)
        // send, only the tray icon's messages come through (Explorer's clicks and restart, a second copy's "show").
        for message in [TRAY_CALLBACK, TASKBAR_CREATED.get()] {
            let _ = unsafe {
                windows::Win32::UI::WindowsAndMessaging::ChangeWindowMessageFilterEx(
                    tray,
                    message,
                    windows::Win32::UI::WindowsAndMessaging::MSGFLT_ALLOW,
                    None,
                )
            };
        }
        let mut presence = Presence {
            tray,
            tray_shown: false,
            banner: None,
            banner_hidden: false,
            banner_until: None,
            prompt: None,
            help: None,
            update: None,
            help_invitation: String::new(),
            help_status: None,
            help_hint: None,
            copied: None,
            menu: Tray::new(
                allow, ask, clipboard, files, terminal, autostart, lock_after,
            ),
            tools: None,
            main: None,
            user: String::new(),
            devices: Vec::new(),
            transfers: Vec::new(),
            connections: Vec::new(),
            help_now: None,
            version: queqiao_core::VERSION.to_string(),
            icon: crate::icon::app_icon(unsafe { GetSystemMetrics(SM_CXSMICON) }.max(16)),
        };
        presence.update_tray();
        Ok(presence)
    }

    /// True once the icon is in the notification area (false without a taskbar, e.g. Explorer not running;
    /// it is added when the taskbar comes back).
    pub fn tray_shown(&self) -> bool {
        self.tray_shown
    }

    pub fn set_settings(&mut self, allow: bool, ask: bool) {
        self.menu.allow = allow;
        self.menu.ask = ask;
    }

    /// The banner for a session with `viewer`, for BANNER_SHOWN.
    pub fn session_started(&mut self, viewer: &str) -> Result<()> {
        self.copied = None;
        self.menu.viewer = Some(viewer.to_string());
        self.banner = None;
        self.banner_hidden = false;
        self.banner_until = Some(Instant::now() + BANNER_SHOWN);
        let form = show_banner(viewer)?;
        // The drawing on this PC's screen lies below it (annotation.rs).
        crate::annotation::set_banner_window(Some(form.hwnd.0 as usize));
        self.banner = Some(form);
        self.update_tray();
        Ok(())
    }

    pub fn session_ended(&mut self) {
        self.menu.viewer = None;
        self.banner = None;
        self.banner_hidden = false;
        self.banner_until = None;
        crate::annotation::set_banner_window(None);
        self.update_tray();
    }

    /// Asks the person `question` (who wants to control the PC); denied after `seconds`.
    pub fn ask_consent(&mut self, question: &str, seconds: u32) -> Result<()> {
        self.ask_control(
            &crate::ConsentRequest {
                device: question.into(),
                account: None,
            },
            seconds,
        )
    }

    pub fn ask_control(&mut self, question: &crate::ConsentRequest, seconds: u32) -> Result<()> {
        self.copied = None;
        self.prompt = None;
        let (form, countdown) = crate::consent_win::open(question)?;
        self.prompt = Some(Prompt {
            form,
            countdown,
            deadline: Instant::now() + Duration::from_secs(u64::from(seconds)),
        });
        self.update_countdown();
        Ok(())
    }

    /// Presses Allow or Deny on the prompt (for tests: the same path as a click).
    pub fn press_consent(&self, allow: bool) {
        if let Some(prompt) = &self.prompt {
            prompt.form.post(if allow { ID_ALLOW } else { ID_DENY });
        }
    }

    /// Chooses End session in the tray menu (for tests: the same path as the menu).
    pub fn press_end(&self) {
        crate::forms::push_action(self.tray, MENU_END);
    }

    /// The banner's 3 s are over (it is not shown again in this session).
    pub fn banner_hidden(&self) -> bool {
        self.banner_hidden
    }

    fn hide_banner(&mut self) {
        if let Some(banner) = self.banner_window() {
            let _ = unsafe { ShowWindow(banner, SW_HIDE) };
        }
        self.banner_hidden = true;
        // Nothing of the screen is left out of the drawing on it any more (annotation.rs).
        crate::annotation::set_banner_window(None);
    }

    /// The banner's and the prompt's windows, for pictures and checks.
    /// Puts the session banner above other always-on-top windows (the privacy screen), so the person at
    /// this PC can always see the session and end it.
    pub fn raise_banner(&self) {
        if self.banner_hidden {
            return;
        }
        if let Some(banner) = self.banner_window() {
            let _ = unsafe {
                SetWindowPos(
                    banner,
                    Some(HWND_TOPMOST),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                )
            };
        }
    }

    /// Shows the session banner again if something hid or minimised it during its 3 s, above the other always-on-top
    /// windows (the security review of 2026-11-22: a program of the person could hide it; at High integrity their
    /// ordinary programs cannot reach it, elevated ones still could). True if it had to.
    pub fn keep_banner_shown(&self) -> bool {
        // Its 3 s are over (the tray icon still shows the session).
        if self.banner_hidden {
            return false;
        }
        let Some(banner) = self.banner_window() else {
            return false;
        };
        let hidden = unsafe { !IsWindowVisible(banner).as_bool() || IsIconic(banner).as_bool() };
        if hidden {
            let _ = unsafe { ShowWindow(banner, SW_SHOWNOACTIVATE) };
            self.raise_banner();
        }
        hidden
    }

    /// Whether the session banner is above `other` in the window order (true without a banner).
    pub fn banner_above(&self, other: HWND) -> bool {
        let Some(banner) = self.banner_window() else {
            return true;
        };
        let mut current = banner;
        // Walk down from the banner; finding `other` means the banner is above it.
        for _ in 0..100_000 {
            match unsafe { GetWindow(current, GW_HWNDNEXT) } {
                Ok(next) if !next.is_invalid() => {
                    if next == other {
                        return true;
                    }
                    current = next;
                }
                _ => return false,
            }
        }
        false
    }

    pub fn banner_window(&self) -> Option<HWND> {
        self.banner.as_ref().map(|form| form.hwnd)
    }

    pub fn prompt_window(&self) -> Option<HWND> {
        self.prompt.as_ref().map(|prompt| prompt.form.hwnd)
    }

    /// Handles window messages for up to `wait_ms` and returns what the person did, if anything.
    /// Shows the help ID and code to give to whoever helps (replacing an earlier window).
    pub fn show_help(&mut self, help_id: &str, code: &str) -> Result<()> {
        self.copied = None;
        self.help = None;
        self.help_hint = None;
        self.help_status = None;
        self.help_now = Some((help_id.to_string(), code.to_string()));
        self.help_invitation = queqiao_core::invitation::text(help_id, code);
        // With the main window open, its Help page shows them (no second window).
        if let Some(main) = self.main.as_mut()
            && main.visible()
        {
            main.set_help(self.help_now.clone());
            main.set_page(Page::Help);
            return Ok(());
        }
        if let Some(main) = self.main.as_mut() {
            main.set_help(self.help_now.clone());
        }
        let form = Form::create(tr("Queqiao - let someone help you"), 420, 230, Kind::Dialog)?;
        let hint = form.text(
            self.menu.help_mode.explanation(self.menu.ask),
            [20, 14, 380, 44],
        )?;
        let halves = queqiao_core::invitation::halved_code(code);
        form.label(&format!("{}   {help_id}", tr("Help ID:")), [20, 74, 380, 24])?;
        form.label(&format!("{}   {halves}", tr("Code:")), [20, 106, 380, 24])?;
        let status = form.label("", [20, 138, 380, 24])?;
        form.button(
            tr("Copy invitation"),
            ID_COPY_INVITATION,
            false,
            [20, 176, 150, 30],
        )?;
        form.button(tr("New code"), ID_NEW_CODE, false, [190, 176, 100, 30])?;
        form.button(tr("Close"), ID_HELP_CLOSE, true, [300, 176, 100, 30])?;
        form.show();
        self.help = Some(form);
        self.help_hint = Some(hint);
        self.help_status = Some(status);
        Ok(())
    }

    pub fn hide_help(&mut self) {
        self.copied = None;
        self.help = None;
        self.help_now = None;
        self.help_status = None;
        self.help_hint = None;
        self.help_invitation.clear();
        if let Some(main) = self.main.as_mut() {
            main.set_help(None);
        }
    }

    /// Opens the main window (made the first time), on `page` if given.
    pub fn show_main(&mut self, page: Option<Page>) -> Result<()> {
        if self.main.is_none() {
            let mut main = MainWindow::new()?;
            main.set_account(&self.user, self.menu.account);
            main.set_devices(self.devices.clone());
            main.set_transfers(self.transfers.clone());
            main.set_connections(self.connections.clone());
            main.set_help(self.help_now.clone());
            main.set_settings(self.shown());
            self.main = Some(main);
        }
        if let Some(main) = self.main.as_mut() {
            if let Some(page) = page {
                main.set_page(page);
            }
            main.show();
        }
        Ok(())
    }

    /// Tests: the Settings page answers clicks where it draws its controls; a click on "Ask before each session"'s
    /// switch (as the mouse gives it) turns it over, through the usual path (the agent reports the change); choosing
    /// English draws the windows in it at once. Run with a settings folder of the test's own (APPDATA).
    pub fn test_settings(&mut self) -> Vec<String> {
        let mut lines = Vec::new();
        if let Err(error) = self.show_main(Some(Page::Settings)) {
            return vec![format!("settings test: no main window: {error}")];
        }
        if let Some(main) = self.main.as_mut() {
            lines.push(format!("settings test: {}", main.check_settings_clicks()));
        }
        let before = queqiao_core::text::language();
        let _ = self.choose(crate::tray::MENU_LANGUAGE_EN);
        let after = queqiao_core::text::language();
        let title = self
            .main
            .as_ref()
            .map(|main| crate::forms::text_of(main.hwnd))
            .unwrap_or_default();
        lines.push(format!(
            "settings test: display language {before:?} -> {after:?} after choosing English, the main window's title: {title}"
        ));
        let _ = self.choose(crate::tray::MENU_LANGUAGE_SYSTEM);
        // On the window as it is now (made again for each language): the loop takes the clicks as any other. Twice
        // (on, then back): the settings stay as they were (later tests sharing them were asked first, 2026-11-26).
        if let Some(main) = self.main.as_mut() {
            let clicked = main.click_setting_for_test(crate::tray::MENU_ASK)
                && main.click_setting_for_test(crate::tray::MENU_ASK);
            lines.push(format!(
                "settings test: clicked the switch of asking before each session twice: {clicked}"
            ));
        }
        lines
    }

    /// Tests: "Disconnect" on device `id`'s banner in the main window (shown first) clicked as the mouse does; its
    /// action comes back as the person's would (PresenceEvent::EndControl). Whether it was clicked, and what happened.
    pub fn click_end_control_for_test(&mut self, id: &str) -> (bool, String) {
        if let Err(error) = self.show_main(Some(Page::Devices)) {
            return (false, format!("no main window: {error}"));
        }
        match self.main.as_mut() {
            Some(main) => main.click_end_control_for_test(id),
            None => (false, "no main window".to_string()),
        }
    }

    /// The main window's handle (tests).
    pub fn main_window(&self) -> Option<HWND> {
        self.main.as_ref().map(|main| main.hwnd)
    }

    /// Pictures of the main window's pages (tests): main_devices.bmp ... in `folder`.
    pub fn save_main_pictures(&mut self, folder: &std::path::Path) -> std::io::Result<()> {
        self.show_main(None).map_err(std::io::Error::other)?;
        match self.main.as_mut() {
            Some(main) => main.save_pages(folder),
            None => Ok(()),
        }
    }

    /// A notice as a Windows notification of Queqiao's own (toast.rs: its name and logo, the heading, buttons for an
    /// account notice; a click comes back as NOTICE_ACTION). The tray icon's balloon when that cannot be shown.
    pub fn notify(&mut self, notice: &Notice) {
        if let Err(error) = crate::toast::show(notice, self.tray) {
            eprintln!("Queqiao: the notification: {error}");
            self.balloon(notice);
        }
    }

    /// A notification from the tray icon (Windows shows it as a toast too, plainer).
    fn balloon(&mut self, notice: &Notice) {
        let title = if notice.title.is_empty() {
            tr("Queqiao")
        } else {
            notice.title.as_str()
        };
        let mut data = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.tray,
            uID: TRAY_ID,
            uFlags: windows::Win32::UI::Shell::NIF_INFO,
            dwInfoFlags: if notice.kind == NoticeKind::Plain {
                windows::Win32::UI::Shell::NIIF_INFO
            } else {
                windows::Win32::UI::Shell::NIIF_WARNING
            },
            ..Default::default()
        };
        for (slot, unit) in data
            .szInfoTitle
            .iter_mut()
            .zip(title.encode_utf16().take(63))
        {
            *slot = unit;
        }
        for (slot, unit) in data
            .szInfo
            .iter_mut()
            .zip(notice.text.encode_utf16().take(255))
        {
            *slot = unit;
        }
        let _ = unsafe { Shell_NotifyIconW(NIM_MODIFY, &data) };
    }

    /// The update window showing `view` (made, or brought up to date); false when it could not be made (the agent
    /// then says how the update went in a message instead).
    pub fn show_update(&mut self, view: &crate::UpdateView) -> bool {
        match &self.update {
            Some(window) => {
                window.set_view(view);
                true
            }
            None => match crate::update_window::UpdateWindow::new(view) {
                Ok(window) => {
                    self.update = Some(window);
                    true
                }
                Err(error) => {
                    eprintln!("Queqiao: the update window: {error}");
                    false
                }
            },
        }
    }

    /// The update window in front (asked for again while it is open).
    pub fn raise_update(&self) {
        if let Some(window) = &self.update {
            window.raise();
        }
    }

    /// Whether the update window is open.
    pub fn update_shown(&self) -> bool {
        self.update.is_some()
    }

    /// A picture of the update window (tests).
    pub fn save_update_picture(&self, path: &std::path::Path) -> std::io::Result<()> {
        match &self.update {
            Some(window) => window.save_picture(path),
            None => Err(std::io::Error::other("no update window")),
        }
    }

    /// The account's name, as the main window shows it.
    pub fn set_user(&mut self, user: &str) {
        self.user = user.to_string();
        self.menu.user = user.to_string();
        self.refresh_main();
    }

    /// The account's devices, as the main window shows them.
    pub fn set_devices(&mut self, devices: Vec<MainDevice>) {
        if let Some(tools)=self.tools.as_mut() {
            if let Some(device)=devices.iter().find(|d|d.id==tools.id && !d.this_pc) {tools.refresh(device);}
            else {self.tools=None;}
        }
        if let Some(main) = self.main.as_mut() {
            main.set_devices(devices.clone());
        }
        let pc_name = this_pc_name(&devices);
        self.devices = devices;
        if pc_name != self.menu.pc_name {
            self.menu.pc_name = pc_name;
            self.refresh_main();
        }
    }

    /// The files sent and received, newest first, as the main window shows them.
    pub fn set_transfers(&mut self, transfers: Vec<TransferRow>) {
        if let Some(main) = self.main.as_mut() {
            main.set_transfers(transfers.clone());
        }
        self.transfers = transfers;
    }

    /// The sessions this PC started, newest first: each device's page in the main window lists its own.
    pub fn set_connections(&mut self, connections: Vec<ConnectionRow>) {
        if let Some(main) = self.main.as_mut() {
            main.set_connections(connections.clone());
        }
        self.connections = connections;
    }

    /// The help mode and whether files go while someone helps (Settings).
    pub fn set_help_settings(&mut self, mode: HelpMode, files: bool) {
        self.menu.help_mode = mode;
        self.menu.help_files = files;
        self.refresh_main();
    }

    fn shown(&self) -> Shown {
        Shown {
            help_mode: self.menu.help_mode,
            help_files: self.menu.help_files,
            allow: self.menu.allow,
            ask: self.menu.ask,
            clipboard: self.menu.clipboard,
            files: self.menu.files,
            terminal: self.menu.terminal,
            autostart: self.menu.autostart,
            lock_after: self.menu.lock_after,
            lid_closed: self.menu.lid_closed,
            user: self.menu.user.clone(),
            pc_name: self.menu.pc_name.clone(),
            password: self.menu.password_check.is_some(),
            language: queqiao_core::text::saved_choice(),
            keys: queqiao_core::hotkeys::Keys::load(),
            version: self.version.clone(),
        }
    }

    /// The main window's settings and account line again, after a change.
    fn refresh_main(&mut self) {
        let shown = self.shown();
        if let Some(hint) = self.help_hint {
            set_text(hint, shown.help_mode.explanation(shown.ask));
        }
        if let Some(main) = self.main.as_mut() {
            main.set_settings(shown);
            main.set_account(&self.user, self.menu.account);
        }
    }

    /// What a main window action does: an event for the agent, or nothing (handled here).
    fn main_event(&mut self, action: MainAction) -> Option<PresenceEvent> {
        match action {
            MainAction::Choose(item) => {
                let event = self.choose(item);
                self.refresh_main();
                event
            }
            MainAction::Connect(id) => Some(PresenceEvent::Connect(id)),
            MainAction::TakeOver(id) => Some(PresenceEvent::TakeOver(id)),
            MainAction::EndControl(id) => Some(PresenceEvent::EndControl(id)),
            MainAction::Files(id) => Some(PresenceEvent::SendFiles(id)),
            MainAction::Terminal(id) => Some(PresenceEvent::OpenCommandLine(id)),
            MainAction::Watch(id) => Some(PresenceEvent::Watch(id)),
            MainAction::Wake(id) => Some(PresenceEvent::Wake(id)),
            MainAction::More(id) => {
                let owner = self.main.as_ref()?.hwnd;
                let device = self
                    .devices
                    .iter()
                    .find(|device| device.id == id && !device.this_pc)?;
                match crate::mapping_window::DeviceTools::new(owner,device) {
                    Ok(tools)=>self.tools=Some(tools),
                    Err(error)=>crate::forms::show_error(tr("Device tools"),&error.to_string()),
                }
                None
            }
            MainAction::HelpSomeone { help_id, code } => {
                Some(PresenceEvent::HelpSomeone { help_id, code })
            }
            MainAction::CopyInvitation => {
                if let Some(main) = self.main.as_ref()
                    && !self.help_invitation.is_empty()
                    && crate::forms::copy_text(main.hwnd, &self.help_invitation)
                    && self.prompt.is_none()
                {
                    self.copied = crate::consent_win::invitation_copied(main.hwnd).ok();
                    if self.copied.is_none() {
                        self.notify(&Notice::plain(tr("Invitation copied")));
                    }
                }
                None
            }
            MainAction::HelpNewCode => Some(PresenceEvent::HelpNewCode),
            MainAction::NewHelpId => Some(PresenceEvent::NewHelpId),
            MainAction::HelpClose => {
                self.hide_help();
                Some(PresenceEvent::HelpClose)
            }
            MainAction::OpenReceived => Some(PresenceEvent::OpenReceivedFiles),
            MainAction::ClearTransfers => Some(PresenceEvent::ClearTransfers),
            MainAction::Account => match self.menu.account {
                AccountState::LoggedOut => {
                    let event = self.choose(MENU_LOGIN);
                    self.refresh_main();
                    event
                }
                _ => {
                    let owner = self.main.as_ref()?.hwnd;
                    crate::forms::confirm(
                        owner,
                        tr("Queqiao"),
                        tr("Log this PC out of your account? Your devices can no longer control it until it logs in again."),
                    )
                    .then_some(PresenceEvent::LogOut)
                }
            },
            MainAction::Closed => {
                self.copied = None;
                None
            }
        }
    }

    fn tool_event(&mut self, hit: crate::mapping::Hit, id:String)->Option<PresenceEvent>{
        use crate::device_tools::Tool;
        let crate::mapping::Hit::DeviceTool(tool)=hit else{return None};
        let owner=self.main.as_ref()?.hwnd;
        let device=self.devices.iter().find(|d| d.id==id && !d.this_pc)?;
        if !tool.enabled(device.online){return None;}
        let name=device.name.clone();
        match tool {
            Tool::Mapping=>Some(PresenceEvent::OpenPortMapping(id)),
            Tool::Wake=>Some(PresenceEvent::Wake(id)),
            Tool::Restart=>Some(PresenceEvent::RestartDevice(id)),
            Tool::ShutDown=>Some(PresenceEvent::ShutDownDevice(id)),
            Tool::Rename=>{
                    crate::forms::ask_text(
                        tr("Rename"),
                        &trf(
                            "A new name for {name} (empty: its own):",
                            &[("name", &name)],
                        ),
                        &name,
                    )
                    .map(|typed| PresenceEvent::RenameDevice {
                        device_id: id,
                        name: typed.trim().to_string(),
                    })
            },
            Tool::Remove=>{
                let question = trf(
                    "Take {name} out of your account? It can no longer control your devices or be controlled until it logs in again.",
                    &[("name", &name)],
                );
                crate::forms::confirm(owner, tr("Queqiao"), &question)
                    .then_some(PresenceEvent::RemoveDevice(id))
            }
        }
    }

    pub fn help_window(&self) -> Option<HWND> {
        self.help.as_ref().map(|form| form.hwnd)
    }

    pub fn next(&mut self, wait_ms: u32) -> Option<PresenceEvent> {
        // The prompt pumps for all windows of this thread (with keyboard navigation for itself).
        let pumped = match (&self.prompt, &self.copied, &self.banner) {
            (Some(prompt), _, _) => prompt.form.next_command(wait_ms),
            (None, Some(notice), _) => {
                // Consume these commands here. Close and Escape must never
                // be mistaken for an answer to an incoming consent request.
                if matches!(
                    notice.next_command(wait_ms),
                    Some(crate::forms::ID_OK | crate::forms::ID_CANCEL | crate::forms::CLOSED)
                ) {
                    self.copied = None;
                }
                None
            }
            (None, None, Some(banner)) => banner.next_command(wait_ms),
            (None, None, None) => {
                // With keyboard navigation (Tab, Enter) for the main window.
                crate::forms::pump_for(wait_ms, self.tools.as_ref().map(|w|w.hwnd()).or_else(||self.main.as_ref().map(|main| main.hwnd)));
                None
            }
        };
        if let Some(hit)=self.tools.as_ref().and_then(|w|w.take()) {
            let id=self.tools.as_ref()?.id.clone();
            self.tools=None;
            if let Some(event)=self.tool_event(hit,id){return Some(event);}
        }
        while let Some(action) = self.main.as_mut().and_then(MainWindow::take) {
            if let Some(event) = self.main_event(action) {
                return Some(event);
            }
        }
        // The help window's buttons (its closing too) are its own.
        if let Some(hwnd) = self.help.as_ref().map(|form| form.hwnd) {
            while let Some(command) = crate::forms::take_action(hwnd) {
                match command {
                    ID_COPY_INVITATION => {
                        if crate::forms::copy_text(hwnd, &self.help_invitation)
                            && let Some(status) = self.help_status
                        {
                            crate::forms::set_text(
                                status,
                                tr("Copied: send it to the person who helps you."),
                            );
                        }
                    }
                    ID_NEW_CODE => return Some(PresenceEvent::HelpNewCode),
                    ID_HELP_CLOSE | crate::forms::ID_CANCEL | crate::forms::CLOSED => {
                        self.hide_help();
                        return Some(PresenceEvent::HelpClose);
                    }
                    _ => {}
                }
            }
        }
        // The banner goes after its 3 s.
        if self
            .banner_until
            .is_some_and(|until| Instant::now() >= until)
        {
            self.banner_until = None;
            self.hide_banner();
        }
        // The update window's buttons, and its closing.
        if let Some(action) = self.update.as_ref().and_then(|window| window.take()) {
            return Some(match action {
                crate::UpdateAction::Retry => PresenceEvent::UpdateRetry,
                crate::UpdateAction::Install => PresenceEvent::UpdateInstall,
                crate::UpdateAction::Hide | crate::UpdateAction::Close => {
                    self.update = None;
                    PresenceEvent::UpdateClosed
                }
            });
        }
        let mut commands: Vec<u16> = pumped.into_iter().collect();
        for hwnd in [
            self.prompt.as_ref().map(|p| p.form.hwnd),
            self.banner.as_ref().map(|b| b.hwnd),
            Some(self.tray),
        ]
        .into_iter()
        .flatten()
        {
            while let Some(command) = crate::forms::take_action(hwnd) {
                commands.push(command);
            }
        }
        if self.prompt.is_some() {
            self.update_countdown();
            if self
                .prompt
                .as_ref()
                .is_some_and(|prompt| Instant::now() >= prompt.deadline)
            {
                self.prompt = None;
                return Some(PresenceEvent::Consent(false));
            }
        }
        for command in commands {
            if let Some(event) = self.event_for(command) {
                return Some(event);
            }
        }
        None
    }

    fn event_for(&mut self, command: u16) -> Option<PresenceEvent> {
        match command {
            ID_ALLOW | ID_DENY if self.prompt.is_some() => {
                self.prompt = None;
                Some(PresenceEvent::Consent(command == ID_ALLOW))
            }
            // Esc or closing the prompt denies.
            crate::forms::ID_CANCEL | crate::forms::CLOSED if self.prompt.is_some() => {
                self.prompt = None;
                Some(PresenceEvent::Consent(false))
            }
            MENU_END => Some(PresenceEvent::EndSession),
            SHOW_MENU => self.show_menu(),
            // "Change password" on an account notice: as in Settings.
            NOTICE_PASSWORD => self.choose(MENU_CHANGE_PASSWORD),
            SHOW_MAIN => match self.show_main(None) {
                Ok(()) => Some(PresenceEvent::MainShown),
                Err(_) => None,
            },
            TASKBAR_RESTARTED => {
                self.tray_shown = false;
                self.update_tray();
                None
            }
            _ => None,
        }
    }

    fn show_menu(&mut self) -> Option<PresenceEvent> {
        let menu = unsafe { CreatePopupMenu() }.ok()?;
        // The texts live until the menu is gone.
        let mut texts = Vec::new();
        for entry in self.menu.entries() {
            unsafe {
                let _ = match entry {
                    Entry::Item {
                        id,
                        text,
                        checked,
                        enabled,
                        default,
                    } => {
                        let mut flags = MF_STRING;
                        if checked {
                            flags |= MF_CHECKED;
                        }
                        if !enabled {
                            flags |= MF_GRAYED;
                        }
                        if default {
                            flags |= MF_DEFAULT;
                        }
                        texts.push(wide(&text));
                        let text = texts.last().map_or(PCWSTR::null(), |t| PCWSTR(t.as_ptr()));
                        AppendMenuW(menu, flags, usize::from(id), text)
                    }
                    Entry::Status(text) => {
                        texts.push(wide(&text));
                        let text = texts.last().map_or(PCWSTR::null(), |t| PCWSTR(t.as_ptr()));
                        AppendMenuW(menu, MF_STRING | MF_GRAYED, 0, text)
                    }
                    Entry::Separator => AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null()),
                };
            }
        }
        unsafe {
            let mut at = POINT::default();
            let _ = GetCursorPos(&mut at);
            // The menu closes when clicking elsewhere only if its owner is in front.
            let _ = SetForegroundWindow(self.tray);
            let chosen = TrackPopupMenu(
                menu,
                TPM_RIGHTBUTTON | TPM_RETURNCMD,
                at.x,
                at.y,
                None,
                self.tray,
                None,
            )
            .0;
            let _ = PostMessageW(Some(self.tray), WM_NULL, WPARAM(0), LPARAM(0));
            let _ = DestroyMenu(menu);
            self.choose(u16::try_from(chosen).unwrap_or(0))
        }
    }

    pub fn set_autostart(&mut self, on: bool) {
        self.menu.autostart = on;
        self.refresh_main();
    }

    /// The settings password's check (None: no password).
    pub fn set_password_check(&mut self, check: Option<PasswordCheck>) {
        self.menu.password_check = check;
        self.refresh_main();
    }

    /// Keep working with the lid closed as the person set it; None: this PC has no lid (no card, no menu item).
    pub fn set_lid_closed(&mut self, on: Option<bool>) {
        self.menu.lid_closed = on;
        self.refresh_main();
    }

    /// How this PC stands with the account server (shown in the menu; "Log in..." while not online).
    pub fn set_account_state(&mut self, state: AccountState) {
        self.menu.account = state;
        self.refresh_main();
    }

    /// Locks the settings (true while someone of another account controls the PC) or unlocks them.
    pub fn set_settings_locked(&mut self, locked: bool) {
        self.menu.settings_locked = locked;
    }

    /// What choosing tray menu item `item` does (also the path tests take).
    /// Change password, the current one found right by the server: the new one asked for (`Tray::ask_new_password`).
    pub fn ask_new_password(&mut self, old: String) -> Option<PresenceEvent> {
        self.menu.ask_new_password(old, &WindowsDialogs)
    }

    pub fn choose(&mut self, item: u16) -> Option<PresenceEvent> {
        if item == MENU_OPEN {
            return self.show_main(None).ok().map(|()| PresenceEvent::MainShown);
        }
        // The display language and the session keys: this PC's own, nothing for the agent.
        match crate::tray::choose_local(item, &WindowsDialogs) {
            crate::tray::Local::Other => {}
            crate::tray::Local::Unchanged => return None,
            crate::tray::Local::Keys => {
                self.refresh_main();
                return None;
            }
            // The main window made again in the new language, on Settings as it was.
            crate::tray::Local::Language => {
                let open = self.main.as_ref().is_some_and(MainWindow::visible);
                self.tools = None;
                self.main = None;
                if open {
                    let _ = self.show_main(Some(Page::Settings));
                }
                return None;
            }
        }
        self.menu.choose(item, &WindowsDialogs)
    }
}

/// The tray model's forms, Windows' own.
struct WindowsDialogs;

/// This PC's name in the account's device list (empty: not in it yet).
pub(crate) fn this_pc_name(devices: &[MainDevice]) -> String {
    devices
        .iter()
        .find(|device| device.this_pc)
        .map(|device| device.name.clone())
        .unwrap_or_default()
}

impl Dialogs for WindowsDialogs {
    fn ask_secret(&self, title: &str, prompt: &str) -> Option<String> {
        crate::forms::ask_secret(title, prompt)
    }

    fn ask_text(&self, title: &str, prompt: &str, initial: &str) -> Option<String> {
        crate::forms::ask_text(title, prompt, initial)
    }

    fn show_error(&self, title: &str, text: &str) {
        crate::forms::show_error(title, text)
    }
}

impl Presence {
    fn update_countdown(&self) {
        if let Some(prompt) = &self.prompt {
            let text = crate::consent::countdown(
                prompt.deadline.saturating_duration_since(Instant::now()),
            );
            if crate::forms::text_of(prompt.countdown) != text {
                set_text(prompt.countdown, &text);
            }
        }
    }

    /// Adds the icon, or updates its tooltip.
    fn update_tray(&mut self) {
        let tip = match &self.menu.viewer {
            Some(viewer) => trf(
                "Queqiao: {viewer} is controlling this PC",
                &[("viewer", viewer)],
            ),
            None => tr("Queqiao: ready for your devices").into(),
        };
        let mut data = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.tray,
            uID: TRAY_ID,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP,
            uCallbackMessage: TRAY_CALLBACK,
            hIcon: self.icon,
            ..Default::default()
        };
        for (slot, unit) in data.szTip.iter_mut().zip(tip.encode_utf16().take(127)) {
            *slot = unit;
        }
        let action = if self.tray_shown { NIM_MODIFY } else { NIM_ADD };
        self.tray_shown = unsafe { Shell_NotifyIconW(action, &data) }.as_bool() || self.tray_shown;
    }
}

impl Drop for Presence {
    fn drop(&mut self) {
        let data = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.tray,
            uID: TRAY_ID,
            ..Default::default()
        };
        unsafe {
            let _ = Shell_NotifyIconW(NIM_DELETE, &data);
            let _ = DestroyWindow(self.tray);
            let _ = DestroyIcon(self.icon);
        }
    }
}

extern "system" fn tray_proc(hwnd: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let mouse = (lparam.0 & 0xFFFF) as u32;
    // A left click opens the main window, a right click the menu.
    if message == TRAY_CALLBACK && mouse == WM_LBUTTONUP {
        crate::forms::push_action(hwnd, SHOW_MAIN);
        return LRESULT(0);
    }
    if message == TRAY_CALLBACK && mouse == WM_RBUTTONUP {
        crate::forms::push_action(hwnd, SHOW_MENU);
        return LRESULT(0);
    }
    // A click on one of Queqiao's notifications (toast.rs, from this program's own handler).
    if message == crate::toast::NOTICE_ACTION {
        let action = if wparam.0 == crate::toast::NOTICE_PASSWORD {
            NOTICE_PASSWORD
        } else {
            SHOW_MAIN
        };
        crate::forms::push_action(hwnd, action);
        return LRESULT(0);
    }
    if message != 0 && message == TASKBAR_CREATED.get() {
        // Explorer restarted: the icon must be added again (the next update does it).
        crate::forms::push_action(hwnd, TASKBAR_RESTARTED);
        return LRESULT(0);
    }
    unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
}

/// Asks the Queqiao already running in this session to show its main window (Queqiao opened again from the Start
/// menu); false when none runs here.
pub fn show_running_main() -> bool {
    let Ok(tray) = (unsafe { FindWindowW(TRAY_CLASS, PCWSTR::null()) }) else {
        return false;
    };
    let mut process = 0u32;
    unsafe {
        GetWindowThreadProcessId(tray, Some(&mut process));
        // It may come to the front: this program was just started by the person.
        let _ = AllowSetForegroundWindow(process);
        PostMessageW(
            Some(tray),
            TRAY_CALLBACK,
            WPARAM(0),
            LPARAM(WM_LBUTTONUP as isize),
        )
        .is_ok()
    }
}

/// Lets a program this one just started (the viewer, for Connect in the main window) come to the front: Windows
/// gives the right only to the program in front, which this one is while the person uses its window.
pub fn let_come_forward(process: u32) {
    let _ = unsafe { AllowSetForegroundWindow(process) };
}

/// Whether `window` is one of Queqiao's own in this session: the running Queqiao's (its main window, tray menu,
/// settings and their dialogs) or this program's.
pub(crate) fn is_queqiao_window(window: HWND) -> bool {
    let mut owner = 0u32;
    unsafe { GetWindowThreadProcessId(window, Some(&mut owner)) };
    if owner == 0 {
        return false;
    }
    if owner == std::process::id() {
        return true;
    }
    let Ok(tray) = (unsafe { FindWindowW(TRAY_CLASS, PCWSTR::null()) }) else {
        return false;
    };
    let mut running = 0u32;
    unsafe { GetWindowThreadProcessId(tray, Some(&mut running)) };
    running == owner
}

/// Explorer restarted (not a control id).
const TASKBAR_RESTARTED: u16 = 0xFFFD;

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

/// The banner's window: who controls this PC, no buttons.
fn show_banner(viewer: &str) -> Result<Form> {
    let form = Form::create(tr("Queqiao"), BANNER_SIZE.0, BANNER_SIZE.1, Kind::Banner)?;
    form.label(
        &format!(
            "\u{25CF}  {}",
            trf("{viewer} is controlling this PC", &[("viewer", viewer)])
        ),
        BANNER_TEXT,
    )?;
    form.show();
    // Use the banner on the desktop being shown. After locking, the user's ordinary
    // desktop may be inactive while the helper's banner is on the input desktop.
    unsafe {
        DefWindowProcW(form.hwnd, WM_SYSCOMMAND, WPARAM(SC_MONITORPOWER as usize), LPARAM(-1));
    }
    Ok(form)
}

/// The session banner on its own, for the service's desktop helper: on the sign-in, lock and UAC screens the
/// person's own banner is on their desktop, out of sight. The same look, for the same 3 s each time one of those
/// screens comes up. Made and pumped on one thread, which must be on the desktop it is to appear on.
pub struct SessionBanner {
    form: Form,
    until: Instant,
    hidden: std::cell::Cell<bool>,
}

impl SessionBanner {
    pub fn show(viewer: &str) -> Result<SessionBanner> {
        let form = show_banner(viewer)?;
        Ok(SessionBanner {
            form,
            until: Instant::now() + BANNER_SHOWN,
            hidden: std::cell::Cell::new(false),
        })
    }

    /// Handles window messages for up to `wait_ms` and hides the banner once its 3 s are over; true once End was
    /// pressed (only tests do: [`SessionBanner::press_end`]).
    pub fn end_pressed(&self, wait_ms: u32) -> bool {
        let pressed = matches!(self.form.next_command(wait_ms), Some(ID_END));
        if !self.hidden.get() && Instant::now() >= self.until {
            self.hidden.set(true);
            let _ = unsafe { ShowWindow(self.form.hwnd, SW_HIDE) };
        }
        pressed
    }

    /// Presses End (for tests: the same path as a click).
    pub fn press_end(&self) {
        self.form.post(ID_END);
    }
}
