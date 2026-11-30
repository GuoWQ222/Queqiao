//! The tray icon on macOS: a status item in the menu bar with the tray's menu (tray.rs: the same entries as Linux's
//! StatusNotifierItem and Windows' notification-area menu). A click on the icon opens the menu, as every status item
//! does on a Mac; its "Open Queqiao" item is the main window. Made and changed on the main thread; the handle lives on
//! the agent's UI thread.

use std::sync::Arc;

use dispatch2::MainThreadBound;
use objc2::rc::Retained;
use objc2::runtime::{NSObject, NSObjectProtocol};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSControlStateValueOff, NSControlStateValueOn, NSMenu, NSMenuItem, NSStatusBar, NSStatusItem,
    NSVariableStatusItemLength,
};
use objc2_foundation::{NSSize, NSString, ns_string};

use super::main_loop::{on_main, on_main_sync};
use crate::desktop::presence::TrayClick;
use crate::tray::{Entry, is_checkable};

type Click = Arc<dyn Fn(TrayClick) + Send + Sync>;

struct TargetState {
    click: Click,
}

define_class!(
    // SAFETY: NSObject has no subclassing requirements, and MenuTarget does not implement Drop.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "QueqiaoMenuTarget"]
    #[ivars = TargetState]
    struct MenuTarget;

    impl MenuTarget {
        /// A menu item was chosen: its tag is the tray's id.
        #[unsafe(method(queqiaoChoose:))]
        fn choose(&self, item: &NSMenuItem) {
            if let Ok(id) = u16::try_from(item.tag()) {
                (self.ivars().click)(TrayClick::Item(id));
            }
        }
    }

    unsafe impl NSObjectProtocol for MenuTarget {}
);

impl MenuTarget {
    fn new(mtm: MainThreadMarker, click: Click) -> Retained<MenuTarget> {
        let this = MenuTarget::alloc(mtm).set_ivars(TargetState { click });
        // SAFETY: NSObject's init on a freshly allocated object.
        unsafe { msg_send![super(this), init] }
    }
}

/// What lives on the main thread: the status item and the target of its menu's items.
struct Item {
    item: Retained<NSStatusItem>,
    target: Retained<MenuTarget>,
}

/// The icon in the menu bar while this lives.
pub(crate) struct StatusIcon(Arc<MainThreadBound<Item>>);

impl StatusIcon {
    /// The status item with this menu and tooltip; None when there is no event loop to show it in.
    pub(crate) fn show(
        entries: Vec<Entry>,
        status: String,
        click: Box<dyn Fn(TrayClick) + Send + Sync>,
    ) -> Option<StatusIcon> {
        let click: Click = Arc::from(click);
        let item = on_main_sync(move |mtm| {
            let bar = NSStatusBar::systemStatusBar();
            let item = bar.statusItemWithLength(NSVariableStatusItemLength);
            let target = MenuTarget::new(mtm, click);
            if let Some(button) = item.button(mtm) {
                // 18 points high, as menu bar icons are; the picture made for twice that (Retina screens).
                if let Some((width, height, rgba)) = crate::desktop::icon::icon(36)
                    && let Some(image) =
                        super::cursor::image(width, height, &rgba, false, NSSize::new(18.0, 18.0))
                {
                    button.setImage(Some(&image));
                } else {
                    button.setTitle(ns_string!("Queqiao"));
                }
            }
            let state = Item { item, target };
            set_menu(mtm, &state, &entries, &status);
            MainThreadBound::new(state, mtm)
        })
        .ok()?;
        Some(StatusIcon(Arc::new(item)))
    }

    /// The menu and tooltip after a change.
    pub(crate) fn update(&self, entries: Vec<Entry>, status: String) {
        let item = self.0.clone();
        let _ = on_main(move |mtm| set_menu(mtm, item.get(mtm), &entries, &status));
    }
}

impl Drop for StatusIcon {
    fn drop(&mut self) {
        let item = self.0.clone();
        let _ = on_main(move |mtm| {
            NSStatusBar::systemStatusBar().removeStatusItem(&item.get(mtm).item);
        });
    }
}

/// The status item's menu made anew from the tray's entries (its items are few: no need to change them one by one).
fn set_menu(mtm: MainThreadMarker, state: &Item, entries: &[Entry], status: &str) {
    let menu = NSMenu::new(mtm);
    // Enabled as the entries say (locked settings), not by AppKit's own rule.
    menu.setAutoenablesItems(false);
    for entry in entries {
        let item = match entry {
            Entry::Separator => NSMenuItem::separatorItem(mtm),
            Entry::Status(text) => {
                let item = menu_item(mtm, text);
                item.setEnabled(false);
                item
            }
            Entry::Item {
                id,
                text,
                checked,
                enabled,
                ..
            } => {
                let item = menu_item(mtm, text);
                // SAFETY: the target lives as long as the status item (both in `state`), and the selector is the
                // one MenuTarget answers.
                unsafe {
                    item.setAction(Some(sel!(queqiaoChoose:)));
                    item.setTarget(Some(&state.target));
                }
                item.setTag(*id as isize);
                item.setEnabled(*enabled);
                if is_checkable(*id) {
                    item.setState(if *checked {
                        NSControlStateValueOn
                    } else {
                        NSControlStateValueOff
                    });
                }
                item
            }
        };
        menu.addItem(&item);
    }
    state.item.setMenu(Some(&menu));
    if let Some(button) = state.item.button(mtm) {
        button.setToolTip(Some(&NSString::from_str(status)));
    }
}

fn menu_item(mtm: MainThreadMarker, text: &str) -> Retained<NSMenuItem> {
    // SAFETY: a plain item without an action (one is set by the caller where it has one).
    unsafe {
        NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(mtm),
            &NSString::from_str(text),
            None,
            ns_string!(""),
        )
    }
}
