//! Relate the ordered control replies to pictures actually shown in the session window.
use std::time::{Duration, Instant};

#[derive(Default)]
pub(crate) struct ScreenSwitch {
    outstanding: usize,
    boundary: Option<u64>,
    presentation: Option<(Option<u64>, Outcome, Instant)>,
    last_shown: Option<u64>,
}

#[derive(Debug, PartialEq)]
pub(crate) enum Outcome {
    Keep,
    Failed(String),
}

impl ScreenSwitch {
    pub fn requested(&mut self) {
        self.outstanding += 1;
        self.presentation = None;
    }
    pub fn settled(&self) -> bool {
        self.outstanding == 0
    }
    pub fn boundary(&mut self, value: u64) {
        self.boundary = Some(value);
    }
    /// Earlier answers are still consumed but cannot confirm the latest choice.
    pub fn answered(&mut self, on: bool, note: &str, now: Instant) -> Option<Outcome> {
        let boundary = self.boundary.take();
        self.outstanding = self.outstanding.saturating_sub(1);
        if self.outstanding > 0 {
            return None;
        }
        self.presentation = None;
        let outcome = if !note.is_empty() {
            let reason = queqiao_core::text::tr_known(note);
            if on || boundary.is_none() || note == queqiao_core::protocol::SUPER_RESTORE_FAILED {
                return Some(Outcome::Failed(reason));
            }
            Outcome::Failed(reason)
        } else if on {
            Outcome::Keep
        } else {
            return None;
        };
        self.presentation = Some((boundary, outcome, now));
        // RTP can arrive before its ordered control reply. Only a timestamp from the new agent can prove that case.
        if let (Some(first), Some(last)) = (boundary, self.last_shown)
            && at_or_after(last, first)
        {
            return self.finish();
        }
        None
    }
    pub fn presented(&mut self, stamp: u64) -> Option<Outcome> {
        self.last_shown = Some(stamp);
        if let Some((first, _, _)) = &self.presentation
            && first.is_none_or(|first| at_or_after(stamp, first))
        {
            return self.finish();
        }
        None
    }
    fn finish(&mut self) -> Option<Outcome> {
        let (_, mut outcome, _) = self.presentation.take()?;
        if let Outcome::Failed(reason) = &mut outcome {
            reason.push('\n');
            reason.push_str(queqiao_core::text::tr(
                "The ordinary screen is back. You can continue controlling it.",
            ));
        }
        Some(outcome)
    }
    pub fn expired(&mut self, now: Instant) -> Option<Outcome> {
        if self
            .presentation
            .as_ref()
            .is_some_and(|(_, outcome, then)| {
                matches!(outcome, Outcome::Failed(_))
                    && now.duration_since(*then) >= Duration::from_secs(6)
            })
            && let Some((_, Outcome::Failed(mut reason), _)) = self.presentation.take()
        {
            reason.push('\n');
            reason.push_str(queqiao_core::text::tr(
                "The ordinary screen has not appeared yet. Try reconnecting.",
            ));
            return Some(Outcome::Failed(reason));
        }
        None
    }
}
fn at_or_after(stamp: u64, first: u64) -> bool {
    (stamp as u32).wrapping_sub(first as u32) < (1 << 31)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rollback_requires_the_presented_frame_in_either_delivery_order() {
        let mut switch = ScreenSwitch::default();
        let now = Instant::now();
        switch.requested();
        switch.presented(199);
        switch.boundary(200);
        assert_eq!(switch.answered(false, "failed", now), None);
        assert_eq!(switch.presented(199), None);
        assert!(
            matches!(switch.presented(201),Some(Outcome::Failed(reason)) if reason.contains(queqiao_core::text::tr("The ordinary screen is back. You can continue controlling it.")))
        );
        switch.requested();
        switch.presented(225);
        switch.boundary(220);
        assert_eq!(switch.answered(true, "", now), Some(Outcome::Keep));
    }
    #[test]
    fn rapid_requests_and_legacy_peers() {
        let mut switch = ScreenSwitch::default();
        let now = Instant::now();
        switch.requested();
        switch.requested();
        switch.boundary(22);
        assert_eq!(switch.answered(true, "", now), None);
        assert_eq!(switch.presented(25), None);
        assert_eq!(switch.answered(true, "", now), None);
        assert_eq!(switch.presented(26), Some(Outcome::Keep));
    }
    #[test]
    fn failure_without_a_new_picture_never_reports_recovery() {
        let mut switch = ScreenSwitch::default();
        let now = Instant::now();
        switch.requested();
        switch.boundary(200);
        assert_eq!(switch.answered(false, "failed", now), None);
        assert!(
            matches!(switch.expired(now+Duration::from_secs(7)),Some(Outcome::Failed(s)) if s.ends_with(queqiao_core::text::tr("The ordinary screen has not appeared yet. Try reconnecting.")))
        );
        assert_eq!(switch.presented(202), None);
        switch.boundary(203);
        assert!(matches!(
            switch.answered(false, queqiao_core::protocol::SUPER_RESTORE_FAILED, now),
            Some(Outcome::Failed(_))
        ));
    }
}
