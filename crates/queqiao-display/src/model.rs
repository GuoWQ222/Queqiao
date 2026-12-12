//! What the tray, the banner and the main window report and show, on every system (docs/LINUX.md): the data, apart
//! from the windows that show it (Windows: presence.rs, main_window.rs, forms.rs, window.rs, overlay.rs; Linux: linux/).

use std::path::PathBuf;

use queqiao_core::text::{tr, trf};
use std::time::Duration;

/// Checks a typed settings password.
pub type PasswordCheck = Box<dyn Fn(&str) -> bool>;

/// A notice for the person at this PC, shown as the system's own notification (the user, 2026-12-03: "security
/// notices go back to window, linux, android system's notification ... You can redesign the UI for them to make it
/// more pretty"). Windows: a toast of Queqiao's own (its name and logo, the heading in bold, buttons for an account
/// notice; a click opens the main window); Linux: the desktop's, with Queqiao's icon; macOS: the notification center.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notice {
    pub kind: NoticeKind,
    /// A short heading (empty: the text alone).
    pub title: String,
    pub text: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoticeKind {
    /// Something the person should know (an answer from the account server).
    Plain,
    /// About this PC's safety: it was used remotely, or someone reaches through it, or it was logged out.
    Security,
    /// About the account's safety (a new device, a device's new key): "Change password" is offered with it (Windows:
    /// a button; Linux: shown until dismissed, as the desktop does with critical notices).
    Account,
}

impl Notice {
    pub fn plain(text: &str) -> Notice {
        Notice {
            kind: NoticeKind::Plain,
            title: String::new(),
            text: text.to_string(),
        }
    }

    pub fn security(title: &str, text: &str) -> Notice {
        Notice {
            kind: NoticeKind::Security,
            title: title.to_string(),
            text: text.to_string(),
        }
    }

    pub fn account(title: &str, text: &str) -> Notice {
        Notice {
            kind: NoticeKind::Account,
            title: title.to_string(),
            text: text.to_string(),
        }
    }
}

