//! Queqiao's own windows on Linux (docs/LINUX.md step 5) and macOS: one GUI loop per process runs egui (eframe,
//! OpenGL; Mesa's software renderer where there is no GPU) and draws every form, prompt, banner and main window of the
//! process, each a window of its own (an egui viewport). The code that opens one (the agent's UI thread, a viewer's
//! session) holds a handle and polls it, as Windows' forms are polled; the handles and the windows share their state.
//! The loop starts with the first window and lives as long as the process; on Linux it is ended just before the process
//! ends ([`end`]).
//!
//! Where it runs: on Linux a thread of its own ("queqiao-gui", winit's any-thread event loop). On macOS AppKit runs
//! only on the program's first thread, so `main()` hands that thread over (crate::mac::main_loop::run_main_loop) and
//! the GUI loop runs there, started the same way, by the first window; the program itself runs on a worker.
//!
//! Chinese and Japanese texts (Queqiao's languages) need a font with those characters: the system's own (Linux: found
//! through fontconfig; macOS: its Hiragino and PingFang faces) is added after egui's; none is bundled.

use std::path::Path;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, OnceLock};

use eframe::glow::{self, HasContext};
use std::time::Duration;

use eframe::egui;

/// One window drawn by the GUI thread.
pub(crate) trait View: Send {
    /// How the window is made (title, size, on top, frame); asked once, when it opens.
    fn builder(&self) -> egui::ViewportBuilder;
    /// Draws the window; false when it closes itself (a button that ends it).
    fn draw(&mut self, ctx: &egui::Context) -> bool;
    /// The person closed the window (its frame's close button).
    fn closed(&mut self);
    /// Return false to keep the window open for a confirmation.
    fn close_requested(&mut self) -> bool {
        self.closed();
        true
    }
    /// Tests: the part of the window its picture shows (pixels: x, y, width, height); none: all of it.
    fn picture_area(&self) -> Option<[i32; 4]> {
        None
    }
}

enum Request {
    Open(u64, Box<dyn View>),
    Close(u64),
    /// A picture of the window, as egui draws it.
    Picture(u64, Sender<Picture>),
    /// The process ends: the loop ends too (Linux; see [`end`]).
    #[cfg(target_os = "linux")]
    End,
}

/// A window's picture: width, height, and its pixels top row first, 4 bytes each (blue, green, red, unused).
type Picture = (usize, usize, Vec<u8>);

struct Gui {
    requests: Sender<Request>,
    context: egui::Context,
    /// Linux: a message once the loop ended (its windows and OpenGL let go).
    #[cfg(target_os = "linux")]
    ended: Mutex<Receiver<()>>,
}

static GUI: OnceLock<Result<Gui, String>> = OnceLock::new();
static NEXT_ID: Mutex<u64> = Mutex::new(1);

/// The GUI thread, started on first use; an error when this desktop cannot show windows (no display, no OpenGL).
fn gui() -> Result<&'static Gui, String> {
    GUI.get_or_init(start).as_ref().map_err(Clone::clone)
}

/// Starts the GUI loop if it is not running yet (macOS: the main thread's event loop, which session windows and the
/// status item need too).
#[cfg(target_os = "macos")]
pub(crate) fn ensure_started() -> Result<(), String> {
    gui().map(|_| ())
}

/// The root viewport, which nothing is drawn in. Wayland has no hidden windows (winit maps it anyway): there it is a
/// few transparent pixels without a frame, of fixed size, which tiling compositors (sway and the other wlroots desktops)
/// float instead of giving it a tile. Four pixels: winit asks for at least two across, and a fixed size smaller than
/// that is a protocol error to mutter (GNOME).
fn root_viewport() -> egui::ViewportBuilder {
    egui::ViewportBuilder::default()
        .with_title("Queqiao")
        .with_visible(false)
        .with_inner_size([4.0, 4.0])
        .with_min_inner_size([4.0, 4.0])
        .with_max_inner_size([4.0, 4.0])
        .with_resizable(false)
        .with_decorations(false)
        .with_transparent(true)
}

