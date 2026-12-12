//! The session window's control center (the bar's "Control center"), in groups: Screen, Picture, Window, Sound,
//! Security, Input, Tools, Network and More, each opening its choices beside the column, then Full screen and End
//! session. Each choice sits where a person would look for it, the less common ones too (codecs and their colour, game
//! mouse, command lines, opacity, hotkeys and the boss key). The ids are the session window's menu ids (session.rs), so
//! each choice works as its system-menu item does.

use queqiao_core::account::{relay_list_order, same_relay_name};
use queqiao_core::text::{relay_place, tr};
use queqiao_core::viewer_settings::RelayChoice;
use queqiao_display::{PanelIcon, PanelItem};

use crate::session::{
    MAX_DISPLAY_MODES, MAX_RELAY_SERVERS, MENU_ACTUAL_SIZE, MENU_ADD_SCREEN, MENU_BACK_TO_SESSION,
    MENU_CHROMA444, MENU_CODEC, MENU_COMMAND_LINES, MENU_CTRL_ALT_DEL, MENU_CUSTOM_BITRATE,
    MENU_DISPLAY_MODES, MENU_DISPLAY_OWN, MENU_END, MENU_FIGURES, MENU_FILE_TRANSFER,
    MENU_FIT_WINDOW, MENU_FPS, MENU_FULL_SCREEN, MENU_GAME_MOUSE, MENU_HOTKEYS, MENU_LOCK,
    MENU_LOCK_AFTER, MENU_MICROPHONE, MENU_MICROPHONE_DEFAULT, MENU_MOUSE_SPEED,
    MENU_MUTE_SPEAKERS, MENU_NEXT_SCREEN, MENU_ON_TOP, MENU_OPACITY, MENU_POINTER_SHAPE,
    MENU_PORT_MAPPING, MENU_PREVIOUS_SCREEN, MENU_PRIVACY, MENU_QUALITY, MENU_RELAY_ALWAYS, MENU_RELAY_AUTO,
    MENU_RELAY_SERVERS, MENU_REMOVE_SCREEN, MENU_RESOLUTION, MENU_RESTART, MENU_RESTART_QUEQIAO,
    MENU_RESTORE_SPEAKERS, MENU_SCREENS, MENU_SEND_FILES, MENU_SHORTCUTS, MENU_SOUND,
    MENU_SUPER_FIT, MENU_SUPER_OFF, MENU_SUPER_SCALE_AUTO, MENU_SUPER_SCALES, MENU_SUPER_SIZES,
    MENU_TEN_BIT, MENU_TERMINAL, MENU_VOLUME,
};

/// The groups' places in the column (tests open one by its place).
pub(crate) const GROUP_PICTURE: usize = 3;
// Opened only by the tests' options (--ui-panel-sound, --ui-panel-network), which a shipping build has not.
#[cfg_attr(not(feature = "test-switches"), allow(dead_code))]
pub(crate) const GROUP_SOUND: usize = 5;
#[cfg_attr(not(feature = "test-switches"), allow(dead_code))]
pub(crate) const GROUP_NETWORK: usize = 9;

/// The control center's items. `screens`: that PC's screens once it told them (names); `keys`: the session window's
/// keys as the person set them (shown beside their items); `volume`: the sound's volume now.
/// That PC's resolution as it last told it (`Message::DisplayModes`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ThatResolution {
    pub(crate) current: (u16, u16),
    pub(crate) own: (u16, u16),
    pub(crate) sizes: Vec<(u16, u16)>,
    pub(crate) note: String,
}

/// Super Screen as that PC last told it: on (and the virtual screen's size), or why it did not change; and the scale
/// chosen here (None: automatic).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct SuperScreen {
    pub(crate) on: bool,
    pub(crate) size: (u16, u16),
    pub(crate) note: String,
    pub(crate) scale: Option<u16>,
}

impl SuperScreen {
    /// The scale (%) to ask for with a Super Screen of `size`: the one chosen, else the automatic one.
    pub(crate) fn scale_for(&self, size: (u16, u16), window: (u32, u32), dpi: u32) -> u16 {
        self.scale
            .unwrap_or_else(|| automatic_scale(size, window, dpi))
    }
}

/// The scales Super Screen offers (Windows' steps; GNOME takes the nearest it offers).
pub(crate) const SUPER_SCALES: [u16; 8] = [100, 125, 150, 175, 200, 225, 250, 300];

/// The scale (%) at which things on a Super Screen of `size`, shown in a window of `window` pixels on a screen at
/// `dpi` (96: 100 %), look as large as this PC's own: this screen's scale divided by how much the picture is shrunk,
/// to the nearest step. 3840x2160 shown 2432 pixels wide at 100 % -> 150 %; the size of the window -> this screen's
/// own scale. (Windows' own choice for a virtual screen of unknown size was 300 % for 3840x2160, 2026-11-28.)
pub(crate) fn automatic_scale(size: (u16, u16), window: (u32, u32), dpi: u32) -> u16 {
    let shown = (f64::from(window.0) / f64::from(size.0.max(1)))
        .min(f64::from(window.1) / f64::from(size.1.max(1)))
        .max(0.01);
    let wanted = f64::from(dpi.max(96)) / 96.0 / shown * 100.0;
    SUPER_SCALES
        .iter()
        .copied()
        .min_by(|a, b| {
            (f64::from(*a) - wanted)
                .abs()
                .total_cmp(&(f64::from(*b) - wanted).abs())
        })
        .unwrap_or(100)
}

