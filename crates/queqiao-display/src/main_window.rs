//! Queqiao's main window, in Queqiao's own look (the user's design, 2026-12-05): a night-blue sidebar (the account's
//! devices, then Help, Transfers and Settings, the account at the bottom) and a page beside it, with no title bar of
//! Windows' (its frame on the other three sides): the window's own buttons at the top right, the rest of the top strip
//! dragged as a caption. A device chosen in the sidebar gets its page: the painting (main_art.rs) across its top with
//! whether it is online, its name, where a connection goes and the gold button (Connect, or Wake up when it is
//! offline) on it; under it, its tools as cards (files, a command line, waking it, more) and the latest connections
//! to it from this PC. It lives
//! on the agent's UI thread with the tray icon (presence.rs) and is polled from there; its settings go through the same
//! `Presence::choose` as the tray menu (so the settings password and the lock while someone helps apply to both).
//! Painted with GDI (the sidebar, the device page, the owner-drawn lists), with standard controls for what is typed or
//! ticked.

use std::cell::RefCell;
use std::ffi::c_void;
use std::path::Path;
use std::sync::Once;

use queqiao_core::text::tr;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DWMWINDOWATTRIBUTE, DwmSetWindowAttribute};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BeginPaint, BitBlt, CLEARTYPE_QUALITY,
    CLIP_DEFAULT_PRECIS, CreateCompatibleBitmap, CreateCompatibleDC, CreateFontW, CreatePen,
    CreateSolidBrush, DEFAULT_CHARSET, DIB_RGB_COLORS, DT_CENTER, DT_END_ELLIPSIS, DT_LEFT,
    DT_NOPREFIX, DT_RIGHT, DT_SINGLELINE, DT_VCENTER, DT_WORDBREAK, DeleteDC, DeleteObject,
    DrawTextW, Ellipse, EndPaint, FF_DONTCARE, FillRect, GetDC, GetStockObject, HBRUSH, HDC, HFONT,
    IntersectClipRect, InvalidateRect, NULL_PEN, OUT_DEFAULT_PRECIS, PAINTSTRUCT, PS_SOLID,
    ReleaseDC, RoundRect, SRCCOPY, SelectClipRgn, SelectObject, SetBkMode, SetDIBitsToDevice,
    SetTextColor, TRANSPARENT, UpdateWindow,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::{DRAWITEMSTRUCT, MEASUREITEMSTRUCT};
use windows::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetCapture, ReleaseCapture, SetCapture, SetFocus, TME_LEAVE, TME_NONCLIENT, TRACKMOUSEEVENT,
    TrackMouseEvent,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, Result, w};

use crate::model::AccountState;
use crate::model::{ConnectionRow, MainDevice, Page, TransferRow};
use crate::settings::{Control, Row, Shown, Signal, Tab};

const CLASS: PCWSTR = w!("QueqiaoMain");
static REGISTER: Once = Once::new();

// Layout, in 96-DPI units. WIDTH x HEIGHT is the window's first size and its smallest: dragged larger, the page's
// width (`content`) and the window's height (`height`) follow its client area.
const WIDTH: i32 = 880;
const HEIGHT: i32 = 580;
const SIDEBAR: i32 = 216;
const LEFT: i32 = SIDEBAR + 32;

thread_local! {
    /// The client area now (96-DPI units), never below WIDTH x HEIGHT.
    static SIZE: std::cell::Cell<(i32, i32)> = const { std::cell::Cell::new((WIDTH, HEIGHT)) };
}

/// The page's width beside the sidebar.
fn content() -> i32 {
    SIZE.get().0 - LEFT - 32
}

/// The client area's height.
fn height() -> i32 {
    SIZE.get().1
}

/// How much larger than its first size the window is now (96-DPI units).
fn grown() -> (i32, i32) {
    let (width, height) = SIZE.get();
    (width - WIDTH, height - HEIGHT)
}
// The sidebar: the name, the devices, the pages, the account.
const DEVICES_LABEL_Y: i32 = 78;
const DEVICE_LIST: [i32; 4] = [10, 102, SIDEBAR - 20, 198];
const DEVICE_ROW: i32 = 36;
const NAV_TOP_BASE: i32 = 318;

/// The page links' top: below the device list, which takes the height the window gains.
fn nav_top() -> i32 {
    NAV_TOP_BASE + grown().1
}
const NAV_STEP: i32 = 40;
const NAV_HEIGHT: i32 = 36;
const TRANSFER_ROW: i32 = 52;
/// Where the account line is (a click logs in or out).
fn account_area() -> [i32; 4] {
    [12, height() - 70, SIDEBAR - 24, 58]
}
// The Devices page (the user's design, 2026-12-05): the painting at its top (main_art.rs) with the chosen device's
// state, name and line and its gold button on it; the tools under it as cards; the latest connections.
const PAINTING: i32 = 274;
const PILL_Y: i32 = 74;
const NAME_Y: i32 = 100;
const LINE_Y: i32 = 150;
const GO_BUTTON: [i32; 4] = [LEFT, 186, 150, 40];
/// How wide the name and the line on the painting may go: the upper magpie's streamer comes in at 326 in the name's
/// band, the lower magpie at 498 in the line's (measured in the painting at the first window size).
const NAME_WIDTH: i32 = 320;
const LINE_WIDTH: i32 = 430;
fn actions_base() -> [i32; 4] {
    [LEFT, PAINTING + 18, content(), 56]
}
const TOOL_GAP: i32 = 12;
const RECENT_Y: i32 = PAINTING + 96;
const RECENT_ROW: i32 = 40;
const RECENT_ROWS: usize = 3;

// Colours (COLORREF: 0x00BBGGRR). Night blue and star gold around a white page.
const BADGE: u32 = 0x00F8_F1EE;
const SIDE_BG: u32 = 0x003B_1A14;
const SIDE_SELECTED: u32 = 0x0069_3126;
const SIDE_TEXT: u32 = 0x00EE_D7D2;
const SIDE_MUTED: u32 = 0x00B5_9088;
const SIDE_LINE: u32 = 0x005E_3129;
const SIDE_CHIP: u32 = 0x0074_382D;
const GOLD: u32 = 0x005A_B4E3;
const ON_GOLD: u32 = 0x003F_1F1A;
pub(crate) const WHITE: u32 = 0x00FF_FFFF;
const PAGE_COLOR: u32 = WHITE;
pub(crate) const TEXT_COLOR: u32 = 0x0040_211B;
pub(crate) const SECONDARY: u32 = 0x008C_6B64;
const DISABLED: u32 = 0x00CC_B9B4;
pub(crate) const DIVIDER: u32 = 0x00F2_E9E6;
const CARD: u32 = 0x00FA_F6F5;
pub(crate) const ACCENT: u32 = 0x00AE_5F3D;
const ONLINE: u32 = 0x0071_BF2F;
const OFFLINE: u32 = 0x00B8_A19A;
const PILL_ON: (u32, u32) = (0x00EC_F6E3, 0x004A_7817);
const PILL_OFF: (u32, u32) = (0x00F5_F0EE, 0x0080_645D);
const PILL_SELF: (u32, u32) = (0x00FB_EDE8, 0x00AE_5F3D);
/// The Devices page under its painting: a warm paper white; the cards on it (white), their edge and shadow; the tools'
/// icons. The device's line on the painting.
const PAPER: u32 = 0x00F1_F6FA;
const CARD_EDGE: u32 = 0x00E4_E9EE;
const CARD_SHADOW: u32 = 0x00DB_E2E8;
const ICON_INK: u32 = 0x0050_342E;
/// The window's Close button under the mouse, and pressed (as Windows' own).
const CLOSE_RED: u32 = 0x001C_2BC4;
const CLOSE_PRESSED: u32 = 0x0016_229B;
const ON_PAINTING_MUTED: u32 = 0x00EE_D8CF;

// Glyphs of Segoe MDL2 Assets (Windows 10 and later).
const GLYPH_DEVICES: &str = "\u{E7F4}";
const GLYPH_HELP: &str = "\u{E716}";
const GLYPH_TRANSFERS: &str = "\u{E896}";
const GLYPH_SETTINGS: &str = "\u{E713}";
const GLYPH_RECEIVED: &str = "\u{E896}";
const GLYPH_SENT: &str = "\u{E898}";
const GLYPH_FILES: &str = "\u{E8B7}";
const GLYPH_TERMINAL: &str = "\u{E756}";
const GLYPH_WATCH: &str = "\u{E890}";
const GLYPH_MORE: &str = "\u{E712}";
const GLYPH_RECENT: &str = "\u{E823}";

// Control styles (winuser.h) as plain numbers, as in forms.rs.
const ES_AUTOHSCROLL: u32 = 0x80;
const LBS_NOTIFY: u32 = 0x1;
const LBS_OWNERDRAWFIXED: u32 = 0x10;
const LBS_NOINTEGRALHEIGHT: u32 = 0x100;
const LBN_SELCHANGE: u16 = 1;
const LBN_DBLCLK: u16 = 2;
const EN_CHANGE: u16 = 0x0300;
const BN_CLICKED: u16 = 0;
const SS_NOPREFIX: u32 = 0x80;
const ODS_SELECTED: u32 = 0x1;

// Command ids of the main window's own controls. The settings use the tray menu's ids (presence.rs), so that
// `Presence::choose` handles them as menu items.
pub(crate) const ID_NAV: u16 = 300; // .. 303
const ID_ACCOUNT: u16 = 310;
const ID_DEVICES: u16 = 311;
const ID_CONNECT: u16 = 312;
const ID_WAKE: u16 = 313;
const ID_WATCH: u16 = 319;
const ID_MORE: u16 = 314;
const ID_FILES: u16 = 315;
const ID_TERMINAL: u16 = 316;
const ID_SELECT: u16 = 317;
const ID_HELP_ID: u16 = 320;
const ID_HELP_CODE: u16 = 321;
const ID_HELP_GO: u16 = 322;
const ID_HELP_COPY: u16 = 323;
const ID_NEW_HELP_ID: u16 = 324;
const ID_TRANSFERS: u16 = 330;
const ID_OPEN_RECEIVED: u16 = 331;
const ID_CLEAR_TRANSFERS: u16 = 332;
/// The "being controlled" banner's Disconnect (ends the session another device has with that PC). It was 340, the
/// Settings tabs' first id (ID_TAB), which `action_for` takes first: a click on it chose the General tab of a page not
/// shown and did nothing else (a user's report, 2026-12-07: "clicking Disconnect Remote Control does nothing").
const ID_END_CONTROL: u16 = 318;
const ID_CLOSE: u16 = 0xFFFF;

// Windows 11's frame (dwmapi.h): dark, its edge's colour; earlier Windows ignore them.
const DWMWA_USE_IMMERSIVE_DARK_MODE: DWMWINDOWATTRIBUTE = DWMWINDOWATTRIBUTE(20);
const DWMWA_BORDER_COLOR: DWMWINDOWATTRIBUTE = DWMWINDOWATTRIBUTE(34);

/// The glyph (Segoe MDL2 Assets) of each page in the navigation.
fn glyph(page: Page) -> &'static str {
    match page {
        Page::Devices => GLYPH_DEVICES,
        Page::Help => GLYPH_HELP,
        Page::Transfers => GLYPH_TRANSFERS,
        Page::Settings => GLYPH_SETTINGS,
    }
}

/// What the person did in the main window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum MainAction {
    /// A setting or a menu command (a tray menu id: `Presence::choose`).
    Choose(u16),
    Connect(String),
    /// Connect, taking control from the device that has it (the person said Take Control).
    TakeOver(String),
    /// The banner's Disconnect: the session another device has with that PC ends.
    EndControl(String),
    /// Connect, then send files to it (a file picker in the session).
    Files(String),
    /// Connect, then open a command line on it.
    Terminal(String),
    Wake(String),
    Watch(String),
    /// More... for that device: the device tools popup.
    More(String),
    HelpSomeone {
        help_id: String,
        code: String,
    },
    CopyInvitation,
    HelpNewCode,
    HelpClose,
    /// A new help ID (the old one stops working).
    NewHelpId,
    OpenReceived,
    ClearTransfers,
    /// The account line: log in (or out).
    Account,
    /// Closed: it goes to the tray, Queqiao keeps running.
    Closed,
}

/// What the window draws, kept for its window procedure (one main window per thread).
struct State {
    scale: f64,
    page: Page,
    user: String,
    account: AccountState,
    devices: Vec<MainDevice>,
    /// The device chosen in the sidebar (an index into `devices`).
    selected: Option<usize>,
    transfers: Vec<TransferRow>,
    connections: Vec<ConnectionRow>,
    help: Option<(String, String)>,
    fonts: Fonts,
    icon: HICON,
    /// The Settings page: what it shows, its tab, how far its cards are scrolled (96-DPI units).
    settings: Shown,
    tab: Tab,
    scroll: i32,
    /// The controls that move or grow with the window: each with its place at the first size.
    anchored: Vec<(HWND, [i32; 4], Grow)>,
    /// The window's own button under the mouse, and the one pressed; told when the mouse leaves (TrackMouseEvent).
    window_hover: Option<WindowButton>,
    window_pressed: Option<WindowButton>,
    tracking: bool,
}

/// The window's own buttons at its top right.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WindowButton {
    Minimize,
    Maximize,
    Close,
}

/// Horizontal movement and growth are fractions of the extra width. Vertical
/// movement or growth uses the full extra height.
#[derive(Clone, Copy, Default)]
struct Grow {
    right: f32,
    wide: f32,
    down: bool,
    tall: bool,
}