fn start() -> Result<Gui, String> {
    let (requests, incoming) = mpsc::channel();
    let (ready, started) = mpsc::channel::<Result<egui::Context, String>>();
    let ready_on_error = ready.clone();
    #[cfg(target_os = "linux")]
    let (ending, ended) = mpsc::channel::<()>();
    let run = move || {
        // macOS: a queqiao: link that launched Queqiao comes as the event loop starts; its handler is there first.
        #[cfg(target_os = "macos")]
        if let Some(mtm) = objc2::MainThreadMarker::new() {
            crate::mac::app_events::listen_for_links(mtm);
        }
        let options = eframe::NativeOptions {
            // The root window is not shown: every window is a viewport of its own.
            viewport: root_viewport(),
            event_loop_builder: Some(Box::new(event_loop_options)),
            // Linux: the loop returns once ended ([`end`]); otherwise eframe would end the process from this thread.
            run_and_return: cfg!(target_os = "linux"),
            // Linux: a swap never waits for the compositor. Every window is drawn on this one thread, and on Wayland a
            // swap with vsync waits for the window's frame callback, which GNOME holds back while the window is
            // hidden: covered whole (the session bar under the main window once that is clicked), minimized, or the
            // root window under another. All windows then froze, the main window took no clicks and its title bar
            // could not be dragged (2026-12-03, GNOME 46 with NVIDIA: 7 s). Nothing here draws continuously: the
            // windows are drawn when something changes or a countdown asks (at most every 250 ms).
            vsync: !cfg!(target_os = "linux"),
            ..Default::default()
        };
        let result = eframe::run_native(
            "queqiao",
            options,
            Box::new(move |creation| {
                add_system_fonts(&creation.egui_ctx);
                creation.egui_ctx.set_visuals(super::theme::visuals());
                let _ = ready.send(Ok(creation.egui_ctx.clone()));
                Ok(Box::new(App {
                    incoming,
                    views: Vec::new(),
                    pictures: Vec::new(),
                }))
            }),
        );
        if let Err(error) = result {
            let _ = ready_on_error.send(Err(format!("the GUI did not start: {error}")));
        }
        #[cfg(target_os = "linux")]
        let _ = ending.send(());
    };
    #[cfg(target_os = "linux")]
    std::thread::Builder::new()
        .name("queqiao-gui".into())
        .spawn(run)
        .map_err(|e| e.to_string())?;
    // macOS: on the main thread, which run_main_loop keeps waiting for this.
    #[cfg(target_os = "macos")]
    crate::mac::main_loop::start_on_main(Box::new(run)).map_err(|error| error.message())?;
    let context = started
        .recv_timeout(Duration::from_secs(20))
        .map_err(|_| "the GUI did not start in time".to_string())??;
    Ok(Gui {
        requests,
        context,
        #[cfg(target_os = "linux")]
        ended: Mutex::new(ended),
    })
}

/// Ends the GUI loop, where it was started (Linux), before the process ends: its windows close and their OpenGL
/// contexts go on the GUI thread, which then ends. Otherwise the process's exit unloads the graphics driver's libraries
/// while that thread still draws: NVIDIA's EGL for Wayland then crashes (a segmentation fault at every agent's exit,
/// seen on GNOME 46 with an RTX 5090). Waits at most 3 s.
#[cfg(target_os = "linux")]
pub fn end() {
    let Some(Ok(gui)) = GUI.get() else {
        return;
    };
    if gui.requests.send(Request::End).is_err() {
        return;
    }
    gui.context.request_repaint();
    if let Ok(ended) = gui.ended.lock() {
        let _ = ended.recv_timeout(Duration::from_secs(3));
    }
}

/// The event loop's options: on Linux it runs on a thread of its own.
#[cfg(target_os = "linux")]
fn event_loop_options(builder: &mut winit::event_loop::EventLoopBuilder<eframe::UserEvent>) {
    use winit::platform::x11::EventLoopBuilderExtX11;
    builder.with_any_thread(true);
}

/// The event loop's options on macOS: out of the Dock until a window opens (crate::mac::main_loop follows the windows
/// open), and no menu bar of winit's (its Quit would go round the settings password).
#[cfg(target_os = "macos")]
fn event_loop_options(builder: &mut winit::event_loop::EventLoopBuilder<eframe::UserEvent>) {
    use winit::platform::macos::{ActivationPolicy, EventLoopBuilderExtMacOS};
    builder
        .with_activation_policy(ActivationPolicy::Accessory)
        .with_default_menu(false);
}

/// A window on screen while this lives (closed when dropped).
pub(crate) struct Opened {
    id: u64,
}

impl Drop for Opened {
    fn drop(&mut self) {
        if let Ok(gui) = gui() {
            let _ = gui.requests.send(Request::Close(self.id));
            gui.context.request_repaint();
        }
    }
}

