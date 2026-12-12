//! What the person at the controlled PC sees and can do, on Linux and macOS, with the API of Windows' presence.rs (so
//! the agent's UI thread, ui.rs, is the same): the tray icon with the shared menu (tray.rs; Linux: a
//! StatusNotifierItem, which KDE, Ubuntu's GNOME with its AppIndicator extension and most other desktops show; macOS:
//! the menu bar's status item); the banner during a session and the consent prompt; the help window; the main window
//! (Devices, Help, Transfers, Settings). Without a tray (no StatusNotifierWatcher) the main window opens instead, so
//! Queqiao is never running unseen.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use eframe::egui;
use queqiao_core::text::{tr, trf};

use super::Hwnd;
use super::banner::{ConsentPrompt, SessionBanner};
use super::gui::{self, Opened, View};
use super::main_view::MainView;
use super::{Result, dialogs};
use crate::model::{
    AccountState, ConnectionRow, HelpMode, MainDevice, Notice, Page, PasswordCheck, PresenceEvent,
    TransferRow,
};
use crate::tray::*;

/// The socket a second start of Queqiao asks the running one to show its main window through (Windows: it finds the
/// window by its class), in the private runtime folder; it takes that one request only.
fn show_socket() -> Option<std::path::PathBuf> {
    Some(queqiao_core::platform::runtime_folder()?.join("agent.sock"))
}

const SHOW_REQUEST: &[u8; 5] = b"show\n";

/// Answers "show" from a second start with the main window. Another Queqiao that listens already (a test's second
/// agent) keeps the socket.
fn listen_for_show(sender: Sender<Action>) {
    use std::io::Read;
    use std::os::unix::net::{UnixListener, UnixStream};
    let Some(path) = show_socket() else {
        return;
    };
    if UnixStream::connect(&path).is_ok() {
        return;
    }
    let _ = std::fs::remove_file(&path);
    let Ok(listener) = UnixListener::bind(&path) else {
        return;
    };
    let _ = std::thread::Builder::new()
        .name("queqiao-show".into())
        .spawn(move || {
            for mut stream in listener.incoming().flatten() {
                let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                let mut request = [0u8; 5];
                if stream.read_exact(&mut request).is_ok()
                    && &request == SHOW_REQUEST
                    && sender.send(Action::OpenMain).is_err()
                {
                    break;
                }
            }
        });
}

/// Opened again: asks the Queqiao that runs for this user to show its main window; false when none answers.
pub fn show_running_main() -> bool {
    use std::io::Write;
    show_socket()
        .and_then(|path| std::os::unix::net::UnixStream::connect(path).ok())
        .is_some_and(|mut stream| stream.write_all(SHOW_REQUEST).is_ok())
}

/// What the windows and the tray asked for, handled in `next`.
pub(super) enum Action {
    Choose(u16),
    OpenMain,
    /// macOS: a queqiao: link was opened (the Help page, filled in from it).
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    Link(String),
    Connect(String),
    /// The "being controlled" banner's Disconnect.
    EndControl(String),
    Files(String),
    Terminal(String),
    PortMapping(String),
    RestartDevice(String),
    ShutDownDevice(String),
    Watch(String),
    Wake(String),
    Remove(String),
    Rename(String),
    HelpSomeone {
        help_id: String,
        code: String,
    },
    CopyInvitation,
    NewHelpId,
    HelpNewCode,
    HelpClose,
    OpenReceived,
    ClearTransfers,
    Account,
    /// A button of the update window.
    Update(crate::UpdateAction),
    /// The update window was closed (its frame's button, Esc).
    UpdateClosed,
    /// macOS: the permissions tab shows Screen Recording not allowed (for the agent to check again).
    #[cfg(target_os = "macos")]
    CheckScreenRecording,
}

/// What the main window shows (kept also while it is closed).
#[derive(Clone)]
pub(super) struct Shown {
    pub(super) page: Page,
    pub(super) user: String,
    pub(super) account: AccountState,
    pub(super) devices: Vec<MainDevice>,
    pub(super) transfers: Vec<TransferRow>,
    pub(super) connections: Vec<ConnectionRow>,
    pub(super) help: Option<(String, String)>,
    /// The Settings page: what it shows (settings.rs), its tab; locked while someone of another account controls.
    pub(super) settings: crate::settings::Shown,
    pub(super) tab: crate::settings::Tab,
    pub(super) locked: bool,
    /// A help ID and code for the Help page's fields (from a link), taken by the main window once shown.
    pub(super) fill_help: Option<(String, String)>,
}

