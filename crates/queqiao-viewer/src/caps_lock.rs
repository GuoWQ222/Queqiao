//! This PC's Caps Lock told to that PC (`Message::CapsLock`; the user, 2026-12-06: with Caps Lock on at a Windows PC,
//! M typed on the Mac it controlled came as a lowercase m: only the Caps Lock key itself went to that PC, so one already
//! on before the session, or turned over while no window of the viewer was in front, never reached it).
//!
//! Told once the channel is open, when a window of this viewer comes to the front (Windows and macOS tell it; Linux's
//! windows do not, and there the next key tells it), and before a key goes down whenever this PC's state differs from
//! what that PC was told last. The Caps Lock key itself still goes as a key: its first press turns it over on both
//! sides, so what was told turns over with it and nothing more is said. What was told is shared by the session window
//! and the screens' own windows (detached.rs), whose keys go to the same PC; a window that loses the keyboard forgets
//! it, so the next key tells it again (that PC's may have changed meanwhile, by the person there).
//!
//! A window's events come in batches, and the system's state read at a batch is the state after all of them (Windows:
//! the window's thread has taken their messages from its queue; macOS and X11: the system's own, at least as new): the
//! state at each event is that one turned back over once for each Caps Lock press from it on in the batch.

use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::{Duration, Instant};

use queqiao_core::protocol::Message;
use queqiao_display::WindowEvent;
use queqiao_input::{CAPS_LOCK_SCANCODE, turns_caps_lock_over};

/// Caps Lock's key among the keys held (scancode, extended).
const CAPS_LOCK: (u16, bool) = (CAPS_LOCK_SCANCODE, false);
/// What that PC was told: nothing yet (or forgotten), off, on.
const UNKNOWN: u8 = 0;
const OFF: u8 = 1;
const ON: u8 = 2;
/// How often the windows in front are looked at.
const FRONT_EVERY: Duration = Duration::from_millis(100);

/// What that PC was told last, its Caps Lock presses sent since counted: shared by the windows that send keys there
/// (one has the keyboard at a time).
#[derive(Clone, Default)]
pub(crate) struct CapsLockTold(Arc<AtomicU8>);

impl CapsLockTold {
    fn get(&self) -> Option<bool> {
        match self.0.load(Ordering::Relaxed) {
            OFF => Some(false),
            ON => Some(true),
            _ => None,
        }
    }

    fn set(&self, told: Option<bool>) {
        let value = match told {
            None => UNKNOWN,
            Some(false) => OFF,
            Some(true) => ON,
        };
        self.0.store(value, Ordering::Relaxed);
    }

    /// `Message::CapsLock(here)` unless that PC was told so already.
    pub(crate) fn tell(&self, here: bool) -> Option<Message> {
        if self.get() == Some(here) {
            return None;
        }
        self.set(Some(here));
        Some(Message::CapsLock(here))
    }

    /// Told afresh (the channel opened, a window of this viewer came to the front): `here`, where this PC's state is
    /// known.
    pub(crate) fn again(&self, here: Option<bool>) -> Option<Message> {
        self.set(None);
        here.and_then(|here| self.tell(here))
    }

    /// Before `event` goes to that PC, what goes first: a key going down takes this PC's state (`here`, as it was when
    /// the key came) along where that PC was told otherwise; Caps Lock's own first press (`held`: the keys sent down
    /// and not let go yet) turns what was told over, as it turns that PC's over. The keyboard lost, it is forgotten.
    pub(crate) fn before(
        &self,
        event: &WindowEvent,
        here: Option<bool>,
        held: &HashSet<(u16, bool)>,
    ) -> Option<Message> {
        match *event {
            WindowEvent::Key {
                scancode,
                extended,
                down: true,
            } => {
                let message = here.and_then(|here| self.tell(here));
                if (scancode, extended) == CAPS_LOCK && !held.contains(&CAPS_LOCK) {
                    self.set(self.get().map(|told| !told));
                }
                message
            }
            WindowEvent::FocusLost => {
                self.set(None);
                None
            }
            _ => None,
        }
    }
}

