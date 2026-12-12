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

pub(crate) fn compatible_fullscreen(
    preference: Option<bool>,
    adapter: &str,
    super_screen: bool,
    hdr_requested: bool,
) -> bool {
    preference.unwrap_or_else(|| {
        super_screen && !hdr_requested && adapter == "NVIDIA GeForce RTX 3050 Laptop GPU"
    })
}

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
    compatible: bool,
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
            compatible: false,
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
        compatible_fullscreen: bool,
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
        let compatible = compatible_fullscreen && window.is_full_screen();
        let mode_changed = self.compatible != compatible;
        if mode_changed {
            self.compatible = compatible;
            self.monitor = None;
            self.next_look = now;
        }
        let warp = queqiao_core::forced("adapter").as_deref() == Some("warp");
        if warp && mode_changed {
            return Ok(self.prepare(window, presenter, Destination::Own("WARP".into())));
        }
        if now < self.next_look || warp {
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
            Destination::Own(name) if self.blit != self.compatible => (
                None,
                format!("the window is on a screen of {name}: {}", if self.compatible {
                    "full-screen compatibility, using the blit model"
                } else { "the flip model again" }),
                !self.compatible,
            ),
            Destination::Own(name) => {
                return Some(Change::Stayed(format!(
                    "the window is on a screen of {name}, the GPU it draws with"
                )));
            }
            Destination::Other {
                name,
                source: Ok(candidate),
            } => (Some(candidate), name, !self.compatible),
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
            Destination::Unknown if self.compatible && !self.blit => (
                None, "unidentified output: full-screen compatibility, using the blit model".into(), false,
            ),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn automatic_compatibility_is_scoped_to_the_reported_sdr_setup() {
        let gpu = "NVIDIA GeForce RTX 3050 Laptop GPU";
        assert!(compatible_fullscreen(None, gpu, true, false));
        assert!(!compatible_fullscreen(None, gpu, false, false));
        assert!(!compatible_fullscreen(None, gpu, true, true));
        assert!(!compatible_fullscreen(None, "NVIDIA GeForce RTX 5080", true, false));
        assert!(!compatible_fullscreen(Some(false), gpu, true, false));
        assert!(compatible_fullscreen(Some(true), "other", false, false));
    }

    #[test]
    #[ignore = "requires an interactive Windows desktop and DXGI flip-model support"]
    fn compatible_fullscreen_rebuilds_the_swap_chain_and_restores_it_on_exit() {
        let mut window = Window::new_hidden("Queqiao presentation test", 640, 480).unwrap();
        let (mut device, context, adapter) = crate::platform::create_device().unwrap();
        let mut presenter = Presentation::new(&device, &context, &window).unwrap();
        let mut follow = GpuFollow::new();
        let pixels = (0..64 * 48)
            .flat_map(|i| {
                [
                    if i % 64 < 32 { 255 } else { 0 },
                    if i / 64 < 24 { 255 } else { 0 },
                    0,
                    255,
                ]
            })
            .collect();
        let picture = crate::win_decode::Picture::bgra_for_test(64, 48, pixels);
        let reported_gpu = "NVIDIA GeForce RTX 3050 Laptop GPU";
        for (fullscreen, super_screen) in [
            (false, true), (true, true), (false, true), (false, false),
            (true, false), (true, true), (true, false), (false, false),
        ] {
            window.set_full_screen(fullscreen);
            assert_eq!(window.is_full_screen(), fullscreen);
            let expected = if fullscreen && super_screen {
                "blit model"
            } else {
                "flip model"
            };
            let start = Instant::now();
            loop {
                window.pump();
                if let Some(Change::Moved { device: next, .. }) = follow
                    .step(&window, &mut presenter, &device, VideoCodec::H265,
                          compatible_fullscreen(None, reported_gpu, super_screen, false))
                    .unwrap()
                {
                    device = next;
                }
                let description = presenter.description();
                if follow.pending.is_none() && description.starts_with(expected) {
                    if expected == "blit model" {
                        assert!(!presenter.hdr_output());
                    }
                    eprintln!("{adapter}, full screen {fullscreen}, Super Screen {super_screen}, {description}");
                    break;
                }
                assert!(
                    start.elapsed() < Duration::from_secs(8),
                    "expected {expected} on {adapter}, got {description}"
                );
                std::thread::sleep(Duration::from_millis(2));
            }
            presenter.submit(&window, picture.clone(), false, Instant::now());
            let timeout = Instant::now() + Duration::from_secs(3);
            loop {
                window.pump();
                let (reports, _) = presenter.reports();
                if let Some(report) = reports.into_iter().next() {
                    match report {
                        crate::video_present::Report::Shown(shown) => assert!(!shown.hdr),
                        crate::video_present::Report::Failed { error, .. } => panic!("{error}"),
                    }
                    break;
                }
                assert!(Instant::now() < timeout, "test frame was not presented");
                std::thread::sleep(Duration::from_millis(2));
            }
        }
    }
}