/// What the person did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PresenceEvent {
    /// End the current session (banner or tray).
    EndSession,
    /// Quit Queqiao on this PC.
    Quit,
    /// Allow this account's devices to control the PC (true) or not.
    SetAllow(bool),
    /// Ask before each session (true) or not.
    SetAsk(bool),
    /// Share the clipboard with the controlling device (true) or not.
    SetClipboard(bool),
    /// Accept files from the controlling device (true) or not.
    SetFiles(bool),
    /// Allow remote command lines (true) or not.
    SetTerminal(bool),
    /// Start with Windows (true) or not.
    SetAutostart(bool),
    /// Lock this PC when a session ends (true) or not.
    SetLockAfter(bool),
    /// Windows, a laptop: keep working with the lid closed (the Queqiao service sets Windows' lid action) or not.
    SetLidClosed(bool),
    /// macOS, keep this Mac awake: "never" (its own sleep settings), "always" or "power" (on the power adapter), the
    /// word the agent's settings keep.
    #[cfg(target_os = "macos")]
    SetKeepAwake(String),
    /// macOS: the permissions checklist shows Screen Recording not allowed: the agent checks whether it was allowed
    /// since it started (a fresh copy of it is asked), and restarts to put it in effect (between sessions).
    #[cfg(target_os = "macos")]
    CheckScreenRecording,
    /// A setting was chosen while settings are locked (someone of another account is controlling, or the
    /// settings password was not given): refused.
    SettingsLocked,
    /// A new settings password (Some), or none any more.
    SetPassword(Option<String>),
    /// "Let someone help me...": open help requests (show the help ID and a code).
    OpenHelp,
    /// The help window asks for a new code.
    HelpNewCode,
    /// The help window was closed: no more help requests.
    HelpClose,
    /// The answer to the prompt: allowed, or denied (also when the time ran out or it was closed).
    Consent(bool),
    /// "Log in...": the person wants to log this PC in to their account (offered while it is not online).
    LogIn,
    /// "Check for updates...".
    CheckUpdates,
    /// The update window's "Try again".
    UpdateRetry,
    /// The update window's "Download and install": the person chose to install the version offered.
    UpdateInstall,
    /// The update window was hidden or closed (an update under way goes on by itself).
    UpdateClosed,
    /// "Wake-on-LAN check...".
    CheckWakeOnLan,
    /// The main window: connect to this device of the account.
    Connect(String),
    /// The main window: connect to this device, taking control from the device that has it (the person said Take
    /// Control).
    TakeOver(String),
    /// The main window's "being controlled" banner: Disconnect (the session another device has with it ends).
    EndControl(String),
    /// The main window: connect to this device and send it files (a file picker in the session).
    SendFiles(String),
    /// The main window: connect to this device and open a command line on it.
    OpenCommandLine(String),
    /// Open this device's TCP port mappings in its account session.
    OpenPortMapping(String),
    RestartDevice(String),
    ShutDownDevice(String),
    Watch(String),
    /// The main window: wake this device up (Wake-on-LAN through a device of the account next to it).
    Wake(String),
    /// The main window: take this device out of the account (after the person confirmed it).
    RemoveDevice(String),
    /// A device of the account gets a name the server keeps (the device list's More menu, or Settings > Account for
    /// this PC: `device_id` empty); an empty name gives it its own back.
    RenameDevice { device_id: String, name: String },
    /// Settings > Account > Change password: the current password typed, for the server to check before the new one
    /// is asked for (the agent then has the presence ask it: `ask_new_password`).
    CheckPassword { old: String },
    /// Settings > Account: the account's password changes (both checked here first: typed twice, 8 to 128
    /// characters).
    ChangePassword { old: String, new: String },
    /// The main window: help someone of another account with their help ID and code.
    HelpSomeone { help_id: String, code: String },
    /// The main window: log this PC's Queqiao out of the account.
    LogOut,
    /// The main window: a new help ID for this PC (the old one stops working).
    NewHelpId,
    /// The main window: open the folder received files go to.
    OpenReceivedFiles,
    /// The main window: forget the list of transfers.
    ClearTransfers,
    /// The main window was opened (the agent fills in what it shows).
    MainShown,
    /// How a remote assistance session may start (Settings).
    SetHelpMode(HelpMode),
    /// Files also while someone of another account helps (true) or not.
    SetHelpFiles(bool),
}

/// How a remote assistance session may start this PC with its help ID: three ways.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HelpMode {
    /// The help code, then the person at this PC allows it (the default).
    #[default]
    CodeAndAsk,
    /// The help code alone: no prompt.
    CodeOnly,
    /// No code: the person at this PC allows each request.
    AskOnly,
}

impl HelpMode {
    /// The general "Ask before each session" setting also applies to helpers.
    pub fn requires_confirmation(self, ask_before_session: bool) -> bool {
        self != Self::CodeOnly || ask_before_session
    }

    pub(crate) fn explanation(self, ask_before_session: bool) -> &'static str {
        match self {
            Self::AskOnly => tr("No code is needed. You must allow each request on this PC."),
            Self::CodeOnly if !self.requires_confirmation(ask_before_session) => {
                tr("Anyone with the help ID and code can connect without further approval.")
            }
            Self::CodeOnly => {
                tr("Ask before each session is on. You must also approve the connection.")
            }
            Self::CodeAndAsk => {
                tr("After code verification, select Allow even for your own account.")
            }
        }
    }
}

/// How this PC stands with the account server (the tray menu's first line).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AccountState {
    Online,
    /// Logged in, but the server cannot be reached at the moment: Queqiao tries again.
    Offline,
    /// No login, or the server wants a new one: the menu offers "Log in...".
    LoggedOut,
}