struct Fonts {
    app: HFONT,
    title: HFONT,
    section: HFONT,
    body: HFONT,
    body_bold: HFONT,
    small: HFONT,
    big: HFONT,
    glyph: HFONT,
    /// The chosen device's name on the painting and its line.
    name: HFONT,
    route: HFONT,
    small_glyph: HFONT,
    /// The window's buttons' glyphs (Segoe MDL2 Assets, as Windows' own).
    caption_glyph: HFONT,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

/// The controls of one page, shown only on it.
struct Placed {
    page: Page,
    hwnd: HWND,
}

pub(crate) struct MainWindow {
    pub(crate) hwnd: HWND,
    controls: Vec<Placed>,
    devices: HWND,
    transfers: HWND,
    no_transfers: HWND,
    help_id: HWND,
    help_code: HWND,
    help_buttons: Vec<HWND>,
    help_open_button: HWND,
}

impl MainWindow {
    /// The window, hidden (`show` brings it up).
    pub(crate) fn new() -> Result<MainWindow> {
        let instance = unsafe { GetModuleHandleW(None) }?;
        REGISTER.call_once(|| unsafe {
            let class = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(main_proc),
                hInstance: instance.into(),
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                hIcon: crate::icon::app_icon(32),
                hIconSm: crate::icon::app_icon(16),
                lpszClassName: CLASS,
                ..Default::default()
            };
            RegisterClassExW(&class);
        });
        // Resizable by its edges and maximised: the page and the lists take the room (never smaller than at first).
        let style = WS_OVERLAPPED
            | WS_CAPTION
            | WS_SYSMENU
            | WS_MINIMIZEBOX
            | WS_MAXIMIZEBOX
            | WS_THICKFRAME;
        let ex_style = WS_EX_CONTROLPARENT | WS_EX_APPWINDOW;
        let title: Vec<u16> = tr("Queqiao").encode_utf16().chain(Some(0)).collect();
        let hwnd = unsafe {
            CreateWindowExW(
                ex_style,
                CLASS,
                PCWSTR(title.as_ptr()),
                style,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                WIDTH,
                HEIGHT,
                None,
                None,
                Some(instance.into()),
                None,
            )
        }?;
        // No title bar of Windows' (WM_NCCALCSIZE); the frame's edge in the sidebar's night blue (Windows 11).
        unsafe {
            let dark: i32 = 1;
            let set = |attribute, value: &u32| {
                let _ = DwmSetWindowAttribute(
                    hwnd,
                    attribute,
                    std::ptr::from_ref(value).cast(),
                    size_of::<u32>() as u32,
                );
            };
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_USE_IMMERSIVE_DARK_MODE,
                std::ptr::from_ref(&dark).cast(),
                size_of::<i32>() as u32,
            );
            set(DWMWA_BORDER_COLOR, &SIDE_BG);
        }
        let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96);
        let scale = f64::from(dpi) / 96.0;
        let (outer_w, outer_h) =
            outer_size(hwnd, dpi).unwrap_or((px(WIDTH, scale), px(HEIGHT, scale)));
        unsafe {
            SetWindowPos(
                hwnd,
                None,
                0,
                0,
                outer_w,
                outer_h,
                SWP_NOMOVE | SWP_NOZORDER | SWP_FRAMECHANGED,
            )
        }?;
        let fonts = Fonts {
            app: font(22, 700, crate::update_window::face(), scale),
            title: font(26, 600, w!("Segoe UI"), scale),
            section: font(16, 600, w!("Segoe UI"), scale),
            body: font(14, 400, w!("Segoe UI"), scale),
            body_bold: font(14, 600, w!("Segoe UI"), scale),
            small: font(12, 400, w!("Segoe UI"), scale),
            big: font(30, 600, w!("Segoe UI"), scale),
            glyph: font(16, 400, w!("Segoe MDL2 Assets"), scale),
            name: font(38, 700, crate::update_window::face(), scale),
            route: font(15, 400, crate::update_window::face(), scale),
            small_glyph: font(11, 400, w!("Segoe MDL2 Assets"), scale),
            caption_glyph: font(10, 400, w!("Segoe MDL2 Assets"), scale),
        };
        let body = fonts.body;
        STATE.with_borrow_mut(|state| {
            *state = Some(State {
                scale,
                page: Page::Devices,
                user: String::new(),
                account: AccountState::LoggedOut,
                devices: Vec::new(),
                selected: None,
                transfers: Vec::new(),
                connections: Vec::new(),
                help: None,
                fonts,
                icon: crate::icon::app_icon(px(30, scale)),
                settings: Shown::default(),
                tab: Tab::default(),
                scroll: 0,
                anchored: Vec::new(),
                window_hover: None,
                window_pressed: None,
                tracking: false,
            })
        });
        let make = |class: PCWSTR,
                    text: &str,
                    style: u32,
                    ex: WINDOW_EX_STYLE,
                    id: u16,
                    place: [i32; 4]| {
            let text: Vec<u16> = text.encode_utf16().chain(Some(0)).collect();
            let [x, y, width, height] = place.map(|v| px(v, scale));
            let control = unsafe {
                CreateWindowExW(
                    ex,
                    class,
                    PCWSTR(text.as_ptr()),
                    WINDOW_STYLE(WS_CHILD.0 | style),
                    x,
                    y,
                    width,
                    height,
                    Some(hwnd),
                    Some(HMENU(usize::from(id) as *mut c_void)),
                    Some(instance.into()),
                    None,
                )
            }?;
            unsafe {
                SendMessageW(
                    control,
                    WM_SETFONT,
                    Some(WPARAM(body.0 as usize)),
                    Some(LPARAM(1)),
                );
            }
            Ok::<HWND, windows::core::Error>(control)
        };
        let tab = WS_TABSTOP.0;
        let button = |text: &str, id: u16, place: [i32; 4]| {
            make(w!("BUTTON"), text, tab, WINDOW_EX_STYLE(0), id, place)
        };
        let mut controls = Vec::new();
        let mut place = |page: Page, hwnd: HWND| {
            controls.push(Placed { page, hwnd });
            hwnd
        };

        // The account's devices, in the sidebar (on every page).
        let list_style =
            tab | LBS_NOTIFY | LBS_OWNERDRAWFIXED | LBS_NOINTEGRALHEIGHT | WS_VSCROLL.0;
        let devices = make(
            w!("LISTBOX"),
            "",
            list_style,
            WINDOW_EX_STYLE(0),
            ID_DEVICES,
            DEVICE_LIST,
        )?;

        // Help: this PC's card (its buttons inside), then helping someone.
        let mut help_layout = Vec::new();
        let mut help_control = |hwnd: HWND, area, right, wide| {
            help_layout.push((hwnd, area, Grow { right, wide, ..Grow::default() }));
            place(Page::Help, hwnd)
        };
        let open_area = [LEFT + 20, 208, 560, 34];
        let help_open_button = help_control(
            button(tr("Create invitation"), crate::tray::MENU_HELP, open_area)?,
            open_area, 0.0, 1.0,
        );
        let mut help_buttons = Vec::new();
        for (index, (text, id)) in [
            (tr("Copy invitation"), ID_HELP_COPY),
            (tr("New code"), crate::presence::ID_NEW_CODE),
            (tr("New help ID"), ID_NEW_HELP_ID),
            (tr("Stop"), crate::presence::ID_HELP_CLOSE),
        ]
        .into_iter()
        .enumerate()
        {
            let area = [LEFT + 20 + index as i32 * 143, 208, 131, 34];
            help_buttons.push(help_control(button(text, id, area)?, area, index as f32 / 4.0, 0.25));
        }
        let edit = |id, area| make(w!("EDIT"), "", tab | ES_AUTOHSCROLL, WS_EX_CLIENTEDGE, id, area);
        let id_area = [LEFT + 20, 356, 202, 32];
        let code_area = [LEFT + 234, 356, 203, 32];
        let connect_area = [LEFT + 449, 355, 131, 34];
        let help_id = help_control(edit(ID_HELP_ID, id_area)?, id_area, 0.0, 0.5);
        let help_code = help_control(edit(ID_HELP_CODE, code_area)?, code_area, 0.5, 0.5);
        help_control(
            button(tr("Connect"), ID_HELP_GO, connect_area)?,
            connect_area, 1.0, 0.0,
        );

        // Transfers.
        let transfers = place(
            Page::Transfers,
            make(
                w!("LISTBOX"),
                "",
                list_style,
                WINDOW_EX_STYLE(0),
                ID_TRANSFERS,
                [LEFT, 100, content(), 372],
            )?,
        );
        let no_transfers = place(
            Page::Transfers,
            make(
                w!("STATIC"),
                tr(
                    "Nothing yet: files sent in a session (drag them onto its window) and files received appear here.",
                ),
                SS_NOPREFIX,
                WINDOW_EX_STYLE(0),
                0,
                [LEFT, 110, content(), 60],
            )?,
        );
        let open_received = place(
            Page::Transfers,
            button(
                tr("Open received files"),
                ID_OPEN_RECEIVED,
                [LEFT, 492, 180, 34],
            )?,
        );
        let clear_transfers = place(
            Page::Transfers,
            button(
                tr("Clear the list"),
                ID_CLEAR_TRANSFERS,
                [LEFT + 192, 492, 140, 34],
            )?,
        );
        STATE.with_borrow_mut(|state| {
            if let Some(state) = state.as_mut() {
                let (wide, down, tall) = (
                    Grow {
                        wide: 1.0,
                        ..Grow::default()
                    },
                    Grow {
                        down: true,
                        ..Grow::default()
                    },
                    Grow {
                        tall: true,
                        ..Grow::default()
                    },
                );
                state.anchored = vec![
                    (devices, DEVICE_LIST, tall),
                    (
                        transfers,
                        [LEFT, 100, content(), 372],
                        Grow {
                            wide: 1.0,
                            tall: true,
                            ..Grow::default()
                        },
                    ),
                    (no_transfers, [LEFT, 110, content(), 60], wide),
                    (open_received, [LEFT, 492, 180, 34], down),
                    (clear_transfers, [LEFT + 192, 492, 140, 34], down),
                ];
                state.anchored.extend(help_layout);
            }
        });

        // Settings: painted (tabs and cards, settings.rs), no controls of their own.

        let window = MainWindow {
            hwnd,
            controls,
            devices,
            transfers,
            no_transfers,
            help_id,
            help_code,
            help_buttons,
            help_open_button,
        };
        crate::forms::enable_invitation_paste(help_id, help_code)?;
        window.arrange();
        Ok(window)
    }

    /// Brings the window up (restored, in front).
    pub(crate) fn show(&self) {
        unsafe {
            if IsIconic(self.hwnd).as_bool() {
                let _ = ShowWindow(self.hwnd, SW_RESTORE);
            } else {
                let _ = ShowWindow(self.hwnd, SW_SHOW);
            }
            let _ = SetForegroundWindow(self.hwnd);
        }
    }

    pub(crate) fn hide(&self) {
        let _ = unsafe { ShowWindow(self.hwnd, SW_HIDE) };
    }

    pub(crate) fn visible(&self) -> bool {
        unsafe { IsWindowVisible(self.hwnd) }.as_bool()
    }

    pub(crate) fn set_page(&mut self, page: Page) {
        STATE.with_borrow_mut(|state| {
            if let Some(state) = state {
                state.page = page;
            }
        });
        self.arrange();
        if page == Page::Help {
            let _ = unsafe { SetFocus(Some(self.help_id)) };
        }
    }

    pub(crate) fn set_account(&mut self, user: &str, account: AccountState) {
        STATE.with_borrow_mut(|state| {
            if let Some(state) = state {
                state.user = user.to_string();
                state.account = account;
            }
        });
        self.arrange();
    }

    pub(crate) fn set_devices(&mut self, devices: Vec<MainDevice>) {
        // The same device stays chosen; else the first other device (this PC is listed first).
        let chosen = STATE.with_borrow(|state| {
            state
                .as_ref()
                .and_then(|state| state.selected.and_then(|at| state.devices.get(at)))
                .map(|device| device.id.clone())
        });
        let count = devices.len();
        let index = chosen
            .and_then(|id| devices.iter().position(|device| device.id == id))
            .or_else(|| devices.iter().position(|device| !device.this_pc))
            .or((count > 0).then_some(0));
        STATE.with_borrow_mut(|state| {
            if let Some(state) = state {
                state.devices = devices;
                state.selected = index;
            }
        });
        refill(self.devices, count, index);
        self.arrange();
    }

    pub(crate) fn set_transfers(&mut self, transfers: Vec<TransferRow>) {
        let count = transfers.len();
        STATE.with_borrow_mut(|state| {
            if let Some(state) = state {
                state.transfers = transfers;
            }
        });
        refill(self.transfers, count, None);
        self.arrange();
    }

    /// The sessions this PC started, newest first (each device's page shows its own).
    pub(crate) fn set_connections(&mut self, connections: Vec<ConnectionRow>) {
        STATE.with_borrow_mut(|state| {
            if let Some(state) = state {
                state.connections = connections;
            }
        });
        self.arrange();
    }

    /// This PC's help ID and code while help is open (None: closed).
    pub(crate) fn set_help(&mut self, help: Option<(String, String)>) {
        STATE.with_borrow_mut(|state| {
            if let Some(state) = state {
                state.help = help;
            }
        });
        self.arrange();
    }

    pub(crate) fn set_settings(&mut self, shown: Shown) {
        STATE.with_borrow_mut(|state| {
            if let Some(state) = state {
                state.settings = shown;
            }
        });
        let _ = unsafe { InvalidateRect(Some(self.hwnd), None, false) };
    }

    /// Tests: on each tab, whether a click at the middle of each control gives that control's command.
    pub(crate) fn check_settings_clicks(&mut self) -> String {
        let mut checked = 0;
        let mut wrong = Vec::new();
        for tab in Tab::ALL {
            self.set_tab(tab);
            STATE.with_borrow(|state| {
                let Some(state) = state.as_ref() else {
                    return;
                };
                for (place, id) in cards(state).into_iter().flat_map(|card| card.hits) {
                    let (x, y) = (place[0] + place[2] / 2, place[1] + place[3] / 2);
                    if (CARDS_TOP..cards_bottom()).contains(&y) {
                        checked += 1;
                        if settings_hit(state, x, y).map(|(hit, _)| hit) != Some(id) {
                            wrong.push(id);
                        }
                    }
                }
            });
        }
        self.set_tab(Tab::General);
        let verdict = if wrong.is_empty() {
            "yes".to_string()
        } else {
            format!("no ({wrong:?})")
        };
        format!("{checked} controls answer clicks where they are drawn: {verdict}")
    }

    /// Tests: "Disconnect" in the banner of device `id` (its id or name; chosen in the list first, on the Devices page)
    /// pressed and let go as the mouse gives it to the window (a user's report, 2026-12-07: it did nothing). What
    /// happened, one line: the click goes through only where the window itself, not a control of it or its frame,
    /// would get the mouse there; its action then comes back through the usual path (`take`).
    pub(crate) fn click_end_control_for_test(&mut self, id: &str) -> (bool, String) {
        let index = STATE.with_borrow(|state| {
            state.as_ref()?.devices.iter().position(|device| {
                (device.id == id || device.name.eq_ignore_ascii_case(id))
                    && !device.controlled_by.is_empty()
            })
        });
        let Some(index) = index else {
            return (false, format!("{id} is not listed as controlled"));
        };
        // Chosen as a click in the list chooses it.
        unsafe { SendMessageW(self.devices, LB_SETCURSEL, Some(WPARAM(index)), None) };
        STATE.with_borrow_mut(|state| {
            if let Some(state) = state {
                state.selected = Some(index);
            }
        });
        self.set_page(Page::Devices);
        let point = STATE.with_borrow(|state| {
            let state = state.as_ref()?;
            controlled(state)?;
            let place = banner_end();
            Some(POINT {
                x: px(place[0] + place[2] / 2, state.scale),
                y: px(place[1] + place[3] / 2, state.scale),
            })
        });
        let Some(point) = point else {
            return (false, "no banner drawn for it".to_string());
        };
        // What the mouse would reach there: a control of the window, or its frame (the caption drags the window).
        let under = unsafe {
            ChildWindowFromPointEx(self.hwnd, point, CWP_SKIPINVISIBLE | CWP_SKIPTRANSPARENT)
        };
        if under != self.hwnd {
            return (
                false,
                format!("a control of the window lies over the button ({under:?})"),
            );
        }
        let mut screen = point;
        let _ = unsafe { windows::Win32::Graphics::Gdi::ClientToScreen(self.hwnd, &mut screen) };
        let packed_screen = ((screen.y as u16 as u32) << 16) | screen.x as u16 as u32;
        let area = unsafe {
            SendMessageW(
                self.hwnd,
                WM_NCHITTEST,
                None,
                Some(LPARAM(packed_screen as isize)),
            )
        }
        .0 as u32;
        if area != HTCLIENT {
            return (false, format!("the window's frame answers there ({area})"));
        }
        let packed = ((point.y as u32 & 0xFFFF) << 16) | (point.x as u32 & 0xFFFF);
        unsafe {
            SendMessageW(
                self.hwnd,
                WM_LBUTTONDOWN,
                Some(WPARAM(1)),
                Some(LPARAM(packed as isize)),
            );
            SendMessageW(self.hwnd, WM_LBUTTONUP, None, Some(LPARAM(packed as isize)));
        }
        (
            true,
            format!("clicked at {},{} in the window", point.x, point.y),
        )
    }

    /// Tests: a click on control `id` (its tab chosen first), as the mouse gives it to the window; false if no tab
    /// has it.
    pub(crate) fn click_setting_for_test(&mut self, id: u16) -> bool {
        self.set_page(Page::Settings);
        for tab in Tab::ALL {
            self.set_tab(tab);
            let point = STATE.with_borrow(|state| {
                let state = state.as_ref()?;
                let place = cards(state)
                    .into_iter()
                    .flat_map(|card| card.hits)
                    .find(|(_, hit)| *hit == id)
                    .map(|(place, _)| place)?;
                let x = px(place[0] + place[2] / 2, state.scale);
                let y = px(place[1] + place[3] / 2, state.scale);
                Some(((y as u32 & 0xFFFF) << 16) | (x as u32 & 0xFFFF))
            });
            if let Some(point) = point {
                unsafe {
                    SendMessageW(self.hwnd, WM_LBUTTONUP, None, Some(LPARAM(point as isize)));
                }
                return true;
            }
        }
        false
    }

    /// The Settings page's tab (tests: a picture of each).
    pub(crate) fn set_tab(&mut self, tab: Tab) {
        STATE.with_borrow_mut(|state| {
            if let Some(state) = state {
                state.tab = tab;
                state.scroll = 0;
            }
        });
        let _ = unsafe { InvalidateRect(Some(self.hwnd), None, false) };
    }

    /// What the person did, if anything (the thread's messages are pumped by Presence).
    pub(crate) fn take(&mut self) -> Option<MainAction> {
        while let Some(command) = crate::forms::take_action(self.hwnd) {
            if let Some(action) = self.action_for(command) {
                return Some(action);
            }
        }
        None
    }

    fn action_for(&mut self, command: u16) -> Option<MainAction> {
        match command {
            ID_CLOSE => {
                self.hide();
                Some(MainAction::Closed)
            }
            id if (ID_NAV..ID_NAV + 4).contains(&id) => {
                self.set_page(Page::ALL[usize::from(id - ID_NAV)]);
                None
            }
            id if (ID_TAB..ID_TAB + Tab::ALL.len() as u16).contains(&id) => {
                self.set_tab(Tab::ALL[usize::from(id - ID_TAB)]);
                None
            }
            ID_SELECT => {
                let index = unsafe { SendMessageW(self.devices, LB_GETCURSEL, None, None) }.0;
                let index = usize::try_from(index).ok();
                STATE.with_borrow_mut(|state| {
                    if let Some(state) = state {
                        state.selected = index;
                    }
                });
                self.set_page(Page::Devices);
                None
            }
            ID_ACCOUNT => Some(MainAction::Account),
            // Enter on the Devices page, a double click in the list, or the card's button. One device controls a PC at a
            // time: with another device in control, the person is asked first.
            ID_CONNECT => {
                let id = self.selected_device()?;
                match self.selected_controller() {
                    Some(controller) => {
                        crate::forms::confirm_take_over_owned(Some(self.hwnd), &controller)
                            .then_some(MainAction::TakeOver(id))
                    }
                    None => Some(MainAction::Connect(id)),
                }
            }
            ID_END_CONTROL => STATE.with_borrow(|state| {
                let state = state.as_ref()?;
                let device = state.devices.get(state.selected?)?;
                (!device.controlled_by.is_empty())
                    .then(|| MainAction::EndControl(device.id.clone()))
            }),
            ID_FILES => self.selected_device().map(MainAction::Files),
            ID_TERMINAL => self.selected_device().map(MainAction::Terminal),
            ID_WAKE => self.selected_device().map(MainAction::Wake),
            ID_WATCH => self.selected_device().map(MainAction::Watch),
            ID_MORE => self.selected_device().map(MainAction::More),
            ID_HELP_GO => {
                let typed_id = crate::forms::text_of(self.help_id);
                let typed_code = crate::forms::text_of(self.help_code);
                if typed_id.trim().is_empty() || typed_code.trim().is_empty() {
                    crate::forms::show_error(
                        tr("Queqiao"),
                        tr("Type the help ID and the code you were given."),
                    );
                    return None;
                }
                let help_id = typed_id.chars().filter(char::is_ascii_digit).collect();
                let code = crate::model::normalize_code(&typed_code);
                Some(MainAction::HelpSomeone { help_id, code })
            }
            // Also accept a link entered as text without a paste message.
            ID_HELP_ID | ID_HELP_CODE => {
                let typed = crate::forms::text_of(if command == ID_HELP_ID {
                    self.help_id
                } else {
                    self.help_code
                });
                if let Some((help_id, code)) = queqiao_core::invitation::parse(&typed) {
                    crate::forms::fill_help_fields(self.help_id, self.help_code, &help_id, &code);
                }
                None
            }
            ID_HELP_COPY => Some(MainAction::CopyInvitation),
            crate::presence::ID_NEW_CODE => Some(MainAction::HelpNewCode),
            ID_NEW_HELP_ID => Some(MainAction::NewHelpId),
            crate::presence::ID_HELP_CLOSE => Some(MainAction::HelpClose),
            ID_OPEN_RECEIVED => Some(MainAction::OpenReceived),
            ID_CLEAR_TRANSFERS => Some(MainAction::ClearTransfers),
            other => Some(MainAction::Choose(other)),
        }
    }

    /// The chosen device, if it is another device of the account (this PC is not connected to).
    fn selected_device(&self) -> Option<String> {
        STATE.with_borrow(|state| {
            let state = state.as_ref()?;
            let device = state.devices.get(state.selected?)?;
            (!device.this_pc).then(|| device.id.clone())
        })
    }

    /// The device controlling the chosen one now, if any.
    /// Who to ask before connecting to the selected device: the device controlling it, unless that is this PC.
    fn selected_controller(&self) -> Option<String> {
        STATE.with_borrow(|state| {
            let state = state.as_ref()?;
            let device = state.devices.get(state.selected?)?;
            crate::model::controller_to_ask(&state.devices, &device.id)
        })
    }

    /// Shows the current page's controls (and hides the others), with what fits the state.
    fn arrange(&self) {
        let (page, devices, transfers, help) = STATE.with_borrow(|state| {
            state
                .as_ref()
                .map_or((Page::Devices, 0, 0, false), |state| {
                    (
                        state.page,
                        state.devices.len(),
                        state.transfers.len(),
                        state.help.is_some(),
                    )
                })
        });
        for placed in &self.controls {
            let mut shown = placed.page == page;
            if placed.hwnd == self.transfers {
                shown &= transfers > 0;
            } else if placed.hwnd == self.no_transfers {
                shown &= transfers == 0;
            } else if placed.hwnd == self.help_open_button {
                shown &= !help;
            } else if self.help_buttons.contains(&placed.hwnd) {
                shown &= help;
            }
            let _ = unsafe { ShowWindow(placed.hwnd, if shown { SW_SHOW } else { SW_HIDE }) };
        }
        let _ = unsafe { ShowWindow(self.devices, if devices > 0 { SW_SHOW } else { SW_HIDE }) };
        let _ = unsafe { InvalidateRect(Some(self.devices), None, false) };
        let _ = unsafe { InvalidateRect(Some(self.hwnd), None, false) };
    }

    /// A picture of the window's inside (tests), painted as the window paints itself with its controls drawn on it
    /// (WM_PRINT): no screen is needed (a picture taken of the window comes out black without one, as over SSH), and
    /// the window need not show.
    fn save_painted(&self, path: &Path) -> std::io::Result<()> {
        // WM_PRINT's parts: the control's frame and inside, background, its own controls.
        const PRINT: u32 = 0x0317;
        const PRF_NONCLIENT: isize = 0x2;
        const PRF_CLIENT: isize = 0x4;
        const PRF_ERASEBKGND: isize = 0x8;
        const PRF_CHILDREN: isize = 0x10;
        let mut client = RECT::default();
        unsafe { GetClientRect(self.hwnd, &mut client) }.map_err(std::io::Error::other)?;
        let (width, height) = (client.right, client.bottom);
        if width <= 0 || height <= 0 {
            return Err(std::io::Error::other("the window has no size"));
        }
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let length = (width * height * 4) as usize;
        let mut pixels = Vec::with_capacity(length);
        unsafe {
            let memory = CreateCompatibleDC(None);
            let mut bits: *mut c_void = std::ptr::null_mut();
            if let Ok(bitmap) = windows::Win32::Graphics::Gdi::CreateDIBSection(
                Some(memory),
                &info,
                DIB_RGB_COLORS,
                &mut bits,
                None,
                0,
            ) {
                if !bits.is_null() {
                    let old = SelectObject(memory, bitmap.into());
                    STATE.with_borrow(|state| {
                        if let Some(state) = state {
                            paint(self.hwnd, memory, state);
                        }
                    });
                    // The controls that show (by their own style: the window itself may be hidden), each at its place.
                    let mut child = GetWindow(self.hwnd, GW_CHILD).ok();
                    while let Some(control) = child {
                        if GetWindowLongW(control, GWL_STYLE) as u32 & WS_VISIBLE.0 != 0 {
                            let mut place = RECT::default();
                            let _ = GetWindowRect(control, &mut place);
                            let mut corner = POINT {
                                x: place.left,
                                y: place.top,
                            };
                            let _ = windows::Win32::Graphics::Gdi::ScreenToClient(
                                self.hwnd,
                                &mut corner,
                            );
                            let mut before = POINT::default();
                            let _ = windows::Win32::Graphics::Gdi::SetViewportOrgEx(
                                memory,
                                corner.x,
                                corner.y,
                                Some(&mut before),
                            );
                            SendMessageW(
                                control,
                                PRINT,
                                Some(WPARAM(memory.0 as usize)),
                                Some(LPARAM(
                                    PRF_NONCLIENT | PRF_CLIENT | PRF_ERASEBKGND | PRF_CHILDREN,
                                )),
                            );
                            let _ = windows::Win32::Graphics::Gdi::SetViewportOrgEx(
                                memory, before.x, before.y, None,
                            );
                        }
                        child = GetWindow(control, GW_HWNDNEXT).ok();
                    }
                    let _ = windows::Win32::Graphics::Gdi::GdiFlush();
                    pixels.extend_from_slice(std::slice::from_raw_parts(bits.cast::<u8>(), length));
                    SelectObject(memory, old);
                }
                let _ = DeleteObject(bitmap.into());
            }
            let _ = DeleteDC(memory);
        }
        if pixels.len() != length {
            return Err(std::io::Error::other("no picture for the window"));
        }
        crate::forms::write_bmp(path, width, height, &pixels)
    }

    /// A picture of each page (tests): main_devices.bmp, main_help.bmp ... in `folder`.
    pub(crate) fn save_pages(&mut self, folder: &Path) -> std::io::Result<()> {
        let back =
            STATE.with_borrow(|state| state.as_ref().map_or(Page::Devices, |state| state.page));
        for page in Page::ALL {
            self.set_page(page);
            unsafe {
                let _ = UpdateWindow(self.hwnd);
            }
            crate::forms::pump(50);
            let name = format!("main_{}.bmp", format!("{page:?}").to_lowercase());
            crate::forms::save_window_picture(self.hwnd, &folder.join(name))?;
        }
        // Each further tab of Settings: main_settings_security.bmp ... (main_settings.bmp is its first).
        self.set_page(Page::Settings);
        for tab in &Tab::ALL[1..] {
            self.set_tab(*tab);
            unsafe {
                let _ = UpdateWindow(self.hwnd);
            }
            crate::forms::pump(50);
            let name = format!("main_settings_{}.bmp", format!("{tab:?}").to_lowercase());
            crate::forms::save_window_picture(self.hwnd, &folder.join(name))?;
        }
        self.set_tab(Tab::General);
        // The Devices page once more as it looks for a device that is online (its Connect button), when the
        // chosen one is offline: main_devices_online.bmp.
        let offline = STATE.with_borrow_mut(|state| {
            let state = state.as_mut()?;
            let device = state.devices.get_mut(state.selected?)?;
            (!device.online && !device.this_pc).then(|| {
                device.online = true;
            })
        });
        if offline.is_some() {
            self.set_page(Page::Devices);
            unsafe {
                let _ = UpdateWindow(self.hwnd);
            }
            crate::forms::pump(50);
            let picture = crate::forms::save_window_picture(
                self.hwnd,
                &folder.join("main_devices_online.bmp"),
            );
            STATE.with_borrow_mut(|state| {
                if let Some(state) = state.as_mut()
                    && let Some(at) = state.selected
                    && let Some(device) = state.devices.get_mut(at)
                {
                    device.online = false;
                }
            });
            picture?;
        }
        self.set_page(back);
        Ok(())
    }
}

