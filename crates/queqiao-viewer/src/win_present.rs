//! The Windows presentation thread owns the swap chain and its immediate context.
//! The window provides placement snapshots and never waits for DXGI.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use queqiao_capture::{Context, Device};
use queqiao_display::{Placement, Presenter, Window};
use windows::Win32::Foundation::HWND;

use crate::platform::describe;
use crate::video_present::{Report, Shown};
use crate::win_decode::{Picture, Upload};

const HDR_CHECK: Duration = Duration::from_millis(500);
const REPORTS: usize = 64;

struct Frame {
    picture: Picture,
    placement: Placement,
    hdr: bool,
    received: Option<Instant>,
}

pub(crate) type Rebuilt = Result<Option<String>, String>;

struct Rebuild {
    gpu: Option<(Device, Context)>,
    flip: bool,
    size: (u32, u32),
    done: mpsc::SyncSender<Rebuilt>,
}

#[derive(Default)]
struct Mailbox {
    frame: Option<Frame>,
    rebuild: Option<Rebuild>,
    reports: VecDeque<Report>,
    description: String,
    hdr_output: bool,
    check_hdr: bool,
    closed: bool,
    skipped: u32,
}

pub(crate) struct Presentation {
    mailbox: Arc<Mutex<Mailbox>>,
    wake: mpsc::SyncSender<()>,
    latest: Option<(Picture, bool, Placement)>,
    // A still desktop may send its last new picture while the swap chain is being replaced.
    held: Option<Frame>,
    rebuilding: bool,
    redraw_needed: bool,
}

impl Presentation {
    pub(crate) fn new(device: &Device, context: &Context, window: &Window) -> Result<Self, String> {
        let mailbox = Arc::new(Mutex::new(Mailbox::default()));
        let (wake, requests) = mpsc::sync_channel(1);
        let (device, context) = (device.clone(), context.clone());
        let surface = window.picture_hwnd().0 as usize;
        let size = window.client_size();
        let state = mailbox.clone();
        std::thread::Builder::new()
            .name("queqiao-present".into())
            .spawn(move || run(state, requests, device, context, surface, size))
            .map_err(|error| format!("start presentation: {error}"))?;
        Ok(Self {
            mailbox,
            wake,
            latest: None,
            held: None,
            rebuilding: false,
            redraw_needed: false,
        })
    }

    pub(crate) fn submit(
        &mut self,
        window: &Window,
        picture: Picture,
        hdr: bool,
        received: Instant,
    ) {
        let placement = window.placement((picture.width, picture.height));
        self.redraw_needed = false;
        self.latest = Some((picture.clone(), hdr, placement));
        let frame = Frame {
            picture,
            placement,
            hdr,
            received: Some(received),
        };
        if self.rebuilding {
            if self.held.replace(frame).is_some_and(|old| old.received.is_some()) {
                self.mailbox.lock().unwrap().skipped += 1;
            }
            return;
        }
        let mut mailbox = self.mailbox.lock().unwrap();
        if mailbox
            .frame
            .replace(frame)
            .is_some_and(|frame| frame.received.is_some())
        {
            mailbox.skipped += 1;
        }
        drop(mailbox);
        let _ = self.wake.try_send(());
    }

    pub(crate) fn redraw(&mut self, window: &Window) {
        if self.rebuilding {
            return;
        }
        let Some((picture, hdr, previous)) = &mut self.latest else {
            return;
        };
        let placement = window.placement((picture.width, picture.height));
        if placement == *previous && !self.redraw_needed {
            return;
        }
        self.redraw_needed = false;
        *previous = placement;
        let mut mailbox = self.mailbox.lock().unwrap();
        if let Some(frame) = &mut mailbox.frame {
            frame.placement = placement;
        } else {
            mailbox.frame = Some(Frame {
                picture: picture.clone(),
                placement,
                hdr: *hdr,
                received: None,
            });
        }
        drop(mailbox);
        let _ = self.wake.try_send(());
    }

