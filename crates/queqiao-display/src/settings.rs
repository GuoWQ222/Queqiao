//! The Settings page's contents, the same on Windows, Linux and macOS (which adds its keyboard options and a tab of
//! the system permissions Queqiao needs): tabs (General, Security, Keyboard; "Sessions" for what this PC allows while
//! it is controlled; no proxy), each a column of cards. A card has an icon, a title, a line on what it does, and on the
//! right a switch (with "On" / "Off"), a choice, buttons, or the keys of a shortcut with a pencil. A click gives a tray
//! menu id, handled by `Presence::choose` (the settings password and the lock while someone helps apply as in the tray
//! menu).

use queqiao_core::hotkeys::Keys;
use queqiao_core::text::{LanguageChoice, tr, trf};

use crate::model::HelpMode;
use crate::tray::{
    MENU_ALLOW, MENU_ASK, MENU_AUTOSTART, MENU_CHANGE_PASSWORD, MENU_CLIPBOARD, MENU_FILES,
    MENU_HELP_ASK_ONLY, MENU_HELP_BOTH, MENU_HELP_CODE_ONLY, MENU_HELP_FILES,
    MENU_KEY_BOSS, MENU_KEY_FULL_SCREEN, MENU_KEY_GAME_MOUSE, MENU_KEY_NEXT_SCREEN,
    MENU_KEY_PREVIOUS_SCREEN, MENU_KEYS_DEFAULT, MENU_LANGUAGE_EN, MENU_LANGUAGE_SYSTEM,
    MENU_LANGUAGE_ZH, MENU_LID_CLOSED, MENU_LOCK_AFTER, MENU_PASSWORD, MENU_RENAME_PC,
    MENU_TERMINAL, MENU_UPDATE_CHECK, MENU_WOL_CHECK, autostart_text,
};
#[cfg(any(target_os = "macos", test))]
use crate::tray::{
    MENU_KEEP_AWAKE_ALWAYS, MENU_KEEP_AWAKE_NEVER, MENU_KEEP_AWAKE_POWER, MENU_MAC_COMMAND_CTRL,
    MENU_MAC_COMMAND_WINDOWS, MENU_MAC_SHORTCUTS, MENU_MAC_SYSTEM_SHORTCUTS, MENU_PERMISSION,
    MENU_PERMISSIONS_ALL, keep_awake_word,
};
#[cfg(any(target_os = "macos", test))]
use queqiao_core::viewer_settings::MacKeyboard;

/// What the Settings page shows.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Shown {
    pub help_mode: HelpMode,
    pub help_files: bool,
    pub allow: bool,
    pub ask: bool,
    pub clipboard: bool,
    pub files: bool,
    pub terminal: bool,
    pub autostart: bool,
    pub lock_after: bool,
    /// Windows, a laptop: keep working with the lid closed; None: no lid (no card).
    pub lid_closed: Option<bool>,
    /// The account's user name and this PC's name in it (empty: not known yet).
    pub user: String,
    pub pc_name: String,
    pub password: bool,
    pub language: LanguageChoice,
    pub keys: Keys,
    pub version: String,
    /// macOS: the session windows' keyboard options.
    #[cfg(target_os = "macos")]
    pub mac_keyboard: MacKeyboard,
    /// macOS: each of [`PERMISSIONS`] allowed or not (None: not known).
    #[cfg(target_os = "macos")]
    pub permissions: Vec<Option<bool>>,
    /// macOS: keep this Mac awake, the agent's word ("never", "always", "power"; empty: never).
    #[cfg(target_os = "macos")]
    pub keep_awake: String,
}

/// The Settings page's tabs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Tab {
    #[default]
    General,
    /// The account: its password, and this PC's name in it.
    Account,
    Security,
    Sessions,
    Keyboard,
    /// macOS: the system permissions Queqiao needs, each with its state and a way to it in System Settings.
    #[cfg(target_os = "macos")]
    Permissions,
}

impl Tab {
    #[cfg(not(target_os = "macos"))]
    pub(crate) const ALL: [Tab; 5] = [
        Tab::General,
        Tab::Account,
        Tab::Security,
        Tab::Sessions,
        Tab::Keyboard,
    ];
    #[cfg(target_os = "macos")]
    pub(crate) const ALL: [Tab; 6] = [
        Tab::General,
        Tab::Account,
        Tab::Security,
        Tab::Sessions,
        Tab::Keyboard,
        Tab::Permissions,
    ];

