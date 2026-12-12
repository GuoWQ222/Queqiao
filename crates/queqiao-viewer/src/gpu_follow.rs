//! Keep presentation on the adapter driving the current monitor. GPU discovery and
//! decoder preparation run in the background while the old adapter keeps drawing.

use std::sync::mpsc;
use std::time::{Duration, Instant};

use queqiao_capture::{Context, Device};
use queqiao_codec::DecoderChoice;
use queqiao_core::protocol::VideoCodec;
use queqiao_display::Window;
use windows::Win32::Foundation::LUID;
use windows::Win32::Graphics::Dxgi::{IDXGIAdapter1, IDXGIDevice};
use windows::Win32::Graphics::Gdi::{HMONITOR, MONITOR_DEFAULTTONEAREST, MonitorFromWindow};
use windows::core::Interface;

use crate::platform::describe;
use crate::win_decode::{DECODE_DEADLINE, Decoder};
use crate::win_present::{Presentation, Rebuilt};

const LOOK_EVERY: Duration = Duration::from_millis(250);
const FORCED_MOVES: [Duration; 2] = [Duration::from_secs(4), Duration::from_secs(8)];

pub(crate) enum Change {
    Moved {
        device: Device,
        decoder: Decoder,
        codec: VideoCodec,
        hevc_caps: u8,
        line: String,
    },
    Stayed(String),
}

struct Candidate {
    device: Device,
    context: Context,
    decoder: Decoder,
    codec: VideoCodec,
    hevc_caps: u8,
}

enum Destination {
    Own(String),
    Other {
        name: String,
        source: Result<Candidate, String>,
    },
    Unknown,
}

enum Pending {
    Probe {
        codec: VideoCodec,
        since: Instant,
        result: mpsc::Receiver<Destination>,
    },
    Rebuild {
        target: Option<Candidate>,
        name: String,
        flip: bool,
        result: mpsc::Receiver<Rebuilt>,
    },
}

pub(crate) struct GpuFollow {
    monitor: Option<HMONITOR>,
    next_look: Instant,
    blit: bool,
    made: Instant,
    forced_moves: usize,
    pending: Option<Pending>,
}

impl GpuFollow {
    pub(crate) fn new() -> Self {
        let now = Instant::now();
        Self {
            monitor: None,
            next_look: now,
            blit: false,
            made: now,
            forced_moves: 0,
            pending: None,
        }
    }