/// The sizes Super Screen offers besides "Fit this window".
pub(crate) const SUPER_SIZES: [(u16, u16); 3] = [(1920, 1080), (2560, 1440), (3840, 2160)];

/// What the Network group shows (the user, 2026-11-29: "I suggest add a relay server toggle and a server option in the
/// control panel"): the relay choice as kept, the relay servers the account offers (by name, as the account server
/// gives them), and whether a change reaches this session at once (it was given a relay: it gathers again and
/// restarts ICE) or only the next one (a session without a relay: a direct connection, a server without relays).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct RelayPanel {
    pub(crate) choice: RelayChoice,
    pub(crate) servers: Vec<String>,
    pub(crate) live: bool,
    pub(crate) monitor: Option<queqiao_core::relay_monitor::RelayMonitor>,
}

impl RelayPanel {
    /// Relay names in display order, including the saved choice even while it is unavailable.
    /// Both menu labels and selection commands use these indices.
    pub(crate) fn names(&self) -> Vec<String> {
        let mut names: Vec<String> = self
            .servers
            .iter()
            .take(usize::from(MAX_RELAY_SERVERS))
            .cloned()
            .collect();
        if !self.choice.server.is_empty() && !names.iter().any(|name| self.chosen(name)) {
            names.truncate(usize::from(MAX_RELAY_SERVERS) - 1);
            names.push(self.choice.server.clone());
            names.sort_by_cached_key(|name| relay_list_order(name));
        }
        names
    }

    /// Whether the relay server `name` is the one chosen.
    pub(crate) fn chosen(&self, name: &str) -> bool {
        same_relay_name(&self.choice.server, name)
    }
}