    pub(crate) fn title(self) -> &'static str {
        match self {
            Tab::General => tr("General"),
            Tab::Account => tr("Account"),
            Tab::Security => tr("Security"),
            Tab::Sessions => tr("When controlled"),
            Tab::Keyboard => tr("Keyboard"),
            #[cfg(target_os = "macos")]
            Tab::Permissions => tr("System permissions"),
        }
    }
}

/// What a card has on its right.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Control {
    /// A switch: clicking it sends `id` (the setting turns over).
    Switch { id: u16, on: bool },
    /// One of several: the current one's name; choosing sends that option's id.
    Choice {
        value: String,
        options: Vec<(u16, String, bool)>,
    },
    /// Buttons, left to right.
    Buttons(Vec<(u16, String)>),
    /// A shortcut's keys ("Ctrl", "Alt", "Enter"; none: not set) and the pencil that changes it (`id`).
    Keys { id: u16, keys: Vec<String> },
    /// A system permission's state as a coloured signal (macOS), and "Open..." (`open`, its own id) while not
    /// allowed.
    #[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
    Permission { signal: Signal, open: Option<u16> },
}

/// A system permission's state at a glance (the user, 2026-12-06: "give each permission a signal color"): a coloured
/// dot and word.
#[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Signal {
    /// Allowed: green.
    Allowed,
    /// Needed and not allowed: red.
    Missing,
    /// Optional and not allowed: amber.
    Optional,
    /// macOS does not say: grey.
    Unknown,
    /// macOS does not expose this permission's state: ask the person to check System Settings.
    ManualCheck,
}

#[cfg_attr(not(any(target_os = "macos", test)), allow(dead_code))]
impl Signal {
    /// Its word, in the language in use.
    pub(crate) fn word(self) -> &'static str {
        match self {
            Signal::Allowed => tr("Allowed"),
            Signal::Missing | Signal::Optional => tr("Not allowed"),
            Signal::Unknown => tr("Unknown"),
            Signal::ManualCheck => tr("Check in System Settings"),
        }
    }
}

/// One card: its icon (a Segoe MDL2 glyph on Windows), title, the line under it, and its control. A `sub` card belongs
/// to the one above it (drawn joined to it, indented).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Row {
    pub glyph: &'static str,
    pub title: String,
    pub detail: String,
    pub control: Control,
    pub sub: bool,
}

fn row(glyph: &'static str, title: &str, detail: &str, control: Control) -> Row {
    Row {
        glyph,
        title: title.to_string(),
        detail: detail.to_string(),
        control,
        sub: false,
    }
}

fn switch(id: u16, on: bool) -> Control {
    Control::Switch { id, on }
}