/// The bit that marks a handle (Hwnd) as one of these windows rather than an X window (whose ids stay below 2^32).
pub(crate) const GUI_WINDOW: usize = 1 << 40;

impl Opened {
    /// A handle for this window, for what takes an X window's (save_window_picture).
    pub(crate) fn hwnd(&self) -> super::Hwnd {
        super::Hwnd(GUI_WINDOW | self.id as usize)
    }

    /// A picture of the window as egui draws it (its contents, whatever lies on top), saved as a bitmap file (Windows:
    /// the forms' save_picture).
    pub(crate) fn save_picture(&self, path: &Path) -> std::io::Result<()> {
        save_picture_of(self.id, path)
    }
}

/// The picture of window `id` (see `Opened::save_picture`).
pub(crate) fn save_picture_of(id: u64, path: &Path) -> std::io::Result<()> {
    let gui = gui().map_err(std::io::Error::other)?;
    let (sender, picture) = mpsc::channel();
    gui.requests
        .send(Request::Picture(id, sender))
        .map_err(|_| std::io::Error::other("the GUI thread ended"))?;
    gui.context.request_repaint();
    let (width, height, bgrx) = picture
        .recv_timeout(Duration::from_secs(5))
        .map_err(|_| std::io::Error::other("no picture of the window within 5 s"))?;
    std::fs::write(path, bitmap_file(width, height, &bgrx))
}

/// Opens `view` as a window of its own.
pub(crate) fn open(view: Box<dyn View>) -> Result<Opened, String> {
    let gui = gui()?;
    let id = {
        let mut next = NEXT_ID.lock().map_err(|_| "poisoned".to_string())?;
        *next += 1;
        *next
    };
    gui.requests
        .send(Request::Open(id, view))
        .map_err(|_| "the GUI thread ended".to_string())?;
    gui.context.request_repaint();
    Ok(Opened { id })
}

/// Asks the GUI thread to draw again (a handle changed what a window shows).
pub(crate) fn repaint() {
    if let Ok(gui) = gui() {
        gui.context.request_repaint();
    }
}

struct App {
    incoming: Receiver<Request>,
    views: Vec<(u64, Box<dyn View>)>,
    /// Pictures asked for: the window and who waits.
    pictures: Vec<(u64, Sender<Picture>)>,
}

impl eframe::App for App {
    /// Linux: what no window draws on stays transparent (the control center's window around its cards); every other
    /// window fills itself. macOS: eframe's own.
    #[cfg(target_os = "linux")]
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [0.0; 4]
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        for request in self.incoming.try_iter() {
            match request {
                Request::Open(id, view) => self.views.push((id, view)),
                Request::Close(id) => self.views.retain(|(open, _)| *open != id),
                Request::Picture(id, sender) => self.pictures.push((id, sender)),
                #[cfg(target_os = "linux")]
                Request::End => {
                    self.views.clear();
                    ctx.send_viewport_cmd_to(egui::ViewportId::ROOT, egui::ViewportCommand::Close);
                    return;
                }
            }
        }
        let pictures = &mut self.pictures;
        self.views.retain_mut(|(id, view)| {
            let id = *id;
            let mut keep = true;
            // The same builder each time: egui applies only what changed.
            ctx.show_viewport_immediate(
                egui::ViewportId::from_hash_of(("queqiao", id)),
                view.builder(),
                |ctx, _| {
                    // A picture asked for: read once this frame is drawn (the callback comes last, on the top
                    // layer).
                    if let Some(at) = pictures.iter().position(|picture| picture.0 == id) {
                        let (_, sender) = pictures.remove(at);
                        take_picture(ctx, sender, view.picture_area());
                    }
                    if ctx.input(|i| i.viewport().close_requested()) {
                        if view.close_requested() {
                            keep = false;
                            return;
                        }
                        ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                    }
                    keep = view.draw(ctx);
                },
            );
            keep
        });
        // macOS: in the Dock while one of these windows is (banners and popups count not).
        #[cfg(target_os = "macos")]
        {
            // eframe shows the root after its first paint, even with with_visible(false).
            // Its viewport commands run immediately afterward. Order out only the root
            // so AppKit cannot draw it or snap other windows to its edges.
            if ctx.cumulative_frame_nr() == 0 {
                ctx.send_viewport_cmd_to(
                    egui::ViewportId::ROOT,
                    egui::ViewportCommand::Visible(false),
                );
            }
            crate::mac::main_loop::set_gui_windows(
                self.views
                    .iter()
                    .filter(|(_, view)| view.builder().taskbar != Some(false))
                    .count(),
            );
        }
        // Pictures of windows that closed meanwhile: nobody waits for them any more.
        let open: Vec<u64> = self.views.iter().map(|(id, _)| *id).collect();
        self.pictures.retain(|(id, _)| open.contains(id));
        // Requests from the handles wake the thread; a countdown or a status line asks for its own repaints.
        ctx.request_repaint_after(Duration::from_millis(250));
    }
}

