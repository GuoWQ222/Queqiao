//! The session window's control center on macOS: a native menu popped up under the session bar's "Control center"
//! button, made from the same items as on Windows and Linux (panel.rs). Each group is a submenu that macOS opens
//! beside it when the pointer rests on it, as Windows' control center does, and a group inside a group (Screen's
//! "Other resolutions") a submenu of that one. Check marks and dots are the menu's own marks; a line of explanation is
//! the item's subtitle (macOS 14.4 and later; a second, smaller line of its title before); the keys that do the same
//! are its key equivalent, shown at the right in macOS' symbols; the volume is a slider inside the menu; End session
//! is red. The system does the rest: the delay before a submenu opens and the pointer's way into it, the arrow keys
//! and Esc, VoiceOver, a submenu turned to the other side at the screen's edge. Before, it was one window of the GUI
//! with the groups and the pointed one's choices side by side, as on Linux (the user, 2026-12-06: "Can we implement
//! cascading menus like those on Windows?").
//!
//! The menu tracks the pointer in a loop of its own on the main thread until it closes. That loop is started from a
//! timer of the main run loop, not from a block of the main queue: a loop started inside such a block keeps every
//! other block of the main queue waiting until the menu closes (the picture, and the session thread's on_main_sync
//! calls, which would hang). Choices reach the session window as the bar's clicks do (window.rs takes them).

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use dispatch2::MainThreadBound;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol};
use objc2::{
    AllocAnyThread, ClassType, DefinedClass, MainThreadMarker, MainThreadOnly, Message,
    define_class, msg_send, sel,
};
use objc2_app_kit::{
    NSColor, NSControlStateValueOff, NSControlStateValueOn, NSEventModifierFlags, NSFont,
    NSFontAttributeName, NSForegroundColorAttributeName, NSImage, NSMenu, NSMenuItem, NSSlider,
    NSTextField, NSView,
};
use objc2_core_graphics::{CGWindowListCopyWindowInfo, CGWindowListOption};
use objc2_foundation::{
    NSArray, NSDictionary, NSMutableAttributedString, NSNumber, NSPoint, NSRange, NSRect, NSSize,
    NSString,
};

use super::main_loop::on_main;
#[path = "network_card.rs"]
mod network_card;
use crate::panel::{Mark, PanelIcon, PanelItem};

/// What the person chose: a menu id, or the slider's new value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Choice {
    Menu(u16),
    Value(u16, u8),
}

/// What the menu (on the main thread) and the session's thread share.
#[derive(Default)]
struct Chosen {
    choices: Mutex<Vec<Choice>>,
    /// The slider's last value sent (it moves in steps under a whole percent too).
    values: Mutex<HashMap<u16, u8>>,
    /// The menu is up, or about to be: from `ControlMenu::open` until it closes.
    open: AtomicBool,
}

impl Chosen {
    fn push(&self, choice: Choice) {
        if let Ok(mut choices) = self.choices.lock() {
            choices.push(choice);
        }
    }
}

/// The menu, where it goes and what to tell when it shows and once it closed, for the timer that pops it up.
struct Pending {
    menu: Retained<NSMenu>,
    view: Retained<NSView>,
    at: NSPoint,
    showing: Box<dyn Fn(bool)>,
}

thread_local! {
    /// A menu tracks the pointer (the main thread's). The next one waits until it closed: popped up inside it (closed
    /// and opened again at once), it would track inside a loop that is ending.
    static TRACKING: Cell<bool> = const { Cell::new(false) };
}