/// That PC's screens as the control center lists them.
#[derive(Clone, Debug, Default)]
pub(crate) struct ScreenList {
    /// Their names ("Screen 1 (1920x1080)", "Virtual screen 1 (2560x1440)").
    pub(crate) names: Vec<String>,
    /// A virtual screen may be added beside that PC's own now.
    pub(crate) can_add: bool,
    /// The screen shown is a virtual one this session added (it can be taken away).
    pub(crate) removable: bool,
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn items(
    screens: &ScreenList,
    display: Option<&ThatResolution>,
    super_screen: &SuperScreen,
    relay: &RelayPanel,
    keys: &queqiao_core::hotkeys::Keys,
    volume: u8,
) -> Vec<PanelItem> {
    vec![
        screen_group(screens, display, super_screen),
        PanelItem::action(MENU_PREVIOUS_SCREEN, tr("Previous screen"))
            .icon(PanelIcon::PreviousScreen)
            .shortcut(&keys.previous_screen().text()),
        PanelItem::action(MENU_NEXT_SCREEN, tr("Next screen"))
            .icon(PanelIcon::NextScreen)
            .shortcut(&keys.next_screen().text()),
        PanelItem::group(PanelIcon::Picture, tr("Picture"), picture_items()),
        PanelItem::group(PanelIcon::Window, tr("Window"), window_items()),
        PanelItem::group(PanelIcon::Sound, tr("Sound"), sound_items(volume)),
        PanelItem::group(PanelIcon::Security, tr("Security"), security_items()),
        PanelItem::group(
            PanelIcon::Input,
            tr("Input"),
            input_items(&keys.game_mouse().text()),
        ),
        PanelItem::group(PanelIcon::Tools, tr("Tools"), tool_items()),
        PanelItem::Group {
            icon: PanelIcon::Network,
            label: tr("Network").into(),
            items: network_items(relay),
            network: Some(Box::new(queqiao_display::RelayMenu {
                monitor: relay.monitor.clone().unwrap_or_default(),
                nodes: relay
                    .names()
                    .into_iter()
                    .enumerate()
                    .map(|(index, name)| {
                        let available = relay.servers.iter().any(|r| same_relay_name(r, &name));
                        (MENU_RELAY_SERVERS + 16 * index as u16, name, available)
                    })
                    .collect(),
                always: MENU_RELAY_ALWAYS,
                auto: MENU_RELAY_AUTO,
            })),
        },
        PanelItem::group(PanelIcon::More, tr("More"), more_items()),
        PanelItem::Separator,
        PanelItem::action(crate::watching::MODE, tr("Viewing mode")).icon(PanelIcon::Screen),
        PanelItem::action(MENU_FULL_SCREEN, tr("Full screen"))
            .icon(PanelIcon::FullScreen)
            .shortcut(&keys.full_screen().text()),
        PanelItem::action(MENU_END, tr("End session"))
            .icon(PanelIcon::End)
            .danger(),
    ]
}

/// The control center of a screen's own window (detached.rs; the user, 2026-12-04: each window's settings its own,
/// the session's shared): the session window's items as `session` has them, with this screen's group in place of the
/// Screen group, and without the previous and next screen (the session window's). Its Window group, Full screen and
/// the figures act on that window; the rest are the session's. `added`: the screen is a virtual one this session added.
/// A Mac has no screens' own windows yet (detached.rs is Windows' and Linux'): unused there but by the tests.
#[cfg_attr(target_os = "macos", allow(dead_code))]
pub(crate) fn screen_window_items(
    session: &[PanelItem],
    added: bool,
    display: Option<&ThatResolution>,
) -> Vec<PanelItem> {
    session
        .iter()
        .filter_map(|item| match item {
            PanelItem::Group {
                icon: PanelIcon::Screen,
                ..
            } => Some(PanelItem::group(
                PanelIcon::Screen,
                tr("Screen"),
                this_screen_items(added, display),
            )),
            PanelItem::Action { id, .. }
                if *id == MENU_PREVIOUS_SCREEN || *id == MENU_NEXT_SCREEN =>
            {
                None
            }
            other => Some(other.clone()),
        })
        .collect()
}

/// A screen's own window's Screen group: back into the session window, taken away (a virtual screen this session
/// added), its resolution (that window's own: `Message::TrackDisplayModes`), and the picture's size (the session's).
fn this_screen_items(added: bool, display: Option<&ThatResolution>) -> Vec<PanelItem> {
    let mut items = vec![
        PanelItem::heading(tr("This screen")),
        PanelItem::action(MENU_BACK_TO_SESSION, tr("Back into the session window")),
    ];
    if added {
        items.push(PanelItem::action(
            MENU_REMOVE_SCREEN,
            tr("Remove this virtual screen"),
        ));
    }
    items.push(PanelItem::Separator);
    items.push(PanelItem::heading(tr("This screen's resolution")));
    items.extend(resolution_items(display));
    items.push(PanelItem::Separator);
    items.push(PanelItem::heading(tr("Picture size")));
    items.extend(
        MENU_RESOLUTION
            .iter()
            .map(|(id, _, text)| PanelItem::radio(*id, tr(text))),
    );
    items
}

/// A screen's resolutions as that PC told them: its own, and the others in a menu of their own; or why they cannot be
/// changed.
fn resolution_items(display: Option<&ThatResolution>) -> Vec<PanelItem> {
    match display {
        None => vec![PanelItem::action(0, tr("Not offered by that PC's Queqiao")).disabled()],
        Some(display) if display.sizes.is_empty() => vec![
            PanelItem::action(0, tr("Cannot be changed"))
                .detail(&display.note)
                .disabled(),
        ],
        Some(display) => {
            let own = format!("{} ({}x{})", tr("Its own"), display.own.0, display.own.1);
            vec![
                // No "Fit this window" here: Super Screen's does it (the user, 2026-12-03).
                PanelItem::radio(MENU_DISPLAY_OWN, &own),
                // Its sizes in a menu of their own (the user, 2026-11-28: the Screen menu was too long with them).
                PanelItem::group(
                    PanelIcon::Screen,
                    tr("Other resolutions"),
                    display
                        .sizes
                        .iter()
                        .take(usize::from(MAX_DISPLAY_MODES))
                        .enumerate()
                        .map(|(index, (w, h))| {
                            PanelItem::radio(
                                MENU_DISPLAY_MODES + 16 * index as u16,
                                &format!("{w}x{h}"),
                            )
                        })
                        .collect(),
                ),
            ]
        }
    }
}

/// The resolution items' marks: its own while it has it, else the size it has.
pub(crate) fn resolution_checks(display: &ThatResolution) -> Vec<(u16, bool)> {
    let own = display.current == display.own;
    let mut checks = vec![(MENU_DISPLAY_OWN, own)];
    checks.extend(
        display
            .sizes
            .iter()
            .enumerate()
            .take(usize::from(MAX_DISPLAY_MODES))
            .map(|(index, size)| {
                (
                    MENU_DISPLAY_MODES + 16 * index as u16,
                    !own && *size == display.current,
                )
            }),
    );
    checks
}

/// The size (width, height) the resolution item `id` stands for: None for its own (0 x 0 to that PC), or not one.
/// A screen's own window's (detached.rs): unused on a Mac but by the tests.
#[cfg_attr(target_os = "macos", allow(dead_code))]
pub(crate) fn resolution_of(display: &ThatResolution, id: u16) -> Option<Option<(u16, u16)>> {
    if id == MENU_DISPLAY_OWN {
        return Some(None);
    }
    let range = MENU_DISPLAY_MODES..MENU_DISPLAY_MODES + 16 * MAX_DISPLAY_MODES;
    range
        .contains(&id)
        .then(|| {
            display
                .sizes
                .get(usize::from((id - MENU_DISPLAY_MODES) / 16))
                .copied()
        })
        .flatten()
        .map(Some)
}

pub(crate) fn screen_group(
    screens: &ScreenList,
    display: Option<&ThatResolution>,
    super_screen: &SuperScreen,
) -> PanelItem {
    PanelItem::group(
        PanelIcon::Screen,
        tr("Screen"),
        screen_items(screens, display, super_screen),
    )
}

/// The Screen group: that PC's screens (one choice each; a virtual one added beside them, or taken away again), its
/// resolution (its own, one fitting this window, its sizes), then the picture's size.
pub(crate) fn screen_items(
    screens: &ScreenList,
    display: Option<&ThatResolution>,
    super_screen: &SuperScreen,
) -> Vec<PanelItem> {
    let mut items = vec![PanelItem::heading(tr("That PC's screens"))];
    if screens.names.is_empty() {
        items.push(PanelItem::action(0, tr("One screen")).disabled());
    }
    items.extend(
        screens
            .names
            .iter()
            .enumerate()
            .map(|(index, name)| PanelItem::radio(MENU_SCREENS + 16 * index as u16, name)),
    );
    if screens.can_add {
        items.push(
            PanelItem::action(MENU_ADD_SCREEN, tr("Add a virtual screen")).detail(tr(
                "A screen beside that PC's own, as large as the one this window is on; it goes when the session ends.",
            )),
        );
    }
    if screens.removable {
        items.push(PanelItem::action(
            MENU_REMOVE_SCREEN,
            tr("Remove this virtual screen"),
        ));
    }
    items.push(PanelItem::Separator);
    items.push(PanelItem::heading(tr("That PC's resolution")));
    items.extend(resolution_items(display));
    items.push(PanelItem::Separator);
    items.push(PanelItem::heading(tr("Super Screen")));
    items.push(PanelItem::radio(
        MENU_SUPER_OFF,
        tr("Off: that PC's own screens"),
    ));
    items.push(
        PanelItem::radio(MENU_SUPER_FIT, tr("Fit this window"))
            .detail(tr("A virtual screen on that PC at this size: its programs draw at full sharpness; its own screens go dark meanwhile.")),
    );
    items.extend(SUPER_SIZES.iter().enumerate().map(|(index, (w, h))| {
        PanelItem::radio(MENU_SUPER_SIZES + 16 * index as u16, &format!("{w}x{h}"))
    }));
    items.push(PanelItem::heading(tr("Super Screen scale")));
    items.push(
        PanelItem::radio(MENU_SUPER_SCALE_AUTO, tr("Automatic")).detail(tr(
            "Text and icons on that PC as large in this window as this PC's own.",
        )),
    );
    // The fixed rates in a menu of their own, as that PC's resolutions (the user, 2026-11-28).
    items.push(PanelItem::group(
        PanelIcon::Screen,
        tr("Other scaling rates"),
        SUPER_SCALES
            .iter()
            .enumerate()
            .map(|(index, scale)| {
                PanelItem::radio(MENU_SUPER_SCALES + 16 * index as u16, &format!("{scale} %"))
            })
            .collect(),
    ));
    if !super_screen.note.is_empty() {
        items.push(
            PanelItem::action(0, tr("Not changed"))
                .detail(&super_screen.note)
                .disabled(),
        );
    }
    items.push(PanelItem::Separator);
    items.push(PanelItem::heading(tr("Picture size")));
    items.extend(
        MENU_RESOLUTION
            .iter()
            .map(|(id, _, text)| PanelItem::radio(*id, tr(text))),
    );
    items
}

fn picture_items() -> Vec<PanelItem> {
    let details = [
        tr("Fewer bits: for slow networks."),
        tr("As many bits as the picture's size wants."),
        tr("Twice the bits: sharp text."),
    ];
    let mut items = vec![PanelItem::heading(tr("Quality"))];
    items.extend(
        MENU_QUALITY
            .iter()
            .zip(details)
            .map(|((id, _, text), detail)| PanelItem::radio(*id, tr(text)).detail(detail)),
    );
    items.push(PanelItem::action(
        MENU_CUSTOM_BITRATE,
        tr("Custom bitrate..."),
    ));
    items.push(PanelItem::Separator);
    items.push(PanelItem::heading(tr("Frame rate")));
    items.extend(
        MENU_FPS
            .iter()
            .map(|(id, _, text)| PanelItem::radio(*id, tr(text))),
    );
    items.push(PanelItem::Separator);
    items.push(PanelItem::heading(tr("Codec")));
    items.extend(
        MENU_CODEC
            .iter()
            .map(|(id, _, text)| PanelItem::radio(*id, tr(text))),
    );
    items.push(
        PanelItem::check(MENU_CHROMA444, tr("4:4:4 colour (H.265)"))
            .detail(tr("On where both PCs can: text in its true colours.")),
    );
    items.push(
        PanelItem::check(MENU_TEN_BIT, tr("10-bit colour (H.265)"))
            .detail(tr("Smooth gradients; both PCs must handle it.")),
    );
    #[cfg(windows)]
    items.push(PanelItem::check(crate::session::MENU_HDR, tr("HDR streaming"))
        .detail(tr("Uses HEVC Main 10 when both displays have HDR enabled.")));
    items
}

fn window_items() -> Vec<PanelItem> {
    let mut items = vec![
        // The picture scaled to the window, or at its own size with scroll bars where it is larger.
        PanelItem::radio(MENU_FIT_WINDOW, tr("Fit the window")),
        PanelItem::radio(MENU_ACTUAL_SIZE, tr("Actual size (1:1)")),
        PanelItem::Separator,
        PanelItem::check(MENU_ON_TOP, tr("Always on top")),
        #[cfg(windows)]
        PanelItem::check(crate::session::MENU_COMPATIBLE_FULLSCREEN, tr("Compatible full screen (SDR)"))
            .detail(tr("Use desktop composition if the picture breaks up in full screen.")),
        PanelItem::Separator,
        PanelItem::heading(tr("Opacity")),
    ];
    items.extend(
        MENU_OPACITY
            .iter()
            .map(|(id, _, text)| PanelItem::radio(*id, tr(text))),
    );
    items
}

fn sound_items(volume: u8) -> Vec<PanelItem> {
    vec![
        PanelItem::check(MENU_SOUND, tr("Play that PC's sound"))
            .detail(tr("Off: that PC sends no sound at all.")),
        PanelItem::Slider {
            id: MENU_VOLUME,
            label: tr("Volume here").to_string(),
            value: volume,
        },
    ]
}

fn security_items() -> Vec<PanelItem> {
    vec![
        PanelItem::check(MENU_LOCK_AFTER, tr("Lock that PC when the session ends"))
            .detail(tr("Its screen locks as soon as you leave.")),
        PanelItem::check(MENU_PRIVACY, tr("Darken that PC's screen"))
            .detail(tr("People at that PC see a dark screen, and their keyboard and mouse do nothing; you still see everything.")),
        PanelItem::check(MENU_MUTE_SPEAKERS, tr("Mute that PC's speakers"))
            .detail(tr("Its sound still comes to you; the room there stays quiet.")),
        PanelItem::check(
            MENU_RESTORE_SPEAKERS,
            tr("Restore that PC's sound settings when the session ends"),
        )
        .detail(tr("Off: speakers muted from here stay muted after you leave.")),
        PanelItem::Separator,
        PanelItem::heading(tr("Microphone")),
        PanelItem::check(MENU_MICROPHONE, tr("Send my microphone"))
            .detail(tr("Programs there hear this PC's microphone.")),
        PanelItem::check(
            MENU_MICROPHONE_DEFAULT,
            tr("Make it that PC's default microphone"),
        )
        .detail(tr(
            "While it is sent, programs there that use the default microphone hear it; the old default comes back when it stops.",
        )),
        PanelItem::Separator,
        PanelItem::action(MENU_LOCK, tr("Lock that PC now")),
        PanelItem::action(MENU_CTRL_ALT_DEL, tr("Send Ctrl+Alt+Del")),
    ]
}

fn input_items(game_mouse_key: &str) -> Vec<PanelItem> {
    let mut items = vec![
        PanelItem::heading(tr("Keyboard")),
        PanelItem::check(MENU_SHORTCUTS, tr("Send system shortcuts to that PC")).detail(tr(
            "Win, Alt+Tab and the like go to that PC while this window is in front.",
        )),
        PanelItem::action(MENU_HOTKEYS, tr("Hotkeys...")),
        PanelItem::Separator,
        PanelItem::heading(tr("Mouse")),
        PanelItem::check(MENU_POINTER_SHAPE, tr("That PC's pointer shape"))
            .detail(tr("The pointer here takes the shape it has there.")),
        PanelItem::check(MENU_GAME_MOUSE, tr("Game mouse"))
            .shortcut(game_mouse_key)
            .detail(tr(
                "The pointer stays in the window and sends movement: for games that turn the view.",
            )),
    ];
    items.extend(
        MENU_MOUSE_SPEED
            .iter()
            .map(|(id, _, text)| PanelItem::radio(*id, tr(text))),
    );
    items
}

fn tool_items() -> Vec<PanelItem> {
    // Drawing on that PC's screen first (annotate.rs): what someone helping reaches for.
    let mut items = crate::annotate::panel_items();
    items.extend([
        PanelItem::action(MENU_FILE_TRANSFER, tr("File transfer")),
        PanelItem::action(MENU_SEND_FILES, tr("Send files...")),
        PanelItem::Separator,
        PanelItem::action(MENU_TERMINAL, tr("Open a command line")),
        PanelItem::action(MENU_COMMAND_LINES, tr("Command lines...")),
        PanelItem::action(MENU_PORT_MAPPING, tr("Port mapping")),
        PanelItem::Separator,
        PanelItem::action(MENU_RESTART_QUEQIAO, tr("Restart Queqiao on that PC")),
        PanelItem::action(MENU_RESTART, tr("Restart that PC...")).danger(),
    ]);
    items
}

/// The Network group: always through a relay server (a switch), then the relay server, automatic or one of the
/// account's by its place ("Los Angeles 1").
pub(crate) fn network_items(relay: &RelayPanel) -> Vec<PanelItem> {
    let mut items = vec![
        PanelItem::heading(tr("Connection")),
        PanelItem::check(MENU_RELAY_ALWAYS, tr("Connect via a relay server")).detail(
            match (relay.choice.always, relay.live) {
                (false, true) => {
                    tr("Prefer direct, relay if needed.\nChanges reconnect this session.")
                }
                (false, false) => {
                    tr("Prefer direct, relay if needed.\nChanges apply next session.")
                }
                (true, true) => {
                    tr("Only connect through a relay.\nChanges reconnect this session.")
                }
                (true, false) => tr("Only connect through a relay.\nChanges apply next session."),
            },
        ),
        PanelItem::Separator,
        PanelItem::heading(tr("Relay server")),
        PanelItem::radio(MENU_RELAY_AUTO, tr("Automatic"))
            .detail(tr("Pick a relay near both devices\nwith enough bandwidth.")),
    ];
    let names = relay.names();
    if names.is_empty() {
        items.push(PanelItem::action(0, tr("No relay server to choose from")).disabled());
    }
    for (index, name) in names.iter().enumerate() {
        let item = PanelItem::radio(MENU_RELAY_SERVERS + 16 * index as u16, &relay_place(name));
        items.push(
            if relay
                .servers
                .iter()
                .any(|offered| same_relay_name(offered, name))
            {
                item
            } else {
                item.detail(tr(
                    "Not offered by the account now: the account server chooses instead.",
                ))
            },
        );
    }
    items
}

fn more_items() -> Vec<PanelItem> {
    vec![
        PanelItem::check(MENU_FIGURES, tr("Show the session's figures")).detail(tr(
            "Direct or relayed, delay, frames, data and codec, at the bottom right.",
        )),
    ]
}

#[cfg(test)]
mod tests {
    use queqiao_display::PanelItem;