/// Reads the window's picture at the end of this frame: a paint callback on the top layer, so everything else is
/// drawn by then, reads the frame being drawn (OpenGL's back buffer) and sends it; only `area` of it, where given
/// (pixels: x, y, width, height).
fn take_picture(ctx: &egui::Context, sender: Sender<Picture>, area: Option<[i32; 4]>) {
    let callback = eframe::egui_glow::CallbackFn::new(move |info, painter| {
        let [width, height] = info.screen_size_px.map(|side| side as usize);
        let mut rgba = vec![0u8; width * height * 4];
        let gl = painter.gl();
        unsafe {
            gl.pixel_store_i32(glow::PACK_ALIGNMENT, 1);
            gl.read_pixels(
                0,
                0,
                width as i32,
                height as i32,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelPackData::Slice(Some(&mut rgba)),
            );
        }
        // OpenGL's rows go bottom up; the picture's top down, blue first.
        let [x, y, w, h] = area.map_or([0, 0, width, height], |[x, y, w, h]| {
            let x = (x.max(0) as usize).min(width);
            let y = (y.max(0) as usize).min(height);
            [
                x,
                y,
                (w.max(0) as usize).min(width - x),
                (h.max(0) as usize).min(height - y),
            ]
        });
        let mut bgrx = Vec::with_capacity(w * h * 4);
        for row in rgba.chunks_exact(width * 4).rev().skip(y).take(h) {
            for pixel in row[x * 4..(x + w) * 4].as_chunks::<4>().0 {
                bgrx.extend_from_slice(&[pixel[2], pixel[1], pixel[0], 255]);
            }
        }
        let _ = sender.send((w, h, bgrx));
    });
    ctx.layer_painter(egui::LayerId::new(
        egui::Order::Debug,
        egui::Id::new("queqiao-picture"),
    ))
    .add(egui::PaintCallback {
        rect: ctx.screen_rect(),
        callback: Arc::new(callback),
    });
}

/// The system's font files for Chinese and Japanese (found through fontconfig's fc-match).
#[cfg(target_os = "linux")]
pub(crate) fn system_font_files() -> Vec<(String, u32)> {
    font_files(&["sans-serif:lang=zh-cn", "sans-serif:lang=ja"])
}

/// The system's bold faces: the sans and the Chinese one.
#[cfg(target_os = "linux")]
fn bold_font_files() -> Vec<(String, u32)> {
    font_files(&["sans-serif:bold", "sans-serif:lang=zh-cn:bold"])
}

/// macOS's font files for Chinese and Japanese: the first of each list that is there (Hiragino Sans GB has the kana
/// too; PingFang lives elsewhere on recent systems), with the face's index in the collection.
#[cfg(target_os = "macos")]
pub(crate) fn system_font_files() -> Vec<(String, u32)> {
    first_present(&[
        &[
            ("/System/Library/Fonts/PingFang.ttc", 0),
            ("/System/Library/Fonts/Hiragino Sans GB.ttc", 0),
            ("/System/Library/Fonts/STHeiti Light.ttc", 0),
        ],
        &[
            ("/System/Library/Fonts/ヒラギノ角ゴシック W3.ttc", 0),
            ("/System/Library/Fonts/Hiragino Sans GB.ttc", 0),
        ],
    ])
}

/// macOS's bold faces: Arial Bold (in every system's Supplemental fonts), Hiragino Sans GB W6.
#[cfg(target_os = "macos")]
fn bold_font_files() -> Vec<(String, u32)> {
    first_present(&[
        &[
            ("/System/Library/Fonts/Supplemental/Arial Bold.ttf", 0),
            ("/Library/Fonts/Arial Bold.ttf", 0),
        ],
        &[
            ("/System/Library/Fonts/Hiragino Sans GB.ttc", 1),
            ("/System/Library/Fonts/STHeiti Medium.ttc", 0),
        ],
    ])
}