    pub(crate) fn clear(&mut self) {
        self.latest = None;
        self.held = None;
        self.mailbox.lock().unwrap().frame = None;
    }

    pub(crate) fn rebuild(
        &mut self,
        window: &Window,
        gpu: Option<(Device, Context)>,
        flip: bool,
    ) -> mpsc::Receiver<Rebuilt> {
        let (done, result) = mpsc::sync_channel(1);
        let size = window.client_size();
        self.rebuilding = true;
        let mut mailbox = self.mailbox.lock().unwrap();
        self.held = mailbox.frame.take();
        mailbox.rebuild = Some(Rebuild {
            gpu,
            flip,
            size,
            done,
        });
        drop(mailbox);
        let _ = self.wake.try_send(());
        result
    }

    pub(crate) fn rebuilt(&mut self, changed_gpu: bool) {
        self.rebuilding = false;
        if changed_gpu {
            self.clear();
        } else if let Some(frame) = self.held.take() {
            self.mailbox.lock().unwrap().frame = Some(frame);
            let _ = self.wake.try_send(());
        }
        self.redraw_needed = true;
    }

    pub(crate) fn hdr_output(&self) -> bool {
        self.mailbox.lock().unwrap().hdr_output
    }

    pub(crate) fn check_hdr(&self) {
        self.mailbox.lock().unwrap().check_hdr = true;
        let _ = self.wake.try_send(());
    }

    pub(crate) fn reports(&self) -> (VecDeque<Report>, u32) {
        let mut mailbox = self.mailbox.lock().unwrap();
        (
            std::mem::take(&mut mailbox.reports),
            std::mem::take(&mut mailbox.skipped),
        )
    }

    pub(crate) fn description(&self) -> String {
        self.mailbox.lock().unwrap().description.clone()
    }
}

impl Drop for Presentation {
    fn drop(&mut self) {
        let mut state = self.mailbox.lock().unwrap();
        state.closed = true;
        state.frame = None;
        state.rebuild = None;
        drop(state);
        let _ = self.wake.try_send(());
    }
}

fn report(state: &mut Mailbox, report: Report) {
    if state.reports.len() == REPORTS {
        state.reports.pop_front();
    }
    state.reports.push_back(report);
}