/// The cards of `tab`.
pub(crate) fn rows(tab: Tab, shown: &Shown) -> Vec<Row> {
    match tab {
        Tab::General => vec![
            row(
                "\u{E7E8}",
                autostart_text(),
                tr("Queqiao starts with this PC, so your devices can reach it."),
                switch(MENU_AUTOSTART, shown.autostart),
            ),
        ]
        .into_iter()
        .chain(shown.lid_closed.map(|on| {
            row(
                "\u{E7F8}",
                tr("Keep working with the lid closed"),
                tr("While this laptop is on its power adapter, closing the lid does not put it to sleep, so your devices can still reach and control it. The Queqiao service sets Windows' lid action, and sets it back when this is turned off."),
                switch(MENU_LID_CLOSED, on),
            )
        }))
        .chain([
            row(
                "\u{E946}",
                tr("Version"),
                &trf("Queqiao {version}", &[("version", &shown.version)]),
                Control::Buttons(vec![(
                    MENU_UPDATE_CHECK,
                    tr("Check for updates").to_string(),
                )]),
            ),
            row(
                "\u{E774}",
                tr("Display language"),
                tr("The language of Queqiao's windows on this PC."),
                Control::Choice {
                    value: shown.language.label().to_string(),
                    options: [
                        (MENU_LANGUAGE_SYSTEM, LanguageChoice::System),
                        (MENU_LANGUAGE_ZH, LanguageChoice::Chinese),
                        (MENU_LANGUAGE_EN, LanguageChoice::English),
                    ]
                    .into_iter()
                    .map(|(id, choice)| (id, choice.label().to_string(), choice == shown.language))
                    .collect(),
                },
            ),
            row(
                "\u{E839}",
                tr("Wake-on-LAN"),
                tr("Whether your other devices can wake this PC when it sleeps or is off."),
                Control::Buttons(vec![(MENU_WOL_CHECK, tr("Check...").to_string())]),
            ),
        ])
        .chain(mac_general_rows(shown))
        .collect(),
        Tab::Account => vec![
            row(
                "\u{E77B}",
                tr("Password"),
                &if shown.user.is_empty() {
                    tr("Log in to change the account's password.").to_string()
                } else {
                    trf(
                        "The password of {user}. Changing it logs out your other devices at once: log in on them with the new one.",
                        &[("user", &shown.user)],
                    )
                },
                Control::Buttons(vec![(
                    MENU_CHANGE_PASSWORD,
                    tr("Change password...").to_string(),
                )]),
            ),
            row(
                "\u{E977}",
                tr("This PC's name"),
                &if shown.pc_name.is_empty() {
                    tr("As your devices show it, once this PC is online.").to_string()
                } else {
                    trf(
                        "Your devices show this PC as {name}.",
                        &[("name", &shown.pc_name)],
                    )
                },
                Control::Buttons(vec![(MENU_RENAME_PC, tr("Rename...").to_string())]),
            ),
        ],
        Tab::Security => {
            let mode = |mode: HelpMode| match mode {
                HelpMode::CodeAndAsk => tr("The code, then I allow it"),
                HelpMode::CodeOnly => tr("The code alone"),
                HelpMode::AskOnly => tr("No code: I allow each request"),
            };
            vec![
                row(
                    "\u{E7F4}",
                    tr("This account's devices may control this PC"),
                    tr("Your other devices, logged in to the same account, can connect to it."),
                    switch(MENU_ALLOW, shown.allow),
                ),
                row(
                    "\u{E8BD}",
                    tr("Ask before each session"),
                    tr("Someone at this PC allows or declines each session first."),
                    switch(MENU_ASK, shown.ask),
                ),
                row(
                    "\u{E716}",
                    tr("How remote assistance starts"),
                    shown.help_mode.explanation(shown.ask),
                    Control::Choice {
                        value: mode(shown.help_mode).to_string(),
                        options: [
                            (MENU_HELP_BOTH, HelpMode::CodeAndAsk),
                            (MENU_HELP_CODE_ONLY, HelpMode::CodeOnly),
                            (MENU_HELP_ASK_ONLY, HelpMode::AskOnly),
                        ]
                        .into_iter()
                        .map(|(id, value)| (id, mode(value).to_string(), value == shown.help_mode))
                        .collect(),
                    },
                ),
                row(
                    "\u{E8B7}",
                    tr("Allow files while someone helps"),
                    tr("Files can go both ways during remote assistance."),
                    switch(MENU_HELP_FILES, shown.help_files),
                ),
                row(
                    "\u{E72E}",
                    tr("Settings password"),
                    tr("These settings, logging out and quitting ask for it."),
                    Control::Buttons(vec![(
                        MENU_PASSWORD,
                        if shown.password {
                            tr("Remove")
                        } else {
                            tr("Set...")
                        }
                        .to_string(),
                    )]),
                ),
            ]
        }
        Tab::Sessions => vec![
            row(
                "\u{E77F}",
                tr("Share the clipboard"),
                tr("Copy on one PC and paste on the other, both ways."),
                switch(MENU_CLIPBOARD, shown.clipboard),
            ),
            row(
                "\u{E8B7}",
                tr("Receive files"),
                tr("Files can be sent to this PC, and taken from it, in a session."),
                switch(MENU_FILES, shown.files),
            ),
            row(
                "\u{E756}",
                tr("Allow command lines and port mapping"),
                tr("Your devices can open a command line on this PC, and reach programs on it and its network (port mapping)."),
                switch(MENU_TERMINAL, shown.terminal),
            ),
            row(
                "\u{E72E}",
                tr("Lock this PC after a session"),
                tr("This PC locks as soon as a session ends."),
                switch(MENU_LOCK_AFTER, shown.lock_after),
            ),
        ],
        Tab::Keyboard => {
            let keys = |text: &str| -> Vec<String> {
                text.split('+')
                    .map(str::trim)
                    .filter(|part| !part.is_empty())
                    .map(|part| match part {
                        "Ctrl" | "Alt" | "Shift" => part.to_string(),
                        other => tr_key(other),
                    })
                    .collect()
            };
            vec![
                row(
                    "\u{E765}",
                    tr("Shortcuts of the session window"),
                    tr("Pressed in a session, these work on this PC and never go to the other PC."),
                    Control::Buttons(vec![(
                        MENU_KEYS_DEFAULT,
                        tr("Restore the default keys").to_string(),
                    )]),
                ),
                Row {
                    sub: true,
                    ..row(
                        "",
                        tr("Full screen or back to a window"),
                        "",
                        Control::Keys {
                            id: MENU_KEY_FULL_SCREEN,
                            keys: keys(&shown.keys.full_screen().text()),
                        },
                    )
                },
                Row {
                    sub: true,
                    ..row(
                        "",
                        tr("Game mouse on or off"),
                        "",
                        Control::Keys {
                            id: MENU_KEY_GAME_MOUSE,
                            keys: keys(&shown.keys.game_mouse().text()),
                        },
                    )
                },
                Row {
                    sub: true,
                    ..row(
                        "",
                        tr("That PC's previous screen"),
                        "",
                        Control::Keys {
                            id: MENU_KEY_PREVIOUS_SCREEN,
                            keys: keys(&shown.keys.previous_screen().text()),
                        },
                    )
                },
                Row {
                    sub: true,
                    ..row(
                        "",
                        tr("That PC's next screen"),
                        "",
                        Control::Keys {
                            id: MENU_KEY_NEXT_SCREEN,
                            keys: keys(&shown.keys.next_screen().text()),
                        },
                    )
                },
                Row {
                    sub: true,
                    ..row(
                        "",
                        tr("Boss key: hide the session window and its sound at once"),
                        "",
                        Control::Keys {
                            id: MENU_KEY_BOSS,
                            keys: shown
                                .keys
                                .boss_key()
                                .map(|key| keys(&key.text()))
                                .unwrap_or_default(),
                        },
                    )
                },
            ]
            .into_iter()
            .chain(mac_keyboard_rows(shown))
            .collect()
        }
        #[cfg(target_os = "macos")]
        Tab::Permissions => permission_rows(&shown.permissions),
    }
}