/// From each list, the first file that exists.
#[cfg(target_os = "macos")]
fn first_present(lists: &[&[(&str, u32)]]) -> Vec<(String, u32)> {
    lists
        .iter()
        .filter_map(|list| {
            list.iter()
                .find(|(path, _)| Path::new(path).is_file())
                .map(|(path, index)| (path.to_string(), *index))
        })
        .collect()
}

/// The files fontconfig picks for `patterns`, each with the face's index in it (a .ttc holds several: Noto Sans CJK
/// SC is not the first).
#[cfg(target_os = "linux")]
fn font_files(patterns: &[&str]) -> Vec<(String, u32)> {
    patterns
        .iter()
        .filter_map(|pattern| {
            std::process::Command::new("fc-match")
                .args(["-f", "%{file}\n%{index}", pattern])
                .output()
                .ok()
                .filter(|out| out.status.success())
                .map(|out| String::from_utf8_lossy(&out.stdout).into_owned())
                .and_then(|text| {
                    let mut lines = text.lines();
                    let path = lines.next()?.to_string();
                    let index = lines
                        .next()
                        .and_then(|i| i.trim().parse().ok())
                        .unwrap_or(0);
                    (!path.is_empty()).then_some((path, index))
                })
        })
        .collect()
}

/// The system's fonts for Chinese and Japanese, after egui's own; and a bold family (theme::BOLD: the system's bold
/// sans and bold Chinese, then the regular faces), for titles as Windows draws them in Segoe UI Semibold. Each added
/// face is moved to sit on its family's first face's baseline (`baseline_shift`).
fn add_system_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    // `first`: the family's first face's metrics, whose baseline this face's glyphs are moved to.
    let add = |fonts: &mut egui::FontDefinitions,
               name: String,
               path: &str,
               index: u32,
               first: Option<(f32, f32)>|
     -> Option<(f32, f32)> {
        let bytes = std::fs::read(path).ok()?;
        let metrics = vertical_metrics(&bytes, index);
        let mut data = egui::FontData::from_owned(bytes);
        data.index = index;
        if let (Some(first), Some(own)) = (first, metrics) {
            data.tweak.y_offset_factor = baseline_shift(first, own);
        }
        fonts.font_data.insert(name, std::sync::Arc::new(data));
        Some(metrics.unwrap_or_default())
    };
    // egui's own first face (Ubuntu Light): the Latin letters and digits the system's faces are put beside.
    let latin = fonts
        .families
        .get(&egui::FontFamily::Proportional)
        .and_then(|names| names.first())
        .and_then(|name| fonts.font_data.get(name))
        .and_then(|data| vertical_metrics(&data.font, data.index));
    for (index, (path, face)) in system_font_files().into_iter().enumerate() {
        let name = format!("system-{index}");
        if add(&mut fonts, name.clone(), &path, face, latin).is_some() {
            for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
                fonts.families.entry(family).or_default().push(name.clone());
            }
        }
    }
    let mut bold = Vec::new();
    let mut first_bold = None;
    for (index, (path, face)) in bold_font_files().into_iter().enumerate() {
        let name = format!("bold-{index}");
        if let Some(metrics) = add(&mut fonts, name.clone(), &path, face, first_bold) {
            first_bold.get_or_insert(metrics);
            bold.push(name);
        }
    }
    let proportional = fonts
        .families
        .get(&egui::FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();
    bold.extend(proportional);
    fonts
        .families
        .insert(egui::FontFamily::Name(super::theme::BOLD.into()), bold);
    ctx.set_fonts(fonts);
}

