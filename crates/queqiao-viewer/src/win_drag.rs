//! While Windows captures the mouse, the window where a drag started gets every move.
//! Map moves over another picture in this session through that picture's displayed crop.
//! The original injector still receives the matching release.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

use queqiao_core::protocol::{InputEvent, Message};
use queqiao_display::{Placement, Window, WindowEvent};
use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::Graphics::Gdi::{ClientToScreen, ScreenToClient};
use windows::Win32::UI::WindowsAndMessaging::{GA_ROOT, GetAncestor, WindowFromPoint};

#[derive(Clone, Copy)]
struct Target {
    session: usize,
    surface: usize,
    track: Option<u8>,
    placement: Placement,
}

static WINDOWS: LazyLock<Mutex<HashMap<usize, Target>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

pub(crate) struct DragWindow {
    hwnd: usize,
    target: Target,
    buttons: u8,
}

impl DragWindow {
    pub(crate) fn new(window: &Window, session: usize, track: Option<u8>) -> Self {
        Self {
            hwnd: window.raw_handle(),
            target: Target {
                session,
                surface: window.picture_hwnd().0 as usize,
                track,
                placement: Placement::default(),
            },
            buttons: 0,
        }
    }

    pub(crate) fn shown(&mut self, placement: Placement) {
        if self.target.placement != placement {
            self.target.placement = placement;
            WINDOWS.lock().unwrap().insert(self.hwnd, self.target);
        }
    }

    pub(crate) fn route(&mut self, event: &WindowEvent) -> Option<Message> {
        match *event {
            WindowEvent::MouseButton { button, down } if button < 5 => {
                let bit = 1 << button;
                if down { self.buttons |= bit; } else { self.buttons &= !bit; }
                None
            }
            WindowEvent::FocusLost => {
                self.buttons = 0;
                None
            }
            WindowEvent::MouseMove { x, y } if self.buttons != 0 => {
                let mut point = POINT { x, y };
                if !unsafe { ClientToScreen(HWND(self.target.surface as _), &mut point) }.as_bool() {
                    return None;
                }
                let hit = unsafe { WindowFromPoint(point) };
                let root = unsafe { GetAncestor(hit, GA_ROOT) }.0 as usize;
                if root == self.hwnd { return None; }
                let target = WINDOWS.lock().unwrap().get(&root).copied()?;
                if target.session != self.target.session ||
                    !unsafe { ScreenToClient(HWND(target.surface as _), &mut point) }.as_bool() {
                    return None;
                }
                target.motion(point)
            }
            _ => None,
        }
    }
}

impl Target {
    fn motion(self, point: POINT) -> Option<Message> {
        let dest = self.placement.dest;
        let (x, y) = (u32::try_from(point.x).ok()?, u32::try_from(point.y).ok()?);
        if !(dest.left..dest.right()).contains(&x) || !(dest.top..dest.bottom()).contains(&y) {
            return None;
        }
        let (x, y) = self.placement.to_screen(point.x, point.y);
        let event = InputEvent::MouseMove { x, y };
        Some(match self.track {
            Some(track) => Message::TrackInput { track, event },
            None => Message::Input(event),
        })
    }
}

impl Drop for DragWindow {
    fn drop(&mut self) {
        WINDOWS.lock().unwrap().remove(&self.hwnd);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use queqiao_display::{PictureScale, place};
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, HWND_TOPMOST, SWP_NOACTIVATE, SWP_SHOWWINDOW,
        SetWindowPos, WS_EX_TOOLWINDOW, WS_POPUP,
    };
    use windows::core::w;

    #[test]
    #[ignore = "hit-tests a visible Windows picture surface"]
    fn dragging_into_a_second_picture_uses_its_crop_in_both_directions() {
        let window = Window::new_hidden("Queqiao drag target", 220, 160).unwrap();
        unsafe {
            SetWindowPos(window.hwnd(), Some(HWND_TOPMOST), 120, 100, 320, 220,
                SWP_NOACTIVATE | SWP_SHOWWINDOW).unwrap();
        }
        let sender = unsafe {
            CreateWindowExW(WS_EX_TOOLWINDOW, w!("STATIC"), None, WS_POPUP,
                540, 300, 160, 90, None, None, None, None).unwrap()
        };
        let surface = window.picture_hwnd();
        let placement = place((800, 600),window.client_size(),PictureScale::Actual,(140,90));
        for (source_track,target_track) in [(None,Some(1)),(Some(1),None)] {
            let session = window.raw_handle();
            let mut target = DragWindow::new(&window,session,target_track);
            target.shown(placement);
            let mut source = DragWindow {
                hwnd:sender.0 as usize, target: Target {session,track:source_track,
                    surface:sender.0 as usize,placement:Placement::default()},buttons:0,
            };
            let mut point = POINT {x:85,y:75};
            let (x,y) = placement.to_screen(point.x,point.y);
            assert!(unsafe {ClientToScreen(surface,&mut point)}.as_bool());
            assert!(unsafe {ScreenToClient(sender,&mut point)}.as_bool());
            let motion = WindowEvent::MouseMove {x:point.x,y:point.y};
            assert!(source.route(&motion).is_none());
            assert!(source.route(&WindowEvent::MouseButton{button:0,down:true}).is_none());
            let event = InputEvent::MouseMove{x,y};
            let expected = match target_track {
                None => Message::Input(event),
                Some(track) => Message::TrackInput{track,event},
            };
            assert_eq!(source.route(&motion),Some(expected));
            source.target.session = session + 1;
            assert!(source.route(&motion).is_none());
            source.target.session = session;
            assert!(source.route(&WindowEvent::MouseButton{button:0,down:false}).is_none());
            assert!(source.route(&motion).is_none());
        }
        unsafe {DestroyWindow(sender)}.unwrap();
    }
}
