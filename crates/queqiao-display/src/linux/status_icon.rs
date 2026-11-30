//! The tray icon on Linux: a StatusNotifierItem over D-Bus (ksni), which KDE, Ubuntu's GNOME with its AppIndicator
//! extension and most other desktops show. Its menu is the shared model's entries (tray.rs); a choice goes to the
//! presence's `next` (desktop/presence.rs).

use std::sync::Arc;

use queqiao_core::text::tr;

use crate::desktop::presence::TrayClick;
use crate::tray::*;

/// What a click reports.
type Click = Arc<dyn Fn(TrayClick) + Send + Sync>;

/// The icon in the tray while this lives.
pub(crate) struct StatusIcon(ksni::blocking::Handle<SniTray>);

impl StatusIcon {
    /// The icon with this menu and tooltip; None where the desktop has no tray (no StatusNotifierWatcher).
    pub(crate) fn show(
        entries: Vec<Entry>,
        status: String,
        click: Box<dyn Fn(TrayClick) + Send + Sync>,
    ) -> Option<StatusIcon> {
        use ksni::blocking::TrayMethods;
        SniTray {
            entries,
            status,
            click: Arc::from(click),
        }
        .spawn()
        .ok()
        .map(StatusIcon)
    }

    /// The menu and tooltip after a change.
    pub(crate) fn update(&self, entries: Vec<Entry>, status: String) {
        let _ = self.0.update(move |tray| {
            tray.entries = entries;
            tray.status = status;
        });
    }
}

/// The tray icon: its menu is the shared model's entries; choosing reports the id.
struct SniTray {
    entries: Vec<Entry>,
    status: String,
    click: Click,
}

impl ksni::Tray for SniTray {
    fn id(&self) -> String {
        "queqiao".into()
    }

    fn title(&self) -> String {
        tr("Queqiao").into()
    }

    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        [22, 32, 48]
            .into_iter()
            .filter_map(crate::desktop::icon::icon)
            .map(|(width, height, rgba)| ksni::Icon {
                width: width as i32,
                height: height as i32,
                // ARGB in network byte order.
                data: rgba
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .flat_map(|p| [p[3], p[0], p[1], p[2]])
                    .collect(),
            })
            .collect()
    }

    fn tool_tip(&self) -> ksni::ToolTip {
        ksni::ToolTip {
            title: self.status.clone(),
            ..Default::default()
        }
    }

    /// A click on the icon: the main window.
    fn activate(&mut self, _x: i32, _y: i32) {
        (self.click)(TrayClick::Open);
    }

    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        self.entries
            .iter()
            .map(|entry| match entry {
                Entry::Separator => ksni::MenuItem::Separator,
                Entry::Status(text) => ksni::menu::StandardItem {
                    label: text.clone(),
                    enabled: false,
                    ..Default::default()
                }
                .into(),
                Entry::Item {
                    id,
                    text,
                    checked,
                    enabled,
                    ..
                } => {
                    let id = *id;
                    if is_checkable(id) {
                        ksni::menu::CheckmarkItem {
                            label: text.clone(),
                            enabled: *enabled,
                            checked: *checked,
                            activate: Box::new(move |tray: &mut SniTray| {
                                (tray.click)(TrayClick::Item(id))
                            }),
                            ..Default::default()
                        }
                        .into()
                    } else {
                        ksni::menu::StandardItem {
                            label: text.clone(),
                            enabled: *enabled,
                            activate: Box::new(move |tray: &mut SniTray| {
                                (tray.click)(TrayClick::Item(id))
                            }),
                            ..Default::default()
                        }
                        .into()
                    }
                }
            })
            .collect()
    }
}