/// A face's ascender and line gap as egui lays rows out with them, in parts of its height (ascender minus descender:
/// what ab_glyph scales to the font size): OS/2's typographic metrics where the face asks for them (USE_TYPO_METRICS,
/// version 4 on), else hhea's, as ttf-parser reads them. `index`: the face in a collection (.ttc). None: unreadable.
fn vertical_metrics(font: &[u8], index: u32) -> Option<(f32, f32)> {
    let u16_at = |at: usize| {
        font.get(at..at + 2)
            .map(|b| u16::from_be_bytes([b[0], b[1]]))
    };
    let i16_at = |at: usize| u16_at(at).map(|value| value as i16);
    let u32_at = |at: usize| {
        font.get(at..at + 4)
            .map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as usize)
    };
    let face = if font.get(..4) == Some(b"ttcf") {
        u32_at(12 + 4 * index as usize)?
    } else {
        0
    };
    let tables = usize::from(u16_at(face + 4)?);
    let table = |tag: &[u8; 4]| {
        (0..tables).find_map(|i| {
            let record = face + 12 + 16 * i;
            (font.get(record..record + 4)? == tag)
                .then(|| u32_at(record + 8))
                .flatten()
        })
    };
    let hhea = table(b"hhea")?;
    let mut metrics = (i16_at(hhea + 4)?, i16_at(hhea + 6)?, i16_at(hhea + 8)?);
    if let Some(os2) = table(b"OS/2")
        && u16_at(os2).is_some_and(|version| version >= 4)
        && u16_at(os2 + 62).is_some_and(|selection| selection & 0x80 != 0)
    {
        metrics = (i16_at(os2 + 68)?, i16_at(os2 + 70)?, i16_at(os2 + 72)?);
    }
    let (ascender, descender, gap) = metrics;
    let height = f32::from(ascender) - f32::from(descender);
    (height > 0.0).then(|| (f32::from(ascender) / height, f32::from(gap) / height))
}

/// How far a face's glyphs move down, in parts of the font size, to sit on the baseline of the family's first face
/// (`first`) when both are in one row. epaint puts a glyph at its own face's ascent plus half the difference between
/// the first face's row height and its own (text_layout.rs), so faces whose ascent and line gap differ sit on different
/// lines: the user, 2026-12-06, on a Mac: "今天" higher than "09:44" in Recent connections (Hiragino Sans GB, with its
/// line gap of half its height, came out 0.19 of the size above egui's Ubuntu Light).
fn baseline_shift(first: (f32, f32), face: (f32, f32)) -> f32 {
    let ((first_ascent, first_gap), (ascent, gap)) = (first, face);
    first_ascent - ascent - 0.5 * (first_gap - gap)
}

/// A bitmap file (32-bit, bottom-up) of `width` x `height` pixels given top row first, 4 bytes each: blue, green,
/// red and one unused.
pub(crate) fn bitmap_file(width: usize, height: usize, bgrx: &[u8]) -> Vec<u8> {
    let size = width * height * 4;
    let mut file = Vec::with_capacity(54 + size);
    file.extend_from_slice(b"BM");
    file.extend_from_slice(&((54 + size) as u32).to_le_bytes());
    file.extend_from_slice(&[0; 4]);
    file.extend_from_slice(&54u32.to_le_bytes());
    for value in [40u32, width as u32, height as u32] {
        file.extend_from_slice(&value.to_le_bytes());
    }
    file.extend_from_slice(&1u16.to_le_bytes());
    file.extend_from_slice(&32u16.to_le_bytes());
    for value in [0u32, size as u32, 0, 0, 0, 0] {
        file.extend_from_slice(&value.to_le_bytes());
    }
    for row in (0..height).rev() {
        for pixel in bgrx[row * width * 4..(row + 1) * width * 4]
            .as_chunks::<4>()
            .0
            .iter()
        {
            file.extend_from_slice(&[pixel[0], pixel[1], pixel[2], 255]);
        }
    }
    file
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_added_face_is_moved_onto_the_first_ones_baseline() {
        // egui's Ubuntu Light, read as ab_glyph reads it.
        let fonts = egui::FontDefinitions::default();
        let ubuntu = &fonts.font_data["Ubuntu-Light"];
        let (ascent, gap) = vertical_metrics(&ubuntu.font, ubuntu.index).unwrap();
        assert!((ascent - 0.8314).abs() < 0.001, "{ascent}");
        assert!((gap - 0.025).abs() < 0.001, "{gap}");
        // Hiragino Sans GB's (macOS 27's Chinese face), measured there: 0.88 and 0.5, so 0.189 of the size down.
        let shift = baseline_shift((ascent, gap), (0.88, 0.5));
        assert!((shift - 0.1889).abs() < 0.001, "{shift}");
        assert!(baseline_shift((ascent, gap), (ascent, gap)).abs() < f32::EPSILON);
        assert_eq!(vertical_metrics(b"not a font", 0), None);
        assert_eq!(vertical_metrics(b"ttcf\0\0\0\0", 3), None);
    }
}