struct TargetState {
    card_limit: i32,
    chosen: Arc<Chosen>,
    pending: RefCell<Option<Pending>>,
    /// The menu while it tracks the pointer (`ControlMenu::close` cancels it).
    tracking: RefCell<Option<Retained<NSMenu>>>,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements; MenuTarget does not implement Drop.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "QueqiaoControlMenuTarget"]
    #[ivars = TargetState]
    struct MenuTarget;

    impl MenuTarget {
        /// A choice: its id is the item's tag.
        #[unsafe(method(chosen:))]
        fn chosen(&self, sender: &NSMenuItem) {
            if let Ok(id) = u16::try_from(sender.tag()) {
                self.ivars().chosen.push(Choice::Menu(id));
            }
        }

        /// The slider moved (each step while it is dragged): its id is its tag.
        #[unsafe(method(slid:))]
        fn slid(&self, sender: &NSSlider) {
            let Ok(id) = u16::try_from(sender.tag()) else {
                return;
            };
            let value = sender.integerValue().clamp(0, 100) as u8;
            let chosen = &self.ivars().chosen;
            let changed = chosen
                .values
                .lock()
                .map(|mut values| values.insert(id, value) != Some(value))
                .unwrap_or(true);
            if changed {
                chosen.push(Choice::Value(id, value));
            }
        }

        /// Pops the menu up and tracks it until it closes (from a timer: see the notes at the top).
        #[unsafe(method(popUp:))]
        fn pop_up(&self, _nothing: Option<&AnyObject>) {
            if TRACKING.get() {
                if self.ivars().pending.borrow().is_some() {
                    self.pop_up_after(0.05);
                }
                return;
            }
            let Some(pending) = self.ivars().pending.borrow_mut().take() else {
                return;
            };
            TRACKING.set(true);
            *self.ivars().tracking.borrow_mut() = Some(pending.menu.clone());
            (pending.showing)(true);
            let _ = pending
                .menu
                .popUpMenuPositioningItem_atLocation_inView(None, pending.at, Some(&pending.view));
            *self.ivars().tracking.borrow_mut() = None;
            TRACKING.set(false);
            self.ivars().chosen.open.store(false, Ordering::Relaxed);
            (pending.showing)(false);
        }
    }
);

impl MenuTarget {
    fn new(chosen: Arc<Chosen>, card_limit: i32, mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(TargetState {
            card_limit,
            chosen,
            pending: RefCell::new(None),
            tracking: RefCell::new(None),
        });
        // SAFETY: NSObject's designated initializer.
        unsafe { msg_send![super(this), init] }
    }

    /// popUp: from a timer of the main run loop after `seconds`, in all its modes (see the notes at the top).
    fn pop_up_after(&self, seconds: f64) {
        let modes = NSArray::from_retained_slice(&[NSString::from_str("kCFRunLoopCommonModes")]);
        // SAFETY: NSObject's performSelector:withObject:afterDelay:inModes:, with the target's own popUp: (which
        // takes an object or nil), the modes an array of strings.
        let _: () = unsafe {
            msg_send![
                self,
                performSelector: sel!(popUp:),
                withObject: Option::<&AnyObject>::None,
                afterDelay: seconds,
                inModes: &*modes
            ]
        };
    }
}

/// The control center while it is up: what the person chose there. Closed by a choice, Esc or a click elsewhere (the
/// system's), by `close`, or when dropped.
pub(super) struct ControlMenu {
    chosen: Arc<Chosen>,
    target: Arc<MainThreadBound<Retained<MenuTarget>>>,
}

