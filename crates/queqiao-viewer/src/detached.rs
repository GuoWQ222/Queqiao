//! One of that PC's screens in a window of its own (Windows and Linux; 2026-12-03, a screen's tab dragged off the
//! session window's title bar, the user's request for several windows, step 2).
//!
//! The screen comes on a video track of its own (`Command::StreamScreen`); this window decodes and shows it on a thread
//! of its own, with its own device (Windows: D3D11; Linux: its own X connection, drawn on the CPU), so neither window
//! waits for the other. Its pointer has that PC's pointer shape, as the session window's (`ToWindow::Pointer`: one
//! shape for that PC's whole desktop). The mouse in it goes to that screen
//! (`Message::TrackInput`), the keyboard to that PC as the session window's does. Its title bar has the screen's tab and,
//! at the top right, a button that puts the screen back into the session window (closing the window does the same);
//! dragged by its tab and let go over the session window's title bar, it goes back as well. The session decides each of
//! these (`FromWindow`), and ends the window with `close`. Below its title bar it has the session window's floating bar
//! (2026-12-04, the user: the second window had none), its figures from the session; its buttons' commands go to the
//! session window (End ends the session), but for full screen and the control center, which are this window's own.
//! That control center (the user, 2026-12-04: each window's settings its own, the session's shared) has the session
//! window's items and check marks (`ToWindow::Panel`), this screen's group in place of Screen (control.rs): its Window
//! group, Full screen, the figures and this screen's choices act on this window, the others go to the session as the
//! session window's own choices do (`FromWindow::Session`).

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use queqiao_codec::DecoderChoice;
use crate::presenter::Presentation;
use crate::video_decode::{DECODE_DEADLINE, DecodeReport, Decoder};
use crate::video_present::Report;
use queqiao_core::protocol::{Command, Message, PointerShape, VideoCodec};
use queqiao_core::text::tr;
use queqiao_display::{
    Figures, PanelItem, PictureScale, ScreenAction, ScreenTab,
    SessionOverlay, TabKind, Window, WindowEvent,
};
use queqiao_transport::TrackSender;

use crate::caps_lock::{CapsLockHere, CapsLockTold};
use crate::control::ThatResolution;
use crate::platform::describe;
use crate::session::{
    MAX_DISPLAY_MODES, MENU_ACTUAL_SIZE, MENU_BACK_TO_SESSION, MENU_DISPLAY_MODES,
    MENU_DISPLAY_OWN, MENU_FIGURES, MENU_FIT_WINDOW, MENU_FULL_SCREEN, MENU_ON_TOP, MENU_OPACITY,
    MENU_REMOVE_SCREEN, MENU_SUPER_BUTTON, MENU_SUPER_FIT,
};

/// How long the window's loop waits for a frame before it looks at its messages again.
const WAIT: Duration = Duration::from_millis(4);
/// Pointer moves are sent at most this often (the last one of each such time).
const MOVE_EVERY: Duration = Duration::from_millis(8);

/// From the session to the window.
pub(crate) enum ToWindow {
    /// The screen counted anew (another was added or taken away): its tab.
    Tab(ScreenTab),
    /// That PC's pointer shape, as the session window shows it (None: the usual arrow).
    Pointer(Option<PointerShape>),
    /// The session's figures, for the bar (the delay's dot and the session's time).
    Figures(Figures),
    /// A bar button's label and look as the session window's (the microphone's).
    Button {
        id: u16,
        label: String,
        look: queqiao_display::ButtonLook,
    },
    /// The session window's control center as it is now: its items and check marks.
    Panel {
        items: Vec<PanelItem>,
        checks: HashMap<u16, bool>,
    },
    /// Its screen's resolutions as that PC told them (`Message::TrackDisplayModes`).
    Display(ThatResolution),
    Close,
}

// Keep video and window commands in separate queues. A stalled decoder cannot fill
// the command queue or postpone a close request.
#[derive(Default)]
struct VideoQueue {
    frames: std::collections::VecDeque<VideoFrame>,
    overflow: bool,
    discard_before: Option<Instant>,
}

struct VideoFrame {
    data: Arc<[u8]>,
    time: u64,
    contiguous: bool,
    codec: VideoCodec,
    received: Instant,
}

struct PendingDecode {
    frame: VideoFrame,
    sent: Instant,
    keyframe: bool,
    discard: bool,
    result: Receiver<DecodeReport>,
}

impl VideoQueue {
    fn push(&mut self, frame: VideoFrame) {
        if self.discard_before.is_some_and(|cutoff| frame.received < cutoff) {
            return;
        }
        if self.frames.len() >= crate::session::MAX_WAITING_VIDEO {
            self.frames.clear();
            self.overflow = true;
        }
        self.frames.push_back(frame);
    }

    fn take(&mut self, idle: bool) -> (bool, Option<VideoFrame>) {
        if self.frames.front().is_some_and(|frame| frame.received.elapsed() > crate::session::MAX_VIDEO_AGE) {
            self.frames.clear();
            self.overflow = true;
        }
        (std::mem::take(&mut self.overflow), if idle { self.frames.pop_front() } else { None })
    }
}

