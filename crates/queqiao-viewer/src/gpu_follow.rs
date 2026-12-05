//! A window draws on the GPU that shows the screen it is on (Windows).
//!
//! The viewer's device is made on the GPU that shows the main screen (win.rs' `create_device`), where its windows
//! open. A laptop's screen and a monitor on its HDMI port are often shown by different GPUs (the processor's, and an
//! NVIDIA one). A window moved to the monitor of the other GPU was then still drawn on the first, and Windows carried
//! its pictures across. On such a laptop the window went white, at once or after a while (the user's report,
//! 2026-12-05): the pictures came and were decoded, but Windows showed the window's own empty surface instead of its
//! flip-model swap chain, while a window of the same session on the laptop's own screen went on.
//!
//! So a window looks at its screen (every quarter second; the GPUs only when the screen changed). On a screen of
//! another GPU it takes a device there, with its decoder and presenter, and the pictures go on from a keyframe. Where
//! that GPU cannot draw it (no device, no decoder for the codec in use) it stays on its GPU with a blit-model swap
//! chain, which Windows copies across GPUs as it does any window's drawing; back on a screen of its own GPU it takes
//! the flip model again. Each screen's GPU goes into the session's log.

use std::time::{Duration, Instant};

use queqiao_capture::{Context, Device};
use queqiao_codec::{DecoderChoice, H264Decoder};
use queqiao_core::protocol::VideoCodec;
use queqiao_display::{Presenter, Window};
use windows::Win32::Foundation::LUID;
use windows::Win32::Graphics::Dxgi::{IDXGIAdapter1, IDXGIDevice};
use windows::Win32::Graphics::Gdi::{HMONITOR, MONITOR_DEFAULTTONEAREST, MonitorFromWindow};
use windows::core::Interface;

use crate::platform::describe;

/// How often the window's screen is looked at.
const LOOK_EVERY: Duration = Duration::from_millis(250);

/// Tests (QUEQIAO_FORCE=gpu:other): this long after the window was made it is taken for being on a screen another GPU
/// shows, and after the second for being back on its own screen, so a PC with one monitor goes through both moves
/// while the pictures come.
const FORCED_MOVES: [Duration; 2] = [Duration::from_secs(4), Duration::from_secs(8)];

/// What changed for a window that came to another screen.
pub(crate) enum Change {
    /// It draws on that screen's GPU now: the device and a decoder there for the codec in use (the presenter draws
    /// with that device already). The pictures of the device before are no longer shown; the next from a keyframe.
    Moved {
        device: Device,
        context: Context,
        decoder: H264Decoder,
        line: String,
    },
    /// The same device as before (its presenter perhaps made again in another model): a line for the log.
    Stayed(String),
}

pub(crate) struct GpuFollow {
    /// The screen the window was on at the last look (none yet: the first look tells which GPU shows it).
    monitor: Option<HMONITOR>,
    next_look: Instant,
    /// The presenter was made in the blit model for a screen of another GPU.
    blit: bool,
    made: Instant,
    /// Of FORCED_MOVES, how many were made.
    forced_moves: usize,
}

/// The GPU of a device.
fn device_luid(device: &Device) -> Option<LUID> {
    let adapter = unsafe { device.cast::<IDXGIDevice>().ok()?.GetAdapter() }.ok()?;
    Some(unsafe { adapter.GetDesc() }.ok()?.AdapterLuid)
}

fn adapter_luid(adapter: &IDXGIAdapter1) -> Option<LUID> {
    Some(unsafe { adapter.GetDesc1() }.ok()?.AdapterLuid)
}

impl GpuFollow {
    pub(crate) fn new() -> Self {
        GpuFollow {
            monitor: None,
            next_look: Instant::now(),
            blit: false,
            made: Instant::now(),
            forced_moves: 0,
        }
    }

