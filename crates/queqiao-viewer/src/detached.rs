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
//! session window (the control center opens under this bar, End ends the session), but for full screen, which is this
//! window's own.

use std::collections::HashSet;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use queqiao_codec::{DecodedFrame, DecoderChoice, H264Decoder};
use queqiao_core::protocol::{Message, PointerShape, VideoCodec};
use queqiao_core::text::tr;
use queqiao_display::{
    Figures, Presenter, ScreenAction, ScreenTab, SessionOverlay, Window, WindowEvent,
};
use queqiao_transport::TrackSender;

use crate::platform::describe;

/// How long the window's loop waits for a frame before it looks at its messages again.
const WAIT: Duration = Duration::from_millis(4);
/// Pointer moves are sent at most this often (the last one of each such time).
const MOVE_EVERY: Duration = Duration::from_millis(8);

/// From the session to the window.
pub(crate) enum ToWindow {
    Frame {
        data: Arc<[u8]>,
        time_90khz: u64,
        contiguous: bool,
        codec: VideoCodec,
    },
    /// The screen counted anew (another was added or taken away): its tab.
    Tab(ScreenTab),
    /// That PC's pointer shape, as the session window shows it (None: the usual arrow).
    Pointer(Option<PointerShape>),
    /// The session's figures, for the bar (the delay's dot and the session's time).
    Figures(Figures),
    Close,
}

/// From the window to the session.
pub(crate) enum FromWindow {
    /// Dragged by its title bar: the pointer is there now (on this PC's screen).
    Moving { x: i32, y: i32 },
    /// Let go there.
    Dropped { x: i32, y: i32 },
    /// Its button at the top right, or closed: back into the session window.
    Merge,
    /// It could not be made, or its picture cannot be shown.
    Failed(String),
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
    from: Receiver<FromWindow>,
    thread: Option<JoinHandle<Vec<String>>>,
    pub(crate) frames: u32,
}