/// macOS's own General cards (after Wake-on-LAN).
#[cfg(target_os = "macos")]
fn mac_general_rows(shown: &Shown) -> Vec<Row> {
    vec![keep_awake_row(&shown.keep_awake)]
}

#[cfg(not(target_os = "macos"))]
fn mac_general_rows(_shown: &Shown) -> Vec<Row> {
    Vec::new()
}

/// Keep this Mac awake: never (the Mac's own sleep settings), always, or on the power adapter.
#[cfg(any(target_os = "macos", test))]
fn keep_awake_row(word: &str) -> Row {
    let label = |item: u16| match item {
        MENU_KEEP_AWAKE_ALWAYS => tr("Always"),
        MENU_KEEP_AWAKE_POWER => tr("On the power adapter"),
        _ => tr("Never (the Mac's own sleep settings)"),
    };
    let chosen = [MENU_KEEP_AWAKE_ALWAYS, MENU_KEEP_AWAKE_POWER]
        .into_iter()
        .find(|item| keep_awake_word(*item) == word)
        .unwrap_or(MENU_KEEP_AWAKE_NEVER);
    row(
        "\u{E7E8}",
        tr("Keep this Mac awake"),
        tr(
            "So your devices can reach it while nobody uses it. The Queqiao service sets the Mac's own sleep setting.",
        ),
        Control::Choice {
            value: label(chosen).to_string(),
            options: [
                MENU_KEEP_AWAKE_NEVER,
                MENU_KEEP_AWAKE_ALWAYS,
                MENU_KEEP_AWAKE_POWER,
            ]
            .into_iter()
            .map(|item| (item, label(item).to_string(), item == chosen))
            .collect(),
        },
    )
}