/// Tests: the Devices page for each of main_art.rs's made-up accounts, painted off-screen (the window stays hidden;
/// nothing shows on the screen of a PC in use), as <name>.bmp in `folder`; the names.
pub(crate) fn save_samples(folder: &Path) -> std::io::Result<Vec<&'static str>> {
    let mut window = MainWindow::new().map_err(std::io::Error::other)?;
    let mut names = Vec::new();
    for sample in crate::main_art::samples() {
        window.set_account(sample.user, sample.account);
        // The page shows the sample's first device that is not this PC (not the one chosen before).
        window.set_devices(Vec::new());
        window.set_devices(sample.devices);
        window.set_connections(sample.connections);
        window.set_page(sample.page);
        crate::forms::pump(30);
        window.save_painted(&folder.join(format!("{}.bmp", sample.name)))?;
        names.push(sample.name);
    }
    Ok(names)
}

/// Tests: the window without Windows' title bar, hidden (nothing shows): its client area reaches the window's top,
/// and Windows is told (WM_NCHITTEST, asked by message: no mouse input) the caption over the top strip where nothing
/// is, its maximise button over ours, the client area over the other two and below the strip, the sizing edge at
/// the very top. What is wrong, one line each (none: all well).
pub(crate) fn check_frame() -> std::io::Result<Vec<String>> {
    let window = MainWindow::new().map_err(std::io::Error::other)?;
    let hwnd = window.hwnd;
    let s = STATE.with_borrow(|state| state.as_ref().map_or(1.0, |state| state.scale));
    let mut problems = Vec::new();
    let mut outer = RECT::default();
    let mut client = RECT::default();
    let mut corner = POINT::default();
    unsafe {
        GetWindowRect(hwnd, &mut outer).map_err(std::io::Error::other)?;
        GetClientRect(hwnd, &mut client).map_err(std::io::Error::other)?;
        let _ = windows::Win32::Graphics::Gdi::ClientToScreen(hwnd, &mut corner);
    }
    if corner.y != outer.top {
        problems.push(format!(
            "the inside starts {} px below the window's top",
            corner.y - outer.top
        ));
    }
    let asked = |x: i32, y: i32| {
        let (x, y) = (corner.x + x, corner.y + y);
        let packed = ((y as u16 as u32) << 16) | x as u16 as u32;
        unsafe { SendMessageW(hwnd, WM_NCHITTEST, None, Some(LPARAM(packed as isize))) }.0 as u32
    };
    let middle = px(SIDEBAR, s) + (client.right - px(SIDEBAR, s)) / 2;
    let strip = px(CAPTION, s) / 2;
    let button = |from_right: i32| {
        client.right - px(CAPTION_BUTTON, s) * from_right + px(CAPTION_BUTTON, s) / 2
    };
    for (what, x, y, expected) in [
        ("the painting's top", middle, strip, HTCAPTION),
        (
            "the sidebar's top",
            px(SIDEBAR - 30, s),
            px(10, s),
            HTCAPTION,
        ),
        ("Minimize", button(3), strip, HTCLIENT),
        ("Maximize", button(2), strip, HTMAXBUTTON),
        ("Close", button(1), strip, HTCLIENT),
        ("the top edge", middle, 1, HTTOP),
        (
            "the painting below the strip",
            middle,
            px(CAPTION + 40, s),
            HTCLIENT,
        ),
    ] {
        let found = asked(x, y);
        if found != expected {
            problems.push(format!("{what}: {found}, not {expected}"));
        }
    }
    Ok(problems)
}

/// Tests, with the user's word only (real mouse input; run in the user's session with nobody at the PC): the window
/// without Windows' title bar shown on top (not taking the keyboard) with a made-up account, then the mouse moved and
/// pressed as a person would (SendInput) over its own buttons, its caption and its top edge: Close red under the
/// mouse and the other two lighter, all three back once it leaves; the caption drags the window and a double click
/// on it maximises and restores it; Maximize, Minimize and Close do what they say; the top edge resizes. Before each
/// press it makes sure the window under the pointer is this one (else it stops: no input goes elsewhere). Pictures
/// live_*.bmp in `folder`. The pointer and the window in front are put back. One line per step, PASS or FAIL.
pub(crate) fn live_frame_test(folder: &Path) -> std::io::Result<Vec<String>> {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    let mut window = MainWindow::new().map_err(std::io::Error::other)?;
    if let Some(sample) = crate::main_art::samples().into_iter().next() {
        window.set_account(sample.user, sample.account);
        window.set_devices(sample.devices);
        window.set_connections(sample.connections);
        window.set_page(sample.page);
    }
    let hwnd = window.hwnd;
    unsafe {
        let mut work = RECT::default();
        let _ = SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some(std::ptr::from_mut(&mut work).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        );
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            work.left + 120,
            work.top + 90,
            0,
            0,
            SWP_NOSIZE | SWP_NOACTIVATE,
        );
        // The first ShowWindow of a program started hidden may be taken as hidden (its start-up information).
        for _ in 0..2 {
            if !IsWindowVisible(hwnd).as_bool() {
                let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            }
        }
    }
    let closed = Arc::new(AtomicBool::new(false));
    let driver = {
        let (handle, folder, closed) = (hwnd.0 as isize, folder.to_path_buf(), closed.clone());
        std::thread::spawn(move || drive_frame(HWND(handle as *mut c_void), &folder, &closed))
    };
    // This thread keeps the window going; Close's action hides it, as Queqiao does.
    while !driver.is_finished() {
        crate::forms::pump(15);
        while let Some(command) = crate::forms::take_action(hwnd) {
            if command == ID_CLOSE {
                closed.store(true, Ordering::Relaxed);
                let _ = unsafe { ShowWindow(hwnd, SW_HIDE) };
            }
        }
    }
    driver
        .join()
        .map_err(|_| std::io::Error::other("the test's thread failed"))
}