    /// What to change for `window`, drawn by `presenter` with `device` and a decoder for `codec`, now that it is on
    /// another screen (None: it is not, or not looked at yet). An error: no presenter could be made at all.
    pub(crate) fn step(
        &mut self,
        window: &Window,
        presenter: &mut Presenter,
        device: &Device,
        context: &Context,
        codec: VideoCodec,
    ) -> Result<Option<Change>, String> {
        let now = Instant::now();
        if now < self.next_look {
            return Ok(None);
        }
        self.next_look = now + LOOK_EVERY;
        let monitor = unsafe { MonitorFromWindow(window.hwnd(), MONITOR_DEFAULTTONEAREST) };
        let forced_move = queqiao_core::forced("gpu").as_deref() == Some("other")
            && FORCED_MOVES
                .get(self.forced_moves)
                .is_some_and(|after| now >= self.made + *after);
        if monitor.is_invalid() || (self.monitor == Some(monitor) && !forced_move) {
            return Ok(None);
        }
        self.monitor = Some(monitor);
        // Tests: first to another GPU than the device's (the first by preference), then back to the screen's own.
        let forced = forced_move
            .then(|| {
                self.forced_moves += 1;
                let ours = device_luid(device);
                queqiao_capture::gpus_by_preference()
                    .into_iter()
                    .find(|(adapter, _)| adapter_luid(adapter) != ours)
                    .filter(|_| self.forced_moves == 1)
            })
            .flatten();
        let Some((adapter, name)) = forced.or_else(|| queqiao_capture::screen_gpu(monitor)) else {
            return Ok(Some(Change::Stayed(
                "the window is on a screen no GPU lists as its own: drawn as before".into(),
            )));
        };
        let presenter_error =
            |error: windows::core::Error| format!("presenter: {}", describe(error));
        if adapter_luid(&adapter).is_some_and(|luid| Some(luid) == device_luid(device)) {
            // Back on a screen of its own GPU: the flip model again, where it was left for another GPU's screen.
            if !std::mem::take(&mut self.blit) {
                return Ok(Some(Change::Stayed(format!(
                    "the window is on a screen of {name}, the GPU it draws with"
                ))));
            }
            presenter
                .rebuild(device, context, window, true)
                .map_err(presenter_error)?;
            return Ok(Some(Change::Stayed(format!(
                "the window is on a screen of {name}, the GPU it draws with: the flip model again"
            ))));
        }
        let there = crate::platform::create_device_on(&adapter, name.clone()).and_then(
            |(device, context, _)| {
                H264Decoder::with_codec(codec, &device, &context, DecoderChoice::from_env())
                    .map(|decoder| (device, context, decoder))
                    .map_err(|error| format!("a decoder for {}: {}", codec.name(), describe(error)))
            },
        );
        // Why it cannot draw there, and whether its presenter is gone (the swap chain let go of for that GPU).
        let (why, gone) = match there {
            Ok((new_device, new_context, decoder)) => {
                match presenter.rebuild(&new_device, &new_context, window, true) {
                    Ok(()) => {
                        self.blit = false;
                        let line = format!(
                            "the window is on a screen of {name}: drawing there now (decoder {})",
                            decoder.name()
                        );
                        return Ok(Some(Change::Moved {
                            device: new_device,
                            context: new_context,
                            decoder,
                            line,
                        }));
                    }
                    Err(error) => (format!("no presenter there: {}", describe(error)), true),
                }
            }
            Err(error) => (error, false),
        };
        // Drawn on by the GPU it has, Windows copying the pictures across: the blit model.
        if !gone && (self.blit || !presenter.flip_model()) {
            return Ok(Some(Change::Stayed(format!(
                "the window is on a screen of {name} ({why}): drawn as before"
            ))));
        }
        presenter
            .rebuild(device, context, window, false)
            .map_err(presenter_error)?;
        self.blit = true;
        Ok(Some(Change::Stayed(format!(
            "the window is on a screen of {name} ({why}): drawn as before, in the blit model"
        ))))
    }
}