#[cfg(test)]
#[test]
fn detached_video_drops_a_backlog_even_with_a_decode_in_flight() {
    let mut queue = VideoQueue::default();
    let now = Instant::now();
    let frame = |time, received| VideoFrame {
        data: Arc::from([0u8]),
        time,
        contiguous: true,
        codec: VideoCodec::H264,
        received,
    };
    for time in 0..=crate::session::MAX_WAITING_VIDEO as u64 {
        queue.push(frame(time, now));
    }
    assert_eq!(queue.frames.len(), 1);
    let (overflow, video) = queue.take(false);
    assert!(overflow && video.is_none());
    let (overflow, video) = queue.take(true);
    assert!(!overflow);
    assert_eq!(video.unwrap().time, crate::session::MAX_WAITING_VIDEO as u64);
    queue.push(frame(0, now - crate::session::MAX_VIDEO_AGE));
    let (overflow, video) = queue.take(true);
    assert!(overflow && video.is_none());
}

/// From the window to the session.
pub(crate) enum FromWindow {
    /// Dragged by its title bar: the pointer is there now (on this PC's screen).
    Moving { x: i32, y: i32 },
    /// Let go there.
    Dropped { x: i32, y: i32 },
    /// Its button at the top right, its control center's "Back into the session window", or closed: back into the
    /// session window.
    Merge,
    /// A choice of its control center that is the session's, as the session window gives it (a menu command, a
    /// slider's value; this screen taken away).
    Session(WindowEvent),
    /// It could not be made, or its picture cannot be shown.
    Failed(String),
    /// Every track follows the session's codec. Ask the main window to renegotiate.
    CodecFailed(VideoCodec, String),
    VideoOverrun,
    /// Tests (the screen tabs test): its bar's test ended, passed or not (its lines say how).
    TestDone(bool),
}

/// A screen's own window, on its thread.
pub(crate) struct Detached {
    /// The screen shown, as `Message::Screens` counts them.
    pub(crate) screen: u8,
    /// The video track it comes on.
    pub(crate) track: u8,
    to: Sender<ToWindow>,
    video: Arc<std::sync::Mutex<VideoQueue>>,
    from: Receiver<FromWindow>,
    thread: Option<JoinHandle<Vec<String>>>,
    pub(crate) frames: u32,
}

impl Detached {
    /// The window for `tab` (on video track `track`), as large as `size` (its picture), following the pointer from
    /// where the tab was dragged off; its bar's commands go to the session window `session` (`Window::raw_handle`).
    /// `caps_told`: the session's Caps Lock told to that PC (caps_lock.rs), which this window's keys tell too.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn open(
        agent: &str,
        tab: ScreenTab,
        size: (u32, u32),
        track: u8,
        sender: TrackSender,
        session: usize,
        test: Option<PathBuf>,
        caps_told: CapsLockTold,
    ) -> Detached {
        let (to, inbox) = mpsc::channel();
        let (outbox, from) = mpsc::channel();
        let screen = tab.screen;
        let agent = agent.to_string();
        let failed = outbox.clone();
        let video = Arc::new(std::sync::Mutex::new(VideoQueue::default()));
        let video_in = video.clone();
        let thread = std::thread::Builder::new()
            .name(format!("queqiao-screen{}", u32::from(screen) + 1))
            .spawn(move || {
                run(
                    agent, tab, size, track, sender, session, test, caps_told, inbox, outbox,
                    video_in,
                )
            })
            .map_err(|error| {
                let _ = failed.send(FromWindow::Failed(format!("no thread: {error}")));
            })
            .ok();
        Detached {
            screen,
            track,
            to,
            video,
            from,
            thread,
            frames: 0,
        }
    }

    /// A frame of its track.
    pub(crate) fn frame(
        &mut self,
        data: Arc<[u8]>,
        time_90khz: u64,
        contiguous: bool,
        codec: VideoCodec,
        received: Instant,
    ) {
        self.frames += 1;
        self.video.lock().unwrap().push(VideoFrame { data, time: time_90khz, contiguous, codec, received });
    }

    pub(crate) fn video_overflowed(&self) {
        let mut video = self.video.lock().unwrap();
        video.frames.clear();
        video.overflow = true;
        video.discard_before = Some(Instant::now());
    }

    /// Its screen counted anew.
    pub(crate) fn set_tab(&mut self, tab: ScreenTab) {
        self.screen = tab.screen;
        let _ = self.to.send(ToWindow::Tab(tab));
    }

    /// A bar button's label and look, as the session window's bar shows it.
    pub(crate) fn set_button(&mut self, id: u16, label: String, look: queqiao_display::ButtonLook) {
        let _ = self.to.send(ToWindow::Button { id, label, look });
    }

    /// That PC's pointer shape (None: the usual arrow).
    pub(crate) fn set_pointer(&mut self, shape: Option<PointerShape>) {
        let _ = self.to.send(ToWindow::Pointer(shape));
    }

    /// The session's figures, for its bar.
    pub(crate) fn set_figures(&mut self, figures: Figures) {
        let _ = self.to.send(ToWindow::Figures(figures));
    }

    /// The session window's control center as it is now (`Window::panel_snapshot`).
    pub(crate) fn set_panel(&mut self, items: Vec<PanelItem>, checks: HashMap<u16, bool>) {
        let _ = self.to.send(ToWindow::Panel { items, checks });
    }

    /// Its screen's resolutions as that PC told them.
    pub(crate) fn set_display(&mut self, display: ThatResolution) {
        let _ = self.to.send(ToWindow::Display(display));
    }

    /// What the window asked since the last call; a window whose thread ended by itself asks to go back.
    pub(crate) fn take(&mut self) -> Vec<FromWindow> {
        let mut asked: Vec<FromWindow> = self.from.try_iter().collect();
        if self.thread.as_ref().is_none_or(JoinHandle::is_finished)
            && !asked
                .iter()
                .any(|one| matches!(one, FromWindow::Merge | FromWindow::Failed(_)))
        {
            asked.push(FromWindow::Failed("its window ended".into()));
        }
        asked
    }

    /// The window closes (its screen goes back into the session window): what it reports.
    pub(crate) fn close(mut self) -> Vec<String> {
        let _ = self.to.send(ToWindow::Close);
        let mut lines = self
            .thread
            .take()
            .and_then(|thread| thread.join().ok())
            .unwrap_or_else(|| vec!["its thread failed".into()]);
        lines.insert(0, format!("{} frames of track {}", self.frames, self.track));
        lines
    }
}

