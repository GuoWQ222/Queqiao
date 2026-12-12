//! The Windows session HWND belongs to the UI thread from the first paint through playback.
//! Network setup is done on workers. Input received during setup must never reach the peer.
use crate::options::{Options, Then};
use queqiao_core::protocol::StartupScreen;
use queqiao_core::text::tr;
use queqiao_core::viewer_settings::{SessionChoices, SuperScreenChoice};
use queqiao_display::Window;
use std::time::{Duration, Instant};

pub(crate) struct Opening {
    pub window: Window,
    pub started: Instant,
    pub restoring: Option<SuperScreenChoice>,
    full_screen: bool,
    pub cancelled: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl Opening {
    pub fn new(
        options: &Options,
        started: Instant,
        lines: &mut Vec<String>,
    ) -> Result<Option<Self>, String> {
        if !options.opened || !matches!(options.then, None | Some(Then::Watch)) {
            return Ok(None);
        }
        let Some(id) = options.device.as_deref() else {
            return Ok(None);
        };
        let (saved, _) = SessionChoices::load_for(Some(id));
        let kept = saved.window().filter(|_| options.width.is_none());
        let width = options.width.unwrap_or(1280);
        let title = tr("Queqiao");
        let mut window = match kept {
            Some(k) if k.maximized => Window::new_maximized(title, width, width * 9 / 16),
            Some(k) => Window::new(title, k.size.0 as i32, k.size.1 as i32),
            None => Window::new(title, width, width * 9 / 16),
        }
        .map_err(|e| format!("window: {}", crate::platform::describe(e)))?;
        if let Some(k) = kept.filter(|k| !k.maximized) {
            window.set_client_size(k.size.0, k.size.1);
        }
        window.set_screen_tabs(title, &[], 0, false);
        window.set_connecting(true);
        window.take_keyboard_from_queqiao();
        window.pump();
        lines.push(format!(
            "viewer startup: session window shown after {} ms",
            started.elapsed().as_millis()
        ));
        let full_screen = options.full_screen || kept.is_some_and(|k| k.full_screen);
        Ok(Some(Self {
            window,
            started,
            restoring: None,
            full_screen,
            cancelled: Default::default(),
        }))
    }

    pub fn identify(&self, name: &str) {
        self.window.set_title(&format!("Queqiao - {name}"));
        self.window.set_screen_tabs(name, &[], 0, false);
    }

    pub fn requested_screen(&mut self, options: &Options) -> Option<StartupScreen> {
        if options.then.is_some() {
            return None;
        }
        let mut saved = SuperScreenChoice::load(options.device.as_deref()?);
        // Keep the title bar (including Close) during setup. Use the eventual
        // monitor dimensions when restoring a full-screen window.
        let size = self
            .window
            .monitor_rect()
            .filter(|_| self.full_screen)
            .map(|r| ((r.right - r.left) as u32, (r.bottom - r.top) as u32))
            .unwrap_or_else(|| self.window.client_size());
        let screen = startup_screen(&mut saved, size, self.window.dpi())?;
        self.restoring = Some(saved);
        Some(screen)
    }

    /// Keep the previous fail-safe: only re-arm after a confirmed, presented picture.
    pub fn acknowledged(&mut self, id: &str, accepted: bool, lines: &mut Vec<String>) {
        if !accepted {
            self.restoring = None;
        } else if let Some(saved) = &self.restoring {
            let off = SuperScreenChoice {
                scale: saved.scale,
                ..Default::default()
            };
            if let Err(e) = off.save(id) {
                lines.push(format!("super screen: not kept: {e}"));
            }
            lines.push("viewer startup: Super Screen acknowledged in hello".into());
        }
    }
}

fn startup_screen(
    saved: &mut SuperScreenChoice,
    client: (u32, u32),
    dpi: u32,
) -> Option<StartupScreen> {
    let mut size = saved.size()?;
    if saved.fit {
        size = crate::session::super_fit(client);
        saved.set_fit(size);
    }
    let scale = if crate::control::SUPER_SCALES.contains(&saved.scale) {
        saved.scale
    } else {
        crate::control::automatic_scale(size, client, dpi)
    };
    Some(StartupScreen {
        width: size.0,
        height: size.1,
        scale,
    })
}

/// A closed window cancels the rest of the launch. A pending worker owns no window
/// and cannot dispatch input, begin another stage or take over the UI.
pub(crate) fn during<T: Send>(
    opening: &mut Option<Opening>,
    work: impl FnOnce() -> T + Send,
) -> Option<T> {
    let Some(opening) = opening else {
        return Some(work());
    };
    let mut open = || {
        let alive = opening.window.pump();
        if !alive {
            opening
                .cancelled
                .store(true, std::sync::atomic::Ordering::Relaxed);
        }
        drop(opening.window.take_events());
        alive
    };
    if !open() {
        return None;
    }
    std::thread::scope(|scope| {
        use std::sync::mpsc::{RecvTimeoutError, sync_channel};
        let (tx, rx) = sync_channel(1);
        scope.spawn(move || {
            let _ = tx.send(work());
        });
        loop {
            match rx.recv_timeout(Duration::from_millis(8)) {
                Ok(value) => return open().then_some(value),
                Err(RecvTimeoutError::Disconnected) => return None,
                Err(RecvTimeoutError::Timeout) if !open() => return None,
                Err(RecvTimeoutError::Timeout) => {}
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_respects_off_fixed_fit_scale_and_even_dimensions() {
        let mut saved = SuperScreenChoice::default();
        assert_eq!(startup_screen(&mut saved, (1024, 768), 96), None);
        saved.set_size(Some((2560, 1440)));
        saved.scale = 150;
        assert_eq!(
            startup_screen(&mut saved, (1280, 720), 96).unwrap().word(),
            "super=2560x1440x150"
        );
        saved.set_fit((1024, 768));
        saved.scale = 0;
        let on = startup_screen(&mut saved, (1919, 1079), 96).unwrap();
        assert_eq!((on.width, on.height), (1918, 1078));
        assert!(saved.fit);
        assert_eq!(saved.size(), Some((1918, 1078)));
    }
}