/// macOS's keyboard cards (after the session keys).
#[cfg(target_os = "macos")]
fn mac_keyboard_rows(shown: &Shown) -> Vec<Row> {
    keyboard_rows(&shown.mac_keyboard)
}

#[cfg(not(target_os = "macos"))]
fn mac_keyboard_rows(_shown: &Shown) -> Vec<Row> {
    Vec::new()
}

/// A Mac's keyboard options: the system's shortcuts to the other PC, Mac shortcuts, what Command is there.
#[cfg(any(target_os = "macos", test))]
fn keyboard_rows(keyboard: &MacKeyboard) -> Vec<Row> {
    let command = |ctrl: bool| {
        if ctrl {
            tr("Ctrl")
        } else {
            tr("The Windows key")
        }
    };
    vec![
        row(
            "\u{E765}",
            tr("Send the system's shortcuts to the other PC"),
            tr(
                "Cmd+Tab, Cmd+Space and Mission Control's keys go to that PC while its window is in front. Needs Accessibility and Input Monitoring (System permissions).",
            ),
            switch(MENU_MAC_SYSTEM_SHORTCUTS, keyboard.system_shortcuts),
        ),
        row(
            "\u{E765}",
            tr("Use Mac shortcuts"),
            tr(
                "On Windows and Linux, Cmd+C, V, X, Z, A and F use Ctrl. A remote Mac uses Command.",
            ),
            switch(MENU_MAC_SHORTCUTS, keyboard.mac_shortcuts),
        ),
        row(
            "\u{E765}",
            tr("The Command key on that PC"),
            tr("Option is Alt there; Delete is Backspace, Fn+Delete is Delete."),
            Control::Choice {
                value: command(keyboard.command_as_ctrl).to_string(),
                options: [
                    (MENU_MAC_COMMAND_WINDOWS, false),
                    (MENU_MAC_COMMAND_CTRL, true),
                ]
                .into_iter()
                .map(|(id, ctrl)| {
                    (
                        id,
                        command(ctrl).to_string(),
                        ctrl == keyboard.command_as_ctrl,
                    )
                })
                .collect(),
            },
        ),
    ]
}

/// A system permission Queqiao asks for on macOS: its name, what it is for, its list in System Settings (the anchor
/// of the Privacy & Security pane), and whether Queqiao must be started again before it takes effect.
#[cfg(any(target_os = "macos", test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Permission {
    pub kind: PermissionKind,
    pub title: &'static str,
    pub purpose: &'static str,
    pub pane: &'static str,
    pub restart: bool,
}

#[cfg(any(target_os = "macos", test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PermissionKind {
    ScreenRecording,
    Accessibility,
    InputMonitoring,
    Microphone,
    FullDiskAccess,
}

/// "Allow all" opens these lists one after the other (mac/permissions.rs `allow_all`): those taking effect at once
/// first, Screen Recording last (Queqiao restarts by itself for it). Full Disk Access is optional: its own "Open" only.
#[cfg(any(target_os = "macos", test))]
pub(crate) const ALLOW_ALL_ORDER: [PermissionKind; 4] = [
    PermissionKind::Accessibility,
    PermissionKind::InputMonitoring,
    PermissionKind::Microphone,
    PermissionKind::ScreenRecording,
];

/// The permissions, in the order the page shows them (and their "Open" ids: MENU_PERMISSION + index).
#[cfg(any(target_os = "macos", test))]
pub(crate) const PERMISSIONS: [Permission; 5] = [
    Permission {
        kind: PermissionKind::ScreenRecording,
        title: "Screen & System Audio Recording",
        purpose: "Needed for this Mac to be seen and controlled.",
        pane: "Privacy_ScreenCapture",
        restart: true,
    },
    Permission {
        kind: PermissionKind::Accessibility,
        title: "Accessibility",
        purpose: "Needed for the keyboard and mouse of whoever controls this Mac, and for sending the system's shortcuts to another PC.",
        pane: "Privacy_Accessibility",
        restart: false,
    },
    Permission {
        kind: PermissionKind::InputMonitoring,
        title: "Input Monitoring",
        purpose: "Needed for sending the system's shortcuts (Cmd+Tab, Cmd+Space) to the PC you control.",
        pane: "Privacy_ListenEvent",
        restart: true,
    },
    Permission {
        kind: PermissionKind::Microphone,
        title: "Microphone",
        purpose: "Needed for talking to the PC you control through its microphone.",
        pane: "Privacy_Microphone",
        restart: false,
    },
    Permission {
        kind: PermissionKind::FullDiskAccess,
        title: "Full Disk Access",
        purpose: "Optional: files can be sent from and to every folder without macOS asking each time.",
        pane: "Privacy_AllFiles",
        restart: false,
    },
];