fn run(
    state: Arc<Mutex<Mailbox>>,
    requests: mpsc::Receiver<()>,
    mut device: Device,
    mut context: Context,
    surface: usize,
    size: (u32, u32),
) {
    let hwnd = HWND(surface as _);
    let mut presenter = match Presenter::for_surface(&device, &context, hwnd, size) {
        Ok(presenter) => presenter,
        Err(error) => {
            report(
                &mut state.lock().unwrap(),
                Report::Failed {
                    hdr: false,
                    error: describe(error),
                },
            );
            return;
        }
    };
    let mut upload = Upload::default();
    let mut next_hdr = Instant::now();
    let mut description = presenter.description();
    state.lock().unwrap().description.clone_from(&description);
    loop {
        let (rebuild, frame, check_hdr) = {
            let mut state = state.lock().unwrap();
            if state.closed {
                break;
            }
            let rebuild = state.rebuild.take();
            let frame = if rebuild.is_none() {
                state.frame.take()
            } else {
                None
            };
            (rebuild, frame, std::mem::take(&mut state.check_hdr))
        };
        if let Some(Rebuild {
            gpu,
            flip,
            size,
            done,
        }) = rebuild
        {
            let (target, target_context) =
                gpu.as_ref().map_or((&device, &context), |(d, c)| (d, c));
            let rebuilt = presenter.rebuild_surface(target, target_context, hwnd, size, flip);
            let result = match rebuilt {
                Ok(()) => {
                    if let Some((new_device, new_context)) = gpu {
                        upload = Upload::default();
                        device = new_device;
                        context = new_context;
                        state.lock().unwrap().reports.clear();
                    }
                    Ok(None)
                }
                Err(error) if gpu.is_some() => presenter
                    .rebuild_surface(&device, &context, hwnd, size, false)
                    .map(|()| Some(describe(error)))
                    .map_err(describe),
                Err(error) => Err(describe(error)),
            };
            description = presenter.description();
            let on = presenter.hdr_output();
            {
                let mut state = state.lock().unwrap();
                state.description.clone_from(&description);
                state.hdr_output = on;
            }
            let _ = done.send(result);
            next_hdr = Instant::now() + HDR_CHECK;
            continue;
        }
        if check_hdr || Instant::now() >= next_hdr {
            let on = presenter.hdr_output();
            state.lock().unwrap().hdr_output = on;
            next_hdr = Instant::now() + HDR_CHECK;
        }
        let Some(frame) = frame else {
            if matches!(
                requests.recv_timeout(HDR_CHECK),
                Err(mpsc::RecvTimeoutError::Disconnected)
            ) {
                break;
            }
            continue;
        };
        let started = Instant::now();
        let drawn = presenter.set_hdr(frame.hdr).and_then(|()| {
            upload.read(&frame.picture, &device, &context, |texture| {
                presenter.draw_placed(texture, frame.placement)
            })
        });
        let result = match drawn {
            Ok(true) => presenter.present().map(|()| true),
            other => other,
        };
        let finished = Instant::now();
        let failure = result.as_ref().err().map(|error| describe(error.clone()));
        if frame.hdr && failure.is_some() {
            let _ = presenter.set_hdr(false);
        }
        let next = result.is_ok().then(|| presenter.description());
        let mut state = state.lock().unwrap();
        match result {
            Ok(true) => report(
                &mut state,
                Report::Shown(Shown {
                    placement: frame.placement,
                    stamp: frame
                        .received
                        .map(|received| (frame.picture.time as u64, received)),
                    hdr: frame.hdr,
                    elapsed: finished.duration_since(started),
                    finished,
                }),
            ),
            Ok(false) if state.frame.is_none() && state.rebuild.is_none() && !state.closed => {
                // The producer still owns this surface. A newer request can replace it.
                state.frame = Some(frame);
            }
            Ok(false) => state.skipped += u32::from(frame.received.is_some()),
            Err(_) => report(
                &mut state,
                Report::Failed {
                    hdr: frame.hdr,
                    error: failure.unwrap(),
                },
            ),
        }
        if let Some(next) = next.filter(|next| *next != description) {
            description = next;
            state.description.clone_from(&description);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::win_decode::{DECODE_DEADLINE, Decoder};
    use queqiao_codec::DecoderChoice;
    use queqiao_core::protocol::VideoCodec;
    use windows::Win32::UI::WindowsAndMessaging::{SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_NULL};

    #[test]
    #[ignore = "requires NVDEC, an interactive desktop and length-prefixed 1440p/1080p Intel HEVC 4:4:4 clips"]
    fn compatible_output_follows_live_decoder_through_super_screen_resize() {
        let mut window = Window::new_hidden("Queqiao Super Screen resize", 1920, 1080).unwrap();
        window.set_client_size(1920, 1080);
        window.pump();
        assert_eq!(window.client_size(), (1920, 1080));
        let (device, context, _) = crate::platform::create_device().unwrap();
        let mut decoder = Decoder::with_codec(VideoCodec::H265, &device, DecoderChoice::Auto).unwrap();
        decoder.wait_until_open(DECODE_DEADLINE * 3).unwrap();
        let mut presenter = Presentation::new(&device, &context, &window).unwrap();
        let done = presenter.rebuild(&window, None, false);
        done.recv_timeout(Duration::from_secs(5)).unwrap().unwrap();
        presenter.rebuilt(false);
        let mut stamp = 0;
        for height in [1440, 1080, 1440, 1080] {
            let path = std::env::var_os(format!("QUEQIAO_TEST_HEVC_{height}")).unwrap();
            let bytes = std::fs::read(path).unwrap();
            let mut clip = bytes.as_slice();
            assert!(!clip.is_empty());
            while !clip.is_empty() {
                let size = u32::from_le_bytes(clip[..4].try_into().unwrap()) as usize;
                let (packet, rest) = clip[4..].split_at(size);
                clip = rest;
                let output = decoder.submit(Arc::from(packet), stamp).unwrap();
                let mut decoded = output.recv_timeout(DECODE_DEADLINE * 3).unwrap();
                decoded.result.unwrap();
                assert_eq!(decoded.pictures.len(), 1);
                let picture = decoded.pictures.pop().unwrap();
                assert_eq!(picture.height, height);
                presenter.submit(&window, picture, false, Instant::now());
                let deadline = Instant::now() + DECODE_DEADLINE * 3;
                loop {
                    if let Some(report) = presenter.reports().0.pop_front() {
                        match report {
                            Report::Shown(shown) => assert_eq!(shown.stamp.unwrap().0, stamp as u64),
                            Report::Failed { error, .. } => panic!("{error}"),
                        }
                        break;
                    }
                    assert!(Instant::now() < deadline, "missing HEVC frame {stamp}");
                    std::thread::sleep(Duration::from_millis(1));
                }
                assert_eq!(presenter.description().contains("native BGRA copy"), height == 1080);
                stamp += 1;
            }
            eprintln!("{height}p: {} -> {}", decoder.name(), presenter.description());
        }
    }

    #[test]
    #[ignore = "requires an interactive Windows desktop"]
    fn still_desktop_delivers_the_last_frame_received_during_a_rebuild() {
        let window = Window::new_hidden("Queqiao still desktop test", 640, 480).unwrap();
        let (device, context, _) = crate::platform::create_device().unwrap();
        let mut presenter = Presentation::new(&device, &context, &window).unwrap();
        let result = presenter.rebuild(&window, None, false);
        let mut picture = Picture::bgra_for_test(64, 48, vec![0; 64 * 48 * 4]);
        for time in [1, 2, 3] {
            picture.time = time;
            presenter.submit(&window, picture.clone(), false, Instant::now());
        }
        result.recv_timeout(Duration::from_secs(5)).unwrap().unwrap();
        presenter.rebuilt(false);
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut dropped = 0;
        loop {
            let (reports, skipped) = presenter.reports();
            dropped += skipped;
            assert!(reports.len() <= 1, "expected only the last queued frame");
            if let Some(report) = reports.into_iter().next() {
                match report {
                    Report::Shown(shown) => {
                        assert_eq!(shown.stamp.unwrap().0, 3);
                        assert_eq!(dropped, 2);
                        return;
                    }
                    Report::Failed { error, .. } => panic!("{error}"),
                }
            }
            assert!(Instant::now() < deadline, "missing final desktop picture");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    #[ignore = "requires an interactive Windows desktop and a 4K HEVC clip from encode_probe keep_first"]
    fn stalled_presentation_keeps_the_window_responsive() {
        let clip =
            std::fs::read(std::env::var_os("QUEQIAO_TEST_VIDEO").expect("QUEQIAO_TEST_VIDEO"))
                .expect("length-prefixed HEVC frames");
        let (device, context, gpu) = crate::platform::create_device().unwrap();
        let mut decoder =
            Decoder::with_codec(VideoCodec::H265, &device, DecoderChoice::Auto).unwrap();
        decoder.wait_until_open(DECODE_DEADLINE * 3).unwrap();
        let mut window = Window::new("Queqiao presentation test", 960, 540).unwrap();
        let monitor = window.raw_handle();
        let surface = window.picture_hwnd().0 as usize;
        let size = window.client_size();
        let mailbox = Arc::new(Mutex::new(Mailbox::default()));
        let (wake, requests) = mpsc::sync_channel(1);
        let mut presenter = Presentation {
            mailbox: mailbox.clone(),
            wake,
            latest: None,
            held: None,
            rebuilding: false,
            redraw_needed: false,
        };
        let (start, gate) = mpsc::sync_channel(1);
        let worker = std::thread::spawn(move || {
            if gate.recv().is_ok() {
                run(mailbox, requests, device, context, surface, size);
            }
        });
        let ping = std::thread::spawn(move || {
            let wait = Instant::now();
            let ok = unsafe {
                SendMessageTimeoutW(
                    HWND(monitor as _),
                    WM_NULL,
                    Default::default(),
                    Default::default(),
                    SMTO_ABORTIFHUNG,
                    750,
                    None,
                )
            };
            assert_ne!(
                ok.0, 0,
                "window failed to answer while the presentation worker was held"
            );
            wait.elapsed()
        });
        let mut start = Some(start);
        let mut video = clip.as_slice();
        let mut count = 0;
        let mut shown = None;
        let mut shown_count = 0;
        let mut skipped = 0;
        let mut readback = 0;
        let mut reports = |presenter: &Presentation| {
            let (reports, dropped) = presenter.reports();
            skipped += dropped;
            let mut placement = None;
            for report in reports {
                match report {
                    Report::Shown(result) => {
                        placement = Some(result.placement);
                        if let Some((frame, _)) = result.stamp {
                            assert!(shown.is_none_or(|previous| frame > previous));
                            shown = Some(frame);
                            shown_count += 1;
                        }
                    }
                    Report::Failed { error, .. } => panic!("{error}"),
                }
            }
            (shown, placement)
        };
        while !video.is_empty() {
            let size = u32::from_le_bytes(video[..4].try_into().unwrap()) as usize;
            let (frame, remaining) = video[4..].split_at(size);
            video = remaining;
            let received = Instant::now();
            let output = decoder.submit(Arc::from(frame), count).unwrap();
            let decoded = loop {
                assert!(window.pump());
                match output.try_recv() {
                    Ok(decoded) => break decoded,
                    Err(mpsc::TryRecvError::Empty) if received.elapsed() < DECODE_DEADLINE => {
                        std::thread::sleep(Duration::from_millis(1));
                    }
                    Err(error) => panic!("decoder failed to return frame {count}: {error}"),
                }
            };
            decoded.result.unwrap();
            assert_eq!(decoded.pictures.len(), 1);
            for picture in decoded.pictures {
                assert_eq!((picture.width, picture.height), (3840, 2160));
                readback += usize::from(!picture.is_shared());
                presenter.submit(&window, picture, false, received);
            }
            reports(&presenter);
            count += 1;
            if count == 24 {
                assert_eq!(reports(&presenter).0, None);
                start.take().unwrap().send(()).unwrap();
            }
        }
        let deadline = Instant::now() + DECODE_DEADLINE * 3;
        while reports(&presenter).0 != Some((count - 1) as u64) {
            assert!(
                Instant::now() < deadline,
                "the latest frame was not presented"
            );
            assert!(window.pump());
            std::thread::sleep(Duration::from_millis(1));
        }
        window.set_client_size(720, 405);
        let placement = window.placement((3840, 2160));
        presenter.redraw(&window);
        while reports(&presenter).1 != Some(placement) {
            assert!(
                Instant::now() < deadline,
                "the last picture was not redrawn"
            );
            assert!(window.pump());
            std::thread::sleep(Duration::from_millis(1));
        }
        let ping = ping.join().unwrap();
        assert!(count > 24 && skipped >= 23);
        println!(
            "{gpu}: {} decoded {count} pictures ({readback} readbacks); {shown_count} presents, {skipped} replaced; WM_NULL answered in {ping:?}; {}",
            decoder.name(),
            presenter.description()
        );
        drop(presenter);
        while !worker.is_finished() {
            assert!(
                Instant::now() < deadline,
                "the presentation worker did not stop"
            );
            assert!(window.pump());
            std::thread::sleep(Duration::from_millis(1));
        }
        worker.join().unwrap();
    }
}