impl Detached {
    /// The window for `tab` (on video track `track`), as large as `size` (its picture), following the pointer from
    /// where the tab was dragged off; its bar's commands go to the session window `session` (`Window::raw_handle`).
    pub(crate) fn open(
        agent: &str,
        tab: ScreenTab,
        size: (u32, u32),
        track: u8,
        sender: TrackSender,
        session: usize,
        test: bool,
    ) -> Detached {
        let (to, inbox) = mpsc::channel();
        let (outbox, from) = mpsc::channel();
        let screen = tab.screen;
        let agent = agent.to_string();
        let failed = outbox.clone();
        let thread = std::thread::Builder::new()
            .name(format!("queqiao-screen{}", u32::from(screen) + 1))
            .spawn(move || {
                run(
                    agent, tab, size, track, sender, session, test, inbox, outbox,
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
    ) {
        self.frames += 1;
        let _ = self.to.send(ToWindow::Frame {
            data,
            time_90khz,
            contiguous,
            codec,
        });
    }

    /// Its screen counted anew.
    pub(crate) fn set_tab(&mut self, tab: ScreenTab) {
        self.screen = tab.screen;
        let _ = self.to.send(ToWindow::Tab(tab));
    }

    /// That PC's pointer shape (None: the usual arrow).
    pub(crate) fn set_pointer(&mut self, shape: Option<PointerShape>) {
        let _ = self.to.send(ToWindow::Pointer(shape));
    }

    /// The session's figures, for its bar.
    pub(crate) fn set_figures(&mut self, figures: Figures) {
        let _ = self.to.send(ToWindow::Figures(figures));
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

/// The window's thread: its lines for the session's report.
#[allow(clippy::too_many_arguments)]
fn run(
    agent: String,
    tab: ScreenTab,
    size: (u32, u32),
    track: u8,
    sender: TrackSender,
    session: usize,
    test: bool,
    inbox: Receiver<ToWindow>,
    outbox: Sender<FromWindow>,
) -> Vec<String> {
    let mut lines = Vec::new();
    if let Err(error) = show(
        &agent, tab, size, track, &sender, session, test, &inbox, &outbox, &mut lines,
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
    test: bool,
    inbox: &Receiver<ToWindow>,
    outbox: &Sender<FromWindow>,
    lines: &mut Vec<String>,
) -> Result<(), String> {
    let made = Instant::now();
    let (device, context, gpu) = crate::platform::create_device()?;
    let mut decoder_codec = VideoCodec::H264;
    let mut decoder = H264Decoder::new(&device, &context, DecoderChoice::from_env())
        .map_err(|error| format!("decoder: {}", describe(error)))?;
    let title = |tab: &ScreenTab| format!("{} - {agent} - {}", tr("Queqiao"), tab.label);
    let mut window = Window::new_detached(&title(&tab), size.0 as i32, size.1 as i32)
        .map_err(|error| format!("window: {}", describe(error)))?;
    window.set_screen_tabs(agent, std::slice::from_ref(&tab), 0, false);
    let mut presenter = Presenter::new(&device, &context, &window)
        .map_err(|error| format!("presenter: {}", describe(error)))?;
    let watch = outbox.clone();
    window.set_move_watch(Some(Box::new(move |x, y, ended| {
        let _ = watch.send(if ended {
            FromWindow::Dropped { x, y }
        } else {
            FromWindow::Moving { x, y }
        });
    })));
    // The session window's bar, below the title bar; full screen is this window's (made after the window, so it goes
    // first).
    let mut overlay = match SessionOverlay::new(window.hwnd(), agent, crate::session::bar_buttons())
    {
        Ok(mut overlay) => {
            overlay.commands_to(session, &[crate::session::MENU_FULL_SCREEN]);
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
    let mut decoded: Vec<DecodedFrame> = Vec::new();
    let mut last: Option<DecodedFrame> = None;
    let mut shown_size = window.client_size();
    let mut picture_size = (0u32, 0u32);
    let mut held_after_loss = false;
    let mut held_keys = HashSet::new();
    let mut pending_move: Option<Message> = None;
    let mut last_move = Instant::now();
    let (mut shown, mut lost, mut held_back) = (0u32, 0u32, 0u32);
    // Tests: the bar's step, when the last one was taken, and whether all went as it should.
    let mut bar_test: Option<(Instant, u8, bool)> = None;
    loop {
        if !window.pump() {
            // Gone without being asked (it never is: closing it asks to go back): back into the session window.
            let _ = outbox.send(FromWindow::Merge);
            break;
        }
        for event in window.take_events() {
            if let WindowEvent::Screen(ScreenAction::Merge) = event {
                let _ = outbox.send(FromWindow::Merge);
                continue;
            }
            // The bar's full screen (its other buttons are the session window's).
            if let WindowEvent::Menu(id) = event {
                if id == crate::session::MENU_FULL_SCREEN {
                    let on = !window.is_full_screen();
                    window.set_full_screen(on);
                    lines.push(format!(
                        "screen {}: full screen {}",
                        u32::from(tab.screen) + 1,
                        if on { "on" } else { "off" }
                    ));
                }
                continue;
            }
            let pointer = matches!(
                event,
                WindowEvent::MouseMove { .. }
                    | WindowEvent::MouseButton { .. }
                    | WindowEvent::Wheel { .. }
                    | WindowEvent::MouseDelta { .. }
            );
            let moving = matches!(event, WindowEvent::MouseMove { .. });
            for message in
                crate::session::translate(event, picture_size, window.client_size(), &mut held_keys)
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
            // there; its control center clicked (the session sees it open); full screen clicked on, then off again.
            // The window is kept on top meanwhile (its bar with it): a program a scheduled task starts opens behind
            // the window in front, which then covers the bar (2026-12-04: a browser on the test PC).
            if test && shown > 0 {
                let (since, step, ok) = bar_test.get_or_insert((Instant::now(), 0, true));
                if *step < 5 && since.elapsed() >= Duration::from_millis(1500) {
                    *since = Instant::now();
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
                            let clicked = overlay.click_for_test(crate::session::MENU_FULL_SCREEN);
                            *ok &= clicked;
                            lines.push(format!("bar test: full screen clicked {clicked}"));
                        }
                        3 => {
                            let on = window.is_full_screen();
                            let (seen, detail) = overlay.bar_seen_for_test();
                            let clicked = overlay.click_for_test(crate::session::MENU_FULL_SCREEN);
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
                    *step += 1;
                }
            }
        }
        if pending_move.is_some() && last_move.elapsed() >= MOVE_EVERY {
            last_move = Instant::now();
            if let Some(message) = pending_move.take() {
                sender.send_data(message.encode());
            }
        }
        // The picture again at the window's new size (that PC's screen may be still and send nothing new).
        if window.client_size() != shown_size {
            shown_size = window.client_size();
            if let Some(picture) = &last {
                presenter
                    .show(&picture.texture, (picture.width, picture.height), &window)
                    .map_err(|error| format!("show: {}", describe(error)))?;
            }
        }
        let first = match inbox.recv_timeout(WAIT) {
            Ok(message) => message,
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => break,
        };
        // Every frame that came decoded (each is made from the one before), the newest shown.
        let mut fresh = false;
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
                ToWindow::Frame {
                    data,
                    time_90khz,
                    contiguous,
                    codec,
                } => {
                    if codec != decoder_codec {
                        decoder = H264Decoder::with_codec(
                            codec,
                            &device,
                            &context,
                            DecoderChoice::from_env(),
                        )
                        .map_err(|error| {
                            format!("decoder for {}: {}", codec.name(), describe(error))
                        })?;
                        decoder_codec = codec;
                        lines.push(format!("decoder: {} ({})", decoder.name(), codec.name()));
                    }
                    let keyframe = queqiao_codec::is_keyframe(codec, &data);
                    // As the session window: after a loss the last good picture stays until a keyframe comes.
                    if !contiguous && shown > 0 && !held_after_loss {
                        held_after_loss = true;
                        lost += 1;
                    }
                    if held_after_loss && keyframe {
                        held_after_loss = false;
                    }
                    if held_after_loss || (shown == 0 && !keyframe) {
                        held_back += 1;
                        sender.request_keyframe(track);
                        continue;
                    }
                    decoder
                        .decode(&data, time_90khz as i64, &mut decoded)
                        .map_err(|error| format!("decode: {}", describe(error)))?;
                    for picture in decoded.drain(..) {
                        picture_size = (picture.width, picture.height);
                        last = Some(picture);
                        fresh = true;
                    }
                }
            }
        }
        if fresh && let Some(picture) = &last {
            presenter
                .show(&picture.texture, picture_size, &window)
                .map_err(|error| format!("show: {}", describe(error)))?;
            shown += 1;
        }
    }
    lines.push(format!(
        "screen {}: {shown} pictures shown, {lost} losses",
        u32::from(tab.screen) + 1
    ));
    Ok(())
}