impl ControlMenu {
    /// Pops the menu of `items` (check marks and dots as `checks` has them) up in `view` (flipped: points from its top
    /// left), its top right at `anchor` (the bar button's bottom right; None: under the bar at the view's top right).
    /// `groups`: tests: a group of the column, then one inside it, shown by itself (macOS opens a submenu only under
    /// the pointer). `showing`: called on the main thread with true as it shows, false once it closed (not at all when
    /// it is closed before it showed). On the main thread.
    pub(super) fn open(
        items: &[PanelItem],
        checks: &HashMap<u16, bool>,
        view: &NSView,
        anchor: Option<(f64, f64)>,
        groups: &[usize],
        showing: Box<dyn Fn(bool)>,
        mtm: MainThreadMarker,
    ) -> ControlMenu {
        let chosen = Arc::new(Chosen::default());
        chosen.open.store(true, Ordering::Relaxed);
        let work = view
            .window()
            .and_then(|w| w.screen())
            .map_or(view.bounds().size.height, |s| s.visibleFrame().size.height);
        let target = MenuTarget::new(chosen.clone(), (work * 0.60).floor() as i32 - 12, mtm);
        let mut shown = items;
        for &index in groups {
            if let Some(PanelItem::Group { items, .. }) = shown.get(index) {
                shown = items;
            }
        }
        let menu = menu_of(shown, checks, &target, mtm);
        let width = menu.size().width;
        // `at` is where the first item's top goes: the menu's own margin (5 points on macOS 27) is above it. 12 below the
        // button: just under the bar (its edge 4 below the buttons).
        let at = match anchor {
            Some((right, bottom)) => NSPoint::new((right - width).max(0.0), bottom + 12.0),
            None => NSPoint::new((view.bounds().size.width - width - 10.0).max(0.0), 52.0),
        };
        *target.ivars().pending.borrow_mut() = Some(Pending {
            menu,
            view: view.retain(),
            at,
            showing,
        });
        target.pop_up_after(0.0);
        ControlMenu {
            chosen,
            target: Arc::new(MainThreadBound::new(target, mtm)),
        }
    }

    /// Still up (or about to be).
    pub(super) fn is_open(&self) -> bool {
        self.chosen.open.load(Ordering::Relaxed)
    }

    /// What was chosen since the last call.
    pub(super) fn take(&self) -> Vec<Choice> {
        self.chosen
            .choices
            .lock()
            .map(|mut choices| std::mem::take(&mut *choices))
            .unwrap_or_default()
    }

    /// Closes it: not popped up yet, it never is; up, it is cancelled (as Esc does).
    fn close(&self) {
        let (target, chosen) = (self.target.clone(), self.chosen.clone());
        let _ = on_main(move |mtm| {
            let target = target.get(mtm);
            if target.ivars().pending.borrow_mut().take().is_some() {
                chosen.open.store(false, Ordering::Relaxed);
            }
            if let Some(menu) = target.ivars().tracking.borrow().as_ref() {
                menu.cancelTracking();
            }
        });
    }
}

impl Drop for ControlMenu {
    fn drop(&mut self) {
        if self.is_open() {
            self.close();
        }
    }
}

/// The menu of `items`, dark as the session bar.
fn menu_of(
    items: &[PanelItem],
    checks: &HashMap<u16, bool>,
    target: &MenuTarget,
    mtm: MainThreadMarker,
) -> Retained<NSMenu> {
    let menu = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str(""));
    menu.setAutoenablesItems(false);
    let dark = NSString::from_str("NSAppearanceNameDarkAqua");
    // SAFETY: NSAppearance's class method; NSMenu takes an appearance (NSAppearanceCustomization, macOS 10.14).
    unsafe {
        let appearance: Option<Retained<AnyObject>> =
            msg_send![objc2::class!(NSAppearance), appearanceNamed: &*dark];
        let _: () = msg_send![&*menu, setAppearance: appearance.as_deref()];
    }
    for item in items {
        menu.addItem(&menu_item(item, checks, target, mtm));
    }
    menu
}