impl Drop for Detached {
    fn drop(&mut self) {
        let _ = self.to.send(ToWindow::Close);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// The control center's choices this window takes itself; the others are the session's (`FromWindow::Session`).
fn own_choice(id: u16) -> bool {
    [
        MENU_FULL_SCREEN,
        MENU_ACTUAL_SIZE,
        MENU_FIT_WINDOW,
        MENU_ON_TOP,
        MENU_FIGURES,
        MENU_BACK_TO_SESSION,
        MENU_REMOVE_SCREEN,
    ]
    .contains(&id)
        || MENU_OPACITY.iter().any(|(item, _, _)| *item == id)
        || id == MENU_DISPLAY_OWN
        || (MENU_DISPLAY_MODES..MENU_DISPLAY_MODES + 16 * MAX_DISPLAY_MODES).contains(&id)
}

/// This window's own settings, as its control center shows them; its screen's resolutions as that PC last told them.
struct Own {
    on_top: bool,
    opacity: u8,
    card: bool,
    display: Option<ThatResolution>,
}

/// The window's control center: the session's items and check marks (`session`), this screen's group in place of
/// Screen, this window's own settings checked as they are here.
fn show_panel(
    window: &Window,
    session: &(Vec<PanelItem>, HashMap<u16, bool>),
    tab: &ScreenTab,
    own: &Own,
) {
    window.set_panel(crate::control::screen_window_items(
        &session.0,
        tab.kind == TabKind::Added,
        own.display.as_ref(),
    ));
    for (id, on) in &session.1 {
        if !own_choice(*id) {
            window.check_menu_item(*id, *on);
        }
    }
    window.check_menu_item(MENU_ON_TOP, own.on_top);
    window.check_menu_item(MENU_FIGURES, own.card);
    crate::session::show_picture_scale(window);
    for (id, percent, _) in MENU_OPACITY {
        window.check_menu_item(id, percent == own.opacity);
    }
    for (id, on) in own
        .display
        .as_ref()
        .map(crate::control::resolution_checks)
        .unwrap_or_default()
    {
        window.check_menu_item(id, on);
    }
}

/// Every command id of `items` and of their groups.
fn panel_ids(items: &[PanelItem]) -> Vec<u16> {
    let mut ids = Vec::new();
    for item in items {
        ids.extend(item.id());
        if let PanelItem::Group { items, .. } = item {
            ids.extend(panel_ids(items));
        }
    }
    ids
}

/// The window's thread: its lines for the session's report.
#[allow(clippy::too_many_arguments)]
fn run(
    agent: String,
    tab: ScreenTab,
    size: (u32, u32),
    track: u8,
    sender: TrackSender,
    session: usize,
    test: Option<PathBuf>,
    caps_told: CapsLockTold,
    inbox: Receiver<ToWindow>,
    outbox: Sender<FromWindow>,
    video: Arc<std::sync::Mutex<VideoQueue>>,
) -> Vec<String> {
    let mut lines = Vec::new();
    if let Err(error) = show(
        &agent,
        tab,
        size,
        track,
        &sender,
        session,
        test.as_deref(),
        &caps_told,
        &inbox,
        &outbox,
        &video,
        &mut lines,
    ) {
        lines.push(error.clone());
        let _ = outbox.send(FromWindow::Failed(error));
    }
    lines
}

#[allow(clippy::too_many_arguments)]
fn show(
    agent: &str,
    mut tab: ScreenTab,
    size: (u32, u32),
    track: u8,
    sender: &TrackSender,
    session: usize,
    test: Option<&Path>,
    caps_told: &CapsLockTold,
    inbox: &Receiver<ToWindow>,
    outbox: &Sender<FromWindow>,
    video: &std::sync::Mutex<VideoQueue>,
    lines: &mut Vec<String>,
) -> Result<(), String> {
    let made = Instant::now();
    // Made again on another GPU when the window comes to a screen it shows (Windows: gpu_follow.rs).
    #[cfg_attr(not(windows), allow(unused_mut))]
    let (mut device, context, gpu) = crate::platform::create_device()?;
    #[cfg(windows)]
    let mut gpu_follow = crate::gpu_follow::GpuFollow::new();
    // Drawn on another GPU now: its decoder starts from a keyframe.
    let mut gpu_waits_keyframe = false;
    let mut rejected = crate::decode_fallback::RejectedCodecs::default();
    let mut software_h264 = false;
    let mut decoder_codec = VideoCodec::H264;
    let mut decoder = Decoder::with_codec(VideoCodec::H264, &device, DecoderChoice::from_env())
        .map_err(|error| format!("decoder: {}", describe(error)))?;
    let title = |tab: &ScreenTab| format!("{} - {agent} - {}", tr("Queqiao"), tab.label);
    let mut window = Window::new_detached(&title(&tab), size.0 as i32, size.1 as i32)
        .map_err(|error| format!("window: {}", describe(error)))?;
    window.set_screen_tabs(agent, std::slice::from_ref(&tab), 0, false);
    let mut presenter = Presentation::new(&device, &context, &window)?;
    let watch = outbox.clone();
    window.set_move_watch(Some(Box::new(move |x, y, ended| {
        let _ = watch.send(if ended {
            FromWindow::Dropped { x, y }
        } else {
            FromWindow::Moving { x, y }
        });
    })));
    // The session window's bar, below the title bar; full screen and the control center are this window's (made after
    // the window, so it goes first).
    let mut overlay = match SessionOverlay::new(window.hwnd(), agent, crate::session::bar_buttons())
    {
        Ok(mut overlay) => {
            overlay.commands_to(session, &[MENU_FULL_SCREEN, queqiao_display::BAR_MORE]);
            Some(overlay)
        }
        Err(error) => {
            lines.push(format!("bar: {}", describe(error)));
            None
        }
    };
    let followed = window.follow_pointer();
    lines.push(format!(
        "window for screen {} made in {} ms on {gpu} ({}), decoder {}",
        u32::from(tab.screen) + 1,
        made.elapsed().as_millis(),
        if followed {
            "following the pointer"
        } else {
            "the button was let go already"
        },
        decoder.name()
    ));
    sender.request_keyframe(track);
    let mut pending: Option<PendingDecode> = None;
    let mut picture_size = (0u32, 0u32);
    #[cfg(windows)]
    let mut drag_window = crate::win_drag::DragWindow::new(&window, session, Some(track));
    let mut held_after_loss = false;
    let mut held_keys = HashSet::new();
    // Caps Lock here at each of this window's events (caps_lock.rs).
    let mut caps_here = CapsLockHere::default();
    let mut pending_move: Option<Message> = None;
    let mut last_move = Instant::now();
    let (mut shown, mut lost, mut held_back) = (0u32, 0u32, 0u32);
    // Its control center: the session window's as last told, and this window's own settings.
    let mut session_panel: (Vec<PanelItem>, HashMap<u16, bool>) = Default::default();
    let mut own = Own {
        on_top: false,
        opacity: 100,
        card: false,
        display: None,
    };
    let screen_name = |tab: &ScreenTab| format!("screen {}", u32::from(tab.screen) + 1);
    // Tests: the bar's step, when the last one was taken, and whether all went as it should; the session's pointer
    // shape choice before the test changed it from here.
    let mut bar_test: Option<(Instant, u8, bool)> = None;
    let mut pointer_shape_before = None;
    // The resolution test: the size chosen there; how many times a waiting step looked again.
    let mut resolution_test: Option<(u16, u16)> = None;
    let mut step_tries = 0u32;
    macro_rules! decode_failed {
        ($codec:expr, $retry:expr, $error:expr) => {{
            gpu_waits_keyframe = true;
            sender.request_keyframe(track);
            if !$retry {
                let error = $error;
                if rejected.reject($codec) {
                    let _ = outbox.send(FromWindow::CodecFailed($codec, error));
                } else if $codec == VideoCodec::H264 && !software_h264 && decoder.is_hardware()
                    && DecoderChoice::from_env() == DecoderChoice::Auto
                {
                    decoder = Decoder::with_codec(VideoCodec::H264, &device, DecoderChoice::Software)
                        .map_err(|e| format!("H.264 decode: {error}; software decoder: {}", describe(e)))?;
                    software_h264 = true;
                } else {
                    return Err(format!("decode: {error}"));
                }
            }
        }};
    }
    loop {
        if !window.pump() {
            // Gone without being asked (it never is: closing it asks to go back): back into the session window.
            let _ = outbox.send(FromWindow::Merge);
            break;
        }
        if let Some(Ok(info)) = decoder.opened() {
            decoder.update(info);
            lines.push(format!("{}: decoder ready: {}", screen_name(&tab), decoder.name()));
        }
        #[cfg(windows)]
        {
            let compatible = session_panel.1.get(&crate::session::MENU_COMPATIBLE_FULLSCREEN) == Some(&true);
            match gpu_follow.step(&window, &mut presenter, &device, decoder_codec, compatible)? {
                Some(crate::gpu_follow::Change::Moved {
                    device: new_device, decoder: new_decoder, codec, line, ..
                }) => {
                    pending = None;
                    video.lock().unwrap().frames.clear();
                    device = new_device;
                    decoder = if codec == decoder_codec {
                        new_decoder
                    } else {
                        Decoder::with_codec(decoder_codec, &device, DecoderChoice::from_env()).map_err(describe)?
                    };
                    software_h264 = false;
                    gpu_waits_keyframe = true;
                    sender.request_keyframe(track);
                    lines.push(format!("{}: {line}", screen_name(&tab)));
                }
                Some(crate::gpu_follow::Change::Stayed(line)) => {
                    lines.push(format!("{}: {line}", screen_name(&tab)));
                }
                None => {}
            }
        }
        {
            let (reports, _) = presenter.reports();
            for report in reports {
                match report {
                    Report::Shown(frame) => {
                        #[cfg(windows)]
                        drag_window.shown(frame.placement);
                        shown += u32::from(frame.stamp.is_some());
                    }
                    Report::Failed { error, .. } => return Err(format!("show: {error}")),
                }
            }
            presenter.redraw(&window);
        }
        let events = window.take_events();
        caps_here.batch(&events, queqiao_input::caps_lock_state);
        for event in events {
            let caps_lock_here = caps_here.at(&event);
            if let WindowEvent::Screen(ScreenAction::Merge) = event {
                let _ = outbox.send(FromWindow::Merge);
                continue;
            }
            // The bar's full screen and the control center's choices: this window's own here, the others the session's.
            match event {
                WindowEvent::Menu(id @ (MENU_SUPER_BUTTON | MENU_SUPER_FIT)) => {
                    let event = WindowEvent::ScreenMenu {
                        id,
                        size: window.client_size(),
                        dpi: window.dpi(),
                    };
                    let _ = outbox.send(FromWindow::Session(event));
                    continue;
                }
                WindowEvent::Menu(id) if own_choice(id) => {
                    let done = match id {
                        MENU_FULL_SCREEN => {
                            let on = !window.is_full_screen();
                            window.set_full_screen(on);
                            format!("full screen {}", if on { "on" } else { "off" })
                        }
                        // At its own size in this window as it is (scroll bars where it is larger), or fitted to it.
                        MENU_ACTUAL_SIZE | MENU_FIT_WINDOW => {
                            let actual = id == MENU_ACTUAL_SIZE;
                            window.set_picture_scale(if actual {
                                PictureScale::Actual
                            } else {
                                PictureScale::Fit
                            });
                            crate::session::show_picture_scale(&window);
                            if actual {
                                format!("actual size ({}x{})", picture_size.0, picture_size.1)
                            } else {
                                "fitted to the window".into()
                            }
                        }
                        MENU_ON_TOP => {
                            own.on_top = !own.on_top;
                            window.set_always_on_top(own.on_top);
                            format!("always on top {}", own.on_top)
                        }
                        MENU_FIGURES => {
                            if let Some(overlay) = overlay.as_mut() {
                                own.card = !overlay.card_shown();
                                overlay.set_card(own.card);
                            }
                            format!("card of figures {}", own.card)
                        }
                        MENU_BACK_TO_SESSION => {
                            let _ = outbox.send(FromWindow::Merge);
                            "back into the session window (its control center)".into()
                        }
                        MENU_REMOVE_SCREEN => {
                            let remove = ScreenAction::Remove(tab.screen);
                            let _ = outbox.send(FromWindow::Session(WindowEvent::Screen(remove)));
                            "taken away (its control center)".into()
                        }
                        // That screen's resolution while it is in this window: asked of that PC on its track.
                        id if !MENU_OPACITY.iter().any(|(item, _, _)| *item == id) => {
                            match own
                                .display
                                .as_ref()
                                .and_then(|display| crate::control::resolution_of(display, id))
                            {
                                Some(size) => {
                                    let (width, height) = size.unwrap_or((0, 0));
                                    let command = Command::TrackDisplayMode {
                                        track,
                                        width,
                                        height,
                                    };
                                    sender.send_data(Message::Command(command).encode());
                                    match size {
                                        Some((w, h)) => format!("resolution {w}x{h} asked"),
                                        None => "its own resolution asked".into(),
                                    }
                                }
                                None => format!("resolution item {id:#x}: not offered"),
                            }
                        }
                        opacity => {
                            own.opacity = MENU_OPACITY
                                .iter()
                                .find(|(item, _, _)| *item == opacity)
                                .map_or(100, |(_, percent, _)| *percent);
                            window.set_opacity(own.opacity);
                            format!("opacity {} %", own.opacity)
                        }
                    };
                    lines.push(format!("{}: {done}", screen_name(&tab)));
                    show_panel(&window, &session_panel, &tab, &own);
                    continue;
                }
                WindowEvent::Menu(_) | WindowEvent::Value { .. } => {
                    let _ = outbox.send(FromWindow::Session(event));
                    continue;
                }
                _ => {}
            }
            let pointer = matches!(
                event,
                WindowEvent::MouseMove { .. }
                    | WindowEvent::MouseButton { .. }
                    | WindowEvent::Wheel { .. }
                    | WindowEvent::MouseDelta { .. }
            );
            let moving = matches!(event, WindowEvent::MouseMove { .. });
            #[cfg(windows)]
            if let Some(message) = drag_window.route(&event) {
                pending_move = Some(message);
                continue;
            }
            // This PC's Caps Lock first, where that PC was told otherwise.
            if let Some(message) = caps_told.before(&event, caps_lock_here, &held_keys) {
                sender.send_data(message.encode());
            }
            for message in
                crate::session::translate(event, &window.placement(picture_size), &mut held_keys)
            {
                // The pointer on this window's screen; keys go to that PC as the session window's do.
                let message = match message {
                    Message::Input(event) if pointer => Message::TrackInput { track, event },
                    other => other,
                };
                if moving {
                    pending_move = Some(message);
                    continue;
                }
                // A button or the wheel after a move: the move first, where it happened.
                if let Some(earlier) = pending_move.take() {
                    sender.send_data(earlier.encode());
                }
                sender.send_data(message.encode());
            }
        }
        if let Some(overlay) = overlay.as_mut() {
            overlay.tick();
            // Tests (the screen tabs test), once a picture shows, a step every 1.5 s: the bar kept out and seen on top
            // there; its control center clicked: open here, with this screen's group and without the previous and next
            // screen; an opacity chosen (this window's: checked here only), the pointer shape twice (the session's: its
            // check mark comes back from there); a smaller resolution of that screen, then its own again (that PC
            // tells it, the picture comes at it); the session's picture size 720p, then as that screen (the picture
            // follows); full screen clicked on, then off again. The window is kept on top
            // meanwhile (its bar with it): a program a scheduled task starts opens behind the window in front, which
            // then covers the bar (2026-12-04: a browser on the test PC).
            if let Some(folder) = test
                && shown > 0
            {
                use crate::session::{MENU_NEXT_SCREEN, MENU_POINTER_SHAPE, MENU_PREVIOUS_SCREEN};
                let semi = MENU_OPACITY[1];
                let (since, step, ok) = bar_test.get_or_insert((Instant::now(), 0, true));
                if *step < 13 && since.elapsed() >= Duration::from_millis(1500) {
                    *since = Instant::now();
                    // A step that waits (a resolution that takes a moment) is taken again, at most 6 times.
                    let mut again = false;
                    match *step {
                        0 => {
                            let (_, detail) = overlay.bar_seen_for_test();
                            lines.push(format!("bar test: before on top: {detail}"));
                            window.set_always_on_top(true);
                            overlay.keep_bar_out(true);
                        }
                        1 => {
                            let (seen, detail) = overlay.bar_seen_for_test();
                            let clicked = overlay.click_for_test(queqiao_display::BAR_MORE);
                            *ok &= seen && clicked;
                            lines.push(format!(
                                "bar test: bar seen {seen} ({detail}); control center clicked {clicked}"
                            ));
                        }
                        2 => {
                            let open = window.panel_open();
                            if open {
                                // A picture of it open there (where it opened, what it shows).
                                let picture = folder.join("viewer_screen_window_panel.bmp");
                                if let Err(error) = window.save_panel_picture(&picture) {
                                    lines.push(format!("control center test: no picture: {error}"));
                                }
                                window.open_panel((0, 0), &[]);
                            }
                            let ids = panel_ids(&window.panel_snapshot().0);
                            let this_screen = ids.contains(&MENU_BACK_TO_SESSION)
                                && ids.contains(&MENU_ON_TOP)
                                && !ids.contains(&MENU_PREVIOUS_SCREEN)
                                && !ids.contains(&MENU_NEXT_SCREEN);
                            *ok &= open && this_screen;
                            window.choose_for_test(semi.0);
                            lines.push(format!(
                                "control center test: open here {open} (closed again), this screen's items \
                                 {this_screen} ({} ids); {} % opacity chosen",
                                ids.len(),
                                semi.1
                            ));
                        }
                        3 => {
                            let checks = window.panel_snapshot().1;
                            let own_checked = checks.get(&semi.0) == Some(&true);
                            pointer_shape_before =
                                session_panel.1.get(&MENU_POINTER_SHAPE).copied();
                            *ok &= own_checked
                                && own.opacity == semi.1
                                && pointer_shape_before.is_some();
                            window.choose_for_test(MENU_POINTER_SHAPE);
                            lines.push(format!(
                                "control center test: {} % checked here {own_checked}; the session's pointer shape \
                                 {pointer_shape_before:?}: chosen here",
                                semi.1
                            ));
                        }
                        4 => {
                            let checks = window.panel_snapshot().1;
                            let pointer_shape = checks.get(&MENU_POINTER_SHAPE).copied();
                            let followed =
                                pointer_shape.is_some() && pointer_shape != pointer_shape_before;
                            let kept = checks.get(&semi.0) == Some(&true)
                                && session_panel.1.get(&semi.0) != Some(&true);
                            *ok &= followed && kept;
                            window.choose_for_test(MENU_POINTER_SHAPE);
                            window.choose_for_test(MENU_OPACITY[0].0);
                            lines.push(format!(
                                "control center test: the pointer shape now {pointer_shape:?} (the session's, back \
                                 here) {followed}; {} % still this window's only {kept}; both back",
                                semi.1
                            ));
                        }
                        // That screen's resolution from here: another of its sizes, then its own again; the picture
                        // comes at each (the agent opened the screen again).
                        5 => {
                            let wanted = own.display.as_ref().and_then(|display| {
                                display
                                    .sizes
                                    .iter()
                                    .position(|size| size.0 < display.current.0)
                                    .map(|at| {
                                        (MENU_DISPLAY_MODES + 16 * at as u16, display.sizes[at])
                                    })
                            });
                            match wanted {
                                Some((id, size)) => {
                                    resolution_test = Some(size);
                                    window.choose_for_test(id);
                                    lines.push(format!(
                                        "resolution test: {}x{} chosen here (at {:?} now)",
                                        size.0,
                                        size.1,
                                        own.display.as_ref().map(|display| display.current)
                                    ));
                                }
                                None => {
                                    *ok = false;
                                    lines.push(format!(
                                        "resolution test: FAIL: no smaller size offered ({:?})",
                                        own.display
                                    ));
                                }
                            }
                        }
                        6 | 7 => {
                            let wanted = if *step == 6 {
                                resolution_test
                            } else {
                                own.display.as_ref().map(|display| display.own)
                            };
                            let told = own.display.as_ref().map(|display| display.current);
                            let picture = (picture_size.0 as u16, picture_size.1 as u16);
                            let there =
                                wanted.is_some() && told == wanted && Some(picture) == wanted;
                            if !there && step_tries < 6 {
                                again = true;
                            } else {
                                *ok &= there;
                                lines.push(format!(
                                    "resolution test: {} {wanted:?}: that PC tells {told:?}, the picture {picture:?}: {}",
                                    if *step == 6 { "the size chosen" } else { "its own again" },
                                    if there { "there" } else { "NOT there" }
                                ));
                                if *step == 6 {
                                    window.choose_for_test(MENU_DISPLAY_OWN);
                                } else {
                                    // The session's picture size from here: 720p, which that PC's threads for the
                                    // screens in windows of their own take too.
                                    window.choose_for_test(crate::session::MENU_RESOLUTION[2].0);
                                }
                            }
                        }
                        // The picture at most 720 high, then (as that screen again) at the screen's own size.
                        8 | 9 => {
                            let picture = (picture_size.0 as u16, picture_size.1 as u16);
                            let screen = own.display.as_ref().map(|display| display.current);
                            let there = if *step == 8 {
                                picture.1 > 0 && picture.1 <= 720
                            } else {
                                Some(picture) == screen
                            };
                            if !there && step_tries < 6 {
                                again = true;
                            } else {
                                *ok &= there;
                                lines.push(format!(
                                    "picture size test: {}: the picture {picture:?} (the screen {screen:?}): {}",
                                    if *step == 8 { "720p chosen here (the session's)" } else { "as that screen again" },
                                    if there { "there" } else { "NOT there" }
                                ));
                                if *step == 8 {
                                    window.choose_for_test(crate::session::MENU_RESOLUTION[0].0);
                                }
                            }
                        }
                        10 => {
                            let clicked = overlay.click_for_test(MENU_FULL_SCREEN);
                            *ok &= clicked;
                            lines.push(format!("bar test: full screen clicked {clicked}"));
                        }
                        11 => {
                            let on = window.is_full_screen();
                            let (seen, detail) = overlay.bar_seen_for_test();
                            let clicked = overlay.click_for_test(MENU_FULL_SCREEN);
                            *ok &= on && seen && clicked;
                            lines.push(format!(
                                "bar test: full screen {on}, bar seen {seen} ({detail}); full screen clicked again \
                                 {clicked}"
                            ));
                        }
                        _ => {
                            // No longer on top: the bar out of the topmost windows with it, still seen (the window is
                            // at the top of the others now).
                            window.set_always_on_top(false);
                            let off = !window.is_full_screen();
                            let (seen, detail) = overlay.bar_seen_for_test();
                            *ok &= off && seen;
                            lines.push(format!(
                                "bar test: full screen off again {off}, not on top: bar seen {seen} ({detail}): {}",
                                if *ok { "PASS" } else { "FAIL" }
                            ));
                            let _ = outbox.send(FromWindow::TestDone(*ok));
                        }
                    }
                    if again {
                        step_tries += 1;
                    } else {
                        step_tries = 0;
                        *step += 1;
                    }
                }
            }
        }
        if pending_move.is_some() && last_move.elapsed() >= MOVE_EVERY {
            last_move = Instant::now();
            if let Some(message) = pending_move.take() {
                sender.send_data(message.encode());
            }
        }
        {
            let (overrun, frame) = video.lock().unwrap().take(pending.is_none());
            if overrun {
                gpu_waits_keyframe = true;
                sender.request_keyframe(track);
                let _ = outbox.send(FromWindow::VideoOverrun);
                if let Some(job) = pending.as_mut() {
                    job.discard = true;
                }
            }
            if let Some(job) = pending.as_ref() {
                use std::sync::mpsc::TryRecvError;
                match job.result.try_recv() {
                    Ok(report) => {
                        let job = pending.take().expect("picture in flight");
                        if let Some(info) = report.decoder {
                            decoder.update(info);
                        }
                        if let Err(error) = report.result {
                            if !job.discard {
                                decode_failed!(job.frame.codec, !job.keyframe || !job.frame.contiguous, describe(error));
                            }
                        } else if !job.discard {
                            for picture in report.pictures {
                                picture_size = (picture.width, picture.height);
                                presenter.submit(&window, picture, false, job.frame.received);
                            }
                        }
                    }
                    Err(TryRecvError::Empty) if job.sent.elapsed() < DECODE_DEADLINE => {}
                    Err(_) => {
                        let job = pending.take().expect("picture in flight");
                        video.lock().unwrap().frames.clear();
                        decode_failed!(job.frame.codec, false, "the decoder stopped responding".into());
                    }
                }
            }
            if let Some(frame) = frame.filter(|frame| !rejected.contains(frame.codec)) {
                let codec = frame.codec;
                let keyframe = queqiao_codec::is_keyframe(codec, &frame.data);
                if !frame.contiguous && shown > 0 && !held_after_loss {
                    held_after_loss = true;
                    lost += 1;
                }
                let switching = codec != decoder_codec;
                if !keyframe && (held_after_loss || shown == 0 || gpu_waits_keyframe || switching) {
                    held_back += 1;
                    sender.request_keyframe(track);
                } else {
                    if switching {
                        let choice = if codec == VideoCodec::H264 && software_h264 {
                            DecoderChoice::Software
                        } else {
                            DecoderChoice::from_env()
                        };
                        match Decoder::with_codec(codec, &device, choice) {
                            Ok(next) => {
                                decoder = next;
                                decoder_codec = codec;
                            }
                            Err(error) => {
                                decode_failed!(codec, false, describe(error));
                                continue;
                            }
                        }
                    }
                    held_after_loss = false;
                    gpu_waits_keyframe = false;
                    let sent = Instant::now();
                    match decoder.submit(frame.data.clone(), frame.time as i64) {
                        Ok(result) => pending = Some(PendingDecode { frame, sent, keyframe, discard: false, result }),
                        Err(error) => decode_failed!(codec, false, describe(error)),
                    }
                }
            }
        }
        let first = match inbox.recv_timeout(WAIT) {
            Ok(message) => message,
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => break,
        };
        let batch = Instant::now();
        for message in std::iter::once(first).chain(inbox.try_iter()) {
            match message {
                ToWindow::Close => {
                    lines.push(format!(
                        "screen {}: {shown} pictures shown, {lost} losses, {held_back} frames held back after them",
                        u32::from(tab.screen) + 1
                    ));
                    return Ok(());
                }
                ToWindow::Tab(new) => {
                    tab = new;
                    window.set_title(&title(&tab));
                    window.set_screen_tabs(agent, std::slice::from_ref(&tab), 0, false);
                    show_panel(&window, &session_panel, &tab, &own);
                }
                ToWindow::Pointer(shape) => {
                    window.set_remote_cursor(
                        shape
                            .as_ref()
                            .and_then(queqiao_display::RemoteCursor::from_shape),
                    );
                }
                ToWindow::Figures(figures) => {
                    if let Some(overlay) = overlay.as_mut() {
                        overlay.set_figures(figures);
                    }
                }
                ToWindow::Button { id, label, look } => {
                    if let Some(overlay) = overlay.as_mut() {
                        overlay.set_button(id, &label, look);
                    }
                }
                ToWindow::Panel { items, checks } => {
                    session_panel = (items, checks);
                    show_panel(&window, &session_panel, &tab, &own);
                }
                ToWindow::Display(display) => {
                    own.display = Some(display);
                    show_panel(&window, &session_panel, &tab, &own);
                }
            }
            if batch.elapsed() >= WAIT {
                break;
            }
        }
    }
    lines.push(format!(
        "screen {}: {shown} pictures shown, {lost} losses",
        u32::from(tab.screen) + 1
    ));
    Ok(())
}