/// Caps Lock here as each of one window's events found it.
#[derive(Default)]
pub(crate) struct CapsLockHere {
    /// At the batch's next event (None: not read, or not known on this system).
    here: Option<bool>,
    /// Whether Caps Lock's key is down here (its press repeated while held turns nothing over).
    held: bool,
}

impl CapsLockHere {
    /// A batch of the window's events comes; `read` tells this PC's state now (after all of them), asked only when a key
    /// goes down among them.
    pub(crate) fn batch(&mut self, events: &[WindowEvent], read: impl FnOnce() -> Option<bool>) {
        self.here = None;
        if !events
            .iter()
            .any(|event| matches!(event, WindowEvent::Key { down: true, .. }))
        {
            return;
        }
        let mut held = self.held;
        let presses = events
            .iter()
            .filter(|event| turns_over(event, &mut held))
            .count();
        self.here = read().map(|after| after != (presses % 2 == 1));
    }

    /// The batch's next event: Caps Lock here when it came (before its own press turns it over).
    pub(crate) fn at(&mut self, event: &WindowEvent) -> Option<bool> {
        let here = self.here;
        if turns_over(event, &mut self.held) {
            self.here = here.map(|on| !on);
        }
        here
    }
}

/// Whether `event` turns Caps Lock over here (its key's first press); `held` kept up to date, the keyboard lost letting
/// go of it.
fn turns_over(event: &WindowEvent, held: &mut bool) -> bool {
    match *event {
        WindowEvent::Key {
            scancode,
            extended,
            down,
        } => turns_caps_lock_over(scancode, extended, down, held),
        WindowEvent::FocusLost => {
            *held = false;
            false
        }
        _ => false,
    }
}

/// Whether a window of this viewer came to the front since the last look (one every [`FRONT_EVERY`]).
pub(crate) struct FrontWatch {
    was: bool,
    next: Instant,
}

impl FrontWatch {
    pub(crate) fn new() -> FrontWatch {
        FrontWatch {
            was: false,
            next: Instant::now(),
        }
    }

    /// `in_front`: whether a window of this viewer is in front (None where the system does not tell).
    pub(crate) fn came(&mut self, now: Instant, in_front: impl FnOnce() -> Option<bool>) -> bool {
        if now < self.next {
            return false;
        }
        self.next = now + FRONT_EVERY;
        let Some(front) = in_front() else {
            return false;
        };
        let came = front && !self.was;
        self.was = front;
        came
    }
}

/// Whether a window of this viewer is in front (its session window, a screen's own, its panels).
#[cfg(any(windows, target_os = "macos"))]
pub(crate) fn in_front() -> Option<bool> {
    Some(queqiao_input::foreground_is_ours())
}