fn menu_item(
    item: &PanelItem,
    checks: &HashMap<u16, bool>,
    target: &MenuTarget,
    mtm: MainThreadMarker,
) -> Retained<NSMenuItem> {
    match item {
        PanelItem::Separator => NSMenuItem::separatorItem(mtm),
        PanelItem::Heading(label) => heading(label, mtm),
        PanelItem::Slider { id, label, value } => slider(*id, label, *value, target, mtm),
        PanelItem::Group {
            icon,
            label,
            items,
            network,
        } => {
            let entry = plain(label, mtm);
            show_icon(&entry, *icon);
            let submenu = if let Some(menu) = network {
                network_card::submenu(menu, items, checks, target, mtm)
            } else {
                menu_of(items, checks, target, mtm)
            };
            entry.setSubmenu(Some(&submenu));
            entry
        }
        PanelItem::Action {
            id,
            icon,
            label,
            detail,
            shortcut,
            mark,
            danger,
            enabled,
        } => {
            let keys = key_equivalent(shortcut);
            let key = keys.as_ref().map_or("", |(key, _)| key.as_str());
            // SAFETY: chosen: is the target's (above).
            let entry = unsafe {
                NSMenuItem::initWithTitle_action_keyEquivalent(
                    NSMenuItem::alloc(mtm),
                    &NSString::from_str(label),
                    Some(sel!(chosen:)),
                    &NSString::from_str(key),
                )
            };
            let receiver: &AnyObject = target;
            // SAFETY: the target answers chosen:, and outlives the menu (ControlMenu keeps it).
            unsafe { entry.setTarget(Some(receiver)) };
            entry.setTag(*id as isize);
            entry.setEnabled(*enabled);
            if *mark != Mark::None {
                let on = checks.get(id).copied().unwrap_or(false);
                entry.setState(if on {
                    NSControlStateValueOn
                } else {
                    NSControlStateValueOff
                });
            }
            show_icon(&entry, *icon);
            let mut detail = detail.clone();
            match keys {
                Some((_, modifiers)) => entry.setKeyEquivalentModifierMask(modifiers),
                // Keys macOS has no symbol for: written before the explanation.
                None if !shortcut.is_empty() => {
                    detail = if detail.is_empty() {
                        shortcut.clone()
                    } else {
                        format!("{shortcut} · {detail}")
                    };
                }
                None => {}
            }
            describe(&entry, label, &detail, *danger);
            entry
        }
    }
}

/// An item with a title only.
fn plain(label: &str, mtm: MainThreadMarker) -> Retained<NSMenuItem> {
    // SAFETY: no action.
    unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(mtm),
            &NSString::from_str(label),
            None,
            &NSString::from_str(""),
        )
    }
}

/// A heading inside a group: macOS 14's section header; before it, a greyed item.
fn heading(label: &str, mtm: MainThreadMarker) -> Retained<NSMenuItem> {
    // SAFETY: a class asked whether it has a class method.
    let headers: bool = unsafe {
        msg_send![
            NSMenuItem::class(),
            respondsToSelector: sel!(sectionHeaderWithTitle:)
        ]
    };
    if headers {
        return NSMenuItem::sectionHeaderWithTitle(&NSString::from_str(label), mtm);
    }
    let entry = plain(label, mtm);
    entry.setEnabled(false);
    entry
}

/// The explanation under the label (the subtitle, or a second smaller line of the title before macOS 14.4), and the
/// label in red for what ends something.
fn describe(entry: &NSMenuItem, label: &str, detail: &str, danger: bool) {
    let subtitles = entry.respondsToSelector(sel!(setSubtitle:));
    if !detail.is_empty() && subtitles {
        entry.setSubtitle(Some(&NSString::from_str(detail)));
    }
    let two_lines = !detail.is_empty() && !subtitles;
    if !danger && !two_lines {
        return;
    }
    let text = NSString::from_str(&if two_lines {
        format!("{label}\n{detail}")
    } else {
        label.to_string()
    });
    let title =
        NSMutableAttributedString::initWithString(NSMutableAttributedString::alloc(), &text);
    let label_length = NSString::from_str(label).length();
    let rest = NSRange::new(label_length, text.length().saturating_sub(label_length));
    // SAFETY: fonts for the font attribute, colours for the colour attribute, ranges inside the string.
    unsafe {
        title.addAttribute_value_range(
            NSFontAttributeName,
            &NSFont::menuFontOfSize(0.0),
            NSRange::new(0, text.length()),
        );
        if danger {
            title.addAttribute_value_range(
                NSForegroundColorAttributeName,
                &NSColor::systemRedColor(),
                NSRange::new(0, label_length),
            );
        }
        if two_lines {
            title.addAttribute_value_range(
                NSFontAttributeName,
                &NSFont::systemFontOfSize(NSFont::smallSystemFontSize()),
                rest,
            );
            title.addAttribute_value_range(
                NSForegroundColorAttributeName,
                &NSColor::secondaryLabelColor(),
                rest,
            );
        }
    }
    entry.setAttributedTitle(Some(&title));
}