/// One device in the sidebar.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MainDevice {
    pub id: String,
    pub name: String,
    pub online: bool,
    /// This PC itself (not to be connected to).
    pub this_pc: bool,
    /// The device controlling it now (its name), empty when none: one controls a PC at a time (the user, 2026-11-26).
    /// Its page shows the "being controlled" banner, and Connect asks before taking control.
    pub controlled_by: String,
}

/// Who the person is asked to take control from before connecting to `id`: the device controlling it, unless none
/// does or it is this PC (its own session there, left by a window that lost the connection: connecting again takes
/// it up without asking, as that PC does).
pub fn controller_to_ask(devices: &[MainDevice], id: &str) -> Option<String> {
    let controller = &devices.iter().find(|device| device.id == id)?.controlled_by;
    let this_pc = devices.iter().find(|device| device.this_pc);
    (!controller.is_empty() && this_pc.is_none_or(|this_pc| this_pc.name != *controller))
        .then(|| controller.clone())
}

/// The device page's banner while a device of the account controls that PC ("Being controlled"): its label and
/// text.
pub fn controlled_banner() -> (&'static str, &'static str) {
    (
        tr("Being controlled"),
        tr("A device on your account is currently controlling this computer."),
    )
}

/// The question before taking control of a PC that `controller` (a device of the account) controls: the title, the
/// text and the action's label (beside Cancel).
pub fn take_over_question(controller: &str) -> (String, String, String) {
    (
        tr("Take Control").to_string(),
        trf(
            "Taking control will disconnect {device}. Do you want to continue?",
            &[("device", controller)],
        ),
        tr("Take Control").to_string(),
    )
}

/// One file in the Transfers page.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TransferRow {
    /// Received here (else sent from here).
    pub received: bool,
    pub name: String,
    /// "from Office PC · 12.4 MB · 14:03" and the like.
    pub detail: String,
}

/// One session this PC started, for a device's "Recent connections".
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConnectionRow {
    pub device_id: String,
    /// "Today 15:08", "2026-11-21 09:30".
    pub when: String,
    /// "12 min" and the like.
    pub length: String,
}

/// A help code as typed (spaces, dashes, any case) in the form the server compares: letters and digits, upper
/// case.
pub fn normalize_code(typed: &str) -> String {
    typed
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_uppercase())
        .collect()
}

/// Input in the window. Positions are in pixels of the window's drawing area.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WindowEvent {
    MouseMove {
        x: i32,
        y: i32,
    },
    /// 0 left, 1 right, 2 middle, 3 back (X1), 4 forward (X2).
    MouseButton {
        button: u8,
        down: bool,
    },
    /// 120 = one notch.
    Wheel {
        delta: i16,
        horizontal: bool,
    },
    /// Hardware scancode (set 1) and the "extended" flag, as Windows reports them.
    Key {
        scancode: u16,
        extended: bool,
        down: bool,
    },
    /// The window lost the keyboard: keys still held must be released on the remote side.
    FocusLost,
    /// Files (or folders) dropped on the window from Explorer: to send to the other PC.
    FilesDropped(Vec<PathBuf>),
    /// An item added with [`Window::add_menu_items`] was chosen.
    Menu(u16),
    /// Screen command forwarded with the originating window's client area in pixels.
    ScreenMenu { id: u16, size: (u32, u32), dpi: u32 },
    /// Game mouse: the mouse moved by this much (raw counts), while the pointer is held in the window.
    MouseDelta {
        dx: i32,
        dy: i32,
    },
    /// A hotkey registered with [`Window::register_hotkey`] was pressed (anywhere).
    Hotkey(i32),
    /// A slider of the control center (the volume) moved to `value` (0 to 100).
    Value {
        id: u16,
        value: u8,
    },
    /// The title bar's screen tabs (Windows): show that PC's screen, add a virtual screen beside its own, or take an
    /// added one away again.
    Screen(ScreenAction),
}