    #[test]
    fn network_menu_places_mainland_relays_before_hong_kong_and_los_angeles() {
        use crate::session::MENU_RELAY_SERVERS;
        use queqiao_core::{
            account::NamedRelay,
            text::{Language, language},
        };

        for (heyuan, wulanchabu) in [("河源", "乌兰察布"), ("heyuan", "wulanchabu")] {
            let mut offered = [
                "beijing",
                "beijing-2",
                "beijing-3",
                "shanghai",
                "guangzhou",
                "chengdu",
                "wuhan",
                "hong-kong",
                "hong-kong-2",
                "los-angeles-1",
                "los-angeles-2",
                heyuan,
                wulanchabu,
                "hangzhou",
            ]
            .map(|name| NamedRelay {
                name: name.to_owned(),
                address: String::new(),
                tcp: false,
            });
            NamedRelay::sort_for_display(&mut offered);
            let panel = super::RelayPanel {
                servers: offered.into_iter().map(|relay| relay.name).collect(),
                choice: queqiao_core::viewer_settings::RelayChoice {
                    always: false,
                    server: "wulanchabu".into(),
                },
                live: true,
                monitor: None,
            };
            let items = super::network_items(&panel);
            let rows: Vec<_> = items
                .iter()
                .filter_map(|item| match item {
                    PanelItem::Action { id, label, .. } if *id >= MENU_RELAY_SERVERS => {
                        Some((*id, label.as_str()))
                    }
                    _ => None,
                })
                .collect();
            let expected = match language() {
                Language::Chinese => [
                    "北京",
                    "北京 2",
                    "北京 3",
                    "上海",
                    "广州",
                    "成都",
                    "杭州",
                    "武汉",
                    "河源",
                    "乌兰察布",
                    "香港",
                    "香港 2",
                    "洛杉矶 1",
                    "洛杉矶 2",
                ],
                Language::English => [
                    "Beijing",
                    "Beijing 2",
                    "Beijing 3",
                    "Shanghai",
                    "Guangzhou",
                    "Chengdu",
                    "Hangzhou",
                    "Wuhan",
                    "河源",
                    "乌兰察布",
                    "Hong Kong",
                    "Hong Kong 2",
                    "Los Angeles 1",
                    "Los Angeles 2",
                ],
            };
            let names = panel.names();
            assert_eq!(rows.len(), expected.len());
            for (index, name) in expected.iter().enumerate() {
                assert_eq!(rows[index].0, MENU_RELAY_SERVERS + 16 * index as u16);
                assert_eq!(rows[index].1, *name);
                assert_eq!(panel.chosen(&names[index]), index == 9);
            }
        }
    }