/// The live test's steps (its own thread: the window's thread keeps handling the window meanwhile).
fn drive_frame(hwnd: HWND, folder: &Path, closed: &std::sync::atomic::AtomicBool) -> Vec<String> {
    use windows::Win32::Graphics::Gdi::{ClientToScreen, GetPixel};
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        INPUT, INPUT_0, INPUT_MOUSE, MOUSE_EVENT_FLAGS, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_LEFTDOWN,
        MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MOVE, MOUSEEVENTF_VIRTUALDESK, MOUSEINPUT, SendInput,
    };
    let wait = |ms: u64| std::thread::sleep(std::time::Duration::from_millis(ms));
    let mut lines = Vec::new();
    wait(900);
    let mut home = POINT::default();
    let _ = unsafe { GetCursorPos(&mut home) };
    let previous = unsafe { GetForegroundWindow() };
    let s = f64::from(unsafe { GetDpiForWindow(hwnd) }.max(96)) / 96.0;
    // The mouse as a person moves and presses it, at (x, y) on the screen.
    let mouse = |x: i32, y: i32, flags: MOUSE_EVENT_FLAGS| unsafe {
        let (left, top) = (
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
        );
        let (width, height) = (
            GetSystemMetrics(SM_CXVIRTUALSCREEN).max(2),
            GetSystemMetrics(SM_CYVIRTUALSCREEN).max(2),
        );
        let event = INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx: ((x - left) * 65535 + (width - 1) / 2) / (width - 1),
                    dy: ((y - top) * 65535 + (height - 1) / 2) / (height - 1),
                    mouseData: 0,
                    dwFlags: flags
                        | MOUSEEVENTF_MOVE
                        | MOUSEEVENTF_ABSOLUTE
                        | MOUSEEVENTF_VIRTUALDESK,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        };
        SendInput(&[event], size_of::<INPUT>() as i32);
    };
    let move_to = |x: i32, y: i32| mouse(x, y, MOUSE_EVENT_FLAGS(0));
    // Whether the window under (x, y) is this one (a press anywhere else is never made).
    let ours = |x: i32, y: i32| {
        let found = unsafe { WindowFromPoint(POINT { x, y }) };
        found == hwnd || unsafe { GetAncestor(found, GA_ROOT) } == hwnd
    };
    let pixel = |x: i32, y: i32| {
        let dc = unsafe { GetDC(None) };
        let color = unsafe { GetPixel(dc, x, y) }.0;
        let _ = unsafe { ReleaseDC(None, dc) };
        [color & 0xFF, (color >> 8) & 0xFF, (color >> 16) & 0xFF].map(|c| c as i32)
    };
    let difference = |a: [i32; 3], b: [i32; 3]| (0..3).map(|i| (a[i] - b[i]).abs()).sum::<i32>();
    let window_rect = || {
        let mut place = RECT::default();
        let _ = unsafe { GetWindowRect(hwnd, &mut place) };
        place
    };
    // The buttons (screen coordinates), and where in each the colour is read (beside its glyph).
    let buttons = || {
        let mut corner = POINT::default();
        let _ = unsafe { ClientToScreen(hwnd, &mut corner) };
        window_buttons(hwnd, s).map(|(button, area)| {
            let area = RECT {
                left: area.left + corner.x,
                top: area.top + corner.y,
                right: area.right + corner.x,
                bottom: area.bottom + corner.y,
            };
            (button, area)
        })
    };
    let centre = |area: &RECT| ((area.left + area.right) / 2, (area.top + area.bottom) / 2);
    let probe = |area: &RECT| (area.left + px(6, s), area.top + px(6, s));
    let caption = || {
        let mut corner = POINT::default();
        let _ = unsafe { ClientToScreen(hwnd, &mut corner) };
        let mut client = RECT::default();
        let _ = unsafe { GetClientRect(hwnd, &mut client) };
        (
            corner.x + client.right * 55 / 100,
            corner.y + px(CAPTION, s) / 2,
        )
    };
    let strip = |name: &str| {
        let place = window_rect();
        let area = RECT {
            left: place.right - px(260, s),
            top: place.top,
            right: place.right,
            bottom: place.top + px(70, s),
        };
        let _ = save_screen(&folder.join(format!("live_{name}.bmp")), &area);
    };
    fn report(lines: &mut Vec<String>, name: &str, pass: bool, detail: String) {
        lines.push(format!(
            "{} {name}: {detail}",
            if pass { "PASS" } else { "FAIL" }
        ));
    }
    macro_rules! ensure_ours {
        ($x:expr, $y:expr) => {
            if !ours($x, $y) {
                report(
                    &mut lines,
                    "stopped",
                    false,
                    format!("another window is at ({}, {}): no input there", $x, $y),
                );
                move_to(home.x, home.y);
                return lines;
            }
        };
    }

    let _ = save_screen(&folder.join("live_start.bmp"), &window_rect());
    // 1. Under the mouse: Close red, the other two lighter; all back when it leaves.
    let at_rest = buttons().map(|(_, area)| {
        let (x, y) = probe(&area);
        pixel(x, y)
    });
    for (index, (button, area)) in buttons().into_iter().enumerate() {
        let (x, y) = centre(&area);
        ensure_ours!(x, y);
        move_to(x, y);
        wait(450);
        let (px_x, px_y) = probe(&area);
        let now = pixel(px_x, px_y);
        let pass = match button {
            WindowButton::Close => now[0] > 150 && now[1] < 90 && now[2] < 90,
            _ => (0..3).all(|i| now[i] >= at_rest[index][i] + 8),
        };
        strip(&format!("hover_{button:?}").to_lowercase());
        report(
            &mut lines,
            &format!("hover {button:?}"),
            pass,
            format!("{:?} -> {:?}", at_rest[index], now),
        );
    }
    let (x, y) = caption();
    move_to(x, y + px(120, s));
    wait(450);
    let back = buttons().map(|(_, area)| {
        let (x, y) = probe(&area);
        pixel(x, y)
    });
    let worst = (0..3)
        .map(|i| difference(back[i], at_rest[i]))
        .max()
        .unwrap_or(0);
    report(
        &mut lines,
        "mouse gone",
        worst <= 24,
        format!("largest change {worst}"),
    );

    // 2. The caption drags the window.
    let before = window_rect();
    let (x, y) = caption();
    ensure_ours!(x, y);
    move_to(x, y);
    wait(150);
    mouse(x, y, MOUSEEVENTF_LEFTDOWN);
    for step in 1..=10 {
        wait(30);
        move_to(x + 8 * step, y + 5 * step);
    }
    wait(60);
    mouse(x + 80, y + 50, MOUSEEVENTF_LEFTUP);
    wait(500);
    let moved = window_rect();
    let (dx, dy) = (moved.left - before.left, moved.top - before.top);
    report(
        &mut lines,
        "drag by the caption",
        (dx - 80).abs() <= 2 && (dy - 50).abs() <= 2,
        format!("moved by ({dx}, {dy}) for (80, 50)"),
    );

    // 3. A double click on the caption maximises; another restores.
    let double_click = |x: i32, y: i32| {
        for _ in 0..2 {
            mouse(x, y, MOUSEEVENTF_LEFTDOWN);
            wait(40);
            mouse(x, y, MOUSEEVENTF_LEFTUP);
            wait(60);
        }
    };
    let (x, y) = caption();
    ensure_ours!(x, y);
    double_click(x, y);
    wait(900);
    let zoomed = unsafe { IsZoomed(hwnd) }.as_bool();
    strip("maximized");
    report(&mut lines, "double click maximises", zoomed, String::new());
    let (x, y) = caption();
    ensure_ours!(x, y);
    double_click(x, y);
    wait(900);
    let restored = window_rect();
    report(
        &mut lines,
        "double click restores",
        !unsafe { IsZoomed(hwnd) }.as_bool() && restored == moved,
        format!("{restored:?}"),
    );

    // 4. Maximize maximises, then (its glyph now Restore) restores.
    for (want, name) in [(true, "Maximize maximises"), (false, "Maximize restores")] {
        let (_, area) = buttons()[1];
        let (x, y) = centre(&area);
        ensure_ours!(x, y);
        move_to(x, y);
        wait(250);
        mouse(x, y, MOUSEEVENTF_LEFTDOWN);
        wait(60);
        mouse(x, y, MOUSEEVENTF_LEFTUP);
        wait(900);
        report(
            &mut lines,
            name,
            unsafe { IsZoomed(hwnd) }.as_bool() == want,
            String::new(),
        );
    }

    // 5. The top edge resizes.
    let before = window_rect();
    let (x, y) = ((before.left + before.right) / 2, before.top + 1);
    ensure_ours!(x, y);
    move_to(x, y);
    wait(200);
    mouse(x, y, MOUSEEVENTF_LEFTDOWN);
    for step in 1..=8 {
        wait(30);
        move_to(x, y - 5 * step);
    }
    wait(60);
    mouse(x, y - 40, MOUSEEVENTF_LEFTUP);
    wait(500);
    let taller = window_rect();
    report(
        &mut lines,
        "top edge resizes",
        (before.top - taller.top - 40).abs() <= 2 && taller.bottom == before.bottom,
        format!(
            "top {} -> {}, bottom {} -> {}",
            before.top, taller.top, before.bottom, taller.bottom
        ),
    );

    // 6. Minimize minimises (shown again without the keyboard after).
    let (_, area) = buttons()[0];
    let (x, y) = centre(&area);
    ensure_ours!(x, y);
    move_to(x, y);
    wait(250);
    mouse(x, y, MOUSEEVENTF_LEFTDOWN);
    wait(60);
    mouse(x, y, MOUSEEVENTF_LEFTUP);
    wait(900);
    report(
        &mut lines,
        "Minimize minimises",
        unsafe { IsIconic(hwnd) }.as_bool(),
        String::new(),
    );
    let _ = unsafe { ShowWindowAsync(hwnd, SW_SHOWNOACTIVATE) };
    wait(900);

    // 7. Close asks Queqiao to close the window (it hides).
    let (_, area) = buttons()[2];
    let (x, y) = centre(&area);
    ensure_ours!(x, y);
    move_to(x, y);
    wait(250);
    mouse(x, y, MOUSEEVENTF_LEFTDOWN);
    wait(60);
    mouse(x, y, MOUSEEVENTF_LEFTUP);
    wait(900);
    report(
        &mut lines,
        "Close closes",
        closed.load(std::sync::atomic::Ordering::Relaxed),
        String::new(),
    );

    // The pointer and the window in front as they were.
    move_to(home.x, home.y);
    wait(100);
    if !previous.is_invalid() {
        let _ = unsafe { SetForegroundWindow(previous) };
    }
    lines
}

/// A picture of `area` of the screen as it shows now (what is on top there), as a bitmap file.
fn save_screen(path: &Path, area: &RECT) -> std::io::Result<()> {
    use windows::Win32::Graphics::Gdi::{CAPTUREBLT, CreateDIBSection, GdiFlush, ROP_CODE};
    let (width, height) = (area.right - area.left, area.bottom - area.top);
    if width <= 0 || height <= 0 {
        return Err(std::io::Error::other("nothing to picture"));
    }
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let length = (width * height * 4) as usize;
    let mut pixels = Vec::with_capacity(length);
    unsafe {
        let screen = GetDC(None);
        let memory = CreateCompatibleDC(Some(screen));
        let mut bits: *mut c_void = std::ptr::null_mut();
        if let Ok(bitmap) =
            CreateDIBSection(Some(memory), &info, DIB_RGB_COLORS, &mut bits, None, 0)
        {
            if !bits.is_null() {
                let old = SelectObject(memory, bitmap.into());
                let _ = BitBlt(
                    memory,
                    0,
                    0,
                    width,
                    height,
                    Some(screen),
                    area.left,
                    area.top,
                    ROP_CODE(SRCCOPY.0 | CAPTUREBLT.0),
                );
                let _ = GdiFlush();
                pixels.extend_from_slice(std::slice::from_raw_parts(bits.cast::<u8>(), length));
                SelectObject(memory, old);
            }
            let _ = DeleteObject(bitmap.into());
        }
        let _ = DeleteDC(memory);
        let _ = ReleaseDC(None, screen);
    }
    if pixels.len() != length {
        return Err(std::io::Error::other("no picture of the screen"));
    }
    crate::forms::write_bmp(path, width, height, &pixels)
}

impl Drop for MainWindow {
    fn drop(&mut self) {
        let _ = unsafe { DestroyWindow(self.hwnd) };
        STATE.with_borrow_mut(|state| {
            if let Some(state) = state.take() {
                let f = state.fonts;
                for font in [
                    f.app,
                    f.title,
                    f.section,
                    f.body,
                    f.body_bold,
                    f.small,
                    f.big,
                    f.glyph,
                    f.name,
                    f.route,
                    f.small_glyph,
                    f.caption_glyph,
                ] {
                    let _ = unsafe { DeleteObject(font.into()) };
                }
                let _ = unsafe { DestroyIcon(state.icon) };
            }
        });
    }
}

/// `count` owner-drawn rows in `list` (their data is in State), `selected` chosen.
fn refill(list: HWND, count: usize, selected: Option<usize>) {
    unsafe {
        SendMessageW(list, LB_RESETCONTENT, None, None);
        for index in 0..count {
            SendMessageW(list, LB_ADDSTRING, None, Some(LPARAM(index as isize)));
        }
        if let Some(index) = selected {
            SendMessageW(list, LB_SETCURSEL, Some(WPARAM(index)), None);
        }
    }
}

pub(crate) fn px(value: i32, scale: f64) -> i32 {
    (f64::from(value) * scale).round() as i32
}

pub(crate) fn font(size: i32, weight: i32, face: PCWSTR, scale: f64) -> HFONT {
    unsafe {
        CreateFontW(
            -px(size, scale),
            0,
            0,
            0,
            weight,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            CLEARTYPE_QUALITY,
            FF_DONTCARE.0 as u32,
            face,
        )
    }
}

pub(crate) fn rect(x: i32, y: i32, width: i32, height: i32, scale: f64) -> RECT {
    RECT {
        left: px(x, scale),
        top: px(y, scale),
        right: px(x + width, scale),
        bottom: px(y + height, scale),
    }
}

fn rect_of(place: [i32; 4], scale: f64) -> RECT {
    rect(place[0], place[1], place[2], place[3], scale)
}

fn inside(place: [i32; 4], x: i32, y: i32) -> bool {
    (place[0]..place[0] + place[2]).contains(&x) && (place[1]..place[1] + place[3]).contains(&y)
}

pub(crate) fn fill(dc: HDC, area: &RECT, color: u32) {
    unsafe {
        let brush = CreateSolidBrush(COLORREF(color));
        FillRect(dc, area, brush);
        let _ = DeleteObject(brush.into());
    }
}

/// A rounded rectangle (or a circle, with `round` as large as it) filled with `color`.
pub(crate) fn rounded(dc: HDC, area: &RECT, round: i32, color: u32) {
    unsafe {
        let brush = CreateSolidBrush(COLORREF(color));
        let old_brush = SelectObject(dc, brush.into());
        let old_pen = SelectObject(dc, GetStockObject(NULL_PEN));
        let _ = RoundRect(
            dc,
            area.left,
            area.top,
            area.right + 1,
            area.bottom + 1,
            round,
            round,
        );
        SelectObject(dc, old_pen);
        SelectObject(dc, old_brush);
        let _ = DeleteObject(brush.into());
    }
}

/// A rounded rectangle with a 1-pixel border.
pub(crate) fn outlined(dc: HDC, area: &RECT, round: i32, color: u32, border: u32) {
    rounded(dc, area, round, border);
    let inner = RECT {
        left: area.left + 1,
        top: area.top + 1,
        right: area.right - 1,
        bottom: area.bottom - 1,
    };
    rounded(dc, &inner, (round - 2).max(0), color);
}

fn dot(dc: HDC, area: &RECT, color: u32, ring: u32) {
    unsafe {
        let brush = CreateSolidBrush(COLORREF(color));
        let old_brush = SelectObject(dc, brush.into());
        let pen = CreatePen(PS_SOLID, 2, COLORREF(ring));
        let old_pen = SelectObject(dc, pen.into());
        let _ = Ellipse(dc, area.left, area.top, area.right, area.bottom);
        SelectObject(dc, old_pen);
        SelectObject(dc, old_brush);
        let _ = DeleteObject(pen.into());
        let _ = DeleteObject(brush.into());
    }
}

pub(crate) fn text(dc: HDC, value: &str, area: RECT, font: HFONT, color: u32, flags: u32) {
    // DrawTextW reads the text even when told it is 0 long: an empty Vec's dangling pointer crashes it.
    if value.is_empty() {
        return;
    }
    let mut value: Vec<u16> = value.encode_utf16().collect();
    let mut area = area;
    unsafe {
        let old = SelectObject(dc, font.into());
        SetBkMode(dc, TRANSPARENT);
        SetTextColor(dc, COLORREF(color));
        DrawTextW(
            dc,
            &mut value,
            &mut area,
            windows::Win32::Graphics::Gdi::DRAW_TEXT_FORMAT(flags | DT_NOPREFIX.0),
        );
        SelectObject(dc, old);
    }
}

/// How wide `value` is in `font`, in pixels.
pub(crate) fn text_width(dc: HDC, value: &str, font: HFONT) -> i32 {
    // DrawTextW reads the text even when told it is 0 long: an empty Vec's dangling pointer crashes it.
    if value.is_empty() {
        return 0;
    }
    let mut value: Vec<u16> = value.encode_utf16().collect();
    let mut area = RECT::default();
    unsafe {
        let old = SelectObject(dc, font.into());
        DrawTextW(
            dc,
            &mut value,
            &mut area,
            windows::Win32::Graphics::Gdi::DRAW_TEXT_FORMAT(
                DT_CALCRECT_FLAG | DT_SINGLELINE.0 | DT_NOPREFIX.0,
            ),
        );
        SelectObject(dc, old);
    }
    area.right - area.left
}

/// How tall `value` is in `font`, wrapped to `width` pixels.
pub(crate) fn wrapped_height(dc: HDC, value: &str, font: HFONT, width: i32) -> i32 {
    if value.is_empty() {
        return 0;
    }
    let mut value: Vec<u16> = value.encode_utf16().collect();
    let mut area = RECT {
        right: width,
        ..RECT::default()
    };
    unsafe {
        let old = SelectObject(dc, font.into());
        DrawTextW(
            dc,
            &mut value,
            &mut area,
            windows::Win32::Graphics::Gdi::DRAW_TEXT_FORMAT(
                DT_CALCRECT_FLAG | DT_WORDBREAK.0 | DT_LEFT.0 | DT_NOPREFIX.0,
            ),
        );
        SelectObject(dc, old);
    }
    area.bottom - area.top
}

const DT_CALCRECT_FLAG: u32 = 0x400;
pub(crate) const LINE: u32 = DT_LEFT.0 | DT_SINGLELINE.0 | DT_VCENTER.0 | DT_END_ELLIPSIS.0;
pub(crate) const CENTRED: u32 = DT_CENTER.0 | DT_SINGLELINE.0 | DT_VCENTER.0 | DT_END_ELLIPSIS.0;

/// The chosen device, from the state.
fn chosen(state: &State) -> Option<&MainDevice> {
    state.devices.get(state.selected?)
}

/// Under the heading while a device of the account controls the chosen one (the user, 2026-11-26): the banner, its
/// Disconnect, and how far it moves the page's parts below it down.
fn banner() -> [i32; 4] {
    [LEFT, PAINTING + 14, content(), 46]
}

fn banner_end() -> [i32; 4] {
    [LEFT + content() - 114, PAINTING + 23, 102, 28]
}
const BANNER_SPACE: i32 = 58;
/// A pale blue band, its words in the accent blue (0x00BBGGRR).
const BANNER_BACK: u32 = 0x00FE_F2EA;
const BANNER_EDGE: u32 = 0x00F6_DCC6;
/// Segoe MDL2 Assets' screen.
const GLYPH_CONTROLLED: &str = "\u{E7F4}";

/// The chosen device, when another device controls it.
fn controlled(state: &State) -> Option<&MainDevice> {
    if state.account == AccountState::LoggedOut {
        return None;
    }
    chosen(state).filter(|device| !device.controlled_by.is_empty())
}

fn below_banner(state: &State) -> i32 {
    if controlled(state).is_some() {
        BANNER_SPACE
    } else {
        0
    }
}

/// The window has no title bar of Windows' (the user's design: the painting reaches the top, as the sidebar does):
/// the top CAPTION of it is dragged as the caption is, where nothing else is, with the window's own buttons at its
/// right, each CAPTION_BUTTON wide.
const CAPTION: i32 = 32;
const CAPTION_BUTTON: i32 = 46;

/// The tools and the recent connections: lower while the banner shows.
fn actions(state: &State) -> [i32; 4] {
    [
        actions_base()[0],
        actions_base()[1] + below_banner(state),
        actions_base()[2],
        actions_base()[3],
    ]
}

fn recent_y(state: &State) -> i32 {
    RECENT_Y + below_banner(state)
}