/// What a click in the screen tabs asks for (counted as `Message::Screens` counts that PC's screens).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScreenAction {
    Show(u8),
    Add,
    Remove(u8),
    /// A screen's tab dragged off the title bar (`Window::set_detach`): that screen in a window of its own, the
    /// pointer (still pressed) at `x`, `y` on this PC's screen.
    Detach {
        screen: u8,
        x: i32,
        y: i32,
    },
    /// A screen's own window asked back into the session window: its button at the top right, or closed (Alt+F4, the
    /// taskbar).
    Merge,
}

/// One of that PC's screens as a tab of the session window's title bar.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScreenTab {
    pub label: String,
    pub kind: TabKind,
    /// The screen it shows, as `Message::Screens` counts them (the tabs leave out screens in windows of their own).
    pub screen: u8,
}

/// What a screen tab shows: one of that PC's own screens, a virtual one this session added beside them (it has a
/// close button), or Queqiao's virtual screen standing in for them (Super Screen).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TabKind {
    Own,
    Added,
    Virtual,
}

/// What an entry of the file transfer window is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileKind {
    File,
    Folder,
    /// A drive or the file system's root (in the places).
    Drive,
    /// One of the person's own folders (in the places).
    Place,
}

/// One entry of a pane.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileItem {
    /// As that PC names it (in the places: the full path).
    pub name: String,
    /// What the pane shows ("Desktop" for a place's full path).
    pub label: String,
    pub kind: FileKind,
    pub size: u64,
    /// Seconds since 1970 (UTC); 0 when unknown.
    pub modified: i64,
}

/// One side of the file transfer window: this PC (left) or the other (right).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FilePane {
    /// The folder shown, as that PC writes it ("" : the places).
    pub folder: String,
    pub items: Vec<FileItem>,
    /// "Reading...", or why the folder could not be read; empty when all is well.
    pub status: String,
    /// The places for the folder box's list: (label, path).
    pub places: Vec<(String, String)>,
    pub can_go_back: bool,
    pub can_go_up: bool,
}

/// Where a row of the transfer list stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JobRowState {
    Waiting,
    Going,
    Paused,
    Done,
    Failed(String),
    Cancelled,
}

/// One row of the file transfer window's list: something sent or fetched.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JobRow {
    pub id: u32,
    pub name: String,
    /// Several files (a folder).
    pub folder: bool,
    /// This PC sends it (false: it comes here).
    pub sending: bool,
    /// Where it comes from and goes to ("" : that PC's Queqiao downloads folder).
    pub from: String,
    pub to: String,
    pub bytes: u64,
    pub bytes_done: u64,
    pub state: JobRowState,
    pub can_pause: bool,
    /// What arrived here, to show in its folder.
    pub local_path: Option<PathBuf>,
}

/// A row's own commands (its buttons and right-click menu).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JobCommand {
    ShowInFolder,
    Pause,
    Resume,
    Cancel,
    /// Off the list (a finished one; a running one is cancelled first).
    Remove,
}

/// What the person did in the file transfer window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FileWindowEvent {
    /// Show this folder in a pane ("" : the places); `remote`: the other PC's pane.
    Open {
        remote: bool,
        path: String,
    },
    /// Show the entry `name` of the pane's folder (a double-click on a folder).
    OpenItem {
        remote: bool,
        name: String,
    },
    Up {
        remote: bool,
    },
    Back {
        remote: bool,
    },
    Refresh {
        remote: bool,
    },
    /// Send these entries of a pane (their names in its folder) into the other pane's folder.
    Send {
        from_remote: bool,
        names: Vec<String>,
    },
    /// Files dropped on the window from Explorer: into the other PC's folder.
    Dropped(Vec<PathBuf>),
    /// A new folder `name` in the pane's folder.
    MakeFolder {
        remote: bool,
        name: String,
    },
    /// The entry `name` of the pane's folder is named `new_name`.
    Rename {
        remote: bool,
        name: String,
        new_name: String,
    },
    /// These entries of the pane's folder are deleted (the person said yes to it).
    Delete {
        remote: bool,
        names: Vec<String>,
    },
    /// What these entries of the pane's folder hold, all levels down (shown in the pane's note).
    Measure {
        remote: bool,
        names: Vec<String>,
    },
    PauseAll,
    ResumeAll,
    CancelAll,
    ClearFinished,
    Job {
        id: u32,
        command: JobCommand,
    },
    Closed,
}

