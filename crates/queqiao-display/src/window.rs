//! A plain Win32 window. Messages are handled with `pump`, called from the viewer's own loop, so the
//! loop never blocks on the message queue. Mouse and keyboard input in the window is collected as
//! [`WindowEvent`]s for the viewer to send to the remote PC.

use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::Once;
use std::time::{Duration, Instant};

use std::collections::HashMap;

use crate::model::{BAR_MORE, ScreenAction, ScreenTab, WindowEvent};
use crate::panel::PanelItem;
use crate::title_bar::{self, Part, WM_MOUSELEAVE, WM_NCMOUSELEAVE};
use crate::view::{PictureScale, Placement};
use windows::Win32::Foundation::POINT;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    ClientToScreen, GetMonitorInfoW, InvalidateRect, MONITOR_DEFAULTTONEAREST, MONITORINFO,
    MonitorFromWindow, ScreenToClient,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::Ime::{
    HIMC, IACE_CHILDREN, ImmAssociateContextEx, ImmGetContext, ImmReleaseContext,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
use windows::Win32::UI::Input::{
    GetRawInputData, HRAWINPUT, MOUSE_MOVE_ABSOLUTE, RAWINPUT, RAWINPUTDEVICE,
    RAWINPUTDEVICE_FLAGS, RAWINPUTHEADER, RID_INPUT, RIDEV_REMOVE, RIM_TYPEMOUSE,
    RegisterRawInputDevices,
};
use windows::Win32::UI::Shell::{DragAcceptFiles, DragFinish, DragQueryFileW, HDROP};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, Result, w};

static REGISTER: Once = Once::new();
/// A message handled for longer than this is reported (`take_slow_messages`).
const SLOW: Duration = Duration::from_millis(50);
const CLASS: PCWSTR = w!("QueqiaoViewer");
/// The picture's child window, below the title bar (title_bar.rs).
const PICTURE_CLASS: PCWSTR = w!("QueqiaoPicture");

thread_local! {
    static EVENTS: RefCell<Vec<WindowEvent>> = const { RefCell::new(Vec::new()) };
    /// That PC's pointer shape as this window's cursor (0: the arrow), and whether that pointer is hidden.
    static REMOTE_CURSOR: std::cell::Cell<isize> = const { std::cell::Cell::new(0) };
    static POINTER_HIDDEN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// The control center's items, and which menu items are checked (one session window per thread).
    static PANEL: RefCell<Vec<PanelItem>> = const { RefCell::new(Vec::new()) };
    static CHECKS: RefCell<HashMap<u16, bool>> = RefCell::new(HashMap::new());
    /// How many times the control center's items or check marks changed (`Window::panel_changes`).
    static PANEL_CHANGES: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
    /// The mouse buttons held down on the picture (bits 0 to 4): the title bar leaves the mouse to that PC meanwhile.
    static HELD: std::cell::Cell<u8> = const { std::cell::Cell::new(0) };
    /// Told where the pointer is while the window is dragged, and where it was let go (`Window::set_move_watch`); and
    /// whether the window moved since the drag began (not resized).
    static MOVE_WATCH: RefCell<Option<MoveWatch>> = const { RefCell::new(None) };
    static MOVED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Called with the pointer's place on the screen while the window is dragged (false), and once it is let go (true).
pub type MoveWatch = Box<dyn FnMut(i32, i32, bool)>;

pub struct Window {
    hwnd: HWND,
    closed: bool,
    slow: Vec<String>,
    /// While full screen: the style and placement to go back to.
    restore: Option<(isize, WINDOWPLACEMENT)>,
    /// That PC's pointer shape, while this window's cursor takes it.
    remote_cursor: Option<crate::cursor::RemoteCursor>,
}

/// How a window starts: shown (normal size), maximized, or hidden.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Start {
    Shown,
    Maximized,
    Hidden,
}

impl Window {
    /// A window whose drawing area is `width` x `height`. It is shown without taking the keyboard focus
    /// from whatever the user is doing ([`Window::take_keyboard_from_queqiao`] takes it where that is safe).
    pub fn new(title: &str, width: i32, height: i32) -> Result<Self> {
        Self::create(title, width, height, Start::Shown, false)
    }

    /// A screen's own window (one of that PC's screens dragged off the session window's title bar): its bar has the
    /// screen's tab, and at the top right a button that puts it back into the session window instead of closing it
    /// (closing it does the same: `ScreenAction::Merge`). Not shown until `follow_pointer`.
    pub fn new_detached(title: &str, width: i32, height: i32) -> Result<Self> {
        Self::create(title, width, height, Start::Hidden, true)
    }

    /// As [`Window::new`], never shown (until [`Window::set_visible`]): a session for files or a command line only.
    pub fn new_hidden(title: &str, width: i32, height: i32) -> Result<Self> {
        Self::create(title, width, height, Start::Hidden, false)
    }

    /// As [`Window::new`], maximized from the start (made so, then shown as it is: no jump from the smaller size,
    /// and no keyboard taken); `width` x `height` when it is restored.
    pub fn new_maximized(title: &str, width: i32, height: i32) -> Result<Self> {
        Self::create(title, width, height, Start::Maximized, false)
    }