    pub(crate) fn step(
        &mut self,
        window: &Window,
        presenter: &mut Presentation,
        device: &Device,
        codec: VideoCodec,
    ) -> Result<Option<Change>, String> {
        use mpsc::TryRecvError::{Disconnected, Empty};
        if let Some(pending) = self.pending.take() {
            return match pending {
                Pending::Probe {
                    codec: probed,
                    since,
                    result,
                } => {
                    if probed != codec {
                        self.monitor = None;
                        return Ok(None);
                    }
                    match result.try_recv() {
                        Ok(destination) => Ok(self.prepare(window, presenter, destination)),
                        Err(Empty) if since.elapsed() < DECODE_DEADLINE * 3 => {
                            self.pending = Some(Pending::Probe {
                                codec,
                                since,
                                result,
                            });
                            Ok(None)
                        }
                        _ => Ok(self.prepare(
                            window,
                            presenter,
                            Destination::Other {
                                name: "another GPU".into(),
                                source: Err("GPU preparation stalled".into()),
                            },
                        )),
                    }
                }
                Pending::Rebuild {
                    target,
                    name,
                    flip,
                    result,
                } => match result.try_recv() {
                    Ok(Ok(fallback)) => {
                        let changed_gpu = target.is_some() && fallback.is_none();
                        presenter.rebuilt(changed_gpu);
                        self.blit = fallback.is_some() || !flip;
                        if let Some(Candidate {
                            device,
                            decoder,
                            codec,
                            hevc_caps,
                            ..
                        }) = target.filter(|_| changed_gpu)
                        {
                            let line = format!(
                                "the window is on a screen of {name}: drawing there now (decoder {})",
                                decoder.name()
                            );
                            Ok(Some(Change::Moved {
                                device,
                                decoder,
                                codec,
                                hevc_caps,
                                line,
                            }))
                        } else {
                            let line = if let Some(error) = fallback {
                                format!(
                                    "the window is on a screen of {name} ({error}): drawing in the blit model"
                                )
                            } else {
                                name
                            };
                            Ok(Some(Change::Stayed(line)))
                        }
                    }
                    Ok(Err(error)) => Err(format!("presenter: {error}")),
                    Err(Disconnected) => {
                        Err("the presentation worker stopped during GPU migration".into())
                    }
                    Err(Empty) => {
                        self.pending = Some(Pending::Rebuild {
                            target,
                            name,
                            flip,
                            result,
                        });
                        Ok(None)
                    }
                },
            };
        }

        let now = Instant::now();
        if now < self.next_look || queqiao_core::forced("adapter").as_deref() == Some("warp") {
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
        let try_another = forced_move && self.forced_moves == 0;
        self.forced_moves += usize::from(forced_move);
        let monitor = monitor.0 as usize;
        let device = device.clone();
        let (send, result) = mpsc::sync_channel(1);
        std::thread::Builder::new()
            .name("queqiao-monitor".into())
            .spawn(move || {
                let destination = probe(&device, HMONITOR(monitor as _), codec, try_another);
                let _ = send.send(destination);
            })
            .map_err(|error| format!("start GPU discovery: {error}"))?;
        self.pending = Some(Pending::Probe {
            codec,
            since: now,
            result,
        });
        Ok(None)
    }

    fn prepare(
        &mut self,
        window: &Window,
        presenter: &mut Presentation,
        destination: Destination,
    ) -> Option<Change> {
        let (target, name, flip) = match destination {
            Destination::Own(name) if self.blit => (
                None,
                format!("the window is on a screen of {name}: the flip model again"),
                true,
            ),
            Destination::Own(name) => {
                return Some(Change::Stayed(format!(
                    "the window is on a screen of {name}, the GPU it draws with"
                )));
            }
            Destination::Other {
                name,
                source: Ok(candidate),
            } => (Some(candidate), name, true),
            Destination::Other {
                name,
                source: Err(error),
            } => {
                let line = format!(
                    "the window is on a screen of {name} ({error}): drawing in the blit model"
                );
                if self.blit {
                    return Some(Change::Stayed(line));
                }
                (None, line, false)
            }
            Destination::Unknown => {
                return Some(Change::Stayed(
                    "the window is on a screen no GPU lists as its own: drawn as before".into(),
                ));
            }
        };
        let gpu = target
            .as_ref()
            .map(|candidate| (candidate.device.clone(), candidate.context.clone()));
        let result = presenter.rebuild(window, gpu, flip);
        self.pending = Some(Pending::Rebuild {
            target,
            name,
            flip,
            result,
        });
        None
    }
}

fn probe(device: &Device, monitor: HMONITOR, codec: VideoCodec, try_another: bool) -> Destination {
    let device_luid = || -> Option<LUID> {
        let adapter = unsafe { device.cast::<IDXGIDevice>().ok()?.GetAdapter().ok()? };
        Some(unsafe { adapter.GetDesc().ok()? }.AdapterLuid)
    };
    let ours = device_luid();
    let luid = |adapter: &IDXGIAdapter1| Some(unsafe { adapter.GetDesc1().ok()? }.AdapterLuid);
    let forced = try_another
        .then(|| {
            queqiao_capture::gpus_by_preference()
                .into_iter()
                .find(|(adapter, _)| luid(adapter) != ours)
        })
        .flatten();
    let Some((adapter, name)) = forced.or_else(|| queqiao_capture::screen_gpu(monitor)) else {
        return Destination::Unknown;
    };
    if luid(&adapter).is_some_and(|luid| Some(luid) == ours) {
        return Destination::Own(name);
    }
    let source = crate::platform::create_device_on(&adapter, name.clone()).and_then(
        |(device, context, _)| {
            let mut decoder =
                Decoder::with_codec(codec, &device, DecoderChoice::from_env()).map_err(describe)?;
            decoder.wait_until_open(DECODE_DEADLINE).map_err(describe)?;
            let hevc_caps = queqiao_codec::hevc_decode_caps(&device, &context);
            Ok(Candidate {
                device,
                context,
                decoder,
                codec,
                hevc_caps,
            })
        },
    );
    Destination::Other { name, source }
}