/// Open hand for the viewing toolbar. Draw the same outline at each platform's icon scale.
pub(crate) const PAN_HAND: &[(i32, i32)] = &[
    (5, 9), (5, 4), (6, 3), (7, 4), (7, 7), (7, 2), (8, 1), (9, 2),
    (9, 7), (9, 3), (10, 2), (11, 3), (11, 8), (11, 5), (12, 4), (13, 5),
    (13, 11), (11, 14), (6, 14), (2, 10), (1, 8), (2, 7), (5, 9),
];

/// A button of the bar: its glyph (Segoe MDL2 Assets), its label, the menu id it sends to the session window, and how
/// it looks. `MORE` opens the session window's menu, `END` closes the session window.
#[derive(Clone, Debug, Default)]
pub struct BarButton {
    pub glyph: &'static str,
    pub label: String,
    pub id: u16,
    pub look: ButtonLook,
}

impl BarButton {
    pub(crate) fn microphone_off(&self) -> bool {
        self.glyph == "\u{E720}" && self.look == ButtonLook::Off
    }

    pub(crate) fn glyph_colour(&self, action: u32) -> u32 {
        match self.look {
            ButtonLook::Off => 0x00FF_8278,
            ButtonLook::On | ButtonLook::InUse => 0x006F_D3A0,
            ButtonLook::Plain => action,
        }
    }
}

/// A bar action or the current state of a switch.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ButtonLook {
    /// An action: its glyph gold.
    #[default]
    Plain,
    /// A switch that is off: coral red. A muted microphone also has a diagonal stroke.
    Off,
    /// A switch that is on: green.
    On,
    /// On and in use there (a program on that PC hears the microphone): green, with a dot.
    InUse,
}

/// Ids of the two buttons the bar handles itself.
pub const BAR_MORE: u16 = 0xFFF0;
pub const BAR_END: u16 = 0xFFE0;

/// A dragged toolbar is positioned by its collapsed tab, in fractions of the
/// session picture. Both states use the same anchor across DPI and size changes.
pub mod bar_place {
    pub const WHOLE: u16 = 10000;

    pub struct Layout {
        area: (i32, i32, i32, i32),
        bar: (i32, i32),
        pub tab: (i32, i32),
    }

    impl Layout {
        pub fn new(area: (i32, i32, i32, i32), bar: (i32, i32), tab: (i32, i32)) -> Self {
            Self {
                area,
                bar,
                tab: (tab.0.min(area.2.max(1)), tab.1.min(area.3.max(1))),
            }
        }

        fn room(&self) -> (i32, i32) {
            (
                (self.area.2 - self.tab.0).max(0),
                (self.area.3 - self.tab.1).max(0),
            )
        }

        pub fn tab_origin(&self, place: Option<(u16, u16)>, top: i32) -> (i32, i32) {
            let (w, h) = self.room();
            let along = |room: i32, part: u16| {
                let whole = i64::from(WHOLE);
                ((i64::from(room) * i64::from(part.min(WHOLE)) + whole / 2) / whole) as i32
            };
            let (x, y) = place.map_or((w / 2, top.min(h)), |(x, y)| (along(w, x), along(h, y)));
            (self.area.0 + x, self.area.1 + y)
        }

        pub fn expanded_at_tab(&self, tab: (i32, i32)) -> (i32, i32) {
            (
                tab.0 - (self.bar.0 - self.tab.0) / 2,
                tab.1 - (self.bar.1 - self.tab.1) / 2,
            )
        }