    fn create(title: &str, width: i32, height: i32, start: Start, detached: bool) -> Result<Self> {
        let instance = unsafe { GetModuleHandleW(None) }?;
        REGISTER.call_once(|| unsafe {
            let class = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(window_proc),
                hInstance: instance.into(),
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                // The session window shows Queqiao in the taskbar and Alt+Tab.
                hIcon: crate::icon::app_icon(32),
                hIconSm: crate::icon::app_icon(16),
                lpszClassName: CLASS,
                ..Default::default()
            };
            RegisterClassExW(&class);
            let picture = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(title_bar::picture_proc),
                hInstance: instance.into(),
                lpszClassName: PICTURE_CLASS,
                ..Default::default()
            };
            RegisterClassExW(&picture);
        });
        // The title bar is Queqiao's own (title_bar.rs): Windows asks for the frame while it makes the window.
        title_bar::begin(detached);
        let dpi = unsafe { windows::Win32::UI::HiDpi::GetDpiForSystem() };
        let (outer_width, outer_height) = outer_size(width, height, dpi);
        let title: Vec<u16> = title.encode_utf16().chain(Some(0)).collect();
        let style = WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN;
        let made = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                CLASS,
                PCWSTR(title.as_ptr()),
                if start == Start::Maximized {
                    style | WS_MAXIMIZE
                } else {
                    style
                },
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                outer_width,
                outer_height,
                None,
                None,
                Some(instance.into()),
                None,
            )
        };
        let hwnd = match made {
            Ok(hwnd) => hwnd,
            Err(error) => {
                title_bar::end(HWND::default());
                return Err(error);
            }
        };
        // The picture's window (the swap chain's), below the bar; the mouse passes through it to this window.
        let picture = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                PICTURE_CLASS,
                PCWSTR::null(),
                WS_CHILD | WS_VISIBLE | WS_CLIPSIBLINGS,
                0,
                0,
                width.max(1),
                height.max(1),
                Some(hwnd),
                None,
                Some(instance.into()),
                None,
            )
        };
        let picture = match picture {
            Ok(picture) => picture,
            Err(error) => {
                let _ = unsafe { DestroyWindow(hwnd) };
                title_bar::end(hwnd);
                return Err(error);
            }
        };
        title_bar::attach(hwnd, picture);
        // The frame asked for again now that the window is the bar's (Windows' caption goes).
        let _ = unsafe {
            SetWindowPos(
                hwnd,
                None,
                0,
                0,
                0,
                0,
                SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            )
        };
        title_bar::place_picture(hwnd);
        // No input method of this PC in the session window: keys go to that PC as they are, for its own input method
        // to compose (both PCs' candidate windows showed at once, 2026-11-26). The window (and any child) has no
        // input context, so while it has the keyboard only that PC's input method shows; every other window keeps
        // this PC's, so it takes over again as soon as the keyboard goes back to them.
        unsafe {
            let _ = ImmAssociateContextEx(hwnd, HIMC::default(), 0);
            let _ = ImmAssociateContextEx(hwnd, HIMC::default(), IACE_CHILDREN);
        }
        match start {
            Start::Shown => {
                let _ = unsafe { ShowWindow(hwnd, SW_SHOWNOACTIVATE) };
            }
            // SW_SHOWNA: as it is (maximized); SW_SHOWNOACTIVATE would restore it.
            Start::Maximized => {
                let _ = unsafe { ShowWindow(hwnd, SW_SHOWNA) };
            }
            Start::Hidden => {}
        }
        // Files dropped from Explorer come as WM_DROPFILES (on the picture too, which passes them on).
        unsafe {
            DragAcceptFiles(hwnd, true);
            DragAcceptFiles(picture, true);
        }
        Ok(Self {
            hwnd,
            closed: false,
            slow: Vec::new(),
            restore: None,
            remote_cursor: None,
        })
    }

    /// Adds items to the window's system menu (the title-bar menu, also on Alt+Space); choosing one gives
    /// [`WindowEvent::Menu`]. Ids must be multiples of 16 below 0xF000: Windows uses the low 4 bits itself.
    pub fn add_menu_items(&self, items: &[(u16, &str)]) {
        let menu = unsafe { GetSystemMenu(self.hwnd, false) };
        if menu.is_invalid() {
            return;
        }
        let _ = unsafe { AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null()) };
        for (id, text) in items {
            let text: Vec<u16> = text.encode_utf16().chain(Some(0)).collect();
            let _ =
                unsafe { AppendMenuW(menu, MF_STRING, usize::from(*id), PCWSTR(text.as_ptr())) };
        }
    }

    /// Adds a submenu `title` with `items` to the window's system menu (ids as for [`Window::add_menu_items`]).
    pub fn add_submenu(&self, title: &str, items: &[(u16, &str)]) {
        let menu = unsafe { GetSystemMenu(self.hwnd, false) };
        let Ok(submenu) = (unsafe { CreatePopupMenu() }) else {
            return;
        };
        if menu.is_invalid() {
            return;
        }
        for (id, text) in items {
            let text: Vec<u16> = text.encode_utf16().chain(Some(0)).collect();
            let _ =
                unsafe { AppendMenuW(submenu, MF_STRING, usize::from(*id), PCWSTR(text.as_ptr())) };
        }
        let title: Vec<u16> = title.encode_utf16().chain(Some(0)).collect();
        let _ = unsafe { AppendMenuW(menu, MF_POPUP, submenu.0 as usize, PCWSTR(title.as_ptr())) };
    }

    /// The submenu `title` made again with `items` (that PC's screens, told again when they change); `ids` are those
    /// its items may have.
    pub fn replace_submenu(&self, title: &str, items: &[(u16, &str)], _ids: std::ops::Range<u16>) {
        let menu = unsafe { GetSystemMenu(self.hwnd, false) };
        if menu.is_invalid() {
            return;
        }
        let count = unsafe { GetMenuItemCount(Some(menu)) };
        let wanted: Vec<u16> = title.encode_utf16().collect();
        for position in (0..count.max(0)).rev() {
            let mut text = [0u16; 128];
            let length =
                unsafe { GetMenuStringW(menu, position as u32, Some(&mut text), MF_BYPOSITION) };
            if usize::try_from(length).ok() == Some(wanted.len())
                && text[..wanted.len()] == wanted[..]
            {
                // Its popup menu goes with it.
                let _ = unsafe { DeleteMenu(menu, position as u32, MF_BYPOSITION) };
            }
        }
        self.add_submenu(title, items);
    }

    /// That PC's pointer shape as the cursor over the picture (None: the arrow again).
    pub fn set_remote_cursor(&mut self, cursor: Option<crate::cursor::RemoteCursor>) {
        REMOTE_CURSOR.set(
            cursor
                .as_ref()
                .map_or(0, |cursor| cursor.handle().0 as isize),
        );
        // The old one goes only after the window no longer names it.
        self.remote_cursor = cursor;
        self.refresh_cursor();
    }

    /// That PC's pointer is hidden (a game, a video): so is the cursor over the picture.
    pub fn set_pointer_hidden(&self, hidden: bool) {
        POINTER_HIDDEN.set(hidden);
        self.refresh_cursor();
    }

    /// Applies the cursor now if the pointer is over this window (otherwise the next WM_SETCURSOR does).
    fn refresh_cursor(&self) {
        let mut at = POINT::default();
        let picture = title_bar::picture(self.hwnd);
        if unsafe { GetCursorPos(&mut at) }.is_ok()
            && Some(unsafe { WindowFromPoint(at) })
                .is_some_and(|under| under == self.hwnd || Some(under) == picture)
        {
            let _ = unsafe {
                PostMessageW(
                    Some(self.hwnd),
                    WM_SETCURSOR,
                    WPARAM(self.hwnd.0 as usize),
                    LPARAM(HTCLIENT as isize),
                )
            };
        }
    }

    /// The control center's items (the bar's "Control center" button opens it): groups of choices with the ids of
    /// this window's menu items. Its check marks follow [`Window::check_menu_item`].
    pub fn set_panel(&self, items: Vec<PanelItem>) {
        PANEL.with_borrow_mut(|panel| {
            if *panel != items {
                *panel = items;
                panel_changed();
            }
        });
    }

    /// Whether the current control center offers the command.
    pub fn panel_offers(&self, id: u16) -> bool {
        PANEL.with_borrow(|items| items.iter().any(|item| item.contains_enabled_action(id)))
    }

    /// Changes the control center's items (a group filled in later, an item greyed).
    pub fn update_panel(&self, change: impl FnOnce(&mut Vec<PanelItem>)) {
        PANEL.with_borrow_mut(change);
        panel_changed();
    }

    /// How many times the control center's items or check marks changed: a screen's own window takes them again when
    /// this changes (`panel_snapshot`).
    pub fn panel_changes(&self) -> u64 {
        PANEL_CHANGES.get()
    }

    /// The control center's items and check marks as they are now (a screen's own window shows the session's).
    pub fn panel_snapshot(&self) -> (Vec<PanelItem>, HashMap<u16, bool>) {
        (
            PANEL.with_borrow(Clone::clone),
            CHECKS.with_borrow(Clone::clone),
        )
    }

    /// Tests: the control center's item `id` chosen, as the control center gives it (the window's menu command).
    pub fn choose_for_test(&self, id: u16) {
        let _ = unsafe {
            PostMessageW(
                Some(self.hwnd),
                WM_SYSCOMMAND,
                WPARAM(usize::from(id)),
                LPARAM(0),
            )
        };
    }

    /// Opens the control center under the bar's button (tests: with `groups` open beside it: a group of the column,
    /// then one inside it), or closes it.
    pub fn open_panel(&self, anchor: (i32, i32), groups: &[usize]) {
        let items = PANEL.with_borrow(Clone::clone);
        let checks = CHECKS.with_borrow(Clone::clone);
        crate::control_center::open(
            self.hwnd,
            POINT {
                x: anchor.0,
                y: anchor.1,
            },
            items,
            checks,
            groups,
        );
    }

    /// The control center is open.
    pub fn panel_open(&self) -> bool {
        crate::control_center::is_open()
    }

    /// Tests: a picture of the session window's place on the screen, the open control center on it.
    pub fn save_panel_picture(&self, path: &std::path::Path) -> std::io::Result<()> {
        crate::forms::save_screen_picture(self.hwnd, path)
    }

    /// New text for a menu item added with [`Window::add_menu_items`] (and the control center's item).
    pub fn rename_menu_item(&self, id: u16, text: &str) {
        PANEL.with_borrow_mut(|panel| crate::panel::rename(panel, id, text));
        panel_changed();
        let menu = unsafe { GetSystemMenu(self.hwnd, false) };
        let text: Vec<u16> = text.encode_utf16().chain(Some(0)).collect();
        let _ = unsafe {
            ModifyMenuW(
                menu,
                u32::from(id),
                MF_BYCOMMAND | MF_STRING,
                usize::from(id),
                PCWSTR(text.as_ptr()),
            )
        };
    }

    /// A system-wide hotkey for this window ([`WindowEvent::Hotkey`] when pressed, even with the window hidden);
    /// false if Windows refused it (another program has that key).
    pub fn register_hotkey(&self, id: i32, modifiers: u32, vk: u32) -> bool {
        unsafe {
            windows::Win32::UI::Input::KeyboardAndMouse::RegisterHotKey(
                Some(self.hwnd),
                id,
                windows::Win32::UI::Input::KeyboardAndMouse::HOT_KEY_MODIFIERS(modifiers),
                vk,
            )
        }
        .is_ok()
    }

    pub fn unregister_hotkey(&self, id: i32) {
        let _ = unsafe {
            windows::Win32::UI::Input::KeyboardAndMouse::UnregisterHotKey(Some(self.hwnd), id)
        };
    }

    /// Tests: as if the hotkey were pressed.
    pub fn press_hotkey(&self, id: i32) {
        let _ = unsafe { PostMessageW(Some(self.hwnd), WM_HOTKEY, WPARAM(id as usize), LPARAM(0)) };
    }

    /// Shown, out of the taskbar if minimized, in front with the keyboard: asked for by another viewer of this PC
    /// started for the same device (one window per device), which let this program come forward first.
    pub fn come_forward(&self) {
        unsafe {
            let _ = ShowWindow(
                self.hwnd,
                if IsIconic(self.hwnd).as_bool() {
                    SW_RESTORE
                } else {
                    SW_SHOW
                },
            );
            let _ = SetForegroundWindow(self.hwnd);
        }
    }

    /// Shown (in front) or hidden.
    pub fn set_visible(&self, visible: bool) {
        unsafe {
            let _ = ShowWindow(self.hwnd, if visible { SW_SHOW } else { SW_HIDE });
            if visible {
                let _ = SetForegroundWindow(self.hwnd);
            }
        }
    }

    /// Takes the keyboard (in front and active) when the person is still in Queqiao's own windows: they chose Connect
    /// there, and the window comes only once the connection is up, seconds later (or when the person helped accepts).
    /// Never from another program they went on to meanwhile: their keys would go to that PC. True when it is active.
    pub fn take_keyboard_from_queqiao(&self) -> bool {
        unsafe {
            let front = GetForegroundWindow();
            if !front.is_invalid() && !crate::presence::is_queqiao_window(front) {
                return false;
            }
            let _ = SetForegroundWindow(self.hwnd);
            GetForegroundWindow() == self.hwnd
        }
    }

    pub fn is_visible(&self) -> bool {
        unsafe { IsWindowVisible(self.hwnd) }.as_bool()
    }

    /// Never on Windows: the desktop keeps the window's picture (Linux: uncovered parts are lost).
    pub fn needs_repaint(&self) -> bool {
        false
    }

    /// Puts a check mark on a menu item added with [`Window::add_menu_items`], or takes it off.
    pub fn check_menu_item(&self, id: u16, checked: bool) {
        if CHECKS.with_borrow_mut(|checks| checks.insert(id, checked)) != Some(checked) {
            panel_changed();
        }
        let menu = unsafe { GetSystemMenu(self.hwnd, false) };
        let flags = MF_BYCOMMAND | if checked { MF_CHECKED } else { MF_UNCHECKED };
        let _ = unsafe { CheckMenuItem(menu, u32::from(id), flags.0) };
    }

    /// Game mouse: the pointer is hidden and held inside the window, and the mouse's movement comes as
    /// [`WindowEvent::MouseDelta`] (raw input) instead of positions. Off gives the pointer back.
    pub fn set_game_mouse(&mut self, on: bool) {
        GAME_MOUSE.set(on);
        let device = RAWINPUTDEVICE {
            usUsagePage: 1,
            usUsage: 2,
            dwFlags: if on {
                RAWINPUTDEVICE_FLAGS(0)
            } else {
                RIDEV_REMOVE
            },
            hwndTarget: if on { self.hwnd } else { HWND::default() },
        };
        let _ = unsafe { RegisterRawInputDevices(&[device], size_of::<RAWINPUTDEVICE>() as u32) };
        if on {
            clip_to_client(self.hwnd);
        } else {
            let _ = unsafe { ClipCursor(None) };
        }
    }

    /// Windows shortcuts (Win, Alt+Tab, Alt+Esc, Ctrl+Esc) go to the other PC while this window is in front.
    pub fn set_send_shortcuts(&mut self, on: bool) {
        crate::shortcuts::set(self.hwnd, on);
    }

    pub fn is_sending_shortcuts(&self) -> bool {
        crate::shortcuts::is_on()
    }

    pub fn is_game_mouse(&self) -> bool {
        GAME_MOUSE.get()
    }

    /// Above all other windows (true) or not.
    pub fn set_always_on_top(&self, on: bool) {
        let was = is_topmost(self.hwnd);
        let after = if on { HWND_TOPMOST } else { HWND_NOTOPMOST };
        let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE;
        let _ = unsafe { SetWindowPos(self.hwnd, Some(after), 0, 0, 0, 0, flags) };
        if was == on {
            return;
        }
        // Its own windows (the floating bar, the card of figures) back just above it: Windows takes them along into
        // the topmost windows or out of them, but leaves the window above them, which hid its floating bar
        // (2026-12-04, a screen's own window kept on top). The window is at the top of the topmost windows now, or
        // just out of them at the top of the others: they go to that same top (out of the topmost windows first,
        // where Windows left one there).
        for owned in owned_windows(self.hwnd) {
            let _ = unsafe {
                if on {
                    SetWindowPos(owned, Some(HWND_TOPMOST), 0, 0, 0, 0, flags)
                } else {
                    let _ = SetWindowPos(owned, Some(HWND_NOTOPMOST), 0, 0, 0, 0, flags);
                    SetWindowPos(owned, Some(HWND_TOP), 0, 0, 0, 0, flags)
                }
            };
        }
    }

    /// Whether this PC's input method has an input context in the session window (it must not: that PC's composes).
    pub fn has_input_method(&self) -> bool {
        unsafe {
            let context = ImmGetContext(self.hwnd);
            let has = !context.is_invalid();
            if has {
                let _ = ImmReleaseContext(self.hwnd, context);
            }
            has
        }
    }

    /// Maximises the window, or restores it (tests; the person uses the title bar).
    pub fn set_maximized(&self, on: bool) {
        let _ = unsafe { ShowWindow(self.hwnd, if on { SW_MAXIMIZE } else { SW_RESTORE }) };
    }

    /// Minimises the window, or restores it (tests; the person uses the title bar).
    pub fn set_minimized(&self, on: bool) {
        let _ = unsafe { ShowWindow(self.hwnd, if on { SW_MINIMIZE } else { SW_RESTORE }) };
    }

    pub fn is_full_screen(&self) -> bool {
        self.restore.is_some()
    }

    /// Whether the window is maximized (in full screen: whether it was, before).
    pub fn is_maximized(&self) -> bool {
        unsafe { IsZoomed(self.hwnd) }.as_bool()
    }

    /// The window's opacity in percent (20 to 100; 100: opaque, no longer layered).
    pub fn set_opacity(&self, percent: u8) {
        let percent = percent.clamp(20, 100);
        let layered = WS_EX_LAYERED.0 as isize;
        unsafe {
            let style = GetWindowLongPtrW(self.hwnd, GWL_EXSTYLE);
            if percent >= 100 {
                SetWindowLongPtrW(self.hwnd, GWL_EXSTYLE, style & !layered);
            } else {
                SetWindowLongPtrW(self.hwnd, GWL_EXSTYLE, style | layered);
                let alpha = (u32::from(percent) * 255 / 100) as u8;
                let _ = SetLayeredWindowAttributes(
                    self.hwnd,
                    windows::Win32::Foundation::COLORREF(0),
                    alpha,
                    LWA_ALPHA,
                );
            }
        }
    }

    /// The opacity in percent as Windows has it (100 when the window is not layered).
    pub fn opacity(&self) -> u8 {
        let mut alpha = 255u8;
        let mut flags = LAYERED_WINDOW_ATTRIBUTES_FLAGS::default();
        let layered =
            unsafe { GetWindowLongPtrW(self.hwnd, GWL_EXSTYLE) } & WS_EX_LAYERED.0 as isize != 0;
        if layered
            && unsafe {
                GetLayeredWindowAttributes(self.hwnd, None, Some(&mut alpha), Some(&mut flags))
            }
            .is_ok()
            && flags.0 & LWA_ALPHA.0 != 0
        {
            (u32::from(alpha) * 100).div_ceil(255) as u8
        } else {
            100
        }
    }

    /// How the picture fills the window (crate::view): fitted to it, or at its own size.
    pub fn picture_scale(&self) -> PictureScale {
        crate::scroll_bars::scale()
    }

    /// The picture fitted to the window, or at its own size (one of that PC's pixels to one of this screen's), with
    /// scroll bars where it is larger than the window (crate::scroll_bars). The window keeps its size.
    pub fn set_picture_scale(&self, scale: PictureScale) {
        crate::scroll_bars::set_scale(self.hwnd, scale);
    }

    /// Where a picture of `picture` pixels is drawn now: the presenter draws it so, and the pointer's moves map back
    /// through it (its area: the picture's own window, beside the scroll bars).
    pub fn placement(&self, picture: (u32, u32)) -> Placement {
        crate::scroll_bars::placement(self.hwnd, picture)
    }

    /// The window's drawing area at `width` x `height`, at most the monitor's work area (not in full screen).
    pub fn set_client_size(&self, width: u32, height: u32) {
        if self.restore.is_some() || width == 0 || height == 0 {
            return;
        }
        unsafe {
            let (mut w, mut h) = outer_size(width as i32, height as i32, self.dpi());
            let monitor = MonitorFromWindow(self.hwnd, MONITOR_DEFAULTTONEAREST);
            let mut info = MONITORINFO {
                cbSize: size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            let mut at = (0, 0);
            if GetMonitorInfoW(monitor, &mut info).as_bool() {
                let work = info.rcWork;
                w = w.min(work.right - work.left);
                h = h.min(work.bottom - work.top);
                let mut current = RECT::default();
                let _ = GetWindowRect(self.hwnd, &mut current);
                // Kept on the monitor.
                at = (
                    current.left.clamp(work.left, work.right - w),
                    current.top.clamp(work.top, work.bottom - h),
                );
            }
            let _ = SetWindowPos(
                self.hwnd,
                None,
                at.0,
                at.1,
                w,
                h,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
    }

    /// Full screen on the window's monitor (no frame), or back to the window it was. Without SWP_NOOWNERZORDER: the
    /// windows it owns (the bar, the card of figures) must move up with it; with it, a maximised window put them
    /// behind itself, where they stayed until it was minimised and restored (2026-11-26).
    pub fn set_full_screen(&mut self, on: bool) {
        if on == self.restore.is_some() {
            return;
        }
        if on {
            let style = unsafe { GetWindowLongPtrW(self.hwnd, GWL_STYLE) };
            let mut placement = WINDOWPLACEMENT {
                length: size_of::<WINDOWPLACEMENT>() as u32,
                ..Default::default()
            };
            if unsafe { GetWindowPlacement(self.hwnd, &mut placement) }.is_err() {
                return;
            }
            let Some(area) = self.monitor_rect() else {
                return;
            };
            let framed = WS_OVERLAPPEDWINDOW.0 as isize;
            // No title bar in full screen: the picture fills the screen.
            title_bar::set_shown(self.hwnd, false);
            unsafe {
                SetWindowLongPtrW(
                    self.hwnd,
                    GWL_STYLE,
                    (style & !framed) | WS_POPUP.0 as isize,
                )
            };
            let _ = unsafe {
                SetWindowPos(
                    self.hwnd,
                    Some(HWND_TOP),
                    area.left,
                    area.top,
                    area.right - area.left,
                    area.bottom - area.top,
                    // Not activated: at the session's start (full screen as it was left) another program may be in
                    // front; chosen by the person, the window is already.
                    SWP_FRAMECHANGED | SWP_NOACTIVATE,
                )
            };
            self.restore = Some((style, placement));
            crate::scroll_bars::relayout(self.hwnd);
        } else if let Some((style, placement)) = self.restore.take() {
            title_bar::set_shown(self.hwnd, true);
            unsafe { SetWindowLongPtrW(self.hwnd, GWL_STYLE, style) };
            let _ = unsafe { SetWindowPlacement(self.hwnd, &placement) };
            let _ = unsafe {
                SetWindowPos(
                    self.hwnd,
                    None,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_FRAMECHANGED,
                )
            };
            crate::scroll_bars::relayout(self.hwnd);
        }
    }

    /// The whole monitor the window is (mostly) on.
    pub fn monitor_rect(&self) -> Option<RECT> {
        let monitor = unsafe { MonitorFromWindow(self.hwnd, MONITOR_DEFAULTTONEAREST) };
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        unsafe { GetMonitorInfoW(monitor, &mut info) }
            .as_bool()
            .then_some(info.rcMonitor)
    }

    /// The refresh rate of the monitor the window is (mostly) on, in Hz (None: not known).
    pub fn refresh_hz(&self) -> Option<u32> {
        use windows::Win32::Graphics::Gdi::{
            DEVMODEW, ENUM_CURRENT_SETTINGS, ENUM_DISPLAY_SETTINGS_FLAGS, EnumDisplaySettingsExW,
            MONITORINFOEXW,
        };
        let monitor = unsafe { MonitorFromWindow(self.hwnd, MONITOR_DEFAULTTONEAREST) };
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        if !unsafe { GetMonitorInfoW(monitor, &mut info.monitorInfo) }.as_bool() {
            return None;
        }
        let mut mode = DEVMODEW {
            dmSize: size_of::<DEVMODEW>() as u16,
            ..Default::default()
        };
        unsafe {
            EnumDisplaySettingsExW(
                PCWSTR(info.szDevice.as_ptr()),
                ENUM_CURRENT_SETTINGS,
                &mut mode,
                ENUM_DISPLAY_SETTINGS_FLAGS(0),
            )
        }
        .as_bool()
        // 0 and 1 mean the hardware's default rate.
        .then_some(mode.dmDisplayFrequency)
        .filter(|hz| *hz > 1)
    }

    pub fn set_title(&self, title: &str) {
        let title: Vec<u16> = title.encode_utf16().chain(Some(0)).collect();
        let _ = unsafe { SetWindowTextW(self.hwnd, PCWSTR(title.as_ptr())) };
    }

    /// Asks a yes/no question in a message box owned by this window; No is the default button.
    pub fn confirm(&self, title: &str, text: &str) -> bool {
        let title: Vec<u16> = title.encode_utf16().chain(Some(0)).collect();
        let text: Vec<u16> = text.encode_utf16().chain(Some(0)).collect();
        let answer = unsafe {
            MessageBoxW(
                Some(self.hwnd),
                PCWSTR(text.as_ptr()),
                PCWSTR(title.as_ptr()),
                MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2,
            )
        };
        answer == IDYES
    }

    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    /// The window's handle as a number, for another thread (a screen's own window's bar sends the session window its
    /// commands: `SessionOverlay::commands_to`).
    pub fn raw_handle(&self) -> usize {
        self.hwnd.0 as usize
    }

    /// Show the connection state in the real session window until presentation begins.
    pub fn set_connecting(&self, active: bool) {
        title_bar::connecting(self.hwnd, active);
    }

    /// The picture's child window (below the title bar): the swap chain's.
    pub fn picture_hwnd(&self) -> HWND {
        title_bar::picture(self.hwnd).unwrap_or(self.hwnd)
    }

    /// What the title bar shows: the other PC's name, a tab for each of its screens (`current` is shown) and "+" to
    /// add one (`can_add`). Clicks come as [`WindowEvent::Screen`].
    pub fn set_screen_tabs(&self, name: &str, tabs: &[ScreenTab], current: usize, can_add: bool) {
        title_bar::set_tabs(self.hwnd, name, tabs, current, can_add);
    }

    /// A notice of the session's for a few seconds (None: none), shown in the title bar's free room. True: the window
    /// shows it there (else the caller puts it in the window's title).
    pub fn set_bar_notice(&self, text: Option<&str>) -> bool {
        title_bar::set_notice(self.hwnd, text);
        true
    }

    /// Tests: the title bar's tabs as shown, the one shown and whether "+" is offered.
    pub fn screen_tabs(&self) -> (Vec<ScreenTab>, usize, bool) {
        title_bar::tabs(self.hwnd)
    }

    /// Whether the screens' tabs may be dragged off the title bar (`ScreenAction::Detach`).
    pub fn set_detach(&self, on: bool) {
        title_bar::set_detach(self.hwnd, on);
    }

    /// A screen's own window is dragged over this window's title bar (or not): the bar shows where it would go back.
    pub fn set_drop_hint(&self, on: bool) {
        title_bar::set_drop_hint(self.hwnd, on);
    }

    /// Whether the point `x`, `y` on the screen is over this window's title bar (as it is shown now).
    pub fn bar_contains(&self, x: i32, y: i32) -> bool {
        title_bar::contains(self.hwnd, POINT { x, y })
    }

    /// Where the pointer is while this window is dragged by its title bar, and where it is let go.
    pub fn set_move_watch(&self, watch: Option<MoveWatch>) {
        MOVE_WATCH.with_borrow_mut(|kept| *kept = watch);
    }

    /// A screen's own window just made from a tab dragged off: shown with its tab under the pointer, in front, and
    /// dragged on with the pointer while the button that dragged the tab is held (as Windows drags a window by its
    /// caption). False when the button was let go already (shown where the pointer is).
    pub fn follow_pointer(&self) -> bool {
        use windows::Win32::UI::Input::KeyboardAndMouse::{
            GetAsyncKeyState, VK_LBUTTON, VK_RBUTTON,
        };
        let mut cursor = POINT::default();
        let _ = unsafe { GetCursorPos(&mut cursor) };
        // The tab's middle under the pointer: from the window's corner to there.
        let mut window = RECT::default();
        let _ = unsafe { GetWindowRect(self.hwnd, &mut window) };
        let mut origin = POINT::default();
        let _ = unsafe { ClientToScreen(self.hwnd, &mut origin) };
        let (tab_x, tab_y) = title_bar::part_place(self.hwnd, Part::Tab(0))
            .map_or((60, title_bar::height(self.hwnd) / 2), |tab| {
                ((tab.left + tab.right) / 2, (tab.top + tab.bottom) / 2)
            });
        let (dx, dy) = (
            origin.x - window.left + tab_x,
            origin.y - window.top + tab_y,
        );
        let _ = unsafe {
            SetWindowPos(
                self.hwnd,
                Some(HWND_TOP),
                cursor.x - dx,
                cursor.y - dy,
                0,
                0,
                SWP_NOSIZE | SWP_SHOWWINDOW,
            )
        };
        let _ = unsafe { SetForegroundWindow(self.hwnd) };
        // The primary button as the person has it (swapped for the left-handed).
        let primary = if unsafe { GetSystemMetrics(SM_SWAPBUTTON) } != 0 {
            VK_RBUTTON
        } else {
            VK_LBUTTON
        };
        let held = unsafe { GetAsyncKeyState(i32::from(primary.0)) } as u16 & 0x8000 != 0;
        if held {
            // SC_MOVE with HTCAPTION: dragged by the mouse until the button comes up (the next pump runs it).
            let _ = unsafe {
                PostMessageW(
                    Some(self.hwnd),
                    WM_SYSCOMMAND,
                    WPARAM((SC_MOVE | HTCAPTION) as usize),
                    LPARAM(0),
                )
            };
        }
        held
    }

    /// Tests: the scroll bar along the bottom used as the mouse does: its thumb taken at its middle and moved
    /// `moved` pixels to the right, or (None) a click on its track right of the thumb. False without the bar.
    pub fn scroll_bar_for_test(&self, moved: Option<i32>) -> bool {
        let Some((thumb, track)) = crate::scroll_bars::across_for_test(self.hwnd) else {
            return false;
        };
        let at =
            |x: i32, y: i32| LPARAM(((y as u32 & 0xFFFF) << 16 | (x as u32 & 0xFFFF)) as isize);
        let y = (thumb.top + thumb.bottom) / 2;
        let x = match moved {
            Some(_) => (thumb.left + thumb.right) / 2,
            None => (thumb.right + track.right) / 2,
        };
        unsafe {
            let _ = SendMessageW(self.hwnd, WM_LBUTTONDOWN, Some(WPARAM(1)), Some(at(x, y)));
            if let Some(moved) = moved {
                for step in 1..=4 {
                    let to = at(x + moved * step / 4, y);
                    let _ = SendMessageW(self.hwnd, WM_MOUSEMOVE, Some(WPARAM(1)), Some(to));
                }
            }
            let end = at(x + moved.unwrap_or(0), y);
            let _ = SendMessageW(self.hwnd, WM_LBUTTONUP, Some(WPARAM(0)), Some(end));
        }
        true
    }

    /// Tests: a click on a part of the title bar, as the mouse gives it ("tab N", "close N", "add", "merge").
    pub fn click_title_bar_for_test(&self, part: &str) -> bool {
        let part = match part.split_once(' ') {
            Some(("tab", n)) => n.parse().ok().map(Part::Tab),
            Some(("close", n)) => n.parse().ok().map(Part::CloseTab),
            _ if part == "add" => Some(Part::Add),
            _ if part == "merge" => Some(Part::Merge),
            _ => None,
        };
        let Some(corner) = part.and_then(|part| title_bar::part_corner(self.hwnd, part)) else {
            return false;
        };
        // A point just inside the part's bottom right, in client coordinates.
        let mut point = POINT {
            x: corner.x - 4,
            y: corner.y - 4,
        };
        let _ = unsafe { ScreenToClient(self.hwnd, &mut point) };
        if !matches!(part, Some(Part::Tab(_))) {
            // Buttons: their middle (the bottom right of a tab may be its close button).
            point.y = title_bar::height(self.hwnd) / 2;
        }
        let at = LPARAM(((point.y as u32 & 0xFFFF) << 16 | (point.x as u32 & 0xFFFF)) as isize);
        unsafe {
            let _ = SendMessageW(self.hwnd, WM_LBUTTONDOWN, Some(WPARAM(1)), Some(at));
            let _ = SendMessageW(self.hwnd, WM_LBUTTONUP, Some(WPARAM(0)), Some(at));
        }
        true
    }

    /// Handles pending window messages without waiting. False once the window has been closed.
    pub fn pump(&mut self) -> bool {
        let mut message = MSG::default();
        loop {
            // PeekMessage also runs messages sent from other threads or programs: timed separately.
            let peek_start = Instant::now();
            let got = unsafe { PeekMessageW(&mut message, None, 0, 0, PM_REMOVE) }.as_bool();
            let peek = peek_start.elapsed();
            if peek > SLOW {
                self.slow
                    .push(format!("PeekMessage {} ms", peek.as_millis()));
            }
            if !got {
                break;
            }
            if crate::screen_notice::key_message(&message) || crate::mapping_window::key_message(&message) {
                continue;
            }
            let dispatch_start = Instant::now();
            unsafe {
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
            let took = dispatch_start.elapsed();
            if took > SLOW {
                let owner = if message.hwnd == self.hwnd {
                    "this window"
                } else {
                    "another window"
                };
                self.slow.push(format!(
                    "message 0x{:04X} to {owner} {} ms",
                    message.message,
                    took.as_millis()
                ));
            }
        }
        // Each window tracks its own end (closing it does not end the program, which may have other
        // windows, such as the device list).
        self.closed |= !unsafe { IsWindow(Some(self.hwnd)) }.as_bool();
        !self.closed
    }

    /// Messages that took longer than 50 ms to handle since the last call, described.
    pub fn take_slow_messages(&mut self) -> Vec<String> {
        std::mem::take(&mut self.slow)
    }

    /// The input collected since the last call (filled by `pump`).
    pub fn take_events(&mut self) -> Vec<WindowEvent> {
        EVENTS.with_borrow_mut(std::mem::take)
    }

    /// The DPI of the screen the window is on (96: 100 %).
    pub fn dpi(&self) -> u32 {
        unsafe { windows::Win32::UI::HiDpi::GetDpiForWindow(self.hwnd) }.max(96)
    }

    /// Size of the drawing area in pixels: the picture's, below the title bar.
    pub fn client_size(&self) -> (u32, u32) {
        let mut area = RECT::default();
        let _ = unsafe { GetClientRect(self.hwnd, &mut area) };
        (
            (area.right - area.left).max(1) as u32,
            (area.bottom - area.top - title_bar::height(self.hwnd)).max(1) as u32,
        )
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        // Fails harmlessly when the user already closed the window.
        // The keyboard hook goes with the window.
        crate::shortcuts::set(self.hwnd, false);
        crate::control_center::close(false);
        PANEL.with_borrow_mut(Vec::clear);
        CHECKS.with_borrow_mut(HashMap::clear);
        let _ = unsafe { DestroyWindow(self.hwnd) };
        self.pump();
        title_bar::end(self.hwnd);
        HELD.set(0);
        EVENTS.with_borrow_mut(Vec::clear);
        MOVE_WATCH.with_borrow_mut(|watch| *watch = None);
    }
}

thread_local! {
    /// Game mouse is on (the window procedure hides the pointer and reports raw movement).
    static GAME_MOUSE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Holds the pointer inside the window's picture (below the title bar).
fn clip_to_client(hwnd: HWND) {
    let (corner, area) = picture_area(hwnd);
    let screen = RECT {
        left: corner.x,
        top: corner.y,
        right: corner.x + area.right,
        bottom: corner.y + area.bottom,
    };
    let _ = unsafe { ClipCursor(Some(&screen)) };
}

/// The control center's items or check marks changed (`Window::panel_changes`).
fn panel_changed() {
    PANEL_CHANGES.set(PANEL_CHANGES.get().wrapping_add(1));
}

/// The windows `owner` owns (the floating bar, the card of figures, the tip), shown or not.
fn owned_windows(owner: HWND) -> Vec<HWND> {
    unsafe extern "system" fn add(window: HWND, found: LPARAM) -> windows::core::BOOL {
        // SAFETY: `found` is the pair `owned_windows` lends EnumWindows, which calls back before it returns.
        let found = unsafe { &mut *(found.0 as *mut (HWND, Vec<HWND>)) };
        if unsafe { GetWindow(window, GW_OWNER) }.is_ok_and(|owner| owner == found.0) {
            found.1.push(window);
        }
        windows::core::BOOL(1)
    }
    let mut found: (HWND, Vec<HWND>) = (owner, Vec::new());
    let _ = unsafe { EnumWindows(Some(add), LPARAM(&raw mut found as isize)) };
    found.1
}

/// Whether `window` is one of the topmost windows (always on top).
pub(crate) fn is_topmost(window: HWND) -> bool {
    let style = unsafe { GetWindowLongPtrW(window, GWL_EXSTYLE) };
    style & WS_EX_TOPMOST.0 as isize != 0
}

/// Where a session window's picture is: its top left on the screen, and its size (as a client rectangle from 0, 0).
/// Below the title bar; the whole client area in full screen (and for any other window).
pub(crate) fn picture_area(hwnd: HWND) -> (POINT, RECT) {
    let mut area = RECT::default();
    let _ = unsafe { GetClientRect(hwnd, &mut area) };
    let top = title_bar::height(hwnd).min(area.bottom);
    area.bottom -= top;
    let mut corner = POINT { x: 0, y: top };
    let _ = unsafe { ClientToScreen(hwnd, &mut corner) };
    (corner, area)
}

/// The window's outer size for a picture of `width` x `height` under the title bar: Windows' frame on the left, right
/// and bottom (as it is for the window's style), the bar on top instead of Windows' caption (title_bar.rs).
fn outer_size(width: i32, height: i32, dpi: u32) -> (i32, i32) {
    let mut frame = RECT {
        left: 0,
        top: 0,
        right: width,
        bottom: height,
    };
    let _ = unsafe {
        windows::Win32::UI::HiDpi::AdjustWindowRectExForDpi(
            &mut frame,
            WS_OVERLAPPEDWINDOW,
            false,
            WINDOW_EX_STYLE::default(),
            dpi.max(96),
        )
    };
    let bar = title_bar::height_at(dpi);
    (
        frame.right - frame.left,
        height + bar + (frame.bottom - height),
    )
}

fn open_control_center(hwnd: HWND, anchor: POINT) {
    let items = PANEL.with_borrow(Clone::clone);
    let checks = CHECKS.with_borrow(Clone::clone);
    crate::control_center::open(hwnd, anchor, items, checks, &[]);
}

/// A click on the title bar: the window's own buttons act in title_bar.rs; the screens' are the session's; the control
/// center opens under its button.
fn title_bar_click(hwnd: HWND, part: Part) {
    let (tabs, current, _) = title_bar::tabs(hwnd);
    match title_bar::click(hwnd, part) {
        Some(Part::Tab(index)) => {
            if let Some(tab) = tabs.get(index)
                && index != current
            {
                push(WindowEvent::Screen(ScreenAction::Show(tab.screen)));
            }
        }
        Some(Part::CloseTab(index)) => {
            if let Some(tab) = tabs.get(index) {
                push(WindowEvent::Screen(ScreenAction::Remove(tab.screen)));
            }
        }
        Some(Part::ControlCenter) => {
            if let Some(anchor) = title_bar::part_corner(hwnd, part) {
                open_control_center(hwnd, anchor);
            }
        }
        Some(Part::Add) => push(WindowEvent::Screen(ScreenAction::Add)),
        Some(Part::Merge) => push(WindowEvent::Screen(ScreenAction::Merge)),
        _ => {}
    }
}

/// The move watch told where the pointer is (`ended`: let go there).
fn watch_move(ended: bool) {
    let mut at = POINT::default();
    if unsafe { GetCursorPos(&mut at) }.is_err() {
        return;
    }
    MOVE_WATCH.with_borrow_mut(|watch| {
        if let Some(watch) = watch.as_mut() {
            watch(at.x, at.y, ended);
        }
    });
}

/// For the keyboard hook (same thread): a key event for the window.
pub(crate) fn push_event(event: WindowEvent) {
    push(event);
}

fn push(event: WindowEvent) {
    EVENTS.with_borrow_mut(|events| events.push(event));
}

extern "system" fn window_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let low = (lparam.0 & 0xFFFF) as u16 as i16 as i32;
    let high = ((lparam.0 >> 16) & 0xFFFF) as u16 as i16 as i32;
    let point = POINT { x: low, y: high };
    let button = |button: u8, down: bool| {
        let bit = 1u8 << button;
        if down {
            // Over the title bar or the scroll bars (no button held on the picture): theirs, not that PC's.
            if HELD.get() == 0
                && !GAME_MOUSE.get()
                && (point.y < title_bar::height(hwnd) || crate::scroll_bars::hover(hwnd, point))
            {
                return LRESULT(0);
            }
            HELD.set(HELD.get() | bit);
        } else if HELD.get() & bit == 0 {
            // Its press went to the title bar.
            return LRESULT(0);
        } else {
            HELD.set(HELD.get() & !bit);
        }
        // Keep receiving the mouse while a button is held, also outside the window (drags), until the last one is let
        // go. A release that never comes (another window took the mouse) is made up by that button's next click.
        unsafe {
            if down {
                SetCapture(hwnd);
            } else if HELD.get() == 0 {
                let _ = ReleaseCapture();
            }
        }
        push(WindowEvent::MouseButton { button, down });
        LRESULT(0)
    };
    match message {
        WM_NCCALCSIZE => title_bar::calc_size(hwnd, wparam, lparam)
            .unwrap_or_else(|| unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }),
        WM_NCHITTEST => title_bar::hit_test(hwnd, lparam)
            .unwrap_or_else(|| unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }),
        WM_NCMOUSEMOVE | WM_NCLBUTTONDOWN | WM_NCLBUTTONUP | WM_NCLBUTTONDBLCLK
        | WM_NCMOUSELEAVE => title_bar::non_client(hwnd, message, wparam)
            .unwrap_or_else(|| unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }),
        WM_MOUSELEAVE => {
            title_bar::mouse_left(hwnd);
            crate::scroll_bars::left(hwnd);
            LRESULT(0)
        }
        WM_PAINT => {
            crate::scroll_bars::paint(hwnd);
            if title_bar::paint(hwnd) {
                LRESULT(0)
            } else {
                unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
            }
        }
        // The title bar and the picture cover the client area.
        WM_ERASEBKGND => LRESULT(1),
        WM_ACTIVATE => {
            // The bar's text dims while another window is active.
            let mut area = RECT::default();
            let _ = unsafe { GetClientRect(hwnd, &mut area) };
            area.bottom = area.top + title_bar::height(hwnd);
            let _ = unsafe { InvalidateRect(Some(hwnd), Some(&area), false) };
            unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
        }
        WM_CAPTURECHANGED => {
            title_bar::capture_lost(hwnd);
            crate::scroll_bars::capture_lost(hwnd);
            unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
        }
        // A scroll bar's thumb dragged: the part of the picture shown follows the pointer.
        WM_MOUSEMOVE if crate::scroll_bars::dragging() => {
            crate::scroll_bars::drag_to(hwnd, point);
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            // A tab dragged off the bar: that screen in a window of its own (the session makes it; it follows the
            // pointer from there).
            if HELD.get() == 0
                && !GAME_MOUSE.get()
                && let Some(screen) = title_bar::tear_off(hwnd, point)
            {
                let mut at = point;
                let _ = unsafe { ClientToScreen(hwnd, &mut at) };
                push(WindowEvent::Screen(ScreenAction::Detach {
                    screen,
                    x: at.x,
                    y: at.y,
                }));
                return LRESULT(0);
            }
            // The title bar's while no button is held on the picture; the scroll bars' too.
            if HELD.get() == 0 && !GAME_MOUSE.get() && title_bar::pointer(hwnd, point) {
                return LRESULT(0);
            }
            if HELD.get() == 0 && !GAME_MOUSE.get() && crate::scroll_bars::hover(hwnd, point) {
                return LRESULT(0);
            }
            // With game mouse on, movement comes from raw input instead. Counted from the picture's top.
            if !GAME_MOUSE.get() {
                push(WindowEvent::MouseMove {
                    x: low,
                    y: high - title_bar::height(hwnd),
                });
            }
            LRESULT(0)
        }
        WM_INPUT => {
            let mut size = 0u32;
            let header = size_of::<RAWINPUTHEADER>() as u32;
            let handle = HRAWINPUT(lparam.0 as *mut _);
            unsafe { GetRawInputData(handle, RID_INPUT, None, &mut size, header) };
            let mut buffer = vec![0u8; size as usize];
            let read = unsafe {
                GetRawInputData(
                    handle,
                    RID_INPUT,
                    Some(buffer.as_mut_ptr().cast()),
                    &mut size,
                    header,
                )
            };
            if GAME_MOUSE.get()
                && read as usize >= size_of::<RAWINPUTHEADER>()
                && buffer.len() >= size_of::<RAWINPUT>()
            {
                let raw = unsafe { &*buffer.as_ptr().cast::<RAWINPUT>() };
                if raw.header.dwType == RIM_TYPEMOUSE.0 {
                    let mouse = unsafe { raw.data.mouse };
                    let relative = mouse.usFlags.0 & MOUSE_MOVE_ABSOLUTE.0 == 0;
                    if relative && (mouse.lLastX != 0 || mouse.lLastY != 0) {
                        push(WindowEvent::MouseDelta {
                            dx: mouse.lLastX,
                            dy: mouse.lLastY,
                        });
                    }
                }
            }
            unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
        }
        WM_SETCURSOR
            if GAME_MOUSE.get()
                && (lparam.0 & 0xFFFF) as u32 == HTCLIENT
                && !title_bar::pointer_over(hwnd) =>
        {
            unsafe { SetCursor(None) };
            LRESULT(1)
        }
        WM_SIZE => {
            crate::scroll_bars::relayout(hwnd);
            if GAME_MOUSE.get() {
                clip_to_client(hwnd);
            }
            unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
        }
        WM_MOVE if GAME_MOUSE.get() => {
            clip_to_client(hwnd);
            unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
        }
        WM_LBUTTONDOWN => {
            if HELD.get() == 0 && !GAME_MOUSE.get() && title_bar::press(hwnd, point) {
                return LRESULT(0);
            }
            if HELD.get() == 0 && !GAME_MOUSE.get() && crate::scroll_bars::press(hwnd, point) {
                return LRESULT(0);
            }
            button(0, true)
        }
        WM_LBUTTONUP if crate::scroll_bars::release(hwnd) => LRESULT(0),
        WM_LBUTTONUP => match title_bar::release(hwnd, point) {
            Some(Some(part)) => {
                title_bar_click(hwnd, part);
                LRESULT(0)
            }
            Some(None) => LRESULT(0),
            None => button(0, false),
        },
        WM_RBUTTONDOWN => button(1, true),
        WM_RBUTTONUP => button(1, false),
        WM_MBUTTONDOWN => button(2, true),
        WM_MBUTTONUP => button(2, false),
        WM_XBUTTONDOWN | WM_XBUTTONUP => {
            let which = if (wparam.0 >> 16) & 0xFFFF == 2 { 4 } else { 3 };
            button(which, message == WM_XBUTTONDOWN);
            LRESULT(1)
        }
        // Over the title bar: nothing to scroll there. Over a scroll bar: the part of the picture shown moves.
        WM_MOUSEWHEEL | WM_MOUSEHWHEEL if HELD.get() == 0 && title_bar::pointer_over(hwnd) => {
            LRESULT(0)
        }
        WM_MOUSEWHEEL | WM_MOUSEHWHEEL
            if HELD.get() == 0
                && crate::scroll_bars::wheel(
                    hwnd,
                    ((wparam.0 >> 16) & 0xFFFF) as u16 as i16,
                    message == WM_MOUSEHWHEEL,
                ) =>
        {
            LRESULT(0)
        }
        WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {
            let delta = ((wparam.0 >> 16) & 0xFFFF) as u16 as i16;
            push(WindowEvent::Wheel {
                delta,
                horizontal: message == WM_MOUSEHWHEEL,
            });
            LRESULT(0)
        }
        WM_KEYDOWN | WM_SYSKEYDOWN | WM_KEYUP | WM_SYSKEYUP => {
            push(WindowEvent::Key {
                scancode: ((lparam.0 >> 16) & 0xFF) as u16,
                extended: (lparam.0 >> 24) & 1 == 1,
                down: message == WM_KEYDOWN || message == WM_SYSKEYDOWN,
            });
            // Not passed on: Alt and F10 would otherwise open this window's system menu.
            LRESULT(0)
        }
        // Our own system-menu items (Windows' own commands are 0xF000 and above).
        WM_SYSCOMMAND if (wparam.0 & 0xFFF0) < 0xF000 => {
            push(WindowEvent::Menu((wparam.0 & 0xFFF0) as u16));
            LRESULT(0)
        }
        // The bar's "Control center": opened under the button (lparam: its bottom right on the screen).
        WM_SYSCOMMAND if wparam.0 == usize::from(BAR_MORE) => {
            open_control_center(hwnd, POINT { x: low, y: high });
            LRESULT(0)
        }
        // A slider of the control center (the volume).
        crate::control_center::WM_PANEL_VALUE => {
            let (id, value) = (wparam.0 as u16, lparam.0.clamp(0, 100) as u8);
            PANEL.with_borrow_mut(|panel| crate::panel::set_value(panel, id, value));
            panel_changed();
            push(WindowEvent::Value { id, value });
            LRESULT(0)
        }
        WM_DROPFILES => {
            let drop = HDROP(wparam.0 as *mut _);
            let count = unsafe { DragQueryFileW(drop, u32::MAX, None) };
            let mut paths = Vec::new();
            for index in 0..count {
                let length = unsafe { DragQueryFileW(drop, index, None) } as usize;
                let mut buffer = vec![0u16; length + 1];
                let copied = unsafe { DragQueryFileW(drop, index, Some(&mut buffer)) } as usize;
                paths.push(PathBuf::from(String::from_utf16_lossy(
                    &buffer[..copied.min(length)],
                )));
            }
            unsafe { DragFinish(drop) };
            push(WindowEvent::FilesDropped(paths));
            LRESULT(0)
        }
        // That PC's pointer: its shape over the picture, or none while it is hidden.
        WM_SETCURSOR
            if (lparam.0 & 0xFFFF) as u32 == HTCLIENT
                && !GAME_MOUSE.get()
                && (POINTER_HIDDEN.get() || REMOTE_CURSOR.get() != 0)
                && !title_bar::pointer_over(hwnd)
                && !crate::scroll_bars::pointer_over(hwnd) =>
        {
            let cursor = if POINTER_HIDDEN.get() {
                None
            } else {
                Some(HCURSOR(REMOTE_CURSOR.get() as *mut _))
            };
            unsafe { SetCursor(cursor) };
            LRESULT(1)
        }
        WM_HOTKEY => {
            push(WindowEvent::Hotkey(wparam.0 as i32));
            LRESULT(0)
        }
        WM_KILLFOCUS => {
            push(WindowEvent::FocusLost);
            unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
        }
        // A screen's own window closed (Alt+F4 on this PC's keyboard is that PC's; the taskbar's Close, the window
        // menu's): it goes back into the session window instead.
        WM_CLOSE if title_bar::detached(hwnd) => {
            push(WindowEvent::Screen(ScreenAction::Merge));
            LRESULT(0)
        }
        // Dragged by its title bar: where the pointer is, and where it was let go (a screen's own window goes back
        // into the session window when let go over its title bar).
        WM_ENTERSIZEMOVE => {
            MOVED.set(false);
            unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
        }
        WM_MOVING => {
            MOVED.set(true);
            watch_move(false);
            unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
        }
        WM_EXITSIZEMOVE => {
            if MOVED.replace(false) {
                watch_move(true);
            }
            unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
        }
        _ => unsafe { DefWindowProcW(hwnd, message, wparam, lparam) },
    }
}