/// The "being controlled" banner: a screen, the label, a divider, the sentence, Disconnect on the right.
fn paint_banner(dc: HDC, state: &State) {
    if controlled(state).is_none() {
        return;
    }
    let s = state.scale;
    let f = &state.fonts;
    let band = rect_of(banner(), s);
    outlined(dc, &band, px(10, s), BANNER_BACK, BANNER_EDGE);
    let (label, words) = crate::model::controlled_banner();
    text(
        dc,
        GLYPH_CONTROLLED,
        rect(LEFT + 16, banner()[1], 22, banner()[3], s),
        f.glyph,
        ACCENT,
        LINE,
    );
    let label_left = px(LEFT + 46, s);
    let label_right = label_left + text_width(dc, label, f.body_bold);
    text(
        dc,
        label,
        RECT {
            left: label_left,
            right: label_right,
            ..band
        },
        f.body_bold,
        ACCENT,
        LINE,
    );
    fill(
        dc,
        &RECT {
            left: label_right + px(12, s),
            top: band.top + px(14, s),
            right: label_right + px(12, s) + px(1, s).max(1),
            bottom: band.bottom - px(14, s),
        },
        BANNER_EDGE,
    );
    let end = rect_of(banner_end(), s);
    // The sentence on one line where it fits (Chinese), else two, centred in the band.
    let (left, right) = (label_right + px(26, s), end.left - px(10, s));
    let height = wrapped_height(dc, words, f.small, right - left).min(band.bottom - band.top);
    let top = band.top + ((band.bottom - band.top) - height) / 2;
    text(
        dc,
        words,
        RECT {
            left,
            top,
            right,
            bottom: top + height,
        },
        f.small,
        ACCENT,
        DT_LEFT.0 | DT_WORDBREAK.0 | DT_END_ELLIPSIS.0,
    );
    outlined(dc, &end, px(6, s), WHITE, BANNER_EDGE);
    text(dc, tr("Disconnect"), end, f.small, TEXT_COLOR, CENTRED);
}

/// The gold button on the painting: where it is and what it does (None: no button).
fn go_button(state: &State) -> Option<([i32; 4], u16, &'static str)> {
    if state.account == AccountState::LoggedOut {
        return Some((GO_BUTTON, ID_ACCOUNT, tr("Log in")));
    }
    let device = chosen(state)?;
    if device.this_pc {
        return None;
    }
    Some(if device.online {
        (GO_BUTTON, ID_CONNECT, tr("Connect"))
    } else {
        (GO_BUTTON, ID_WAKE, tr("Wake up"))
    })
}

/// The tools under the painting, a card each: where, what, glyph, label, and whether they can be used now.
fn action_cells(state: &State) -> [([i32; 4], u16, &'static str, &'static str, bool); 4] {
    let (online, other) =
        chosen(state).map_or((false, false), |device| (device.online, !device.this_pc));
    let row = actions(state);
    let width = (row[2] - TOOL_GAP * 3) / 4;
    let cell = |index: i32| [row[0] + index * (width + TOOL_GAP), row[1], width, row[3]];
    [
        (
            cell(0),
            ID_FILES,
            GLYPH_FILES,
            tr("Send files"),
            other && online,
        ),
        (
            cell(1),
            ID_TERMINAL,
            GLYPH_TERMINAL,
            tr("Command line"),
            other && online,
        ),
        (
            cell(2),
            ID_WATCH,
            GLYPH_WATCH,
            tr("Viewing mode"),
            other && online,
        ),
        (cell(3), ID_MORE, GLYPH_MORE, tr("More"), other),
    ]
}

fn paint(hwnd: HWND, dc: HDC, state: &State) {
    paint_contents(hwnd, dc, state);
    paint_window_buttons(hwnd, dc, state);
}

/// The window's own buttons at its top right (the window has no title bar of Windows'): over the painting white
/// glyphs, a white veil under the mouse; over a white page dark ones and a grey veil; Close red under the mouse.
fn paint_window_buttons(hwnd: HWND, dc: HDC, state: &State) {
    let on_painting = state.page == Page::Devices;
    let glyph_color = if on_painting { WHITE } else { TEXT_COLOR };
    let maximized = unsafe { IsZoomed(hwnd) }.as_bool();
    for (button, area) in window_buttons(hwnd, state.scale) {
        let pressed = state.window_pressed == Some(button);
        let lit = pressed || state.window_hover == Some(button);
        let mut color = glyph_color;
        if lit {
            match button {
                WindowButton::Close => {
                    fill(dc, &area, if pressed { CLOSE_PRESSED } else { CLOSE_RED });
                    color = WHITE;
                }
                _ if on_painting => veil(dc, &area, WHITE, if pressed { 0x50 } else { 0x30 }),
                _ => veil(dc, &area, TEXT_COLOR, if pressed { 0x22 } else { 0x12 }),
            }
        }
        let glyph = match button {
            WindowButton::Minimize => "\u{E921}",
            WindowButton::Maximize if maximized => "\u{E923}",
            WindowButton::Maximize => "\u{E922}",
            WindowButton::Close => "\u{E8BB}",
        };
        text(dc, glyph, area, state.fonts.caption_glyph, color, CENTRED);
    }
}

/// `color` laid over `area` at `alpha` (of 255), what is under it showing through.
fn veil(dc: HDC, area: &RECT, color: u32, alpha: u8) {
    use windows::Win32::Graphics::Gdi::{AC_SRC_OVER, AlphaBlend, BLENDFUNCTION, SetPixel};
    unsafe {
        let one = CreateCompatibleDC(Some(dc));
        let bitmap = CreateCompatibleBitmap(dc, 1, 1);
        let old = SelectObject(one, bitmap.into());
        SetPixel(one, 0, 0, COLORREF(color));
        let _ = AlphaBlend(
            dc,
            area.left,
            area.top,
            area.right - area.left,
            area.bottom - area.top,
            one,
            0,
            0,
            1,
            1,
            BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: alpha,
                AlphaFormat: 0,
            },
        );
        SelectObject(one, old);
        let _ = DeleteObject(bitmap.into());
        let _ = DeleteDC(one);
    }
}

/// The window's buttons and where they are (pixels, client coordinates).
fn window_buttons(hwnd: HWND, s: f64) -> [(WindowButton, RECT); 3] {
    let mut client = RECT::default();
    let _ = unsafe { GetClientRect(hwnd, &mut client) };
    let (width, height) = (px(CAPTION_BUTTON, s), px(CAPTION, s));
    let place = |from_right: i32| RECT {
        left: client.right - from_right * width,
        top: 0,
        right: client.right - (from_right - 1) * width,
        bottom: height,
    };
    [
        (WindowButton::Minimize, place(3)),
        (WindowButton::Maximize, place(2)),
        (WindowButton::Close, place(1)),
    ]
}

/// The window's button at `point` (pixels, client coordinates).
fn window_button_at(hwnd: HWND, s: f64, point: POINT) -> Option<WindowButton> {
    window_buttons(hwnd, s)
        .into_iter()
        .find(|(_, area)| {
            point.x >= area.left
                && point.x < area.right
                && point.y >= area.top
                && point.y < area.bottom
        })
        .map(|(button, _)| button)
}

fn invalidate_window_buttons(hwnd: HWND) {
    let mut client = RECT::default();
    let _ = unsafe { GetClientRect(hwnd, &mut client) };
    let s = STATE.with_borrow(|state| state.as_ref().map_or(1.0, |state| state.scale));
    let strip = RECT {
        left: client.right - px(CAPTION_BUTTON * 3, s),
        top: 0,
        right: client.right,
        bottom: px(CAPTION, s),
    };
    let _ = unsafe { InvalidateRect(Some(hwnd), Some(&strip), false) };
}

/// A window button clicked: Windows minimises, maximises (or restores) and closes the window as from its menu.
fn window_button_clicked(hwnd: HWND, button: WindowButton) {
    let command = match button {
        WindowButton::Minimize => SC_MINIMIZE,
        WindowButton::Maximize if unsafe { IsZoomed(hwnd) }.as_bool() => SC_RESTORE,
        WindowButton::Maximize => SC_MAXIMIZE,
        WindowButton::Close => SC_CLOSE,
    };
    let _ = unsafe {
        PostMessageW(
            Some(hwnd),
            WM_SYSCOMMAND,
            WPARAM(command as usize),
            LPARAM(0),
        )
    };
}

/// The window's outer size at its first size (its least) at `dpi`: Windows' frame on three sides, the client area
/// reaching to its top.
fn outer_size(hwnd: HWND, dpi: u32) -> Option<(i32, i32)> {
    let scale = f64::from(dpi) / 96.0;
    let mut frame = RECT {
        left: 0,
        top: 0,
        right: px(WIDTH, scale),
        bottom: px(HEIGHT, scale),
    };
    let style = WINDOW_STYLE(unsafe { GetWindowLongW(hwnd, GWL_STYLE) } as u32);
    let ex_style = WINDOW_EX_STYLE(unsafe { GetWindowLongW(hwnd, GWL_EXSTYLE) } as u32);
    unsafe { AdjustWindowRectExForDpi(&mut frame, style, false, ex_style, dpi) }.ok()?;
    Some((frame.right - frame.left, frame.bottom))
}

/// The sidebar and the page shown.
fn paint_contents(hwnd: HWND, dc: HDC, state: &State) {
    let s = state.scale;
    let mut area = RECT::default();
    let _ = unsafe { GetClientRect(hwnd, &mut area) };
    fill(dc, &area, PAGE_COLOR);
    fill(dc, &rect(0, 0, SIDEBAR, height(), s), SIDE_BG);
    paint_sidebar(dc, state);
    match state.page {
        Page::Devices => paint_device_page(dc, state, &area),
        Page::Settings => {
            text(
                dc,
                Page::Settings.title(),
                rect(LEFT, 20, content(), 40, s),
                state.fonts.title,
                TEXT_COLOR,
                LINE,
            );
            paint_settings(dc, state);
        }
        page => {
            text(
                dc,
                page.title(),
                rect(LEFT, 24, content(), 40, s),
                state.fonts.title,
                TEXT_COLOR,
                LINE,
            );
            text(
                dc,
                page.subtitle(&state.settings),
                rect(LEFT, 64, content(), 22, s),
                state.fonts.small,
                SECONDARY,
                LINE,
            );
            paint_page(dc, state);
        }
    }
}

/// The sidebar: the magpie and the name, the devices, the pages, the account.
fn paint_sidebar(dc: HDC, state: &State) {
    let s = state.scale;
    let f = &state.fonts;
    rounded(dc, &rect(16, 22, 40, 40, s), px(12, s), BADGE);
    unsafe {
        let _ = DrawIconEx(
            dc,
            px(21, s),
            px(27, s),
            state.icon,
            px(30, s),
            px(30, s),
            0,
            None,
            DI_NORMAL,
        );
    }
    text(
        dc,
        tr("Queqiao"),
        rect(66, 24, SIDEBAR - 76, 36, s),
        f.app,
        WHITE,
        LINE,
    );
    // The devices: a label (a click shows the chosen device's page), the list below it.
    text(
        dc,
        tr("My devices"),
        rect(22, DEVICES_LABEL_Y, SIDEBAR - 70, 20, s),
        f.body,
        SIDE_MUTED,
        LINE,
    );
    if !state.devices.is_empty() {
        text(
            dc,
            &state.devices.len().to_string(),
            rect(SIDEBAR - 60, DEVICES_LABEL_Y, 38, 20, s),
            f.body,
            SIDE_MUTED,
            DT_RIGHT.0 | DT_SINGLELINE.0 | DT_VCENTER.0,
        );
    } else {
        let note = if state.account == AccountState::LoggedOut {
            tr("Log in to see your devices.")
        } else {
            tr("No other devices yet.")
        };
        text(
            dc,
            note,
            rect(22, DEVICE_LIST[1] + 6, SIDEBAR - 44, 40, s),
            f.small,
            SIDE_TEXT,
            DT_LEFT.0 | DT_WORDBREAK.0,
        );
    }
    fill(dc, &rect(18, nav_top() - 12, SIDEBAR - 36, 1, s), SIDE_LINE);
    // The other pages.
    for (index, page) in Page::ALL.iter().enumerate().skip(1) {
        let y = nav_top() + (index as i32 - 1) * NAV_STEP;
        if *page == state.page {
            rounded(
                dc,
                &rect(10, y, SIDEBAR - 20, NAV_HEIGHT, s),
                px(8, s),
                SIDE_SELECTED,
            );
            rounded(dc, &rect(10, y + 9, 3, NAV_HEIGHT - 18, s), px(3, s), GOLD);
        }
        let color = if *page == state.page {
            WHITE
        } else {
            SIDE_TEXT
        };
        text(
            dc,
            glyph(*page),
            rect(26, y, 24, NAV_HEIGHT, s),
            f.glyph,
            color,
            LINE,
        );
        text(
            dc,
            page.title(),
            rect(58, y, SIDEBAR - 76, NAV_HEIGHT, s),
            f.body,
            color,
            LINE,
        );
    }
    // The account.
    let [ax, ay, aw, _] = account_area();
    fill(dc, &rect(ax + 6, ay - 8, aw - 12, 1, s), SIDE_LINE);
    let initial = state
        .user
        .chars()
        .next()
        .map(|c| c.to_uppercase().to_string())
        .unwrap_or_default();
    let avatar = rect(ax + 6, ay + 10, 36, 36, s);
    rounded(
        dc,
        &avatar,
        px(36, s),
        if state.user.is_empty() {
            SIDE_CHIP
        } else {
            GOLD
        },
    );
    text(
        dc,
        if initial.is_empty() {
            "\u{E77B}"
        } else {
            &initial
        },
        avatar,
        if initial.is_empty() {
            f.glyph
        } else {
            f.body_bold
        },
        if initial.is_empty() {
            SIDE_TEXT
        } else {
            ON_GOLD
        },
        DT_CENTER.0 | DT_SINGLELINE.0 | DT_VCENTER.0,
    );
    let (status, color, link) = match state.account {
        AccountState::Online => (tr("Online"), ONLINE, tr("Log out")),
        AccountState::Offline => (tr("Cannot reach the server"), OFFLINE, tr("Log out")),
        AccountState::LoggedOut => (tr("Not logged in"), OFFLINE, tr("Log in")),
    };
    let name = if state.user.is_empty() {
        tr("Queqiao")
    } else {
        &state.user
    };
    text(
        dc,
        name,
        rect(ax + 52, ay + 4, aw - 56, 20, s),
        f.body_bold,
        WHITE,
        LINE,
    );
    rounded(dc, &rect(ax + 52, ay + 29, 8, 8, s), px(8, s), color);
    text(
        dc,
        status,
        rect(ax + 64, ay + 24, aw - 68, 18, s),
        f.small,
        SIDE_TEXT,
        LINE,
    );
    text(
        dc,
        link,
        rect(ax + 52, ay + 41, aw - 56, 16, s),
        f.small,
        GOLD,
        LINE,
    );
}

/// The Devices page: the painting with the chosen device on it (its state, name, line and gold button), the tools as
/// cards under it, the latest connections to it from this PC.
fn paint_device_page(dc: HDC, state: &State, client: &RECT) {
    let s = state.scale;
    let f = &state.fonts;
    let painting = RECT {
        left: px(SIDEBAR, s),
        top: 0,
        right: client.right,
        bottom: px(PAINTING, s),
    };
    fill(
        dc,
        &RECT {
            top: painting.bottom,
            bottom: client.bottom,
            ..painting
        },
        PAPER,
    );
    paint_painting(dc, &painting);
    // On the painting: a status pill, the name, a line (where a connection goes, or what can be done), the button.
    // Logged out, and with no devices, the page's name instead of a device's.
    let device = chosen(state);
    let logged_out = state.account == AccountState::LoggedOut;
    let (pill, name, line) = match device {
        _ if logged_out => (
            Some((tr("Not logged in"), PILL_OFF)),
            tr("Devices").to_string(),
            tr("Log in to see your devices.").to_string(),
        ),
        None => (
            None,
            tr("Devices").to_string(),
            tr("No devices yet: log in to this account on another PC, and it appears here.")
                .to_string(),
        ),
        Some(device) => {
            let here = state
                .devices
                .iter()
                .find(|other| other.this_pc)
                .map(|this| this.name.as_str());
            let line = match here {
                _ if device.this_pc => {
                    tr("This PC: your other devices can control it.").to_string()
                }
                Some(here) if device.online => format!("{here}  →  {}", device.name),
                _ if device.online => tr("Online: you can connect now.").to_string(),
                _ => tr("Offline: a device of yours on its network can wake it.").to_string(),
            };
            let pill = if device.this_pc {
                (tr("This PC"), PILL_SELF)
            } else if device.online {
                (tr("Online"), PILL_ON)
            } else {
                (tr("Offline"), PILL_OFF)
            };
            (Some(pill), device.name.clone(), line)
        }
    };
    if let Some((label, (back, front))) = pill {
        let pill_width = text_width(dc, label, f.small) + px(32, s);
        let pill = RECT {
            left: px(LEFT, s),
            top: px(PILL_Y, s),
            right: px(LEFT, s) + pill_width,
            bottom: px(PILL_Y + 24, s),
        };
        rounded(dc, &pill, pill.bottom - pill.top, back);
        let marker = RECT {
            left: pill.left + px(11, s),
            top: pill.top + px(8, s),
            right: pill.left + px(19, s),
            bottom: pill.top + px(16, s),
        };
        rounded(dc, &marker, px(8, s), front);
        text(
            dc,
            label,
            RECT {
                left: pill.left + px(23, s),
                ..pill
            },
            f.small,
            front,
            LINE,
        );
    }
    text(
        dc,
        &name,
        rect(LEFT, NAME_Y, NAME_WIDTH.min(content()), 50, s),
        f.name,
        WHITE,
        LINE,
    );
    // Two lines at most (a longer sentence is cut).
    text(
        dc,
        &line,
        rect(LEFT, LINE_Y + 2, LINE_WIDTH.min(content()), 40, s),
        f.route,
        ON_PAINTING_MUTED,
        DT_LEFT.0 | DT_WORDBREAK.0 | DT_END_ELLIPSIS.0,
    );
    paint_go_button(dc, state);
    let Some(device) = device.filter(|_| !logged_out) else {
        return;
    };

    paint_banner(dc, state);

    // The tools: a card each.
    for (place, _, glyph, label, enabled) in action_cells(state) {
        let card = rect_of(place, s);
        rounded(
            dc,
            &RECT {
                top: card.top + px(2, s),
                bottom: card.bottom + px(2, s),
                ..card
            },
            px(12, s),
            CARD_SHADOW,
        );
        outlined(dc, &card, px(12, s), WHITE, CARD_EDGE);
        let label_width = text_width(dc, label, f.body) + px(30, s);
        let start = card.left + ((card.right - card.left) - label_width).max(0) / 2;
        text(
            dc,
            glyph,
            RECT {
                left: start,
                right: start + px(22, s),
                ..card
            },
            f.glyph,
            if enabled { ICON_INK } else { DISABLED },
            LINE,
        );
        text(
            dc,
            label,
            RECT {
                left: start + px(30, s),
                right: card.right - px(6, s),
                ..card
            },
            f.body,
            if enabled { TEXT_COLOR } else { DISABLED },
            LINE,
        );
    }

    // The latest connections to it from this PC: a card each.
    let recent_top = recent_y(state);
    text(
        dc,
        tr("Recent connections"),
        rect(LEFT, recent_top, content(), 24, s),
        f.section,
        TEXT_COLOR,
        LINE,
    );
    let recent: Vec<&ConnectionRow> = state
        .connections
        .iter()
        .filter(|row| row.device_id == device.id)
        // Three rows at the first size; more as the window grows taller.
        .take(RECENT_ROWS + (grown().1 / RECENT_ROW).max(0) as usize)
        .collect();
    if recent.is_empty() {
        let none = if device.this_pc {
            tr("Sessions from this PC to your other devices are listed on their pages.")
        } else {
            tr("No connections from this PC yet.")
        };
        text(
            dc,
            none,
            rect(LEFT, recent_top + 30, content(), 22, s),
            f.small,
            SECONDARY,
            LINE,
        );
    }
    for (index, row) in recent.into_iter().enumerate() {
        let y = recent_top + 32 + index as i32 * RECENT_ROW;
        let height = RECENT_ROW - 6;
        outlined(
            dc,
            &rect(LEFT, y, content(), height, s),
            px(10, s),
            WHITE,
            CARD_EDGE,
        );
        text(
            dc,
            GLYPH_RECENT,
            rect(LEFT + 14, y, 20, height, s),
            f.glyph,
            ICON_INK,
            LINE,
        );
        text(
            dc,
            &device.name,
            rect(LEFT + 44, y, content() / 2 - 140, height, s),
            f.body,
            TEXT_COLOR,
            LINE,
        );
        text(
            dc,
            &row.when,
            rect(LEFT + content() / 2 - 90, y, 180, height, s),
            f.body,
            SECONDARY,
            CENTRED,
        );
        text(
            dc,
            &row.length,
            rect(LEFT + content() - 156, y, 140, height, s),
            f.body,
            SECONDARY,
            DT_RIGHT.0 | DT_SINGLELINE.0 | DT_VCENTER.0 | DT_END_ELLIPSIS.0,
        );
    }
}