        pub fn origin(&self, place: Option<(u16, u16)>, top: i32) -> (i32, i32) {
            match place {
                Some(_) => self.expanded_at_tab(self.tab_origin(place, 0)),
                None => (
                    self.area.0 + ((self.area.2 - self.bar.0) / 2).max(0),
                    self.area.1 + top.min((self.area.3 - self.bar.1).max(0)),
                ),
            }
        }

        pub fn dragged(&self, at: (i32, i32)) -> (u16, u16) {
            let (w, h) = self.room();
            let (left, top) = self.expanded_at_tab((self.area.0, self.area.1));
            let part = |offset: i32, room: i32| {
                if room == 0 {
                    return WHOLE / 2;
                }
                let offset = i64::from(offset.clamp(0, room));
                ((offset * i64::from(WHOLE) + i64::from(room) / 2) / i64::from(room)) as u16
            };
            (part(at.0 - left, w), part(at.1 - top, h))
        }
    }
}

/// The session's figures as the card shows them.
#[derive(Clone, Debug, Default)]
pub struct Figures {
    pub relayed: bool,
    /// Media transport on this PC's leg, either a shared protocol or a directional pair. Empty until known.
    pub transport: &'static str,
    /// The relay's place as shown ("Shanghai", "上海"); empty for a direct session or a relay without a name.
    pub relay: String,
    pub delay_ms: Option<f64>,
    pub fps: f64,
    /// "8.4 Mbit/s", "320 kbit/s".
    pub rate: String,
    /// That PC's encoder: "H.265 4:2:0 · GPU" (from its word, `Message::Encoder`; the codec alone from an agent before
    /// it). The user, 2026-11-27: encoding and decoding on lines of their own.
    pub encoding: String,
    /// This PC's decoder: "H.265 · GPU".
    pub decoding: String,
    pub picture: (u32, u32),
    pub elapsed: Duration,
    /// The latest delays, oldest first.
    pub delays: Vec<f64>,
}

impl Figures {
    /// Until the first path event, even a subsequently relayed session has no transport.
    pub(crate) fn path_label(&self) -> &'static str {
        match (self.transport, self.relayed) {
            ("", _) => tr("Connecting…"),
            (_, true) => tr("Relayed"),
            (_, false) => tr("Direct"),
        }
    }

    pub(crate) fn protocol_label(&self) -> &'static str {
        match self.transport {
            "" => "—",
            "UDP" => "↑UDP ↓UDP",
            "TCP" => "↑TCP ↓TCP",
            directions => directions,
        }
    }
}

/// Size of the desktop session figures card before display scaling.
pub(crate) const CARD_SIZE: (i32, i32) = (214, 236);

/// A page of the main window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    Devices,
    Help,
    Transfers,
    Settings,
}

impl Page {
    pub(crate) const ALL: [Page; 4] = [Page::Devices, Page::Help, Page::Transfers, Page::Settings];

    pub(crate) fn title(self) -> &'static str {
        match self {
            Page::Devices => tr("Devices"),
            Page::Help => tr("Help"),
            Page::Transfers => tr("Transfers"),
            Page::Settings => tr("Settings"),
        }
    }

    pub(crate) fn subtitle(self, settings: &crate::settings::Shown) -> &'static str {
        match self {
            Page::Devices => tr("Devices logged in to your account can control each other."),
            Page::Help => settings.help_mode.explanation(settings.ask),
            Page::Transfers => tr("Files sent and received in sessions."),
            Page::Settings => tr("What may happen on this PC, and how Queqiao runs."),
        }
    }
}

/// What the login form asks for.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LoginFields {
    /// host:port of queqiao-server.
    pub server: String,
    /// The server certificate's SHA-256 fingerprint, as queqiao-server prints it.
    pub pin: String,
    pub user: String,
    pub password: String,
}

/// What the person did in the login form. Logging in and signing up are pages of their own (the user, 2026-11-27,
/// after a name typed wrong in the one form of 11-26 made an account and took the PC for it: "separate the login and
/// signup page").
pub enum LoginAction {
    /// "Log in": an account that exists (Account::connect with the password).
    Submit(LoginFields),
    /// "Create account" on the sign-up page, the password typed twice and the rules met (`sign_up_problem`).
    SignUp(LoginFields),
    Cancel,
}

