//! What capture's callbacks (on a dispatch queue of their own) hand to the session's thread: the newest picture not yet
//! taken, how many were merged into it, the newest picture of all (for snapshots), why the stream stopped, and what
//! else the stream sent (frames without a new picture, by kind: what a capture that gives no picture is asked about).

use std::collections::BTreeMap;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use super::Surface;

/// A changed area of a frame, in the frame's pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DirtyRect {
    pub left: i32,
    pub top: i32,
    pub width: u32,
    pub height: u32,
}

/// More changed areas than this are taken as the whole frame.
const MOST_RECTS: usize = 64;

/// A picture capture delivered.
pub(crate) struct Delivered {
    pub surface: Surface,
    /// When it reached the screen (`qpc_now`'s clock).
    pub present_qpc: i64,
    /// What changed since the picture before (empty: unknown, the whole frame).
    pub dirty: Vec<DirtyRect>,
}

#[derive(Default)]
struct State {
    latest: Option<Delivered>,
    /// Pictures merged into `latest` since the last was taken.
    merged: u32,
    /// The newest picture, taken or not.
    last: Option<Surface>,
    /// Why the stream stopped, and whether capturing should start again.
    stopped: Option<(String, bool)>,
    /// Pictures delivered so far.
    delivered: u32,
    /// Frames the stream sent that were not delivered, by why (e.g. "idle": nothing changed).
    passed_over: BTreeMap<&'static str, u32>,
}

#[derive(Default)]
pub(crate) struct Shared {
    state: Mutex<State>,
    arrived: Condvar,
}

impl Shared {
    pub(crate) fn new() -> Arc<Shared> {
        Arc::new(Shared::default())
    }

    /// A new picture: it replaces one not yet taken, keeping that one's time (the change waited since then) and
    /// adding its changed areas.
    pub(crate) fn deliver(&self, mut picture: Delivered) {
        let Ok(mut state) = self.state.lock() else {
            return;
        };
        if let Some(earlier) = state.latest.take() {
            picture.present_qpc = picture.present_qpc.min(earlier.present_qpc);
            picture.dirty = merge_dirty(earlier.dirty, picture.dirty);
        }
        state.merged += 1;
        state.delivered = state.delivered.saturating_add(1);
        state.last = Some(picture.surface.clone());
        state.latest = Some(picture);
        self.arrived.notify_all();
    }

    /// A frame the stream sent that is not delivered (`why`: its kind, e.g. "idle").
    pub(crate) fn pass_over(&self, why: &'static str) {
        if let Ok(mut state) = self.state.lock() {
            let count = state.passed_over.entry(why).or_default();
            *count = count.saturating_add(1);
        }
    }

    /// What the stream sent so far, for a capture that gave no picture: "nothing", or the frames by kind (e.g.
    /// "5 frames: 4 idle, 1 without a picture"), and why it stopped if it did.
    pub(crate) fn heard(&self) -> String {
        let Ok(state) = self.state.lock() else {
            return "a callback panicked".into();
        };
        let frames = state.delivered + state.passed_over.values().sum::<u32>();
        let mut kinds: Vec<String> = state
            .passed_over
            .iter()
            .map(|(why, count)| format!("{count} {why}"))
            .collect();
        if state.delivered > 0 {
            kinds.insert(0, format!("{} with a picture", state.delivered));
        }
        let mut text = match frames {
            0 => "nothing".to_string(),
            1 => format!("1 frame: {}", kinds.join(", ")),
            _ => format!("{frames} frames: {}", kinds.join(", ")),
        };
        if let Some((why, _)) = &state.stopped {
            text.push_str(&format!("; it stopped: {why}"));
        }
        text
    }

    /// The stream stopped (`restart`: capturing may start again).
    pub(crate) fn stop(&self, why: String, restart: bool) {
        if let Ok(mut state) = self.state.lock() {
            state.stopped.get_or_insert((why, restart));
            self.arrived.notify_all();
        }
    }

    /// Takes the newest picture, waiting up to `wait` for one; with how many pictures it stands for. An error (and
    /// whether to start again) once the stream stopped.
    pub(crate) fn take(&self, wait: Duration) -> Result<Option<(Delivered, u32)>, (String, bool)> {
        let deadline = Instant::now() + wait;
        let Ok(mut state) = self.state.lock() else {
            return Err(("capture: a callback panicked".into(), true));
        };
        loop {
            if let Some(picture) = state.latest.take() {
                let merged = std::mem::take(&mut state.merged).max(1);
                return Ok(Some((picture, merged)));
            }
            if let Some(stopped) = &state.stopped {
                return Err(stopped.clone());
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(None);
            }
            state = match self.arrived.wait_timeout(state, left) {
                Ok((state, _)) => state,
                Err(_) => return Err(("capture: a callback panicked".into(), true)),
            };
        }
    }

    /// The newest picture, waiting up to `wait` for the first one.
    pub(crate) fn last(&self, wait: Duration) -> Option<Surface> {
        let deadline = Instant::now() + wait;
        let mut state = self.state.lock().ok()?;
        loop {
            if let Some(last) = &state.last {
                return Some(last.clone());
            }
            if state.stopped.is_some() {
                return None;
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return None;
            }
            state = self.arrived.wait_timeout(state, left).ok()?.0;
        }
    }
}

/// The changed areas of two pictures merged into one: empty (the whole frame) when either is, or when there are too
/// many to be worth listing.
pub(crate) fn merge_dirty(mut earlier: Vec<DirtyRect>, later: Vec<DirtyRect>) -> Vec<DirtyRect> {
    if earlier.is_empty() || later.is_empty() || earlier.len() + later.len() > MOST_RECTS {
        return Vec::new();
    }
    earlier.extend(later);
    earlier
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(left: i32) -> DirtyRect {
        DirtyRect {
            left,
            top: 0,
            width: 10,
            height: 10,
        }
    }

    #[test]
    fn what_the_stream_sent_is_told() {
        let shared = Shared::new();
        assert_eq!(shared.heard(), "nothing");
        shared.pass_over("idle");
        assert_eq!(shared.heard(), "1 frame: 1 idle");
        shared.pass_over("idle");
        shared.pass_over("without a picture");
        assert_eq!(shared.heard(), "3 frames: 2 idle, 1 without a picture");
        shared.stop("ScreenCaptureKit stopped: no (code -3805)".into(), true);
        assert_eq!(
            shared.heard(),
            "3 frames: 2 idle, 1 without a picture; it stopped: ScreenCaptureKit stopped: no (code -3805)"
        );
    }

    #[test]
    fn changed_areas_add_up_until_they_are_the_whole_frame() {
        assert_eq!(
            merge_dirty(vec![rect(0)], vec![rect(20)]),
            vec![rect(0), rect(20)]
        );
        // Either unknown: the whole frame.
        assert!(merge_dirty(Vec::new(), vec![rect(20)]).is_empty());
        assert!(merge_dirty(vec![rect(0)], Vec::new()).is_empty());
        // Too many to list: the whole frame.
        assert!(merge_dirty(vec![rect(0); 40], vec![rect(1); 40]).is_empty());
    }
}
