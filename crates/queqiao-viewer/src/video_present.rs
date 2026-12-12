use std::time::{Duration, Instant};

#[cfg(any(windows, target_os = "macos"))]
use queqiao_display::Placement;

pub(crate) struct Shown {
    #[cfg(any(windows, target_os = "macos"))]
    pub(crate) placement: Placement,
    pub(crate) stamp: Option<(u64, Instant)>,
    #[cfg(windows)]
    pub(crate) hdr: bool,
    pub(crate) finished: Instant,
    pub(crate) elapsed: Duration,
}

pub(crate) enum Report {
    Shown(Shown),
    Failed {
        #[cfg(windows)]
        hdr: bool,
        error: String,
    },
}