/// What the person still has to fill in before logging in, if anything (the form's status line).
pub fn missing_login_field(fields: &LoginFields) -> Option<&'static str> {
    if fields.server.is_empty() || fields.pin.is_empty() {
        Some(tr("Please fill in the server and its key."))
    } else if fields.user.is_empty() || fields.password.is_empty() {
        Some(tr("Please enter a user name and a password."))
    } else {
        None
    }
}

/// Why the sign-up page cannot send this yet, if anything: something missing, the server's rules for a new account
/// (queqiao-server's check_new_account, which checks again), or the two passwords differing.
pub fn sign_up_problem(fields: &LoginFields, repeat: &str) -> Option<&'static str> {
    if let Some(missing) = missing_login_field(fields) {
        return Some(missing);
    }
    let user = &fields.user;
    let name_ok = (3..=32).contains(&user.len())
        && user
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphanumeric())
        && user
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'));
    if !name_ok {
        return Some(tr(
            "A user name has 3 to 32 letters, digits, dots, dashes or underscores, and starts with a letter or digit.",
        ));
    }
    let length = fields.password.chars().count();
    if !(8..=128).contains(&length) || fields.password.eq_ignore_ascii_case(user) {
        return Some(tr(
            "A password has 8 to 128 characters and is not the user name.",
        ));
    }
    if fields.password != repeat {
        return Some(tr("The two passwords are not the same."));
    }
    None
}

/// What the person did in the "help someone" form.
pub enum HelpAction {
    /// The help ID (digits only) and the code (letters and digits, upper case).
    Submit {
        help_id: String,
        code: String,
    },
    Cancel,
}

/// What the person did in the device list.
pub enum ListAction {
    /// Connect to the device with this id (double-click, Enter or the Connect button).
    Connect(String),
    /// "Help someone...": connect to another account's device with its help ID and code.
    Help,
    /// Wake the device with this id (Wake-on-LAN through another device on its network).
    Wake(String),
    /// "More..." for the device with this id (rename, favourite, remove).
    More(String),
    LogOut,
    Closed,
}

/// One line of the device list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceRow {
    pub id: String,
    pub name: String,
    pub status: String,
}
/// A size in bytes, or in KB, MB, GB or TB (of 1024) with two decimals ("1.30 KB", "9.32 MB").
pub fn size_text(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.2} {}", UNITS[unit])
    }
}

#[cfg(test)]
mod figures_tests {
    use super::{Figures, tr};

    #[test]
    fn path_is_unknown_until_the_first_media_path() {
        let mut f = Figures::default();
        assert_eq!(f.path_label(), tr("Connecting…"));
        f.transport = "TCP";
        f.relayed = true;
        assert_eq!(f.path_label(), tr("Relayed"));
        f.transport = "UDP";
        f.relayed = false;
        assert_eq!(f.path_label(), tr("Direct"));
        f.relayed = true;
        assert_eq!(f.path_label(), tr("Relayed"));
    }

    #[test]
    fn protocol_row_follows_the_current_upload_and_download() {
        let mut figures = Figures::default();
        assert_eq!(figures.protocol_label(), "—");
        for (transport, label) in [
            ("TCP", "↑TCP ↓TCP"),
            ("↑UDP ↓TCP", "↑UDP ↓TCP"),
            ("UDP", "↑UDP ↓UDP"),
            ("↑TCP ↓UDP", "↑TCP ↓UDP"),
        ] {
            figures.transport = transport;
            assert_eq!(figures.protocol_label(), label);
        }
    }
}

#[cfg(test)]
mod sign_up_tests {
    use super::*;

    fn fields(user: &str, password: &str) -> LoginFields {
        LoginFields {
            server: "example.org:47100".into(),
            pin: "ab".repeat(32),
            user: user.into(),
            password: password.into(),
        }
    }