thread_local! {
    /// The painting as last made (its size in pixels, BGRA rows): made again only when the window's size changes.
    static PAINTED: RefCell<Option<(i32, i32, Vec<u8>)>> = const { RefCell::new(None) };
}

/// The painting (main_art.rs) filling `area`; night blue if it cannot be made.
fn paint_painting(dc: HDC, area: &RECT) {
    let (width, height) = (area.right - area.left, area.bottom - area.top);
    if width <= 0 || height <= 0 {
        return;
    }
    PAINTED.with_borrow_mut(|painted| {
        if painted
            .as_ref()
            .is_none_or(|(w, h, _)| (*w, *h) != (width, height))
        {
            *painted = crate::main_art::painting(width as u32, height as u32).map(|picture| {
                // tiny-skia's RGBA (opaque) as the BGRA GDI takes.
                let mut pixels = picture.take();
                for pixel in pixels.as_chunks_mut::<4>().0 {
                    pixel.swap(0, 2);
                }
                (width, height, pixels)
            });
        }
        let Some((width, height, pixels)) = painted.as_ref() else {
            fill(dc, area, SIDE_BG);
            return;
        };
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: *width,
                biHeight: -*height,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        unsafe {
            SetDIBitsToDevice(
                dc,
                area.left,
                area.top,
                *width as u32,
                *height as u32,
                0,
                0,
                0,
                *height as u32,
                pixels.as_ptr().cast(),
                &info,
                DIB_RGB_COLORS,
            )
        };
    });
}

/// The gold button of the Devices page (Connect, Wake up, or Log in): a pill on the painting.
fn paint_go_button(dc: HDC, state: &State) {
    let s = state.scale;
    if let Some((place, _, label)) = go_button(state) {
        let area = rect_of(place, s);
        rounded(dc, &area, area.bottom - area.top, GOLD);
        text(dc, label, area, state.fonts.section, ON_GOLD, CENTRED);
    }
}

/// The Help, Transfers and Settings pages' own drawing (their controls draw themselves).
fn paint_page(dc: HDC, state: &State) {
    let s = state.scale;
    let f = &state.fonts;
    match state.page {
        Page::Help => {
            text(
                dc,
                tr("Let someone help this PC"),
                rect(LEFT, 98, content(), 24, s),
                f.section,
                TEXT_COLOR,
                LINE,
            );
            outlined(
                dc,
                &rect(LEFT, 128, content(), 132, s),
                px(12, s),
                CARD,
                DIVIDER,
            );
            let half = content() / 2;
            match &state.help {
                Some((help_id, code)) => {
                    text(
                        dc,
                        tr("Help ID"),
                        rect(LEFT + 20, 138, 260, 18, s),
                        f.small,
                        SECONDARY,
                        LINE,
                    );
                    text(
                        dc,
                        help_id,
                        rect(LEFT + 20, 156, 280, 44, s),
                        f.big,
                        TEXT_COLOR,
                        LINE,
                    );
                    text(
                        dc,
                        tr("Code"),
                        rect(LEFT + half + 6, 138, 260, 18, s),
                        f.small,
                        SECONDARY,
                        LINE,
                    );
                    text(
                        dc,
                        &queqiao_core::invitation::halved_code(code),
                        rect(LEFT + half + 6, 156, 280, 44, s),
                        f.big,
                        ACCENT,
                        LINE,
                    );
                }
                None => text(
                    dc,
                    tr(
                        "Copy the invitation and send it to someone you trust. The code changes after use. Select Stop to close the invitation.",
                    ),
                    rect(LEFT + 20, 148, content() - 40, 56, s),
                    f.body,
                    SECONDARY,
                    DT_LEFT.0 | DT_WORDBREAK.0,
                ),
            }
            text(
                dc,
                tr("Help someone"),
                rect(LEFT, 290, content(), 24, s),
                f.section,
                TEXT_COLOR,
                LINE,
            );
            outlined(
                dc,
                &rect(LEFT, 320, content(), 120, s),
                px(12, s),
                CARD,
                DIVIDER,
            );
            text(
                dc,
                tr("Help ID"),
                rect(LEFT + 20, 332, 200, 18, s),
                f.small,
                SECONDARY,
                LINE,
            );
            text(
                dc,
                tr("Code"),
                rect(LEFT + half - 66, 332, 200, 18, s),
                f.small,
                SECONDARY,
                LINE,
            );
            text(
                dc,
                tr(
                    "Paste their invitation into either field. Check the ID and code, then select Connect.",
                ),
                rect(LEFT + 20, 400, content() - 40, 36, s),
                f.small,
                SECONDARY,
                DT_LEFT.0 | DT_WORDBREAK.0,
            );
        }
        Page::Devices | Page::Transfers | Page::Settings => {}
    }
}

/// A row of the sidebar's device list: its online dot, its name, "This PC" for this one; the chosen one lit.
fn draw_device(item: &DRAWITEMSTRUCT, state: &State) {
    let s = state.scale;
    let dc = item.hDC;
    let area = item.rcItem;
    fill(dc, &area, SIDE_BG);
    let Some(device) = state.devices.get(item.itemID as usize) else {
        return;
    };
    let f = &state.fonts;
    let lit = item.itemState.0 & ODS_SELECTED != 0 && state.page == Page::Devices;
    let picked = item.itemState.0 & ODS_SELECTED != 0;
    let row = RECT {
        left: area.left,
        top: area.top + px(2, s),
        right: area.right,
        bottom: area.bottom - px(2, s),
    };
    if picked {
        rounded(
            dc,
            &row,
            px(8, s),
            if lit { SIDE_SELECTED } else { SIDE_CHIP },
        );
        if lit {
            rounded(
                dc,
                &RECT {
                    left: row.left,
                    top: row.top + px(8, s),
                    right: row.left + px(3, s),
                    bottom: row.bottom - px(8, s),
                },
                px(3, s),
                GOLD,
            );
        }
    }
    let (x, y) = (area.left, area.top);
    let marker = RECT {
        left: x + px(14, s),
        top: y + px(14, s),
        right: x + px(22, s),
        bottom: y + px(22, s),
    };
    dot(
        dc,
        &marker,
        if device.online || device.this_pc {
            ONLINE
        } else {
            OFFLINE
        },
        if picked {
            if lit { SIDE_SELECTED } else { SIDE_CHIP }
        } else {
            SIDE_BG
        },
    );
    let mut name_right = area.right - px(10, s);
    if device.this_pc {
        let label = tr("This PC");
        let chip_width = text_width(dc, label, f.small) + px(14, s);
        let chip = RECT {
            left: area.right - px(8, s) - chip_width,
            top: y + px(9, s),
            right: area.right - px(8, s),
            bottom: y + px(27, s),
        };
        rounded(
            dc,
            &chip,
            px(18, s),
            if picked { SIDE_BG } else { SIDE_CHIP },
        );
        text(dc, label, chip, f.small, SIDE_TEXT, CENTRED);
        name_right = chip.left - px(6, s);
    }
    if !device.controlled_by.is_empty() {
        // Being controlled: a screen and the one device controlling it.
        let chip = RECT {
            left: name_right - px(32, s),
            top: y + px(9, s),
            right: name_right,
            bottom: y + px(27, s),
        };
        rounded(
            dc,
            &chip,
            px(8, s),
            if picked { SIDE_BG } else { SIDE_CHIP },
        );
        text(
            dc,
            GLYPH_CONTROLLED,
            RECT {
                right: chip.left + px(19, s),
                ..chip
            },
            f.small_glyph,
            GOLD,
            CENTRED,
        );
        text(
            dc,
            "1",
            RECT {
                left: chip.left + px(16, s),
                ..chip
            },
            f.small,
            SIDE_TEXT,
            CENTRED,
        );
        name_right = chip.left - px(6, s);
    }
    text(
        dc,
        &device.name,
        RECT {
            left: x + px(32, s),
            top: area.top,
            right: name_right,
            bottom: area.bottom,
        },
        f.body,
        if picked { WHITE } else { SIDE_TEXT },
        LINE,
    );
}

fn draw_transfer(item: &DRAWITEMSTRUCT, state: &State) {
    let s = state.scale;
    let dc = item.hDC;
    let area = item.rcItem;
    fill(dc, &area, PAGE_COLOR);
    let Some(row) = state.transfers.get(item.itemID as usize) else {
        return;
    };
    let f = &state.fonts;
    let (x, y) = (area.left, area.top);
    let icon = RECT {
        left: x + px(12, s),
        top: y + px(10, s),
        right: x + px(44, s),
        bottom: y + px(42, s),
    };
    rounded(dc, &icon, px(8, s), CARD);
    let glyph = if row.received {
        GLYPH_RECEIVED
    } else {
        GLYPH_SENT
    };
    text(
        dc,
        glyph,
        icon,
        f.glyph,
        ACCENT,
        DT_CENTER.0 | DT_SINGLELINE.0 | DT_VCENTER.0,
    );
    let name = RECT {
        left: x + px(58, s),
        top: y + px(7, s),
        right: area.right - px(12, s),
        bottom: y + px(28, s),
    };
    text(dc, &row.name, name, f.body, TEXT_COLOR, LINE);
    let second = RECT {
        top: y + px(28, s),
        bottom: y + px(46, s),
        ..name
    };
    text(dc, &row.detail, second, f.small, SECONDARY, LINE);
    fill(
        dc,
        &RECT {
            left: x + px(58, s),
            top: area.bottom - 1,
            right: area.right,
            bottom: area.bottom,
        },
        DIVIDER,
    );
}

/// What a click at (x, y) (96-DPI units) does, if anything (the hand cursor shows over the same places).
fn hit(state: &State, x: i32, y: i32) -> Option<u16> {
    if x < SIDEBAR {
        if (DEVICES_LABEL_Y..DEVICES_LABEL_Y + 20).contains(&y) && !state.devices.is_empty() {
            return Some(ID_NAV);
        }
        for index in 1..4 {
            let top = nav_top() + (index - 1) * NAV_STEP;
            if (top..top + NAV_HEIGHT).contains(&y) {
                return Some(ID_NAV + index as u16);
            }
        }
        if inside(account_area(), x, y) {
            return Some(ID_ACCOUNT);
        }
        return None;
    }
    if state.page == Page::Settings {
        return settings_hit(state, x, y).map(|(id, _)| id);
    }
    if state.page != Page::Devices {
        return None;
    }
    if controlled(state).is_some() && inside(banner_end(), x, y) {
        return Some(ID_END_CONTROL);
    }
    if let Some((place, command, _)) = go_button(state)
        && inside(place, x, y)
    {
        return Some(command);
    }
    if state.account != AccountState::LoggedOut && chosen(state).is_some() {
        for (place, command, _, _, enabled) in action_cells(state) {
            if enabled && inside(place, x, y) {
                return Some(command);
            }
        }
    }
    None
}

/// The mouse position in 96-DPI units.
fn scaled_point(lparam: LPARAM, scale: f64) -> (i32, i32) {
    let (x, y) = (
        (lparam.0 & 0xFFFF) as i16 as i32,
        ((lparam.0 >> 16) & 0xFFFF) as i16 as i32,
    );
    ((f64::from(x) / scale) as i32, (f64::from(y) / scale) as i32)
}

/// The window's new size: the page follows, the anchored controls move or grow, the settings' scroll stays in range.
fn relayout(hwnd: HWND) {
    let mut area = RECT::default();
    let _ = unsafe { GetClientRect(hwnd, &mut area) };
    if area.right <= 0 || area.bottom <= 0 {
        // Minimised: nothing to lay out.
        return;
    }
    STATE.with_borrow_mut(|state| {
        let Some(state) = state.as_mut() else {
            return;
        };
        let s = state.scale;
        let width = (f64::from(area.right) / s).floor() as i32;
        let height = (f64::from(area.bottom) / s).floor() as i32;
        SIZE.set((width.max(WIDTH), height.max(HEIGHT)));
        let (dx, dy) = grown();
        for (control, [x, y, w, h], grow) in &state.anchored {
            let x = x + (grow.right * dx as f32).round() as i32;
            let y = y + if grow.down { dy } else { 0 };
            let w = w + (grow.wide * dx as f32).round() as i32;
            let h = h + if grow.tall { dy } else { 0 };
            let _ = unsafe { MoveWindow(*control, px(x, s), px(y, s), px(w, s), px(h, s), true) };
        }
        state.scroll = state.scroll.min(max_scroll(state));
    });
    let _ = unsafe { InvalidateRect(Some(hwnd), None, false) };
}