    #[test]
    fn super_screen_scale_makes_things_as_large_as_here() {
        use super::automatic_scale;
        // 3840x2160 shown in a window 2432 x 1368 on a screen at 100 %: shrunk to 0.63 -> 150 % (the user's 4K case).
        assert_eq!(automatic_scale((3840, 2160), (2432, 1368), 96), 150);
        // At the window's own size: this screen's own scale.
        assert_eq!(automatic_scale((2560, 1392), (2560, 1392), 96), 100);
        assert_eq!(automatic_scale((2560, 1392), (2560, 1392), 144), 150);
        // A small window and a big screen: at most 300 %; a picture shown larger: at least 100 %.
        assert_eq!(automatic_scale((3840, 2160), (800, 600), 192), 300);
        assert_eq!(automatic_scale((1920, 1080), (3840, 2160), 96), 100);
        // The narrower side decides (the picture keeps its shape).
        assert_eq!(automatic_scale((1920, 1080), (1920, 720), 96), 150);
    }

    #[test]
    fn every_choice_has_a_menu_id_of_its_own() {
        let display = super::ThatResolution {
            current: (1920, 1080),
            own: (2560, 1440),
            sizes: vec![(2560, 1440), (1920, 1080), (1280, 720)],
            note: String::new(),
        };
        // Six relay servers, as the account offers them today; the one chosen is not offered now (it still shows).
        let relay = super::RelayPanel {
            choice: queqiao_core::viewer_settings::RelayChoice {
                always: true,
                server: "hong-kong".into(),
            },
            servers: [
                "beijing",
                "chengdu",
                "guangzhou",
                "los-angeles-1",
                "los-angeles-2",
                "shanghai",
            ]
            .map(String::from)
            .to_vec(),
            live: true,
            monitor: None,
        };
        let items = super::items(
            &super::ScreenList {
                names: vec!["Screen 1".into(), "Virtual screen 1".into()],
                can_add: true,
                removable: true,
            },
            Some(&display),
            &super::SuperScreen::default(),
            &relay,
            &queqiao_core::hotkeys::Keys::default(),
            100,
        );
        let mut ids = Vec::new();
        fn collect(items: &[PanelItem], ids: &mut Vec<u16>) {
            for item in items {
                match item {
                    PanelItem::Group { items, .. } => collect(items, ids),
                    other => ids.extend(other.id().filter(|id| *id != 0)),
                }
            }
        }
        collect(&items, &mut ids);
        let unique: std::collections::HashSet<u16> = ids.iter().copied().collect();
        assert_eq!(unique.len(), ids.len(), "an id twice: {ids:x?}");
        for id in &ids {
            assert_eq!(id & 0xF, 0, "{id:#x}");
            assert!(*id < 0xF000, "{id:#x}");
        }
        assert!(matches!(items[0], PanelItem::Group { .. }));
        assert!(matches!(
            items[super::GROUP_PICTURE],
            PanelItem::Group { .. }
        ));
        // Sound: the volume's slider in it.
        let PanelItem::Group { items: sound, .. } = &items[super::GROUP_SOUND] else {
            panic!()
        };
        assert!(
            sound
                .iter()
                .any(|item| matches!(item, PanelItem::Slider { .. }))
        );
        // That PC's sizes are in "Other resolutions", Super Screen's fixed scales in "Other scaling rates": menus
        // inside Screen.
        let PanelItem::Group { items: screen, .. } = &items[0] else {
            panic!()
        };
        assert!(screen.iter().any(|item| matches!(
            item,
            PanelItem::Group { items, .. }
                if items.len() == 3 && items[0].id() == Some(crate::session::MENU_DISPLAY_MODES)
        )));
        assert!(screen.iter().any(|item| matches!(
            item,
            PanelItem::Group { items, .. }
                if items.len() == super::SUPER_SCALES.len()
                    && items[0].id() == Some(crate::session::MENU_SUPER_SCALES)
        )));
        // "Automatic" stays in Screen itself.
        assert!(
            screen
                .iter()
                .any(|item| item.id() == Some(crate::session::MENU_SUPER_SCALE_AUTO))
        );
        // Network: the relay switch, Automatic, then each relay server by its place; the chosen one the account does
        // not offer now appears in its usual place.
        let PanelItem::Group { items: network, .. } = &items[super::GROUP_NETWORK] else {
            panic!()
        };
        let labels: Vec<(u16, String)> = network
            .iter()
            .filter_map(|item| match item {
                PanelItem::Action { id, label, .. } => Some((*id, label.clone())),
                _ => None,
            })
            .collect();
        use crate::session::{MENU_RELAY_ALWAYS, MENU_RELAY_AUTO, MENU_RELAY_SERVERS};
        assert_eq!(labels.len(), 2 + 7, "{labels:?}");
        assert_eq!(labels[0].0, MENU_RELAY_ALWAYS);
        assert_eq!(labels[1].0, MENU_RELAY_AUTO);
        // (Each by its place in the language shown: "Los Angeles 1", "洛杉矶 1".)
        let place = queqiao_core::text::relay_place;
        assert_eq!(labels[2], (MENU_RELAY_SERVERS, place("beijing")));
        assert_eq!(labels[6], (MENU_RELAY_SERVERS + 64, place("hong-kong")));
        assert_eq!(labels[7], (MENU_RELAY_SERVERS + 80, place("los-angeles-1")));
        assert_eq!(relay.names()[4], "hong-kong");
        assert!(relay.chosen("Hong-Kong") && !relay.chosen("beijing"));
    }