/// The volume: its label above a slider, inside the menu, both from where the items' titles start (30 points in on
/// macOS 27, past the column of check marks).
fn slider(
    id: u16,
    label: &str,
    value: u8,
    target: &MenuTarget,
    mtm: MainThreadMarker,
) -> Retained<NSMenuItem> {
    let entry = plain(label, mtm);
    let view = NSView::initWithFrame(
        NSView::alloc(mtm),
        NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(250.0, 50.0)),
    );
    let text = NSTextField::labelWithString(&NSString::from_str(label), mtm);
    text.setFont(Some(&NSFont::menuFontOfSize(0.0)));
    text.setFrame(NSRect::new(
        NSPoint::new(30.0, 28.0),
        NSSize::new(204.0, 18.0),
    ));
    let receiver: &AnyObject = target;
    // SAFETY: the target answers slid:, and outlives the menu (ControlMenu keeps it).
    let control = unsafe {
        NSSlider::sliderWithValue_minValue_maxValue_target_action(
            f64::from(value),
            0.0,
            100.0,
            Some(receiver),
            Some(sel!(slid:)),
            mtm,
        )
    };
    control.setFrame(NSRect::new(
        NSPoint::new(30.0, 6.0),
        NSSize::new(204.0, 20.0),
    ));
    control.setTag(id as isize);
    control.setContinuous(true);
    view.addSubview(&text);
    view.addSubview(&control);
    entry.setView(Some(&view));
    entry
}

/// The group's or item's icon beside its title, as Windows' control center shows them (the user, 2026-12-06: "I'd like
/// to show the icons"). macOS 27 and later hide menu items' images unless the item asks for them.
fn show_icon(entry: &NSMenuItem, icon: PanelIcon) {
    let Some(image) = symbol(icon) else {
        return;
    };
    entry.setImage(Some(&image));
    if entry.respondsToSelector(sel!(setPreferredImageVisibility:)) {
        // SAFETY: NSMenuItem's preferredImageVisibility (macOS 27) is an NSInteger enum; 1 is
        // NSMenuItemImageVisibilityVisible.
        let _: () = unsafe { msg_send![entry, setPreferredImageVisibility: 1isize] };
    }
}

/// The icon as an SF Symbol (macOS 11 and later have these).
fn symbol(icon: PanelIcon) -> Option<Retained<NSImage>> {
    let name = match icon {
        PanelIcon::None => return None,
        PanelIcon::Screen => "display",
        PanelIcon::PreviousScreen => "chevron.left",
        PanelIcon::NextScreen => "chevron.right",
        PanelIcon::Picture => "photo",
        PanelIcon::Window => "macwindow",
        PanelIcon::Sound => "speaker.wave.2",
        PanelIcon::Security => "lock.shield",
        PanelIcon::Input => "keyboard",
        PanelIcon::Tools => "wrench.and.screwdriver",
        PanelIcon::Network => "globe",
        PanelIcon::More => "ellipsis.circle",
        PanelIcon::FullScreen => "arrow.up.left.and.arrow.down.right",
        PanelIcon::End => "xmark.circle",
    };
    NSImage::imageWithSystemSymbolName_accessibilityDescription(&NSString::from_str(name), None)
}