/// Linux's windows do not tell (the next key tells Caps Lock there).
#[cfg(not(any(windows, target_os = "macos")))]
pub(crate) fn in_front() -> Option<bool> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(scancode: u16, down: bool) -> WindowEvent {
        WindowEvent::Key {
            scancode,
            extended: false,
            down,
        }
    }

    const M: u16 = 0x32;

    #[test]
    fn told_once_and_again_only_where_it_differs() {
        let told = CapsLockTold::default();
        let held = HashSet::new();
        assert_eq!(
            told.before(&key(M, true), Some(true), &held),
            Some(Message::CapsLock(true))
        );
        // Told already; a key let go, the mouse, or a state not known say nothing.
        assert_eq!(told.before(&key(M, true), Some(true), &held), None);
        assert_eq!(told.before(&key(M, false), Some(false), &held), None);
        assert_eq!(told.before(&key(M, true), None, &held), None);
        // Turned off here without a key in the window (another program had the keyboard): the next key tells it.
        assert_eq!(
            told.before(&key(M, true), Some(false), &held),
            Some(Message::CapsLock(false))
        );
        // The keyboard lost: told again at the next key, even unchanged.
        assert_eq!(
            told.before(&WindowEvent::FocusLost, Some(false), &held),
            None
        );
        assert_eq!(
            told.before(&key(M, true), Some(false), &held),
            Some(Message::CapsLock(false))
        );
        // The channel open or a window in front: told afresh where known.
        assert_eq!(told.again(Some(false)), Some(Message::CapsLock(false)));
        assert_eq!(told.again(None), None);
        assert_eq!(told.get(), None);
    }

    #[test]
    fn caps_locks_own_press_turns_what_was_told_over() {
        let told = CapsLockTold::default();
        let mut held = HashSet::new();
        assert_eq!(told.again(Some(false)), Some(Message::CapsLock(false)));
        // Its press goes as a key and turns that PC's over: nothing more is said, now or at the next key.
        assert_eq!(told.before(&key(0x3A, true), Some(false), &held), None);
        assert_eq!(told.get(), Some(true));
        held.insert((0x3A, false));
        // Repeated while held: it turns nothing over.
        assert_eq!(told.before(&key(0x3A, true), Some(true), &held), None);
        assert_eq!(told.get(), Some(true));
        held.clear();
        assert_eq!(told.before(&key(M, true), Some(true), &held), None);
        // Out of step before it (that PC's turned over there): put right first, then turned over with it.
        told.set(Some(true));
        assert_eq!(
            told.before(&key(0x3A, true), Some(false), &held),
            Some(Message::CapsLock(false))
        );
        assert_eq!(told.get(), Some(true));
        // An extended 0x3A is not Caps Lock.
        assert_eq!(
            told.before(
                &WindowEvent::Key {
                    scancode: 0x3A,
                    extended: true,
                    down: true
                },
                Some(true),
                &held
            ),
            None
        );
        assert_eq!(told.get(), Some(true));
    }

    #[test]
    fn the_state_at_each_event_counts_back_the_presses_after_it() {
        let mut here = CapsLockHere::default();
        // M, Caps Lock pressed and let go, M: on after them all, so off at the first M.
        let events = [
            key(M, true),
            key(0x3A, true),
            key(0x3A, false),
            key(M, true),
        ];
        here.batch(&events, || Some(true));
        let seen: Vec<_> = events.iter().map(|event| here.at(event)).collect();
        assert_eq!(seen, [Some(false), Some(false), Some(true), Some(true)]);
        // Held and repeated (as Windows repeats it): one press.
        let events = [
            key(0x3A, true),
            key(0x3A, true),
            key(0x3A, true),
            key(M, true),
        ];
        here.batch(&events, || Some(false));
        let seen: Vec<_> = events.iter().map(|event| here.at(event)).collect();
        assert_eq!(seen, [Some(true), Some(false), Some(false), Some(false)]);
        // Still held from the last batch: its repeats turn nothing over.
        let events = [key(0x3A, true), key(M, true), key(0x3A, false)];
        here.batch(&events, || Some(false));
        let seen: Vec<_> = events.iter().map(|event| here.at(event)).collect();
        assert_eq!(seen, [Some(false), Some(false), Some(false)]);
        // Read only when a key goes down; not known where the system does not tell.
        here.batch(&[key(M, false)], || panic!("not read without a key down"));
        assert_eq!(here.at(&key(M, false)), None);
        here.batch(&[key(M, true)], || None);
        assert_eq!(here.at(&key(M, true)), None);
        // The keyboard lost while Caps Lock was held: its next press turns it over again.
        let events = [
            key(0x3A, true),
            WindowEvent::FocusLost,
            key(0x3A, true),
            key(M, true),
        ];
        here.batch(&events, || Some(true));
        let seen: Vec<_> = events.iter().map(|event| here.at(event)).collect();
        assert_eq!(seen, [Some(true), Some(false), Some(false), Some(true)]);
    }

    #[test]
    fn coming_to_the_front_is_seen_once_and_looked_at_now_and_then() {
        let mut front = FrontWatch::new();
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        assert!(front.came(at(0), || Some(true)));
        // Too soon to look again; then still in front: nothing new.
        assert!(!front.came(at(10), || panic!("not looked at so soon")));
        assert!(!front.came(at(200), || Some(true)));
        assert!(!front.came(at(400), || Some(false)));
        assert!(front.came(at(600), || Some(true)));
        // Where the system does not tell, never.
        let mut silent = FrontWatch::new();
        assert!(!silent.came(at(0), || None));
    }
}