    /// A screen's own window: the session's groups, this screen's in place of Screen, no previous or next screen.
    #[test]
    fn a_screens_own_window_has_its_screen_and_the_sessions_groups() {
        use crate::session::{
            MENU_ADD_SCREEN, MENU_BACK_TO_SESSION, MENU_DISPLAY_MODES, MENU_DISPLAY_OWN, MENU_END,
            MENU_FULL_SCREEN, MENU_NEXT_SCREEN, MENU_ON_TOP, MENU_PREVIOUS_SCREEN,
            MENU_REMOVE_SCREEN, MENU_SCREENS, MENU_SOUND,
        };
        fn ids(items: &[PanelItem]) -> Vec<u16> {
            let mut found = Vec::new();
            for item in items {
                found.extend(item.id().filter(|id| *id != 0));
                if let PanelItem::Group { items, .. } = item {
                    found.extend(ids(items));
                }
            }
            found
        }
        let session = super::items(
            &super::ScreenList {
                names: vec!["Screen 1".into(), "Virtual screen 1".into()],
                can_add: true,
                removable: true,
            },
            None,
            &super::SuperScreen::default(),
            &super::RelayPanel::default(),
            &queqiao_core::hotkeys::Keys::default(),
            100,
        );
        // That screen's resolutions: its own 2560x1440, at 1920x1080 now.
        let display = super::ThatResolution {
            current: (1920, 1080),
            own: (2560, 1440),
            sizes: vec![(2560, 1440), (1920, 1080), (1280, 720)],
            note: String::new(),
        };
        assert_eq!(
            super::resolution_checks(&display),
            vec![
                (MENU_DISPLAY_OWN, false),
                (MENU_DISPLAY_MODES, false),
                (MENU_DISPLAY_MODES + 16, true),
                (MENU_DISPLAY_MODES + 32, false),
            ]
        );
        assert_eq!(super::resolution_of(&display, MENU_DISPLAY_OWN), Some(None));
        assert_eq!(
            super::resolution_of(&display, MENU_DISPLAY_MODES + 32),
            Some(Some((1280, 720)))
        );
        assert_eq!(
            super::resolution_of(&display, MENU_DISPLAY_MODES + 48),
            None
        );
        assert_eq!(super::resolution_of(&display, MENU_SOUND), None);
        for added in [false, true] {
            let own = super::screen_window_items(&session, added, Some(&display));
            let found = ids(&own);
            assert!(
                found.contains(&MENU_DISPLAY_OWN) && found.contains(&(MENU_DISPLAY_MODES + 32))
            );
            assert_eq!(own.len(), session.len() - 2);
            assert!(
                matches!(&own[0], PanelItem::Group { label, .. } if label == queqiao_core::text::tr("Screen"))
            );
            for gone in [
                MENU_PREVIOUS_SCREEN,
                MENU_NEXT_SCREEN,
                MENU_SCREENS,
                MENU_ADD_SCREEN,
            ] {
                assert!(!found.contains(&gone), "{gone:#x}");
            }
            for kept in [
                MENU_BACK_TO_SESSION,
                MENU_ON_TOP,
                MENU_SOUND,
                MENU_FULL_SCREEN,
                MENU_END,
            ] {
                assert!(found.contains(&kept), "{kept:#x}");
            }
            assert_eq!(found.contains(&MENU_REMOVE_SCREEN), added);
        }
    }