    #[test]
    fn the_sign_up_page_checks_what_the_server_would_refuse() {
        assert_eq!(
            sign_up_problem(&fields("alice", "a-long-password"), "a-long-password"),
            None
        );
        // Typed twice, differently.
        assert!(sign_up_problem(&fields("alice", "a-long-password"), "a-long-passwrod").is_some());
        // The server's rules: the name, the password's length, not the name.
        assert!(sign_up_problem(&fields("w", "a-long-password"), "a-long-password").is_some());
        assert!(sign_up_problem(&fields("-wen", "a-long-password"), "a-long-password").is_some());
        assert!(sign_up_problem(&fields("wen 22", "a-long-password"), "a-long-password").is_some());
        assert!(sign_up_problem(&fields("alice", "short"), "short").is_some());
        assert!(sign_up_problem(&fields("Password1", "password1"), "password1").is_some());
        // Nothing typed.
        assert!(sign_up_problem(&fields("", ""), "").is_some());
    }
}

#[cfg(test)]
mod bar_place_tests {
    use super::bar_place::{Layout, WHOLE};

    #[test]
    fn only_the_tab_must_fit_in_all_four_corners() {
        for scale in [1, 2, 3] {
            let area = (-1600, 50, 1000, 600);
            let bar = (400 * scale, 36 * scale);
            let tab = (64 * scale, 10 * scale);
            let layout = Layout::new(area, bar, tab);
            assert_eq!(
                layout.tab_origin(None, 4 * scale),
                (area.0 + (1000 - tab.0) / 2, 50 + 4 * scale)
            );
            for x in [0, WHOLE] {
                for y in [0, WHOLE] {
                    let pos = Some((x, y));
                    let anchor = layout.tab_origin(pos, 0);
                    assert_eq!(
                        anchor.0,
                        if x == 0 {
                            area.0
                        } else {
                            area.0 + 1000 - tab.0
                        }
                    );
                    assert_eq!(anchor.1, if y == 0 { area.1 } else { area.1 + 600 - tab.1 });
                    let expanded = layout.origin(pos, 8 * scale);
                    assert_eq!(layout.dragged(expanded), (x, y));
                    assert_eq!(layout.expanded_at_tab(anchor), expanded);
                    assert!(expanded.0 < area.0 || expanded.0 + bar.0 > area.0 + area.2);
                    assert!(expanded.1 < area.1 || expanded.1 + bar.1 > area.1 + area.3);
                }
            }
        }
        let small = Layout::new((5, 7, 26, 8), (400, 36), (64, 10));
        assert_eq!(small.tab, (26, 8));
        assert_eq!(small.tab_origin(Some((WHOLE, WHOLE)), 4), (5, 7));
    }
}

#[cfg(test)]
mod take_over_tests {
    use super::*;

    fn device(id: &str, name: &str, this_pc: bool, controlled_by: &str) -> MainDevice {
        MainDevice {
            id: id.into(),
            name: name.into(),
            online: true,
            this_pc,
            controlled_by: controlled_by.into(),
        }
    }

    #[test]
    fn only_another_device_in_control_is_asked_about() {
        let devices = [
            device("pc", "Office PC", true, ""),
            device("mac", "Mac", false, "Office PC"),
            device("lab", "Lab", false, "Phone"),
            device("free", "Free", false, ""),
        ];
        // This PC's own session there (a window that lost the connection): connecting again asks nobody.
        assert_eq!(controller_to_ask(&devices, "mac"), None);
        assert_eq!(
            controller_to_ask(&devices, "lab"),
            Some("Phone".to_string())
        );
        assert_eq!(controller_to_ask(&devices, "free"), None);
        assert_eq!(controller_to_ask(&devices, "gone"), None);
        // Without this PC in the list (logged out of the list's account), a controller is asked about.
        assert_eq!(
            controller_to_ask(&devices[1..], "mac"),
            Some("Office PC".to_string())
        );
    }
}