/// What a click on the tray icon or its menu asks for (the system's icon, crate::linux / crate::mac, reports it).
pub(crate) enum TrayClick {
    /// The icon itself: the main window (Linux; a click on a Mac's status item opens its menu, whose first item is
    /// the main window).
    #[cfg_attr(target_os = "macos", allow(dead_code))]
    Open,
    /// A menu item (a tray.rs id).
    Item(u16),
}

/// The dialogs the tray model asks through (tray.rs).
struct GuiDialogs;

impl Dialogs for GuiDialogs {
    fn ask_secret(&self, title: &str, prompt: &str) -> Option<String> {
        dialogs::ask_secret(title, prompt)
    }

    fn ask_text(&self, title: &str, prompt: &str, initial: &str) -> Option<String> {
        dialogs::ask_text(title, prompt, initial)
    }

    fn show_error(&self, title: &str, text: &str) {
        dialogs::show_error(title, text);
    }
}

pub struct Presence {
    menu: Tray,
    tray: Option<crate::platform::StatusIcon>,
    actions: Receiver<Action>,
    sender: Sender<Action>,
    banner: Option<SessionBanner>,
    /// End was pressed and reported for this session.
    end_reported: bool,
    prompt: Option<ConsentPrompt>,
    help: Option<Opened>,
    main: Option<Opened>,
    /// The update window and what it shows, while an update the person asked for is shown.
    update: Option<Opened>,
    update_view: Arc<Mutex<crate::UpdateView>>,
    /// The main window is on screen (false once the person closed it).
    main_open: Arc<AtomicBool>,
    shown: Arc<Mutex<Shown>>,
    /// The help invitation, for "Copy invitation" (held on the clipboard while this lives).
    invitation: String,
    clipboard: Option<queqiao_input::Clipboard>,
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
        let (sender, actions) = mpsc::channel();
        let menu = Tray::new(
            allow, ask, clipboard, files, terminal, autostart, lock_after,
        );
        let tray = {
            let sender = Mutex::new(sender.clone());
            crate::platform::StatusIcon::show(
                menu.entries(),
                menu.status(),
                Box::new(move |click| {
                    let action = match click {
                        TrayClick::Open => Action::OpenMain,
                        TrayClick::Item(id) => Action::Choose(id),
                    };
                    if let Ok(sender) = sender.lock() {
                        let _ = sender.send(action);
                    }
                }),
            )
        };
        let mut presence = Presence {
            menu,
            tray,
            actions,
            sender,
            banner: None,
            end_reported: false,
            prompt: None,
            help: None,
            main: None,
            update: None,
            update_view: Arc::new(Mutex::new(crate::UpdateView::checking(""))),
            main_open: Arc::new(AtomicBool::new(false)),
            shown: Arc::new(Mutex::new(Shown {
                page: Page::Devices,
                user: String::new(),
                account: AccountState::Online,
                devices: Vec::new(),
                transfers: Vec::new(),
                connections: Vec::new(),
                help: None,
                settings: crate::settings::Shown::default(),
                tab: crate::settings::Tab::default(),
                locked: false,
                fill_help: None,
            })),
            invitation: String::new(),
            clipboard: None,
        };
        presence.refresh();
        listen_for_show(presence.sender.clone());
        // macOS: Queqiao.app opened again shows the main window; a link opens its Help page.
        #[cfg(target_os = "macos")]
        {
            use crate::mac::app_events::{self, AppEvent};
            let sender = Mutex::new(presence.sender.clone());
            app_events::deliver_to(Box::new(move |event| {
                let action = match event {
                    AppEvent::Reopen => Action::OpenMain,
                    AppEvent::Link(link) => Action::Link(link),
                };
                if let Ok(sender) = sender.lock() {
                    let _ = sender.send(action);
                }
            }));
            let _ = crate::mac::on_main(app_events::listen_for_reopen);
        }
        if presence.tray.is_none() {
            // No tray on this desktop: the main window shows that Queqiao runs.
            presence.show_main(None)?;
        }
        Ok(presence)
    }

    /// True once the icon is in the tray (false without a StatusNotifierWatcher on Linux).
    pub fn tray_shown(&self) -> bool {
        self.tray.is_some()
    }

    /// The tray menu and the main window's settings, after a change.
    fn refresh(&mut self) {
        if let Some(tray) = &self.tray {
            tray.update(self.menu.entries(), self.menu.status());
        }
        if let Ok(mut shown) = self.shown.lock() {
            let m = &self.menu;
            shown.account = m.account;
            shown.settings = crate::settings::Shown {
                help_mode: m.help_mode,
                help_files: m.help_files,
                allow: m.allow,
                ask: m.ask,
                clipboard: m.clipboard,
                files: m.files,
                terminal: m.terminal,
                autostart: m.autostart,
                lock_after: m.lock_after,
                lid_closed: m.lid_closed,
                user: m.user.clone(),
                pc_name: m.pc_name.clone(),
                password: m.password_check.is_some(),
                language: queqiao_core::text::saved_choice(),
                keys: queqiao_core::hotkeys::Keys::load(),
                version: queqiao_core::VERSION.to_string(),
                #[cfg(target_os = "macos")]
                mac_keyboard: queqiao_core::viewer_settings::MacKeyboard::load(),
                #[cfg(target_os = "macos")]
                permissions: crate::mac::permissions::states(),
                #[cfg(target_os = "macos")]
                keep_awake: m.keep_awake.clone(),
            };
            shown.locked = m.settings_locked;
        }
        gui::repaint();
    }

    /// The banner for a session with `viewer`, for 3 s.
    pub fn session_started(&mut self, viewer: &str) -> Result<()> {
        self.menu.viewer = Some(viewer.to_string());
        self.banner = Some(SessionBanner::show(viewer)?);
        self.end_reported = false;
        self.refresh();
        Ok(())
    }

    pub fn session_ended(&mut self) {
        self.menu.viewer = None;
        self.banner = None;
        self.refresh();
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
        self.prompt = Some(ConsentPrompt::ask(question, seconds)?);
        Ok(())
    }

    /// Presses Allow or Deny on the prompt (for tests: the same path as a click).
    pub fn press_consent(&self, allow: bool) {
        if let Some(prompt) = &self.prompt {
            prompt.press(allow);
        }
    }

    /// Ends the session as the person at this PC can (for tests).
    pub fn press_end(&self) {
        if let Some(banner) = &self.banner {
            banner.press_end();
        }
    }

    /// The banner's 3 s are over (it is not shown again in this session).
    pub fn banner_hidden(&self) -> bool {
        self.banner.as_ref().is_some_and(SessionBanner::hidden)
    }

    /// The banner keeps itself above other windows (the GUI thread raises it).
    pub fn raise_banner(&self) {}

    /// The banner stays in sight for its 3 s (it raises itself every 2 s); true while one is shown.
    pub fn keep_banner_shown(&self) -> bool {
        self.banner.as_ref().is_some_and(|banner| !banner.hidden())
    }

    /// Whether the banner is above `other` (the privacy screen, which Linux does not have yet).
    pub fn banner_above(&self, _other: Hwnd) -> bool {
        self.banner.is_some()
    }

    /// The banner's and the prompt's windows, for the tests' pictures: not known for egui's windows here.
    pub fn banner_window(&self) -> Option<Hwnd> {
        self.banner.as_ref().map(SessionBanner::hwnd)
    }

    pub fn prompt_window(&self) -> Option<Hwnd> {
        self.prompt.as_ref().map(ConsentPrompt::hwnd)
    }

    /// The help window with this PC's help ID and code.
    pub fn show_help(&mut self, help_id: &str, code: &str) -> Result<()> {
        self.invitation = queqiao_core::invitation::text(help_id, code);
        if let Ok(mut shown) = self.shown.lock() {
            shown.help = Some((help_id.to_string(), code.to_string()));
        }
        let view = HelpView {
            shown: self.shown.clone(),
            help_id: help_id.to_string(),
            code: queqiao_core::invitation::halved_code(code),
            sender: self.sender.clone(),
        };
        self.help = Some(gui::open(Box::new(view))?);
        gui::repaint();
        Ok(())
    }

    pub fn hide_help(&mut self) {
        self.help = None;
        self.invitation.clear();
        if let Ok(mut shown) = self.shown.lock() {
            shown.help = None;
        }
        gui::repaint();
    }

    /// The main window, on `page` if given.
    pub fn show_main(&mut self, page: Option<Page>) -> Result<()> {
        if let (Some(page), Ok(mut shown)) = (page, self.shown.lock()) {
            shown.page = page;
        }
        if !self.main_open.load(Ordering::Relaxed) {
            self.main = None;
            self.main_open.store(true, Ordering::Relaxed);
            let view = MainView::new(
                self.shown.clone(),
                self.sender.clone(),
                self.main_open.clone(),
            );
            self.main = Some(gui::open(Box::new(view))?);
        }
        gui::repaint();
        Ok(())
    }

    /// macOS: the main window at Settings > System permissions, the checklist of what Queqiao needs allowed.
    #[cfg(target_os = "macos")]
    pub fn show_permissions(&mut self) -> Result<()> {
        if let Ok(mut shown) = self.shown.lock() {
            shown.tab = crate::settings::Tab::Permissions;
        }
        self.show_main(Some(Page::Settings))
    }

    /// Tests, as on Windows: the Settings page's cards; a click on "Ask before each session"'s switch (as the window
    /// sends it) turns it over through the usual path (the agent reports the change); choosing English draws the
    /// windows in it at once. Run with a settings folder of the test's own (XDG_CONFIG_HOME).
    pub fn test_settings(&mut self) -> Vec<String> {
        let mut lines = Vec::new();
        if let Err(error) = self.show_main(Some(Page::Settings)) {
            return vec![format!(
                "settings test: no main window: {}",
                error.message()
            )];
        }
        let shown = self
            .shown
            .lock()
            .map(|shown| shown.settings.clone())
            .unwrap_or_default();
        let cards: usize = crate::settings::Tab::ALL
            .iter()
            .map(|tab| crate::settings::rows(*tab, &shown).len())
            .sum();
        lines.push(format!(
            "settings test: {cards} cards on {} tabs",
            crate::settings::Tab::ALL.len()
        ));
        // Twice (on, then back): the settings stay as they were (later tests sharing them were asked first,
        // 2026-11-26).
        let clicked = self.sender.send(Action::Choose(MENU_ASK)).is_ok()
            && self.sender.send(Action::Choose(MENU_ASK)).is_ok();
        lines.push(format!(
            "settings test: clicked the switch of asking before each session twice: {clicked}"
        ));
        let before = queqiao_core::text::language();
        let _ = self.choose(crate::tray::MENU_LANGUAGE_EN);
        let after = queqiao_core::text::language();
        gui::repaint();
        lines.push(format!(
            "settings test: display language {before:?} -> {after:?} after choosing English, the main window's title: {}",
            tr("Queqiao")
        ));
        let _ = self.choose(crate::tray::MENU_LANGUAGE_SYSTEM);
        lines
    }

    /// Tests: "Disconnect" on device `id`'s banner (its id or name), as its button sends it (the drawn button's click
    /// itself is not made here); its action comes back as the person's would (PresenceEvent::EndControl). Whether it
    /// was sent, and what happened.
    pub fn click_end_control_for_test(&mut self, id: &str) -> (bool, String) {
        let device = self.shown.lock().ok().and_then(|shown| {
            shown
                .devices
                .iter()
                .find(|device| {
                    (device.id == id || device.name.eq_ignore_ascii_case(id))
                        && !device.controlled_by.is_empty()
                })
                .map(|device| device.id.clone())
        });
        match device {
            Some(device) => {
                let _ = self.sender.send(Action::EndControl(device));
                (true, "sent as the banner's button sends it".to_string())
            }
            None => (false, format!("{id} is not listed as controlled")),
        }
    }

    /// Tests: pictures of the main window's pages (main_devices.bmp, main_help.bmp ...) into `folder`, as on Windows.
    pub fn save_main_pictures(&mut self, folder: &Path) -> std::io::Result<()> {
        self.show_main(None)
            .map_err(|e| std::io::Error::other(e.message()))?;
        let back = self.shown.lock().map_or(Page::Devices, |shown| shown.page);
        for page in Page::ALL {
            if let Ok(mut shown) = self.shown.lock() {
                shown.page = page;
            }
            gui::repaint();
            // A frame or two with the page (the GUI thread draws it).
            std::thread::sleep(Duration::from_millis(300));
            let name = format!("main_{}.bmp", format!("{page:?}").to_lowercase());
            self.main
                .as_ref()
                .ok_or_else(|| std::io::Error::other("the main window closed"))?
                .save_picture(&folder.join(name))?;
        }
        // Each further tab of Settings: main_settings_security.bmp ... (main_settings.bmp is its first).
        for tab in &crate::settings::Tab::ALL[1..] {
            if let Ok(mut shown) = self.shown.lock() {
                shown.page = Page::Settings;
                shown.tab = *tab;
            }
            gui::repaint();
            std::thread::sleep(Duration::from_millis(300));
            let name = format!("main_settings_{}.bmp", format!("{tab:?}").to_lowercase());
            self.main
                .as_ref()
                .ok_or_else(|| std::io::Error::other("the main window closed"))?
                .save_picture(&folder.join(name))?;
        }
        if let Ok(mut shown) = self.shown.lock() {
            shown.page = back;
            shown.tab = crate::settings::Tab::General;
        }
        gui::repaint();
        Ok(())
    }

    /// A notice as the desktop's notification (Linux through notify-send where it is there, macOS the notification
    /// center).
    pub fn notify(&mut self, notice: &Notice) {
        if !crate::platform::notify(notice) {
            eprintln!("Queqiao: {} {}", notice.title, notice.text);
        }
    }

    /// The update window showing `view` (opened, or brought up to date); false when it could not be opened (the agent
    /// then says how the update went in a message instead).
    pub fn show_update(&mut self, view: &crate::UpdateView) -> bool {
        if let Ok(mut shown) = self.update_view.lock() {
            *shown = view.clone();
        }
        if self.update.is_none() {
            let window =
                super::update::UpdateWindowView::new(self.update_view.clone(), self.sender.clone());
            match gui::open(Box::new(window)) {
                Ok(opened) => self.update = Some(opened),
                Err(error) => {
                    eprintln!("Queqiao: the update window: {error}");
                    return false;
                }
            }
        }
        gui::repaint();
        true
    }

    /// The update window in front (asked for again while it is open): egui raises a window as it opens it only.
    pub fn raise_update(&self) {
        gui::repaint();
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

    pub fn set_user(&mut self, user: &str) {
        if let Ok(mut shown) = self.shown.lock() {
            shown.user = user.to_string();
        }
        self.menu.user = user.to_string();
        self.refresh();
    }

    pub fn set_devices(&mut self, devices: Vec<MainDevice>) {
        let pc_name = devices
            .iter()
            .find(|device| device.this_pc)
            .map(|device| device.name.clone())
            .unwrap_or_default();
        if let Ok(mut shown) = self.shown.lock() {
            shown.devices = devices;
        }
        if pc_name != self.menu.pc_name {
            self.menu.pc_name = pc_name;
            self.refresh();
        }
        gui::repaint();
    }

    pub fn set_transfers(&mut self, transfers: Vec<TransferRow>) {
        if let Ok(mut shown) = self.shown.lock() {
            shown.transfers = transfers;
        }
        gui::repaint();
    }

    pub fn set_connections(&mut self, connections: Vec<ConnectionRow>) {
        if let Ok(mut shown) = self.shown.lock() {
            shown.connections = connections;
        }
        gui::repaint();
    }

    pub fn set_help_settings(&mut self, mode: HelpMode, files: bool) {
        self.menu.help_mode = mode;
        self.menu.help_files = files;
        self.refresh();
    }

    pub fn set_autostart(&mut self, on: bool) {
        self.menu.autostart = on;
        self.refresh();
    }

    pub fn set_password_check(&mut self, check: Option<PasswordCheck>) {
        self.menu.password_check = check;
        self.refresh();
    }

    /// macOS: keep this Mac awake as the person set it (the agent's settings word).
    #[cfg(target_os = "macos")]
    pub fn set_keep_awake(&mut self, word: &str) {
        self.menu.keep_awake = word.to_string();
        self.refresh();
    }

    pub fn set_account_state(&mut self, state: AccountState) {
        self.menu.account = state;
        self.refresh();
    }

    pub fn set_settings_locked(&mut self, locked: bool) {
        self.menu.settings_locked = locked;
        self.refresh();
    }

    /// What choosing tray menu item `item` does (also the path tests take).
    /// Change password, the current one found right by the server: the new one asked for (`Tray::ask_new_password`).
    pub fn ask_new_password(&mut self, old: String) -> Option<PresenceEvent> {
        self.menu.ask_new_password(old, &GuiDialogs)
    }

    pub fn choose(&mut self, item: u16) -> Option<PresenceEvent> {
        if item == MENU_OPEN {
            return self.show_main(None).ok().map(|()| PresenceEvent::MainShown);
        }
        // The display language and the session keys: this PC's own, nothing for the agent. The main window draws in
        // the language in use each time, so a new one shows at once.
        match crate::tray::choose_local(item, &GuiDialogs) {
            crate::tray::Local::Other => {}
            crate::tray::Local::Unchanged => return None,
            crate::tray::Local::Keys | crate::tray::Local::Language => {
                self.refresh();
                return None;
            }
        }
        let event = self.menu.choose(item, &GuiDialogs);
        self.refresh();
        event
    }

    /// What the person did, waiting up to `wait_ms` for it.
    pub fn next(&mut self, wait_ms: u32) -> Option<PresenceEvent> {
        if let Some(prompt) = &self.prompt
            && let Some(allowed) = prompt.answer()
        {
            self.prompt = None;
            return Some(PresenceEvent::Consent(allowed));
        }
        if !self.end_reported
            && self
                .banner
                .as_ref()
                .is_some_and(|banner| banner.end_pressed(0))
        {
            self.end_reported = true;
            return Some(PresenceEvent::EndSession);
        }
        let action = self
            .actions
            .recv_timeout(Duration::from_millis(u64::from(wait_ms)))
            .ok()?;
        self.act(action)
    }

    fn act(&mut self, action: Action) -> Option<PresenceEvent> {
        match action {
            Action::Choose(item) => self.choose(item),
            #[cfg(target_os = "macos")]
            Action::CheckScreenRecording => Some(PresenceEvent::CheckScreenRecording),
            Action::OpenMain => self.show_main(None).ok().map(|()| PresenceEvent::MainShown),
            // The help form filled in from the link: the person presses Connect (a link alone starts nothing).
            Action::Link(link) => {
                if let Ok(mut shown) = self.shown.lock() {
                    shown.fill_help = queqiao_core::invitation::parse(&link);
                }
                self.show_main(Some(Page::Help))
                    .ok()
                    .map(|()| PresenceEvent::MainShown)
            }
            // One device controls a PC at a time: with another device in control, the person is asked.
            // ...not when that device is this PC (its own session there: connecting again takes it up).
            Action::Connect(id) => {
                let controller = self
                    .shown
                    .lock()
                    .ok()
                    .and_then(|shown| crate::model::controller_to_ask(&shown.devices, &id));
                match controller {
                    None => Some(PresenceEvent::Connect(id)),
                    Some(controller) => dialogs::confirm_take_over(&controller)
                        .then_some(PresenceEvent::TakeOver(id)),
                }
            }
            Action::EndControl(id) => Some(PresenceEvent::EndControl(id)),
            Action::Files(id) => Some(PresenceEvent::SendFiles(id)),
            Action::Terminal(id) => Some(PresenceEvent::OpenCommandLine(id)),
            Action::Watch(id) => Some(PresenceEvent::Watch(id)),
            Action::RestartDevice(id) => Some(PresenceEvent::RestartDevice(id)),
            Action::ShutDownDevice(id) => Some(PresenceEvent::ShutDownDevice(id)),
            Action::PortMapping(id) => Some(PresenceEvent::OpenPortMapping(id)),
            Action::Wake(id) => Some(PresenceEvent::Wake(id)),
            Action::Rename(id) => {
                let name = self
                    .shown
                    .lock()
                    .ok()
                    .and_then(|shown| shown.devices.iter().find(|d| d.id == id).map(|d| d.name.clone()))
                    .unwrap_or_else(|| id.clone());
                dialogs::ask_text(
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
            }
            Action::Remove(id) => {
                let name = self
                    .shown
                    .lock()
                    .ok()
                    .and_then(|shown| shown.devices.iter().find(|d| d.id == id).map(|d| d.name.clone()))
                    .unwrap_or_else(|| id.clone());
                let question = trf(
                    "Take {name} out of your account? It can no longer control your devices or be controlled until it logs in again.",
                    &[("name", &name)],
                );
                dialogs::confirm(tr("Queqiao"), &question).then_some(PresenceEvent::RemoveDevice(id))
            }
            Action::HelpSomeone { help_id, code } => {
                Some(PresenceEvent::HelpSomeone { help_id, code })
            }
            Action::CopyInvitation => {
                if self.clipboard.is_none() {
                    self.clipboard = queqiao_input::Clipboard::start().ok();
                }
                if let Some(clipboard) = &self.clipboard {
                    clipboard.set_text(self.invitation.clone());
                    dialogs::show_info(
                        tr("Queqiao"),
                        tr("Copied: send it to the person who helps you."),
                    );
                }
                None
            }
            Action::NewHelpId => Some(PresenceEvent::NewHelpId),
            Action::HelpNewCode => Some(PresenceEvent::HelpNewCode),
            Action::HelpClose => {
                self.hide_help();
                Some(PresenceEvent::HelpClose)
            }
            Action::OpenReceived => Some(PresenceEvent::OpenReceivedFiles),
            Action::ClearTransfers => Some(PresenceEvent::ClearTransfers),
            Action::Update(crate::UpdateAction::Retry) => Some(PresenceEvent::UpdateRetry),
            Action::Update(crate::UpdateAction::Install) => Some(PresenceEvent::UpdateInstall),
            Action::Update(_) | Action::UpdateClosed => {
                self.update = None;
                Some(PresenceEvent::UpdateClosed)
            }
            Action::Account => match self.menu.account {
                AccountState::LoggedOut => self.choose(MENU_LOGIN),
                _ => dialogs::confirm(
                    tr("Queqiao"),
                    tr("Log this PC out of your account? Your devices can no longer control it until it logs in again."),
                )
                .then_some(PresenceEvent::LogOut),
            },
        }
    }
}

/// The help window: this PC's help ID and code, New code, Copy invitation, Close.
struct HelpView {
    shown: Arc<Mutex<Shown>>,
    help_id: String,
    code: String,
    sender: Sender<Action>,
}

impl View for HelpView {
    fn builder(&self) -> egui::ViewportBuilder {
        egui::ViewportBuilder::default()
            .with_title(tr("Queqiao - let someone help you"))
            .with_inner_size([420.0, 230.0])
            .with_resizable(false)
    }

    fn draw(&mut self, ctx: &egui::Context) -> bool {
        let mut keep = true;
        egui::CentralPanel::default().show(ctx, |ui| {
            if let Ok(shown) = self.shown.lock() {
                ui.label(Page::Help.subtitle(&shown.settings));
            }
            ui.add_space(10.0);
            let big = |text: String| egui::RichText::new(text).size(20.0).strong();
            ui.label(big(format!("{}   {}", tr("Help ID:"), self.help_id)));
            ui.label(big(format!("{}   {}", tr("Code:"), self.code)));
            ui.add_space(12.0);
            ui.horizontal(|ui| {
                if ui.button(tr("Copy invitation")).clicked() {
                    let _ = self.sender.send(Action::CopyInvitation);
                }
                if ui.button(tr("New code")).clicked() {
                    let _ = self.sender.send(Action::HelpNewCode);
                }
                if ui.button(tr("Close")).clicked() {
                    let _ = self.sender.send(Action::HelpClose);
                    keep = false;
                }
            });
        });
        keep
    }

    fn closed(&mut self) {
        let _ = self.sender.send(Action::HelpClose);
    }
}