    #[test]
    fn the_relay_servers_are_the_accounts_or_none() {
        let renamed = super::RelayPanel {
            choice: queqiao_core::viewer_settings::RelayChoice {
                always: true,
                server: "wulanchabu".into(),
            },
            servers: vec!["乌兰察布".into()],
            live: true,
            monitor: None,
        };
        assert_eq!(renamed.names(), ["乌兰察布"]);
        assert!(renamed.chosen("乌兰察布"));
        // No relay server known (a direct connection, a server without relays): one line saying so, greyed.
        let none = super::network_items(&super::RelayPanel::default());
        assert!(none.iter().any(|item| matches!(
            item,
            PanelItem::Action {
                id: 0,
                enabled: false,
                ..
            }
        )));
        // More than there are menu ids for: the first ones, and the chosen one last.
        let many = super::RelayPanel {
            choice: queqiao_core::viewer_settings::RelayChoice {
                always: false,
                server: "zz".into(),
            },
            servers: (0..40).map(|n| format!("relay-{n:02}")).collect(),
            live: false,
            monitor: None,
        };
        let names = many.names();
        assert_eq!(names.len(), usize::from(crate::session::MAX_RELAY_SERVERS));
        assert_eq!(names.last().map(String::as_str), Some("zz"));
    }
}