/// The cards of the permissions tab, a checklist (opened by itself while Screen Recording or Accessibility is missing):
/// "Allow all" first, then each permission's state with what it is for, and "Open" where it is not allowed yet (a
/// green tick where it is).
#[cfg(any(target_os = "macos", test))]
fn permission_rows(states: &[Option<bool>]) -> Vec<Row> {
    let allowed = |kind: PermissionKind| {
        PERMISSIONS
            .iter()
            .position(|permission| permission.kind == kind)
            .and_then(|index| states.get(index).copied().flatten())
            == Some(true)
    };
    let all = ALLOW_ALL_ORDER.iter().all(|kind| allowed(*kind));
    let mut rows = vec![row(
        "\u{E72E}",
        tr("Allow everything Queqiao uses"),
        if all {
            tr("All allowed.")
        } else {
            tr("System Settings shows each list in turn: switch Queqiao on in each.")
        },
        if all {
            Control::Permission {
                signal: Signal::Allowed,
                open: None,
            }
        } else {
            Control::Buttons(vec![(MENU_PERMISSIONS_ALL, tr("Allow all...").to_string())])
        },
    )];
    rows.extend(PERMISSIONS.iter().enumerate().map(|(index, permission)| {
        let purpose = tr(permission.purpose);
        let state = states.get(index).copied().flatten();
        let signal = if permission.kind == PermissionKind::FullDiskAccess {
            Signal::ManualCheck
        } else {
            match state {
                Some(true) => Signal::Allowed,
                Some(false) if ALLOW_ALL_ORDER.contains(&permission.kind) => Signal::Missing,
                Some(false) => Signal::Optional,
                None => Signal::Unknown,
            }
        };
        // The signal says whether it is allowed; the line under the title what it is for and what to do.
        let detail = if signal == Signal::Allowed {
            purpose.to_string()
        } else if signal == Signal::ManualCheck {
            tr("macOS does not expose this permission's status. Check Queqiao in System Settings.")
                .to_string()
        } else if permission.kind == PermissionKind::ScreenRecording {
            trf(
                "{purpose} Turn Queqiao on in the list: Queqiao restarts by itself.",
                &[("purpose", purpose)],
            )
        } else if permission.restart {
            trf(
                "{purpose} Turn Queqiao on in the list, then restart Queqiao.",
                &[("purpose", purpose)],
            )
        } else {
            trf(
                "{purpose} Turn Queqiao on in the list.",
                &[("purpose", purpose)],
            )
        };
        row(
            match permission.kind {
                PermissionKind::ScreenRecording => "\u{E7F4}",
                PermissionKind::Accessibility | PermissionKind::InputMonitoring => "\u{E765}",
                PermissionKind::Microphone => "\u{E8BD}",
                PermissionKind::FullDiskAccess => "\u{E8B7}",
            },
            tr(permission.title),
            &detail,
            Control::Permission {
                signal,
                open: (signal != Signal::Allowed).then_some(MENU_PERMISSION + index as u16),
            },
        )
    }));
    rows
}

