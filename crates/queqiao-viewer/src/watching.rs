//! Viewing uses the ordinary authenticated video session. Pan and zoom affect only its presentation.
use crate::control::{self, ScreenList, SuperScreen, ThatResolution};
use crate::session::{MENU_END, MENU_FIGURES, MENU_FULL_SCREEN, MENU_SOUND};
use queqiao_core::hotkeys::{Hotkey, Keys};
use queqiao_core::{
    protocol::{Command, Message},
    text::tr,
};
use queqiao_display::{BarButton, PanelIcon, PanelItem, PictureScale, Placement, WindowEvent};
use queqiao_transport::Peer;
use std::{cell::Cell, collections::HashSet, ops::Deref};

pub(crate) const MODE: u16 = 0x1D10;
pub(crate) const HAND: u16 = 0x1D20;
pub(crate) const OUT: u16 = 0x1D30;
pub(crate) const IN: u16 = 0x1D40;
pub(crate) const TOOLS: u16 = 0x1D50;
const PEN: u16 = crate::annotate::MENU_DRAW;

/// Last check on the viewer's control channel, including commands issued by saved preferences.
/// This is a local interaction mode on a normal authenticated session, not an access role.
pub(crate) struct SessionPeer(Peer, Cell<bool>);
impl Deref for SessionPeer {
    type Target = Peer;
    fn deref(&self) -> &Peer {
        &self.0
    }
}
impl SessionPeer {
    pub fn new(peer: Peer, viewing: bool) -> Self {
        Self(peer, Cell::new(viewing))
    }
    pub fn viewing(&self) -> bool {
        self.1.get()
    }
    pub fn set_viewing(&self, on: bool) {
        self.1.set(on)
    }
    pub fn send_data(&self, bytes: Vec<u8>) {
        if !self.1.get() || Message::decode(&bytes).is_some_and(|m| permitted(&m)) {
            self.0.send_data(bytes);
        }
    }
}
fn permitted(m: &Message) -> bool {
    matches!(
        m,
        Message::Ping { .. }
            | Message::Pong { .. }
            | Message::Leave
            | Message::Recover { .. }
            | Message::Recovery(_)
            | Message::Recovered { .. }
            | Message::RecheckRelay(_)
            | Message::Password(_)
            | Message::Annotate(_)
            | Message::Command(
                Command::Pause(_)
                    | Command::Screen(_)
                    | Command::AddScreen { .. }
                    | Command::RemoveScreen(_)
                    | Command::DisplayMode { .. }
                    | Command::SuperScreen { .. }
                    | Command::SoundOn
                    | Command::SoundOff
                    | Command::Picture { .. }
                    | Command::MaxBitrate(_)
                    | Command::Resolution(_)
                    | Command::VideoCodec { .. }
                    | Command::StopStream(_)
            )
    )
}
/// Tools and shortcuts that work even when they have no row in the viewing control center.
pub(crate) fn outside_panel(id: u16) -> bool {
    matches!(
        id,
        HAND | PEN
            | OUT
            | IN
            | crate::session::MENU_NEXT_SCREEN
            | crate::session::MENU_PREVIOUS_SCREEN
    )
}
pub(crate) fn buttons(drawing: bool) -> Vec<BarButton> {
    [
        (HAND, "\u{ECE9}", "Pan picture"),
        (PEN, "\u{E70F}", "Annotate picture"),
        (OUT, "\u{E71F}", "Zoom out"),
        (IN, "\u{E8A3}", "Zoom in"),
        (MENU_FULL_SCREEN, "\u{E740}", "Full screen"),
        (TOOLS, "\u{E711}", "Hide viewing toolbar"),
    ]
    .into_iter()
    .map(|(id, glyph, label)| {
        let label = if id == PEN {
            format!("{}  (Alt+Shift+D)", tr(label))
        } else {
            tr(label).into()
        };
        let selected = if drawing { PEN } else { HAND };
        BarButton {
            id,
            glyph,
            label,
            look: if id == selected {
                queqiao_display::ButtonLook::On
            } else {
                queqiao_display::ButtonLook::Plain
            },
        }
    })
    .collect()
}
pub(crate) fn panel(
    screens: &ScreenList,
    display: Option<&ThatResolution>,
    super_screen: &SuperScreen,
    toolbar: bool,
) -> Vec<PanelItem> {
    vec![
        PanelItem::heading(tr("Viewing mode")),
        control::screen_group(screens, display, super_screen),
        PanelItem::action(
            TOOLS,
            tr(if toolbar {
                "Hide viewing toolbar"
            } else {
                "Show viewing toolbar"
            }),
        )
        .icon(PanelIcon::Tools),
        PanelItem::action(MENU_FULL_SCREEN, tr("Full screen")).icon(PanelIcon::FullScreen),
        PanelItem::check(MENU_FIGURES, tr("Show the session's figures")).icon(PanelIcon::Network),
        PanelItem::check(MENU_SOUND, tr("Play that PC's sound")).icon(PanelIcon::Sound),
        PanelItem::Separator,
        PanelItem::action(MODE, tr("Switch to remote control")).icon(PanelIcon::Input),
        PanelItem::action(MENU_END, tr("End viewing session"))
            .icon(PanelIcon::End)
            .danger(),
    ]
}
const STEPS: &[u16] = &[50, 75, 100, 125, 150, 200, 300, 400];
pub(crate) struct Viewport {
    step: usize,
    position: (f64, f64),
    last: Option<(i32, i32)>,
    dragging: bool,
    held: HashSet<(u16, bool)>,
}
impl Default for Viewport {
    fn default() -> Self {
        Self {
            step: 2,
            position: (32768.0, 32768.0),
            last: None,
            dragging: false,
            held: HashSet::new(),
        }
    }
}
impl Viewport {
    /// Keep local shortcuts independent from keys that must be released on the remote PC.
    pub fn shortcut(&mut self, event: &WindowEvent, keys: &Keys) -> Option<u16> {
        match *event {
            WindowEvent::FocusLost => {
                self.held.clear();
                self.end_drag();
            }
            WindowEvent::Key {
                scancode,
                extended,
                down,
            } => {
                let key = (scancode, extended);
                if !down {
                    self.held.remove(&key);
                } else if self.held.insert(key) {
                    for (hotkey, id) in [
                        (keys.full_screen(), MENU_FULL_SCREEN),
                        (Hotkey::parse("Alt+Shift+D").unwrap(), PEN),
                        (keys.previous_screen(), crate::session::MENU_PREVIOUS_SCREEN),
                        (keys.next_screen(), crate::session::MENU_NEXT_SCREEN),
                    ] {
                        if hotkey.matches(scancode, extended, &self.held) {
                            return Some(id);
                        }
                    }
                }
            }
            _ => {}
        }
        None
    }
    pub fn end_drag(&mut self) {
        self.dragging = false;
        self.last = None;
    }
    pub fn scale(&self) -> PictureScale {
        PictureScale::Watch {
            percent: STEPS[self.step],
            position: (
                self.position.0.round() as u16,
                self.position.1.round() as u16,
            ),
        }
    }
    pub fn zoom(&mut self, larger: bool) {
        self.step = if larger {
            (self.step + 1).min(STEPS.len() - 1)
        } else {
            self.step.saturating_sub(1)
        };
    }
    pub fn event(&mut self, event: &WindowEvent, place: Placement) {
        let (dx, dy) = match *event {
            WindowEvent::MouseMove { x, y } => {
                let last = self.last.replace((x, y));
                if let Some((px, py)) = last.filter(|_| self.dragging) {
                    (px - x, py - y)
                } else {
                    return;
                }
            }
            WindowEvent::MouseButton { button: 0, down } => {
                self.dragging = down;
                return;
            }
            WindowEvent::Wheel { delta, horizontal } => {
                let d = i32::from(delta) * 48 / 120;
                if horizontal { (d, 0) } else { (0, -d) }
            }
            WindowEvent::FocusLost => {
                self.dragging = false;
                self.last = None;
                return;
            }
            _ => return,
        };
        let pan = |p: &mut f64, d: i32, full: u32, visible: u32, drawn: u32| {
            if full > visible && drawn > 0 {
                *p = (*p
                    + f64::from(d) * 65535.0 * f64::from(visible)
                        / f64::from(drawn)
                        / f64::from(full - visible))
                .clamp(0.0, 65535.0);
            }
        };
        pan(
            &mut self.position.0,
            dx,
            place.picture.0,
            place.source.width,
            place.dest.width,
        );
        pan(
            &mut self.position.1,
            dy,
            place.picture.1,
            place.source.height,
            place.dest.height,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn local_shortcuts_do_not_repeat_or_retain_modifiers_after_focus_loss() {
        let mut view = Viewport::default();
        let keys = Keys::default();
        let key = |scancode| WindowEvent::Key {
            scancode,
            extended: false,
            down: true,
        };
        assert_eq!(view.shortcut(&key(0x38), &keys), None);
        assert_eq!(view.shortcut(&key(0x2a), &keys), None);
        assert_eq!(view.shortcut(&key(0x20), &keys), Some(PEN));
        assert_eq!(view.shortcut(&key(0x20), &keys), None);
        view.shortcut(&WindowEvent::FocusLost, &keys);
        assert_eq!(view.shortcut(&key(0x20), &keys), None);
    }

    #[test]
    fn toolbar_has_one_active_tool_and_no_control_commands() {
        let items = panel(&ScreenList::default(), None, &SuperScreen::default(), true);
        let allowed =
            |id| outside_panel(id) || items.iter().any(|item| item.contains_enabled_action(id));
        for drawing in [true, false] {
            let bar = buttons(drawing);
            assert_eq!(bar.len(), 6);
            assert!(bar.iter().all(|b| allowed(b.id)));
            let selected: Vec<_> = bar
                .iter()
                .filter(|b| b.look == queqiao_display::ButtonLook::On)
                .map(|b| b.id)
                .collect();
            assert_eq!(selected, [if drawing { PEN } else { HAND }]);
        }
        assert!(!allowed(crate::session::MENU_LOCK));
        assert!(!allowed(crate::session::MENU_ADD_SCREEN));
        assert!(!allowed(crate::session::MENU_MICROPHONE));
        assert!(!allowed(crate::session::MENU_GAME_MOUSE));
    }

    #[test]
    fn watching_offers_the_same_screen_group_as_control_as_the_peer_updates() {
        use crate::session::{
            MENU_ADD_SCREEN, MENU_DISPLAY_MODES, MENU_REMOVE_SCREEN, MENU_SUPER_SCALES,
        };
        let available = ScreenList {
            names: vec!["Main".into(), "Virtual".into()],
            can_add: true,
            removable: true,
        };
        let display = ThatResolution {
            current: (1920, 1080),
            own: (2560, 1440),
            sizes: vec![(1920, 1080), (2560, 1440)],
            note: String::new(),
        };
        let super_screen = SuperScreen::default();
        for (screens, display) in [(available, Some(&display)), (ScreenList::default(), None)] {
            let control = control::items(
                &screens,
                display,
                &super_screen,
                &Default::default(),
                &Keys::default(),
                100,
            );
            let watch = panel(&screens, display, &super_screen, true);
            let screen = watch
                .iter()
                .find(|item| {
                    matches!(
                        item,
                        PanelItem::Group {
                            icon: PanelIcon::Screen,
                            ..
                        }
                    )
                })
                .unwrap();
            assert_eq!(screen, &control[0]);
            assert_eq!(
                screen.contains_enabled_action(MENU_ADD_SCREEN),
                screens.can_add
            );
            assert_eq!(
                screen.contains_enabled_action(MENU_REMOVE_SCREEN),
                screens.removable
            );
            assert_eq!(
                screen.contains_enabled_action(MENU_DISPLAY_MODES + 16),
                display.is_some()
            );
            assert!(screen.contains_enabled_action(MENU_SUPER_SCALES + 16));
            assert!(!screen.contains_enabled_action(0));
        }
    }

    #[test]
    fn viewing_permits_screen_configuration_and_filters_ordinary_input() {
        use queqiao_core::protocol::{InputEvent, MouseButton};
        for event in [
            InputEvent::Key {
                scancode: 0x20,
                extended: false,
                down: true,
            },
            InputEvent::MouseMove { x: 50, y: 50 },
            InputEvent::MouseDelta { dx: 12, dy: 10 },
            InputEvent::MouseButton {
                button: MouseButton::Left,
                down: true,
            },
            InputEvent::Wheel {
                delta: 120,
                horizontal: false,
            },
        ] {
            assert!(!permitted(&Message::Input(event)));
        }
        for m in [
            Message::TypeText("x".into()),
            Message::CapsLock(true),
            Message::ClipboardText("x".into()),
            Message::Command(Command::Lock),
            Message::Command(Command::PrivacyOn),
            Message::Command(Command::Microphone(true)),
        ] {
            assert!(!permitted(&m));
        }
        for command in [
            Command::Screen(1),
            Command::Resolution(720),
            Command::DisplayMode {
                width: 1280,
                height: 720,
            },
            Command::SuperScreen {
                width: 1920,
                height: 1080,
                refresh: 60,
                scale: 125,
            },
            Command::AddScreen {
                width: 1920,
                height: 1080,
                scale: 100,
            },
            Command::RemoveScreen(1),
        ] {
            assert!(permitted(&Message::Command(command)));
        }
    }
    #[test]
    fn wheel_and_drag_are_local_bounded_and_cancel_on_blur() {
        let mut view = Viewport::default();
        let place =
            |v: &Viewport| queqiao_display::place((1920, 1080), (960, 540), v.scale(), (0, 0));
        let fitted = place(&view);
        view.event(
            &WindowEvent::Wheel {
                delta: -120,
                horizontal: false,
            },
            fitted,
        );
        assert_eq!(place(&view), fitted);
        for _ in 0..20 {
            view.zoom(true);
        }
        let zoomed = place(&view);
        assert_eq!((zoomed.source.width, zoomed.source.height), (480, 270));
        view.event(
            &WindowEvent::Wheel {
                delta: -120,
                horizontal: false,
            },
            zoomed,
        );
        let down = place(&view);
        assert_eq!(down.source.top, zoomed.source.top + 24);
        view.event(
            &WindowEvent::Wheel {
                delta: 120,
                horizontal: true,
            },
            down,
        );
        assert_eq!(place(&view).source.left, down.source.left + 24);
        view.event(
            &WindowEvent::MouseButton {
                button: 0,
                down: true,
            },
            down,
        );
        view.event(&WindowEvent::FocusLost, down);
        let before = view.scale();
        view.event(&WindowEvent::MouseMove { x: 10, y: 15 }, down);
        view.event(&WindowEvent::MouseMove { x: 300, y: 115 }, down);
        assert_eq!(view.scale(), before);
        for _ in 0..20 {
            view.zoom(false);
        }
        assert_eq!(
            (place(&view).dest.width, place(&view).dest.height),
            (480, 270)
        );
    }

    #[test]
    fn zoom_and_pan_use_the_same_crop_as_annotation() {
        let mut view = Viewport::default();
        for _ in 0..3 {
            view.zoom(true)
        }
        let placement =
            |v: &Viewport| queqiao_display::place((1600, 900), (1000, 800), v.scale(), (0, 0));
        let p = placement(&view);
        assert_eq!(p.source.width, 800);
        assert!(p.source.left > 390);
        view.event(&WindowEvent::MouseMove { x: 900, y: 400 }, p);
        view.event(
            &WindowEvent::MouseButton {
                button: 0,
                down: true,
            },
            p,
        );
        view.event(&WindowEvent::MouseMove { x: 0, y: 400 }, p);
        let p = placement(&view);
        assert_eq!(p.source.left, 800);
        let (fx, fy) = p.to_screen(500, 350);
        let (x, y) = p.to_area(f64::from(fx) / 65535.0, f64::from(fy) / 65535.0);
        assert!((x - 500).abs() <= 1 && (y - 350).abs() <= 1);
    }
}