/// The keys of a shortcut as Queqiao writes them ("Ctrl+Alt+Left") as a menu's key equivalent: the key's character
/// (AppKit's function-key characters for the arrows, F1 to F12 and the editing keys) and its modifiers. None for what
/// AppKit cannot show.
fn key_equivalent(text: &str) -> Option<(String, NSEventModifierFlags)> {
    let mut parts: Vec<&str> = text.split('+').collect();
    let key = parts.pop().filter(|key| !key.is_empty())?;
    let mut modifiers = NSEventModifierFlags::empty();
    for part in parts {
        modifiers |= match part {
            "Ctrl" => NSEventModifierFlags::Control,
            "Alt" => NSEventModifierFlags::Option,
            "Shift" => NSEventModifierFlags::Shift,
            "Cmd" => NSEventModifierFlags::Command,
            _ => return None,
        };
    }
    let function = |code: u32| char::from_u32(code).map(String::from);
    let character = match key {
        "Enter" => Some("\r".to_string()),
        "Space" => Some(" ".to_string()),
        "Tab" => Some("\t".to_string()),
        "Backspace" => Some("\u{8}".to_string()),
        "Up" => function(0xF700),
        "Down" => function(0xF701),
        "Left" => function(0xF702),
        "Right" => function(0xF703),
        "Insert" => function(0xF727),
        "Delete" => function(0xF728),
        "Home" => function(0xF729),
        "End" => function(0xF72B),
        "PageUp" => function(0xF72C),
        "PageDown" => function(0xF72D),
        _ => match key.strip_prefix('F').and_then(|n| n.parse::<u32>().ok()) {
            Some(n @ 1..=12) => function(0xF703 + n),
            _ if key.len() == 1 && key.chars().all(|c| c.is_ascii_alphanumeric()) => {
                Some(key.to_ascii_lowercase())
            }
            _ => None,
        },
    }?;
    Some((character, modifiers))
}

/// Tests: the number of this program's menu window in front (the window server's), while one is up.
pub(super) fn menu_window() -> Option<u32> {
    let list = CGWindowListCopyWindowInfo(CGWindowListOption::OptionOnScreenOnly, 0)?;
    // SAFETY: CFArray and NSArray are toll-free bridged, and the window server's descriptions are dictionaries with
    // string keys; `list` outlives the borrow.
    let list: &NSArray<NSDictionary<NSString, AnyObject>> = unsafe {
        &*objc2_core_foundation::CFRetained::as_ptr(&list)
            .as_ptr()
            .cast()
    };
    let me = i64::from(std::process::id());
    list.iter().find_map(|info| {
        let number = |key: &str| {
            info.objectForKey(&NSString::from_str(key))?
                .downcast::<NSNumber>()
                .ok()
                .map(|value| value.longLongValue())
        };
        // 101: the level of pop-up menus (kCGPopUpMenuWindowLevel).
        (number("kCGWindowOwnerPID") == Some(me) && number("kCGWindowLayer") == Some(101))
            .then(|| number("kCGWindowNumber"))
            .flatten()
            .and_then(|number| u32::try_from(number).ok())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortcuts_become_key_equivalents() {
        let (key, modifiers) = key_equivalent("Ctrl+Alt+Left").unwrap();
        assert_eq!(key, "\u{F702}");
        assert_eq!(
            modifiers,
            NSEventModifierFlags::Control | NSEventModifierFlags::Option
        );
        let (key, modifiers) = key_equivalent("Ctrl+Alt+Shift+F").unwrap();
        assert_eq!(key, "f");
        assert!(modifiers.contains(NSEventModifierFlags::Shift));
        assert_eq!(key_equivalent("Ctrl+F11").unwrap().0, "\u{F70E}");
        assert_eq!(key_equivalent("Alt+Enter").unwrap().0, "\r");
        assert_eq!(key_equivalent("Ctrl+Alt+7").unwrap().0, "7");
        // Not shown as keys: written out instead.
        assert!(key_equivalent("").is_none());
        assert!(key_equivalent("Hyper+Q").is_none());
        assert!(key_equivalent("Ctrl+Alt+PrintScreen").is_none());
        assert!(key_equivalent("Ctrl+").is_none());
    }

    #[test]
    fn every_icon_has_a_symbol() {
        use PanelIcon::*;
        for icon in [
            Screen,
            PreviousScreen,
            NextScreen,
            Picture,
            Window,
            Sound,
            Security,
            Input,
            Tools,
            Network,
            More,
            FullScreen,
            End,
        ] {
            assert!(symbol(icon).is_some(), "{icon:?}");
        }
        assert!(symbol(PanelIcon::None).is_none());
    }
}