/// A key's name as the person reads it (arrows as arrows).
fn tr_key(name: &str) -> String {
    match name {
        "Left" => "←".into(),
        "Right" => "→".into(),
        "Up" => "↑".into(),
        "Down" => "↓".into(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_tab_has_cards_and_every_control_an_id() {
        let shown = Shown {
            version: "0.1.0".into(),
            lid_closed: Some(true),
            ..Shown::default()
        };
        for tab in Tab::ALL {
            let rows = rows(tab, &shown);
            assert!(!rows.is_empty(), "{tab:?}");
            for row in rows {
                assert!(!row.title.is_empty());
                match row.control {
                    Control::Switch { id, .. } | Control::Keys { id, .. } => assert!(id > 0),
                    Control::Choice { options, .. } => {
                        assert!(options.iter().filter(|(_, _, chosen)| *chosen).count() == 1);
                    }
                    Control::Buttons(buttons) => assert!(!buttons.is_empty()),
                    Control::Permission { signal, open } => {
                        assert_eq!(open.is_none(), signal == Signal::Allowed);
                    }
                }
            }
        }
    }

    #[test]
    fn the_keys_show_as_their_parts() {
        let shown = Shown::default();
        let rows = rows(Tab::Keyboard, &shown);
        let full_screen = rows
            .iter()
            .find_map(|row| match &row.control {
                Control::Keys {
                    id: MENU_KEY_FULL_SCREEN,
                    keys,
                } => Some(keys.clone()),
                _ => None,
            })
            .unwrap();
        assert_eq!(full_screen, ["Ctrl", "Alt", "F"]);
        let screen_keys: Vec<Vec<String>> = rows
            .iter()
            .filter_map(|row| match &row.control {
                Control::Keys { id, keys }
                    if *id == MENU_KEY_PREVIOUS_SCREEN || *id == MENU_KEY_NEXT_SCREEN =>
                {
                    Some(keys.clone())
                }
                _ => None,
            })
            .collect();
        assert_eq!(screen_keys, [["Ctrl", "Alt", "←"], ["Ctrl", "Alt", "→"]]);
    }

    #[test]
    fn help_mode_and_confirmation_follow_the_settings() {
        for (mode, ask, confirm) in [
            (HelpMode::CodeAndAsk, false, true),
            (HelpMode::AskOnly, false, true),
            (HelpMode::CodeOnly, false, false),
            (HelpMode::CodeOnly, true, true),
        ] {
            let shown = Shown {
                help_mode: mode,
                ask,
                ..Default::default()
            };
            let security = rows(Tab::Security, &shown);
            let help = security
                .iter()
                .find(|row| matches!(
                    &row.control, Control::Choice { options, .. }
                        if options.iter().any(|(id, _, _)| *id == MENU_HELP_BOTH)
                ))
                .unwrap();
            assert_eq!(mode.requires_confirmation(ask), confirm);
            assert_eq!(help.detail, crate::model::Page::Help.subtitle(&shown));
            assert_eq!(help.detail, mode.explanation(ask));
        }
    }

    /// A Mac's keyboard cards and permissions tab (built on every system, shown on macOS).
    #[test]
    fn mac_cards_have_their_ids() {
        let keyboard = keyboard_rows(&MacKeyboard::default());
        assert_eq!(keyboard.len(), 3);
        assert!(matches!(
            keyboard[0].control,
            Control::Switch {
                id: MENU_MAC_SYSTEM_SHORTCUTS,
                on: false
            }
        ));
        assert!(matches!(
            keyboard[1].control,
            Control::Switch {
                id: MENU_MAC_SHORTCUTS,
                on: true
            }
        ));
        match &keyboard[2].control {
            Control::Choice { options, .. } => {
                assert_eq!(options[0].0, MENU_MAC_COMMAND_WINDOWS);
                assert!(options[0].2 && !options[1].2);
            }
            other => panic!("{other:?}"),
        }
        // Keep this Mac awake: the word chosen, never where there is none.
        for (word, chosen) in [
            ("", MENU_KEEP_AWAKE_NEVER),
            ("always", MENU_KEEP_AWAKE_ALWAYS),
            ("power", MENU_KEEP_AWAKE_POWER),
        ] {
            match keep_awake_row(word).control {
                Control::Choice { options, .. } => {
                    let picked: Vec<u16> = options.iter().filter(|o| o.2).map(|o| o.0).collect();
                    assert_eq!(picked, [chosen]);
                    assert!(options.iter().all(|o| !keep_awake_word(o.0).is_empty()));
                }
                other => panic!("{other:?}"),
            }
        }
        // The checklist: "Allow all" first, then each permission with its signal (the user, 2026-12-06): green allowed,
        // red needed and missing, grey unknown; "Open..." with an id of its own wherever not allowed (they all had one
        // egui id, their words, so only the last one could be clicked).
        let rows = permission_rows(&[Some(true), Some(false), None]);
        assert_eq!(rows.len(), PERMISSIONS.len() + 1);
        assert_eq!(
            rows[0].control,
            Control::Buttons(vec![(MENU_PERMISSIONS_ALL, tr("Allow all...").into())])
        );
        let permissions = &rows[1..];
        assert_eq!(
            permissions[0].control,
            Control::Permission {
                signal: Signal::Allowed,
                open: None
            }
        );
        assert_eq!(
            permissions[1].control,
            Control::Permission {
                signal: Signal::Missing,
                open: Some(MENU_PERMISSION + 1)
            }
        );
        // Input Monitoring and Microphone can be unknown before their first request.
        for index in [2, 3] {
            assert_eq!(
                permissions[index].control,
                Control::Permission {
                    signal: Signal::Unknown,
                    open: Some(MENU_PERMISSION + index as u16)
                }
            );
        }
        // macOS does not expose Full Disk Access status, so the row always tells the person to check the list.
        let fda = PERMISSIONS
            .iter()
            .position(|p| p.kind == PermissionKind::FullDiskAccess)
            .unwrap();
        assert_eq!(
            permissions[fda].control,
            Control::Permission {
                signal: Signal::ManualCheck,
                open: Some(MENU_PERMISSION + fda as u16)
            }
        );
        assert_eq!(
            permissions[fda].detail,
            tr("macOS does not expose this permission's status. Check Queqiao in System Settings.")
        );
        // Full Disk Access is optional: amber when an actual denial is known.
        let fda = PERMISSIONS
            .iter()
            .position(|p| p.kind == PermissionKind::FullDiskAccess)
            .unwrap();
        let mut states = vec![Some(true); PERMISSIONS.len()];
        states[fda] = Some(false);
        assert_eq!(
            permission_rows(&states)[fda + 1].control,
            Control::Permission {
                signal: Signal::ManualCheck,
                open: Some(MENU_PERMISSION + fda as u16)
            }
        );
        assert_eq!(Signal::Missing.word(), Signal::Optional.word());
        assert_ne!(Signal::Allowed.word(), Signal::Missing.word());
        // The line under the title: what it is for, and what to do while it is not allowed (the signal says which).
        let purpose = |index: usize| tr(PERMISSIONS[index].purpose);
        assert_eq!(permissions[0].detail, purpose(0));
        assert!(!PERMISSIONS[1].restart);
        assert_eq!(
            permissions[1].detail,
            trf(
                "{purpose} Turn Queqiao on in the list.",
                &[("purpose", purpose(1))]
            )
        );
        // Screen Recording takes effect after a restart, which Queqiao does by itself; Input Monitoring's is the
        // person's.
        assert!(PERMISSIONS[0].restart && PERMISSIONS[2].restart);
        assert_eq!(
            permission_rows(&[Some(false)])[1].detail,
            trf(
                "{purpose} Turn Queqiao on in the list: Queqiao restarts by itself.",
                &[("purpose", purpose(0))]
            )
        );
        assert_eq!(
            permission_rows(&[Some(true), Some(true), Some(false)])[3].detail,
            trf(
                "{purpose} Turn Queqiao on in the list, then restart Queqiao.",
                &[("purpose", purpose(2))]
            )
        );
        // Everything "Allow all" asks for allowed: its card is ticked too (Full Disk Access is optional).
        let all = permission_rows(&[Some(true), Some(true), Some(true), Some(true), Some(false)]);
        assert_eq!(
            all[0].control,
            Control::Permission {
                signal: Signal::Allowed,
                open: None
            }
        );
        assert!(!ALLOW_ALL_ORDER.contains(&PermissionKind::FullDiskAccess));
        assert_eq!(
            ALLOW_ALL_ORDER.last(),
            Some(&PermissionKind::ScreenRecording)
        );
        assert!(PERMISSIONS.iter().all(|p| p.pane.starts_with("Privacy_")));
        // Their ids are taken by nothing else: above every other menu id (Accessibility's and Input Monitoring's
        // "Open" had been Change password's and Rename's, 242 and 243, until 2026-12-06).
        const {
            assert!(MENU_PERMISSIONS_ALL > MENU_KEY_NEXT_SCREEN);
            assert!(MENU_PERMISSION == MENU_PERMISSIONS_ALL + 1);
            assert!(MENU_PERMISSION + (PERMISSIONS.len() as u16) < 300);
        }
    }
}
