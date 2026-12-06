//! Linux: the session window's control center laid out as Windows' (desktop/control_center.rs), driven by the mouse and
//! the keys as a person would (xdotool on a test X server, never the person's own). At first only the column shows:
//! the screen around it shows through, the window being cut to its cards. A group pointed at opens its card beside
//! the column; a group inside that one opens a third card. The pointer crossing other rows of the column on its way to
//! the open card keeps that card open. A choice made gives its menu command and closes it; the volume dragged gives
//! its values; the keys (Down, Right, Enter) choose; Esc and a click elsewhere close it. Pictures of the screen around
//! it at each step (PPM). Prints CONTROL_CENTER_PASS or CONTROL_CENTER_FAIL <why>. Usage: DISPLAY=:87
//! linux_control_center_probe <folder for the pictures> (a window manager on that display, xdotool, and the root window
//! in one colour: xsetroot -solid '#3060a0'). WINIT_X11_SCALE_FACTOR=2: the GUI at twice the pixels (the cards' sizes
//! here follow it). On other systems it does nothing.

#[cfg(target_os = "linux")]
fn main() {
    use std::process::Command;
    use std::time::{Duration, Instant};

    use queqiao_display::{PanelIcon, PanelItem, Window, WindowEvent};
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::{ConnectionExt as _, ImageFormat};

    const INK: [u8; 3] = [0x14, 0x1A, 0x3B];
    const ROOT: [u8; 3] = [0x30, 0x60, 0xA0];

    let folder = std::path::PathBuf::from(std::env::args().nth(1).unwrap_or_else(|| ".".into()));
    // The GUI's pixels per point: the cards' sizes (points) in the screen's pixels.
    let scale: f32 = std::env::var("WINIT_X11_SCALE_FACTOR")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(1.0);
    let p = |points: i32| (points as f32 * scale).round() as i32;
    let mut failed: Vec<String> = Vec::new();
    let xdotool = |arguments: &[&str]| {
        let _ = Command::new("xdotool").args(arguments).status();
    };
    let to = |(x, y): (i32, i32)| xdotool(&["mousemove", &x.to_string(), &y.to_string()]);
    fn settle(window: &mut Window, ms: u64) -> Vec<WindowEvent> {
        let until = Instant::now() + Duration::from_millis(ms);
        let mut events = Vec::new();
        while Instant::now() < until {
            window.pump();
            events.extend(window.take_events());
            std::thread::sleep(Duration::from_millis(10));
        }
        events
    }
    let (x, screen) = match x11rb::connect(None) {
        Ok(connected) => connected,
        Err(error) => {
            println!("CONTROL_CENTER_FAIL no X server: {error}");
            return;
        }
    };
    let root = x.setup().roots[screen].root;
    // What the screen shows at a point (red, green, blue), and a picture of a part of it.
    let grab = |left: i32, top: i32, width: u16, height: u16| -> Vec<u8> {
        x.get_image(
            ImageFormat::Z_PIXMAP,
            root,
            left as i16,
            top as i16,
            width,
            height,
            !0,
        )
        .ok()
        .and_then(|cookie| cookie.reply().ok())
        .map(|reply| reply.data)
        .unwrap_or_default()
    };
    let pixel = |(left, top): (i32, i32)| -> [u8; 3] {
        let data = grab(left, top, 1, 1);
        if data.len() < 4 {
            return [0; 3];
        }
        [data[2], data[1], data[0]]
    };
    let shot = |name: &str, (left, top): (i32, i32), (width, height): (u16, u16)| {
        let data = grab(left, top, width, height);
        let mut ppm = format!("P6\n{width} {height}\n255\n").into_bytes();
        for pixel in data.as_chunks::<4>().0 {
            ppm.extend_from_slice(&[pixel[2], pixel[1], pixel[0]]);
        }
        let _ = std::fs::write(folder.join(format!("{name}.ppm")), ppm);
    };

    // What a session's control center holds, in short: groups with choices, a group inside a group, a slider.
    let resolutions: Vec<PanelItem> = [
        (1920, 1080),
        (1680, 1050),
        (1600, 900),
        (1440, 900),
        (1366, 768),
        (1280, 720),
    ]
    .iter()
    .enumerate()
    .map(|(at, (w, h))| PanelItem::radio(110 + at as u16, &format!("{w} × {h}")))
    .collect();
    let items = vec![
        PanelItem::group(
            PanelIcon::Screen,
            "Screen",
            vec![
                PanelItem::radio(101, "Fit the window"),
                PanelItem::radio(102, "Actual size (1:1)"),
                PanelItem::Separator,
                PanelItem::group(PanelIcon::None, "Other resolutions", resolutions),
            ],
        ),
        PanelItem::group(
            PanelIcon::Picture,
            "Picture",
            vec![
                PanelItem::heading("Quality"),
                PanelItem::radio(201, "Best picture"),
                PanelItem::radio(202, "Smoothest"),
                PanelItem::check(203, "Super Screen").detail(
                    "The PC's picture at the session's frame rate, sharper where it moves.",
                ),
            ],
        ),
        PanelItem::group(
            PanelIcon::Sound,
            "Sound",
            vec![
                PanelItem::check(301, "Play the PC's sound"),
                PanelItem::Slider {
                    id: 302,
                    label: "Volume".into(),
                    value: 60,
                },
            ],
        ),
        PanelItem::Separator,
        PanelItem::action(900, "Full screen")
            .icon(PanelIcon::FullScreen)
            .shortcut("Ctrl+Alt+F"),
        PanelItem::action(901, "End session")
            .icon(PanelIcon::End)
            .danger(),
    ];

    let mut window = match Window::new("Queqiao - test PC", 640, 420) {
        Ok(window) => window,
        Err(error) => {
            println!("CONTROL_CENTER_FAIL the window: {error}");
            return;
        }
    };
    window.set_panel(items);
    window.check_menu_item(101, true);
    window.check_menu_item(301, true);
    settle(&mut window, 1200);
    // Room left of it for a card at twice the pixels too.
    let at_x = if scale > 1.5 { "1100" } else { "520" };
    xdotool(&["windowmove", &window.hwnd().0.to_string(), at_x, "220"]);
    settle(&mut window, 800);
    let (ox, oy) = window.screen_origin_for_test().unwrap_or((0, 0));
    // The bar's Control center button ending at 230, 80 in the window: the column's top right under it.
    let anchor = (230, 80);
    let (right, top) = (ox + anchor.0, oy + anchor.1 + 6);
    let left = right - p(228);
    // The rows' middles: the column's rows from 8 down, 36 high (a separator 9).
    let column_row = |row: i32| (left + p(100), top + p(8 + 36 * row + 18));
    let around = (left - p(380), top - p(30));
    let area = (p(760) as u16, p(560).min(1080 - around.1) as u16);
    println!("window at {ox}, {oy}; column {left}..{right} from {top}");
    // Opened afresh (opening it again while it is open closes it).
    let open = |window: &mut Window| {
        to((60, 1000));
        settle(window, 200);
        if window.panel_open() {
            window.open_panel(anchor, &[]);
            settle(window, 300);
        }
        window.open_panel(anchor, &[]);
        settle(window, 900)
    };

    // Wayland (WAYLAND_DISPLAY set; this window on Xwayland): the control center is a Wayland window, placed by the
    // system, which xdotool cannot reach: it opens with Screen and its "Other resolutions" open, its picture is saved.
    if std::env::var_os("WAYLAND_DISPLAY").is_some() {
        window.open_panel(anchor, &[0, 3]);
        settle(&mut window, 1500);
        let picture = folder.join("wayland_panel.bmp");
        match window.save_panel_picture(&picture) {
            Ok(()) if window.panel_open() => {
                println!("CONTROL_CENTER_WAYLAND_PASS {}", picture.display())
            }
            Ok(()) => println!("CONTROL_CENTER_WAYLAND_FAIL closed by itself"),
            Err(error) => println!("CONTROL_CENTER_WAYLAND_FAIL no picture: {error}"),
        }
        queqiao_display::end_windows();
        return;
    }

    // 1. The column alone; where a group's card goes, the screen beneath.
    open(&mut window);
    shot("1_column", around, area);
    let beside = (left - p(160), top + p(60));
    if !window.panel_open() {
        failed.push("the control center did not open".into());
    }
    if pixel((left + p(100), top + p(4))) != INK {
        failed.push(format!(
            "no column under the button: {:?}",
            pixel((left + p(100), top + p(4)))
        ));
    }
    if pixel(beside) != ROOT {
        failed.push(format!(
            "beside the column, before a group opens: {:?}, not the screen beneath",
            pixel(beside)
        ));
    }

    // 2. Screen pointed at: its card left of the column, level with its row.
    to((column_row(0).0 + p(60), column_row(0).1));
    settle(&mut window, 150);
    to(column_row(0));
    settle(&mut window, 400);
    shot("2_screen", around, area);
    if pixel(beside) != INK {
        failed.push(format!(
            "Screen pointed at: no card beside the column ({:?})",
            pixel(beside)
        ));
    }

    // 3. On to "Other resolutions" across the Picture row (toward the open card): Screen's card stays, and the group
    // inside it opens a third card (right of Screen's: no room left of it).
    let screen_card_left = left - p(6 + 304);
    let inner_row = (screen_card_left + p(150), top + p(8 + 32 + 32 + 9 + 16));
    let from = column_row(0);
    for step in 1..=8 {
        let at = (
            from.0 + (inner_row.0 - from.0) * step / 8,
            from.1 + (inner_row.1 - from.1) * step / 8,
        );
        to(at);
        settle(&mut window, 25);
    }
    settle(&mut window, 500);
    shot("3_side", around, area);
    let side_card = (screen_card_left + p(304 + 6 + 260), top + p(73 + 40));
    if pixel(side_card) != INK {
        failed.push(format!(
            "Other resolutions pointed at: no third card ({:?}); Screen's card did not stay open on the way?",
            pixel(side_card)
        ));
    }

    // 4. A resolution chosen: its command, and the control center closes.
    let first_resolution = (screen_card_left + p(304 + 6 + 120), top + p(73 + 8 + 16));
    to((first_resolution.0, inner_row.1));
    settle(&mut window, 150);
    to(first_resolution);
    settle(&mut window, 200);
    xdotool(&["click", "1"]);
    let events = settle(&mut window, 600);
    if !events.contains(&WindowEvent::Menu(110)) {
        failed.push(format!("1920 × 1080 chosen: {events:?}"));
    }
    if window.panel_open() {
        failed.push("still open after a choice".into());
    }

    // 5. The volume dragged on Sound's card (reached across Full screen, toward the open card).
    open(&mut window);
    to((column_row(2).0 + p(60), column_row(2).1));
    settle(&mut window, 150);
    to(column_row(2));
    settle(&mut window, 400);
    let sound_top = top + p(8 + 72 - 8);
    let track_y = sound_top + p(8 + 32 + 36 + 2);
    let sound_left = left - p(6 + 304);
    let track = (sound_left + p(16), sound_left + p(304 - 16));
    let from = column_row(2);
    let grip = (track.0 + (track.1 - track.0) * 60 / 100, track_y);
    for step in 1..=6 {
        to((
            from.0 + (grip.0 - from.0) * step / 6,
            from.1 + (grip.1 - from.1) * step / 6,
        ));
        settle(&mut window, 25);
    }
    settle(&mut window, 300);
    shot("5_sound", around, area);
    xdotool(&["mousedown", "1"]);
    let mut events = settle(&mut window, 100);
    for step in 1..=5 {
        to((grip.0 + (track.1 - grip.0) * step / 5, track_y));
        events.extend(settle(&mut window, 40));
    }
    xdotool(&["mouseup", "1"]);
    events.extend(settle(&mut window, 400));
    shot("5_volume", around, area);
    let values: Vec<u8> = events
        .iter()
        .filter_map(|event| match event {
            WindowEvent::Value { id: 302, value } => Some(*value),
            _ => None,
        })
        .collect();
    if values.last() != Some(&100) {
        failed.push(format!("the volume dragged to its end: {events:?}"));
    }
    if !window.panel_open() {
        failed.push("closed by dragging the volume".into());
    }

    // 6. Esc: from Sound's card (the pointer on it) back to the column, then closed.
    xdotool(&["key", "Escape"]);
    settle(&mut window, 300);
    if !window.panel_open() {
        failed.push("the first Esc (on a group's card) closed it".into());
    }
    xdotool(&["key", "Escape"]);
    let events = settle(&mut window, 400);
    if window.panel_open() {
        failed.push(format!("open after the second Esc: {events:?}"));
    }

    // 7. The keys: Down (Screen opens), Right (into its card), Enter (its first choice).
    open(&mut window);
    for key in ["Down", "Right"] {
        xdotool(&["key", key]);
        settle(&mut window, 250);
    }
    shot("7_keys", around, area);
    xdotool(&["key", "Return"]);
    let events = settle(&mut window, 500);
    if !events.contains(&WindowEvent::Menu(101)) {
        failed.push(format!("Down, Right, Enter: {events:?}"));
    }

    // 8. A click elsewhere (on the session window's picture) closes it.
    open(&mut window);
    to((ox + 420, oy + 380));
    settle(&mut window, 200);
    xdotool(&["click", "1"]);
    let events = settle(&mut window, 600);
    if window.panel_open() {
        failed.push(format!("open after a click elsewhere: {events:?}"));
    }

    if failed.is_empty() {
        println!("CONTROL_CENTER_PASS");
    } else {
        println!("CONTROL_CENTER_FAIL {}", failed.join("; "));
    }
    queqiao_display::end_windows();
}

#[cfg(not(target_os = "linux"))]
fn main() {}