extern "system" fn main_proc(hwnd: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let push = |command: u16| crate::forms::push_action(hwnd, command);
    match message {
        WM_SIZE => {
            relayout(hwnd);
            LRESULT(0)
        }
        // Never smaller than the first size (its layout's least).
        WM_GETMINMAXINFO => {
            let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96);
            if let Some((x, y)) = outer_size(hwnd, dpi) {
                let info = unsafe { &mut *(lparam.0 as *mut MINMAXINFO) };
                info.ptMinTrackSize = POINT { x, y };
            }
            LRESULT(0)
        }
        // Windows' frame without its top: the window's top is the sidebar's and the painting's.
        WM_NCCALCSIZE => crate::title_bar::frame_without_top(hwnd, wparam, lparam),
        // The top edge resizes; the maximise button is Windows' own (Windows 11's snap layouts show over it); the rest
        // of the top strip, where nothing is clicked, is the caption (dragged, maximised with a double click, the
        // window menu with a right click).
        WM_NCHITTEST => {
            let found = unsafe { DefWindowProcW(hwnd, message, wparam, lparam) };
            if found.0 as u32 != HTCLIENT {
                return found;
            }
            let mut point = POINT {
                x: (lparam.0 & 0xFFFF) as i16 as i32,
                y: ((lparam.0 >> 16) & 0xFFFF) as i16 as i32,
            };
            let _ = unsafe { windows::Win32::Graphics::Gdi::ScreenToClient(hwnd, &mut point) };
            if let Some(edge) = crate::title_bar::top_edge(hwnd, point) {
                return LRESULT(edge as isize);
            }
            let code = STATE.with_borrow(|state| {
                let state = state.as_ref()?;
                let s = state.scale;
                Some(match window_button_at(hwnd, s, point) {
                    Some(WindowButton::Maximize) => HTMAXBUTTON,
                    Some(_) => HTCLIENT,
                    None if point.y < px(CAPTION, s)
                        && hit(
                            state,
                            (f64::from(point.x) / s) as i32,
                            (f64::from(point.y) / s) as i32,
                        )
                        .is_none() =>
                    {
                        HTCAPTION
                    }
                    None => HTCLIENT,
                })
            });
            LRESULT(code.unwrap_or(HTCLIENT) as isize)
        }
        // The window's buttons: lighter (Close red) under the mouse, pressed down, acting when let go over them.
        WM_MOUSEMOVE => {
            let point = POINT {
                x: (lparam.0 & 0xFFFF) as i16 as i32,
                y: ((lparam.0 >> 16) & 0xFFFF) as i16 as i32,
            };
            let track = STATE.with_borrow_mut(|state| {
                let state = state.as_mut()?;
                let over = window_button_at(hwnd, state.scale, point);
                let changed = std::mem::replace(&mut state.window_hover, over) != over;
                let track = over.is_some() && !std::mem::replace(&mut state.tracking, true);
                Some((changed, track))
            });
            if let Some((changed, track)) = track {
                if track {
                    let mut leave = TRACKMOUSEEVENT {
                        cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    let _ = unsafe { TrackMouseEvent(&mut leave) };
                }
                if changed {
                    invalidate_window_buttons(hwnd);
                }
            }
            LRESULT(0)
        }
        // The mouse left the inside, or the frame (Maximize): it may be over another of the buttons, since the one
        // (Maximize is Windows' frame, the other two the inside) is left after the other's move came. The button
        // under it is taken from where it is now, watched on.
        crate::title_bar::WM_MOUSELEAVE | crate::title_bar::WM_NCMOUSELEAVE => {
            let mut cursor = POINT::default();
            let _ = unsafe { GetCursorPos(&mut cursor) };
            let mut point = cursor;
            let _ = unsafe { windows::Win32::Graphics::Gdi::ScreenToClient(hwnd, &mut point) };
            let on_top = unsafe { GetAncestor(WindowFromPoint(cursor), GA_ROOT) } == hwnd;
            let found = STATE.with_borrow_mut(|state| {
                let state = state.as_mut()?;
                let over = window_button_at(hwnd, state.scale, point).filter(|_| on_top);
                state.tracking = over.is_some_and(|over| over != WindowButton::Maximize);
                Some((
                    std::mem::replace(&mut state.window_hover, over) != over,
                    over,
                ))
            });
            if let Some((changed, over)) = found {
                if let Some(over) = over {
                    let mut leave = TRACKMOUSEEVENT {
                        cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: if over == WindowButton::Maximize {
                            TME_LEAVE | TME_NONCLIENT
                        } else {
                            TME_LEAVE
                        },
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    let _ = unsafe { TrackMouseEvent(&mut leave) };
                }
                if changed {
                    invalidate_window_buttons(hwnd);
                }
            }
            LRESULT(0)
        }
        WM_NCMOUSEMOVE => {
            let over = (wparam.0 as u32 == HTMAXBUTTON).then_some(WindowButton::Maximize);
            let changed = STATE.with_borrow_mut(|state| {
                let state = state.as_mut()?;
                state.tracking = false;
                Some(std::mem::replace(&mut state.window_hover, over) != over)
            });
            let mut leave = TRACKMOUSEEVENT {
                cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE | TME_NONCLIENT,
                hwndTrack: hwnd,
                dwHoverTime: 0,
            };
            let _ = unsafe { TrackMouseEvent(&mut leave) };
            if changed == Some(true) {
                invalidate_window_buttons(hwnd);
            }
            unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
        }
        WM_NCLBUTTONDOWN | WM_NCLBUTTONDBLCLK if wparam.0 as u32 == HTMAXBUTTON => {
            STATE.with_borrow_mut(|state| {
                if let Some(state) = state.as_mut() {
                    state.window_pressed = Some(WindowButton::Maximize);
                }
            });
            invalidate_window_buttons(hwnd);
            LRESULT(0)
        }
        WM_NCLBUTTONUP if wparam.0 as u32 == HTMAXBUTTON => {
            let pressed = STATE.with_borrow_mut(|state| state.as_mut()?.window_pressed.take());
            invalidate_window_buttons(hwnd);
            if pressed == Some(WindowButton::Maximize) {
                window_button_clicked(hwnd, WindowButton::Maximize);
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let point = POINT {
                x: (lparam.0 & 0xFFFF) as i16 as i32,
                y: ((lparam.0 >> 16) & 0xFFFF) as i16 as i32,
            };
            let pressed = STATE.with_borrow_mut(|state| {
                let state = state.as_mut()?;
                let pressed = window_button_at(hwnd, state.scale, point)?;
                state.window_pressed = Some(pressed);
                Some(pressed)
            });
            if pressed.is_some() {
                unsafe { SetCapture(hwnd) };
                invalidate_window_buttons(hwnd);
            }
            LRESULT(0)
        }
        WM_CAPTURECHANGED => {
            let pressed = STATE.with_borrow_mut(|state| {
                let state = state.as_mut()?;
                // A press of the maximise button is not held by capture (Windows' own button).
                (state.window_pressed != Some(WindowButton::Maximize))
                    .then(|| state.window_pressed.take())
                    .flatten()
            });
            if pressed.is_some() {
                invalidate_window_buttons(hwnd);
            }
            LRESULT(0)
        }
        WM_PAINT => {
            let mut paint_info = PAINTSTRUCT::default();
            let dc = unsafe { BeginPaint(hwnd, &mut paint_info) };
            let mut area = RECT::default();
            let _ = unsafe { GetClientRect(hwnd, &mut area) };
            // Drawn off screen first, then copied: no flicker.
            let memory = unsafe { CreateCompatibleDC(Some(dc)) };
            let bitmap = unsafe { CreateCompatibleBitmap(dc, area.right, area.bottom) };
            let old = unsafe { SelectObject(memory, bitmap.into()) };
            STATE.with(|state| {
                if let Ok(state) = state.try_borrow()
                    && let Some(state) = state.as_ref()
                {
                    paint(hwnd, memory, state);
                }
            });
            unsafe {
                let _ = BitBlt(
                    dc,
                    0,
                    0,
                    area.right,
                    area.bottom,
                    Some(memory),
                    0,
                    0,
                    SRCCOPY,
                );
                SelectObject(memory, old);
                let _ = DeleteObject(bitmap.into());
                let _ = DeleteDC(memory);
                let _ = EndPaint(hwnd, &paint_info);
            }
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_LBUTTONUP => {
            // A press of a window button's: it acts when let go over it.
            let point = POINT {
                x: (lparam.0 & 0xFFFF) as i16 as i32,
                y: ((lparam.0 >> 16) & 0xFFFF) as i16 as i32,
            };
            let released = STATE.with_borrow_mut(|state| {
                let state = state.as_mut()?;
                let pressed = state.window_pressed.take()?;
                Some(
                    (window_button_at(hwnd, state.scale, point) == Some(pressed))
                        .then_some(pressed),
                )
            });
            if let Some(released) = released {
                if unsafe { GetCapture() } == hwnd {
                    let _ = unsafe { ReleaseCapture() };
                }
                invalidate_window_buttons(hwnd);
                if let Some(button) = released {
                    window_button_clicked(hwnd, button);
                }
                return LRESULT(0);
            }
            let command = STATE.with_borrow(|state| {
                let state = state.as_ref()?;
                let (x, y) = scaled_point(lparam, state.scale);
                hit(state, x, y)
            });
            match command {
                // A card's choice: its menu, then the option chosen.
                Some(command) if (ID_CHOICE..ID_CHOICE + 32).contains(&command) => {
                    // TrackPopupMenu runs its own message loop. A hover or capture-change
                    // message can mutate STATE before it returns. Only take owned data in.
                    let choice = STATE.with_borrow(|state| {
                        let state = state.as_ref()?;
                        let (x, y) = scaled_point(lparam, state.scale);
                        let (_, place) = settings_hit(state, x, y)?;
                        let index = usize::from(command - ID_CHOICE);
                        let row = crate::settings::rows(state.tab, &state.settings)
                            .into_iter()
                            .nth(index)?;
                        let Control::Choice { options, .. } = row.control else {
                            return None;
                        };
                        let corner = POINT {
                            x: px(place[0], state.scale),
                            y: px(place[1] + place[3] + 2, state.scale),
                        };
                        Some((options, corner))
                    });
                    if let Some((options, corner)) = choice
                        && let Some(chosen) = choose_from(hwnd, &options, corner)
                    {
                        push(chosen);
                    }
                }
                Some(command) => push(command),
                None => {}
            }
            LRESULT(0)
        }
        // The Settings page's cards scroll.
        WM_MOUSEWHEEL => {
            let delta = i32::from(((wparam.0 >> 16) & 0xFFFF) as u16 as i16);
            let scrolled = STATE.with_borrow_mut(|state| {
                let state = state.as_mut()?;
                if state.page != Page::Settings {
                    return None;
                }
                let most = max_scroll(state);
                let scroll = (state.scroll - delta * 56 / 120).clamp(0, most);
                (scroll != state.scroll).then(|| state.scroll = scroll)
            });
            if scrolled.is_some() {
                let _ = unsafe { InvalidateRect(Some(hwnd), None, false) };
            }
            LRESULT(0)
        }
        WM_SETCURSOR => {
            // The hand over what can be clicked.
            let mut point = POINT::default();
            unsafe {
                let _ = GetCursorPos(&mut point);
                let _ = windows::Win32::Graphics::Gdi::ScreenToClient(hwnd, &mut point);
            }
            let clickable = STATE.with_borrow(|state| {
                state.as_ref().is_some_and(|state| {
                    let (x, y) = (
                        (f64::from(point.x) / state.scale) as i32,
                        (f64::from(point.y) / state.scale) as i32,
                    );
                    hit(state, x, y).is_some()
                })
            });
            if wparam.0 == hwnd.0 as usize && clickable {
                unsafe { SetCursor(LoadCursorW(None, IDC_HAND).ok()) };
                return LRESULT(1);
            }
            unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
        }
        WM_MEASUREITEM => {
            let item = unsafe { &mut *(lparam.0 as *mut MEASUREITEMSTRUCT) };
            let scale = STATE.with_borrow(|state| state.as_ref().map_or(1.0, |state| state.scale));
            let row = if item.CtlID == u32::from(ID_TRANSFERS) {
                TRANSFER_ROW
            } else {
                DEVICE_ROW
            };
            item.itemHeight = px(row, scale) as u32;
            LRESULT(1)
        }
        WM_DRAWITEM => {
            let item = unsafe { &*(lparam.0 as *const DRAWITEMSTRUCT) };
            STATE.with(|state| {
                if let Ok(state) = state.try_borrow()
                    && let Some(state) = state.as_ref()
                {
                    if item.CtlID == u32::from(ID_DEVICES) {
                        draw_device(item, state);
                    } else if item.CtlID == u32::from(ID_TRANSFERS) {
                        draw_transfer(item, state);
                    }
                }
            });
            LRESULT(1)
        }
        WM_COMMAND => {
            let id = (wparam.0 & 0xFFFF) as u16;
            let code = ((wparam.0 >> 16) & 0xFFFF) as u16;
            match (id, code) {
                (ID_DEVICES, LBN_SELCHANGE) => push(ID_SELECT),
                (ID_DEVICES, LBN_DBLCLK) => push(ID_CONNECT),
                (ID_HELP_ID | ID_HELP_CODE, EN_CHANGE) => push(id),
                (ID_DEVICES | ID_TRANSFERS | ID_HELP_ID | ID_HELP_CODE, _) => {}
                // Enter: the page's default action.
                (1, _) => {
                    let page = STATE.with_borrow(|state| state.as_ref().map(|state| state.page));
                    match page {
                        Some(Page::Devices) => push(ID_CONNECT),
                        Some(Page::Help) => push(ID_HELP_GO),
                        _ => {}
                    }
                }
                (2, _) => push(ID_CLOSE),
                (id, BN_CLICKED) if id != 0 => push(id),
                _ => {}
            }
            LRESULT(0)
        }
        WM_CTLCOLORSTATIC | WM_CTLCOLORBTN => unsafe {
            // Labels and check boxes on the page's white.
            let dc = HDC(wparam.0 as *mut c_void);
            SetBkMode(dc, TRANSPARENT);
            SetTextColor(dc, COLORREF(SECONDARY));
            LRESULT(brush(PAGE_COLOR).0 as isize)
        },
        WM_CTLCOLORLISTBOX => {
            // The device list on the sidebar's blue, the transfers on the page's white.
            let list = HWND(lparam.0 as *mut c_void);
            let id = unsafe { GetDlgCtrlID(list) };
            let color = if id == i32::from(ID_DEVICES) {
                SIDE_BG
            } else {
                PAGE_COLOR
            };
            LRESULT(brush(color).0 as isize)
        }
        WM_CLOSE => {
            push(ID_CLOSE);
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, message, wparam, lparam) },
    }
}

/// A brush of the page's white or the sidebar's blue, made once each (they live as long as the program).
fn brush(color: u32) -> HBRUSH {
    use std::sync::OnceLock;
    static PAGE: OnceLock<usize> = OnceLock::new();
    static SIDE: OnceLock<usize> = OnceLock::new();
    let slot = if color == SIDE_BG { &SIDE } else { &PAGE };
    HBRUSH(
        *slot.get_or_init(|| unsafe { CreateSolidBrush(COLORREF(color)) }.0 as usize)
            as *mut c_void,
    )
}

// The Settings page (96-DPI units): the tabs under the title, then the cards, scrolled between CARDS_TOP and
// cards_bottom().
const TABS_Y: i32 = 66;
const TAB_GAP: i32 = 30;
const CARDS_TOP: i32 = 112;
fn cards_bottom() -> i32 {
    height() - 12
}
const CARD_GAP: i32 = 10;
/// A tab (+ its index).
const ID_TAB: u16 = 340;
/// A card's choice (+ the card's index): its menu opens.
const ID_CHOICE: u16 = 350;
const SWITCH_ON: u32 = ACCENT;
const SWITCH_OFF: u32 = 0x00C9_BBB6;
const BUTTON_BORDER: u32 = 0x00DA_CFCB;
const KEY_CHIP: (u32, u32) = (0x00FB_EDE8, ACCENT);

/// One card on the page: its row, its place (as scrolled), and what a click on each of its controls sends.
struct Card {
    row: Row,
    top: i32,
    height: i32,
    hits: Vec<([i32; 4], u16)>,
}

/// Each tab's place along the tab line: (tab, x, width).
fn tab_places(state: &State) -> Vec<(Tab, i32, i32)> {
    let dc = unsafe { GetDC(None) };
    let mut x = LEFT;
    let places = Tab::ALL
        .iter()
        .map(|tab| {
            let width = unscaled(
                text_width(dc, tab.title(), state.fonts.section),
                state.scale,
            );
            let place = (*tab, x, width);
            x += width + TAB_GAP;
            place
        })
        .collect();
    unsafe { ReleaseDC(None, dc) };
    places
}

/// A width measured on the screen, in 96-DPI units.
fn unscaled(width: i32, scale: f64) -> i32 {
    (f64::from(width) / scale).ceil() as i32
}

/// The cards of the chosen tab, placed as scrolled.
fn cards(state: &State) -> Vec<Card> {
    let rows = crate::settings::rows(state.tab, &state.settings);
    let dc = unsafe { GetDC(None) };
    let right = LEFT + content() - 18;
    let mut y = CARDS_TOP - state.scroll;
    let mut cards = Vec::new();
    for (index, row) in rows.into_iter().enumerate() {
        if index > 0 && !row.sub {
            y += CARD_GAP;
        }
        let height = if row.detail.is_empty() { 52 } else { 68 };
        let middle = y + height / 2;
        let mut hits = Vec::new();
        match &row.control {
            // The switch and its "On" / "Off".
            Control::Switch { id, .. } => hits.push(([right - 80, middle - 13, 80, 26], *id)),
            Control::Choice { .. } => {
                hits.push((
                    [right - 200, middle - 16, 200, 32],
                    ID_CHOICE + index as u16,
                ));
            }
            Control::Buttons(buttons) => {
                let mut x = right;
                for (id, label) in buttons.iter().rev() {
                    let width = unscaled(text_width(dc, label, state.fonts.body), state.scale) + 32;
                    x -= width;
                    hits.push(([x, middle - 16, width, 32], *id));
                    x -= 10;
                }
            }
            Control::Keys { id, .. } => hits.push(([right - 30, middle - 15, 30, 30], *id)),
            // macOS's permissions only (that tab is not on Windows): "Open..." while not allowed.
            Control::Permission { open, .. } => {
                if let Some(id) = open {
                    let width =
                        unscaled(text_width(dc, tr("Open..."), state.fonts.body), state.scale) + 32;
                    hits.push(([right - width, middle - 16, width, 32], *id));
                }
            }
        }
        cards.push(Card {
            row,
            top: y,
            height,
            hits,
        });
        y += height;
    }
    unsafe { ReleaseDC(None, dc) };
    cards
}

/// How far the cards can be scrolled.
fn max_scroll(state: &State) -> i32 {
    let cards = cards(state);
    let bottom = cards
        .last()
        .map_or(0, |card| card.top + card.height + state.scroll);
    (bottom - cards_bottom() + 8).max(0)
}

/// What a click at (x, y) on the Settings page sends, and the place clicked.
fn settings_hit(state: &State, x: i32, y: i32) -> Option<(u16, [i32; 4])> {
    if (TABS_Y..TABS_Y + 36).contains(&y) {
        return tab_places(state)
            .into_iter()
            .enumerate()
            .find(|(_, (_, left, width))| (*left - 8..*left + width + 8).contains(&x))
            .map(|(index, (_, left, width))| (ID_TAB + index as u16, [left, TABS_Y, width, 36]));
    }
    if !(CARDS_TOP..cards_bottom()).contains(&y) {
        return None;
    }
    cards(state)
        .into_iter()
        .flat_map(|card| card.hits)
        .find(|(place, _)| inside(*place, x, y))
        .map(|(place, id)| (id, place))
}

fn paint_settings(dc: HDC, state: &State) {
    let s = state.scale;
    let f = &state.fonts;
    // The tabs, the chosen one dark with a short gold line under it.
    for (tab, x, width) in tab_places(state) {
        let chosen = tab == state.tab;
        text(
            dc,
            tab.title(),
            rect(x, TABS_Y, width + 4, 30, s),
            f.section,
            if chosen { TEXT_COLOR } else { SECONDARY },
            LINE,
        );
        if chosen {
            rounded(
                dc,
                &rect(x + width / 2 - 12, TABS_Y + 32, 24, 4, s),
                px(4, s),
                GOLD,
            );
        }
    }
    fill(dc, &rect(LEFT, CARDS_TOP - 6, content(), 1, s), DIVIDER);
    let cards = cards(state);
    unsafe {
        let _ = IntersectClipRect(
            dc,
            px(LEFT - 2, s),
            px(CARDS_TOP - 2, s),
            px(LEFT + content() + 2, s),
            px(cards_bottom(), s),
        );
    }
    // Each card with the ones that belong to it, as one rounded panel; a line between them.
    let mut index = 0;
    while index < cards.len() {
        let mut end = index + 1;
        while end < cards.len() && cards[end].row.sub {
            end += 1;
        }
        let top = cards[index].top;
        let bottom = cards[end - 1].top + cards[end - 1].height;
        outlined(
            dc,
            &rect(LEFT, top, content(), bottom - top, s),
            px(12, s),
            WHITE,
            DIVIDER,
        );
        for card in &cards[index..end] {
            if card.row.sub {
                fill(
                    dc,
                    &rect(LEFT + 56, card.top, content() - 74, 1, s),
                    DIVIDER,
                );
            }
            paint_card(dc, state, card);
        }
        index = end;
    }
    unsafe {
        let _ = SelectClipRgn(dc, None);
    }
    // A thin bar on the right while there is more to scroll to.
    let most = max_scroll(state);
    if most > 0 {
        let track = cards_bottom() - CARDS_TOP;
        let thumb = (track * track / (track + most)).max(24);
        let at = CARDS_TOP + (track - thumb) * state.scroll / most;
        rounded(
            dc,
            &rect(LEFT + content() + 8, at, 4, thumb, s),
            px(4, s),
            SWITCH_OFF,
        );
    }
}

fn paint_card(dc: HDC, state: &State, card: &Card) {
    let s = state.scale;
    let f = &state.fonts;
    let (top, height) = (card.top, card.height);
    let middle = top + height / 2;
    let right = LEFT + content() - 18;
    // Where the control begins: the title and its line stop before it.
    let controls_left = card
        .hits
        .iter()
        .map(|(place, _)| place[0])
        .min()
        .unwrap_or(right - 140);
    if !card.row.glyph.is_empty() {
        text(
            dc,
            card.row.glyph,
            rect(LEFT + 18, top, 24, height, s),
            f.glyph,
            TEXT_COLOR,
            DT_CENTER.0 | DT_SINGLELINE.0 | DT_VCENTER.0,
        );
    }
    let title_width = (controls_left - 16 - (LEFT + 56)).max(80);
    if card.row.detail.is_empty() {
        text(
            dc,
            &card.row.title,
            rect(LEFT + 56, top, title_width, height, s),
            f.body,
            TEXT_COLOR,
            LINE,
        );
    } else {
        text(
            dc,
            &card.row.title,
            rect(LEFT + 56, top + 13, title_width, 22, s),
            f.body,
            TEXT_COLOR,
            LINE,
        );
        text(
            dc,
            &card.row.detail,
            rect(LEFT + 56, top + 36, title_width, 20, s),
            f.small,
            SECONDARY,
            LINE,
        );
    }
    match &card.row.control {
        Control::Switch { on, .. } => {
            text(
                dc,
                if *on { tr("On") } else { tr("Off") },
                rect(right - 84, middle - 10, 32, 20, s),
                f.small,
                SECONDARY,
                DT_RIGHT.0 | DT_SINGLELINE.0 | DT_VCENTER.0,
            );
            let track = rect(right - 44, middle - 12, 44, 24, s);
            if *on {
                rounded(dc, &track, px(24, s), SWITCH_ON);
            } else {
                outlined(dc, &track, px(24, s), WHITE, SWITCH_OFF);
            }
            let knob_x = if *on { right - 22 } else { right - 40 };
            rounded(
                dc,
                &rect(knob_x, middle - 8, 16, 16, s),
                px(16, s),
                if *on { WHITE } else { SWITCH_OFF },
            );
        }
        Control::Choice { value, .. } => {
            let [x, y, width, box_height] = card.hits[0].0;
            outlined(
                dc,
                &rect(x, y, width, box_height, s),
                px(8, s),
                WHITE,
                BUTTON_BORDER,
            );
            text(
                dc,
                value,
                rect(x + 12, y, width - 40, box_height, s),
                f.body,
                TEXT_COLOR,
                LINE,
            );
            text(
                dc,
                "\u{E70D}",
                rect(x + width - 30, y, 20, box_height, s),
                f.small_glyph,
                SECONDARY,
                DT_CENTER.0 | DT_SINGLELINE.0 | DT_VCENTER.0,
            );
        }
        Control::Buttons(buttons) => {
            for ((place, _), (_, label)) in card.hits.iter().zip(buttons.iter().rev()) {
                let [x, y, width, button_height] = *place;
                outlined(
                    dc,
                    &rect(x, y, width, button_height, s),
                    px(8, s),
                    WHITE,
                    BUTTON_BORDER,
                );
                text(
                    dc,
                    label,
                    rect(x, y, width, button_height, s),
                    f.body,
                    TEXT_COLOR,
                    DT_CENTER.0 | DT_SINGLELINE.0 | DT_VCENTER.0,
                );
            }
        }
        // macOS's permissions only (that tab is not on Windows): "Open..." while not allowed, and the signal's word in
        // its colour.
        Control::Permission { signal, open } => {
            let mut x = right;
            if let (Some(_), Some(([left, top, width, height], _))) = (open, card.hits.first()) {
                outlined(
                    dc,
                    &rect(*left, *top, *width, *height, s),
                    px(8, s),
                    WHITE,
                    BUTTON_BORDER,
                );
                text(
                    dc,
                    tr("Open..."),
                    rect(*left, *top, *width, *height, s),
                    f.body,
                    TEXT_COLOR,
                    DT_CENTER.0 | DT_SINGLELINE.0 | DT_VCENTER.0,
                );
                x = left - 12;
            }
            let color = match signal {
                Signal::Allowed => ONLINE,
                Signal::Missing => CLOSE_RED,
                Signal::Optional => 0x0008_66A8,
                Signal::Unknown | Signal::ManualCheck => SECONDARY,
            };
            text(
                dc,
                signal.word(),
                rect(x - 110, middle - 12, 110, 24, s),
                f.body,
                color,
                DT_RIGHT.0 | DT_SINGLELINE.0 | DT_VCENTER.0,
            );
        }
        Control::Keys { keys, .. } => {
            text(
                dc,
                "\u{E70F}",
                rect(right - 30, middle - 15, 30, 30, s),
                f.glyph,
                SECONDARY,
                DT_CENTER.0 | DT_SINGLELINE.0 | DT_VCENTER.0,
            );
            if keys.is_empty() {
                text(
                    dc,
                    tr("Not set"),
                    rect(right - 160, middle - 12, 120, 24, s),
                    f.small,
                    SECONDARY,
                    DT_RIGHT.0 | DT_SINGLELINE.0 | DT_VCENTER.0,
                );
            }
            let mut x = right - 38;
            for key in keys.iter().rev() {
                let width = (unscaled(text_width(dc, key, f.small), s) + 18).max(30);
                x -= width;
                rounded(
                    dc,
                    &rect(x, middle - 12, width, 24, s),
                    px(6, s),
                    KEY_CHIP.0,
                );
                text(
                    dc,
                    key,
                    rect(x, middle - 12, width, 24, s),
                    f.small,
                    KEY_CHIP.1,
                    DT_CENTER.0 | DT_SINGLELINE.0 | DT_VCENTER.0,
                );
                x -= 6;
            }
        }
    }
}

/// The menu of a card's choice, under its box: the option chosen (its id), if any.
fn choose_from(hwnd: HWND, options: &[(u16, String, bool)], mut corner: POINT) -> Option<u16> {
    unsafe {
        let menu = CreatePopupMenu().ok()?;
        for (id, label, chosen) in options {
            let label: Vec<u16> = label.encode_utf16().chain(Some(0)).collect();
            let flags = if *chosen {
                MF_STRING | MF_CHECKED
            } else {
                MF_STRING
            };
            let _ = AppendMenuW(menu, flags, usize::from(*id), PCWSTR(label.as_ptr()));
        }
        let _ = windows::Win32::Graphics::Gdi::ClientToScreen(hwnd, &mut corner);
        let chosen = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_LEFTALIGN | TPM_TOPALIGN,
            corner.x,
            corner.y,
            None,
            hwnd,
            None,
        );
        let _ = DestroyMenu(menu);
        u16::try_from(chosen.0).ok().filter(|id| *id != 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "opens the real Win32 settings dropdown in an isolated desktop"]
    fn help_choice_accepts_reentrant_window_messages() {
        use crate::tray::{MENU_HELP_ASK_ONLY, MENU_HELP_BOTH, MENU_HELP_CODE_ONLY};
        use windows::Win32::UI::Input::KeyboardAndMouse::{VIRTUAL_KEY, VK_DOWN, VK_ESCAPE, VK_RETURN};
        use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};

        // Drive only this window, once its own menu is actually waiting for input.
        unsafe extern "system" fn select(
            hwnd: HWND,
            message: u32,
            wp: WPARAM,
            lp: LPARAM,
            id: usize,
            steps: usize,
        ) -> LRESULT {
            unsafe {
                if message == WM_ENTERIDLE && wp.0 == MSGF_MENU as usize {
                    let _ = RemoveWindowSubclass(hwnd, Some(select), id);
                    SendMessageW(hwnd, crate::title_bar::WM_MOUSELEAVE, None, None);
                    let press = |key: VIRTUAL_KEY| {
                        let _ = PostMessageW(Some(hwnd), WM_KEYDOWN, WPARAM(key.0.into()), LPARAM(1));
                    };
                    if steps < 3 {
                        for _ in 0..=steps {
                            press(VK_DOWN);
                        }
                        press(VK_RETURN);
                    } else {
                        press(VK_ESCAPE);
                    }
                    return LRESULT(0);
                }
                DefSubclassProc(hwnd, message, wp, lp)
            }
        }

        let mut main = MainWindow::new().unwrap();
        main.set_page(Page::Settings);
        main.set_tab(Tab::Security);
        main.show();
        let (point, index) = STATE.with_borrow(|state| {
            let state = state.as_ref().unwrap();
            let row = crate::settings::rows(state.tab, &state.settings)
                .iter()
                .position(|row| {
                    matches!(&row.control, Control::Choice { options, .. }
                    if options.iter().any(|(id, _, _)| *id == MENU_HELP_BOTH))
                })
                .unwrap();
            let place = cards(state)
                .into_iter()
                .flat_map(|card| card.hits)
                .find(|(_, id)| *id == ID_CHOICE + row as u16)
                .unwrap()
                .0;
            let x = px(place[0] + place[2] / 2, state.scale);
            let y = px(place[1] + place[3] / 2, state.scale);
            (LPARAM(((y << 16) | x) as isize), row)
        });
        crate::forms::pump(0);
        for (steps, choice) in [
            Some(MENU_HELP_BOTH),
            Some(MENU_HELP_CODE_ONLY),
            Some(MENU_HELP_ASK_ONLY),
            None,
        ]
        .into_iter()
        .enumerate()
        {
            let hwnd = main.hwnd;
            // The nested menu loop must process a state-changing message before the selection.
            STATE.with_borrow_mut(|state| state.as_mut().unwrap().tracking = true);
            unsafe {
                assert!(SetWindowSubclass(hwnd, Some(select), 1, steps).as_bool());
                SendMessageW(hwnd, WM_LBUTTONUP, None, Some(point));
                let _ = RemoveWindowSubclass(hwnd, Some(select), 1);
            }
            assert!(
                STATE.with_borrow(|state| !state.as_ref().unwrap().tracking),
                "row {index}"
            );
            let result = match main.take() {
                Some(MainAction::Choose(command)) => Some(command),
                None => None,
                _ => panic!("unexpected menu action"),
            };
            assert_eq!(result, choice);
            crate::forms::pump(0);
        }
    }

    #[test]
    #[ignore = "replaces the Windows clipboard"]
    fn paste_invitation_into_either_help_field() {
        use crate::forms::{Form, Kind, copy_text, set_text, text_of};

        let mut main = MainWindow::new().unwrap();
        main.set_page(Page::Help);
        main.set_help(Some(("987654321".into(), "Z9Z9Z9Z9".into())));
        // Another window owns the clipboard, as when copying a friend's chat message.
        let chat = Form::create("Chat", 300, 200, Kind::Dialog).unwrap();
        let invitation = queqiao_core::invitation::text("123456789", "K7Q2M9XD");
        let forwarded = format!("请帮我看看\n{}\n谢谢", invitation.replace("\r\n", "\n"));
        for field in [main.help_id, main.help_code] {
            for text in [
                invitation.as_str(),
                &forwarded,
                "帮助 ID：123 456 789\n验证码：K7Q2-M9XD",
                "Help ID: 123 456 789\r\nCode: K7Q2-M9XD",
                "queqiao://help/123456789/k7q2m9xd",
            ] {
                assert!(copy_text(chat.hwnd, text));
                for (message, key) in [(WM_PASTE, 0), (WM_CHAR, 0x16)] {
                    set_text(main.help_id, "987");
                    set_text(main.help_code, "OLD");
                    unsafe { SendMessageW(field, message, Some(WPARAM(key)), None) };
                    assert!(main.take().is_none(), "pasting must not connect");
                    assert_eq!(text_of(main.help_id), "123456789");
                    assert_eq!(text_of(main.help_code), "K7Q2-M9XD");
                    assert!(matches!(
                        main.action_for(ID_HELP_GO),
                        Some(MainAction::HelpSomeone { help_id, code })
                            if help_id == "123456789" && code == "K7Q2M9XD"
                    ));
                }
            }
        }

        for (field, text) in [(main.help_id, "234567890"), (main.help_code, "ABCD-1234")] {
            set_text(field, "");
            assert!(copy_text(chat.hwnd, text));
            unsafe { SendMessageW(field, WM_PASTE, None, None) };
            assert!(main.take().is_none());
            assert_eq!(text_of(field), text);
        }
        assert_eq!(text_of(main.help_id), "234567890");
    }

    #[test]
    #[ignore = "replaces the clipboard on an isolated Windows test desktop"]
    fn paste_invitation_replace_then_click_connect() {
        use crate::forms::{Form, Kind, copy_text, pump_for};

        let mut main = MainWindow::new().unwrap();
        main.show();
        main.set_page(Page::Help);
        let chat = Form::create("Chat", 300, 200, Kind::Dialog).unwrap();
        let button = unsafe { GetDlgItem(Some(main.hwnd), i32::from(ID_HELP_GO)) }.unwrap();
        for (field, id, code) in [
            (main.help_id, "987654321", "GHJK4567"),
            (main.help_id, "123456789", "K7Q2M9XD"),
            (main.help_code, "234567890", "T2FG5H6R"),
        ] {
            assert!(copy_text(chat.hwnd, &queqiao_core::invitation::text(id, code)));
            unsafe {
                let _ = SetFocus(Some(field));
                SendMessageW(field, WM_CHAR, Some(WPARAM(0x16)), None);
            }
            pump_for(0, Some(main.hwnd));
            assert!(main.take().is_none(), "paste submitted an invitation");
            unsafe {
                SendMessageW(button, WM_LBUTTONDOWN, Some(WPARAM(1)), Some(LPARAM(0x000a000a)));
                SendMessageW(button, WM_LBUTTONUP, None, Some(LPARAM(0x000a000a)));
            }
            pump_for(0, Some(main.hwnd));
            assert!(matches!(
                main.take(),
                Some(MainAction::HelpSomeone { help_id, code: given })
                    if help_id == id && given == code
            ));
            pump_for(30, Some(main.hwnd));
            assert!(main.take().is_none(), "single click submitted twice");
        }
    }

    #[test]
    fn help_buttons_do_not_fall_through_to_the_tray() {
        let mut main = MainWindow::new().unwrap();
        assert!(matches!(
            main.action_for(crate::presence::ID_NEW_CODE),
            Some(MainAction::HelpNewCode)
        ));
        assert!(matches!(
            main.action_for(ID_NEW_HELP_ID),
            Some(MainAction::NewHelpId)
        ));
        assert!(matches!(
            main.action_for(crate::presence::ID_HELP_CLOSE),
            Some(MainAction::HelpClose)
        ));
    }

    /// Every command of the window has an id of its own, apart from the tray menu's (the Settings page sends those):
    /// two sharing one do what comes first in `action_for` (2026-12-07: Disconnect chose a Settings tab).
    #[test]
    fn the_windows_commands_never_share_an_id() {
        let mut ids = vec![
            ID_ACCOUNT,
            ID_DEVICES,
            ID_CONNECT,
            ID_WAKE,
            ID_WATCH,
            ID_MORE,
            ID_FILES,
            ID_TERMINAL,
            ID_SELECT,
            ID_HELP_ID,
            ID_HELP_CODE,
            ID_HELP_GO,
            ID_HELP_COPY,
            ID_NEW_HELP_ID,
            ID_TRANSFERS,
            ID_OPEN_RECEIVED,
            ID_CLEAR_TRANSFERS,
            ID_END_CONTROL,
        ];
        ids.extend(ID_NAV..ID_NAV + 4);
        ids.extend(ID_TAB..ID_TAB + Tab::ALL.len() as u16);
        ids.extend(ID_CHOICE..ID_CHOICE + 32);
        let count = ids.len();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), count, "two commands share an id");
        assert!(ids.iter().all(|&id| id >= ID_NAV && id != ID_CLOSE));
    }

    // The tray menu's ids (MENU_END .. its languages and the permissions' items) lie below the window's own.
    const _: () = assert!(crate::tray::MENU_PERMISSION + 16 < ID_NAV);
}
