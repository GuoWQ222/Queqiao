//! Linux: the session window's own title bar under a window manager, driven by the mouse as a person would (xdotool on
//! a test X server, never the person's own): its screens' tabs clicked, "+", a tab's close button, the picture's
//! pointer counted from below the bar, the window dragged by the bar and maximised by a double click, a tab dragged off
//! (`ScreenAction::Detach`) into a screen's own window that follows the pointer and is let go over the bar, that
//! window's button and its closing (both `ScreenAction::Merge`), and full screen (no bar). Saves pictures; prints
//! TITLE_BAR_PASS or TITLE_BAR_FAIL. Usage: DISPLAY=:93 linux_title_bar_probe <folder for the pictures> (a window
//! manager on that display, and xdotool). On other systems it does nothing.

#[cfg(target_os = "linux")]
fn main() {
    use std::cell::RefCell;
    use std::process::Command;
    use std::rc::Rc;
    use std::time::{Duration, Instant};

    use queqiao_display::{ScreenAction, ScreenTab, TabKind, Window, WindowEvent};

    let folder = std::path::PathBuf::from(std::env::args().nth(1).unwrap_or_else(|| ".".into()));
    let mut failed: Vec<String> = Vec::new();
    // The mouse on the test X server.
    let mouse = |arguments: &[&str]| {
        let _ = Command::new("xdotool").args(arguments).status();
    };
    let to = |(x, y): (i32, i32)| {
        mouse(&["mousemove", &x.to_string(), &y.to_string()]);
    };
    // The windows' events for a while (pumped as the session does).
    fn settle(windows: &mut [&mut Window], ms: u64) -> Vec<WindowEvent> {
        let until = Instant::now() + Duration::from_millis(ms);
        let mut events = Vec::new();
        while Instant::now() < until {
            for window in windows.iter_mut() {
                window.pump();
                events.extend(window.take_events());
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        events
    }
    let screen = |action: &ScreenAction| WindowEvent::Screen(*action);

    let tabs = [
        ScreenTab {
            label: "Screen 1".into(),
            kind: TabKind::Own,
            screen: 0,
        },
        ScreenTab {
            label: "Screen 2".into(),
            kind: TabKind::Own,
            screen: 1,
        },
        ScreenTab {
            label: "Screen 3".into(),
            kind: TabKind::Added,
            screen: 2,
        },
    ];
    let mut window = match Window::new("Queqiao - test PC", 960, 540) {
        Ok(window) => window,
        Err(error) => {
            println!("TITLE_BAR_FAIL the window: {error}");
            return;
        }
    };
    window.set_screen_tabs("test PC", &tabs, 0, true);
    window.set_detach(true);
    settle(&mut [&mut window], 1500);
    let _ = queqiao_display::save_window_picture(window.hwnd(), &folder.join("title_bar.bmp"));
    let size = window.client_size();
    println!(
        "client size {size:?}, at {:?}",
        window.screen_origin_for_test()
    );
    if size != (960, 540) {
        failed.push(format!("drawing area {size:?}, not 960 x 540"));
    }
    let point = |window: &Window, part: &str| window.title_bar_point_for_test(part);

    // A click on another screen's tab, "+", the added screen's close button.
    for (part, expected) in [
        ("tab 1", ScreenAction::Show(1)),
        ("add", ScreenAction::Add),
        ("close 2", ScreenAction::Remove(2)),
    ] {
        let Some(at) = point(&window, part) else {
            failed.push(format!("no {part} on the bar"));
            continue;
        };
        to(at);
        settle(&mut [&mut window], 150);
        mouse(&["click", "1"]);
        let events = settle(&mut [&mut window], 400);
        if events.contains(&screen(&expected)) {
            println!("{part}: {expected:?}");
        } else {
            failed.push(format!("{part} clicked: {events:?}"));
        }
        if part == "tab 1" {
            let _ = queqiao_display::save_window_picture(
                window.hwnd(),
                &folder.join("title_bar_pressed.bmp"),
            );
        }
    }

    // The pointer over the picture: counted from below the bar; a press on the bar never went to that PC.
    let origin = window.screen_origin_for_test().unwrap_or((0, 0));
    to((origin.0 + 100, origin.1 + 36 + 50));
    let events = settle(&mut [&mut window], 300);
    if events.contains(&WindowEvent::MouseMove { x: 100, y: 50 }) {
        println!("the picture's pointer at 100, 50");
    } else {
        failed.push(format!("pointer over the picture: {events:?}"));
    }
    if events
        .iter()
        .any(|event| matches!(event, WindowEvent::MouseButton { .. }))
    {
        failed.push(format!("a button of the bar went to that PC: {events:?}"));
    }

    // Dragged by the bar's free room: the window manager moves it.
    if let Some(room) = point(&window, "room") {
        to(room);
        settle(&mut [&mut window], 150);
        mouse(&["mousedown", "1"]);
        settle(&mut [&mut window], 150);
        for step in 1..=10 {
            to((room.0 - 12 * step, room.1 + 8 * step));
            settle(&mut [&mut window], 40);
        }
        mouse(&["mouseup", "1"]);
        settle(&mut [&mut window], 500);
        let moved = window.screen_origin_for_test().unwrap_or((0, 0));
        println!("dragged by the bar: {origin:?} -> {moved:?}");
        if (moved.0 - origin.0, moved.1 - origin.1) != (-120, 80) {
            failed.push(format!(
                "dragged by -120, 80: moved from {origin:?} to {moved:?}"
            ));
        }
        // Two clicks there: maximised; the bar's button restores it.
        if let Some(room) = point(&window, "room") {
            to(room);
            settle(&mut [&mut window], 150);
            mouse(&["click", "--repeat", "2", "--delay", "120", "1"]);
            settle(&mut [&mut window], 800);
            let size = window.client_size();
            println!(
                "double click: maximised {}, {size:?}",
                window.is_maximized()
            );
            if !window.is_maximized() {
                failed.push("two clicks on the bar did not maximise the window".into());
            }
            let _ = queqiao_display::save_window_picture(
                window.hwnd(),
                &folder.join("title_bar_maximized.bmp"),
            );
            if let Some(button) = point(&window, "maximize") {
                to(button);
                settle(&mut [&mut window], 150);
                mouse(&["click", "1"]);
                settle(&mut [&mut window], 800);
                println!("restored: maximised {}", window.is_maximized());
                if window.is_maximized() {
                    failed.push("the bar's maximise button did not restore the window".into());
                }
            }
        }
    } else {
        failed.push("no free room on the bar".into());
    }

    // A tab dragged off: Detach; its own window follows the pointer while the button is held and is let go over the
    // session window's bar.
    match point(&window, "tab 0") {
        Some(tab) => {
            to(tab);
            settle(&mut [&mut window], 150);
            mouse(&["mousedown", "1"]);
            settle(&mut [&mut window], 100);
            let mut detach = None;
            for step in 1..=12 {
                to((tab.0 + 6 * step, tab.1 + 10 * step));
                for event in settle(&mut [&mut window], 40) {
                    if let WindowEvent::Screen(ScreenAction::Detach { screen, x, y }) = event {
                        detach = Some((screen, x, y));
                    }
                }
                if detach.is_some() {
                    break;
                }
            }
            match detach {
                None => {
                    failed.push("a tab dragged off the bar gave no Detach".into());
                    mouse(&["mouseup", "1"]);
                }
                Some((index, x, y)) => {
                    println!("tab dragged off: screen {index} at {x}, {y}");
                    let mut own =
                        match Window::new_detached("Queqiao - test PC - Screen 1", 640, 360) {
                            Ok(own) => own,
                            Err(error) => {
                                println!("TITLE_BAR_FAIL its own window: {error}");
                                return;
                            }
                        };
                    own.set_screen_tabs("test PC", &tabs[..1], 0, false);
                    let watched: Rc<RefCell<Vec<(i32, i32, bool)>>> = Rc::default();
                    let seen = watched.clone();
                    own.set_move_watch(Some(Box::new(move |x, y, ended| {
                        seen.borrow_mut().push((x, y, ended));
                    })));
                    let held = own.follow_pointer();
                    settle(&mut [&mut window, &mut own], 400);
                    let shown_at = own.screen_origin_for_test();
                    println!("its own window: held {held}, at {shown_at:?}");
                    if !held {
                        failed.push("the button was not held when its own window came".into());
                    }
                    // Back over the session window's bar.
                    let target = point(&window, "room").unwrap_or((0, 0));
                    let start = (x, y);
                    for step in 1..=15 {
                        let at = (
                            start.0 + (target.0 - start.0) * step / 15,
                            start.1 + (target.1 - start.1) * step / 15,
                        );
                        to(at);
                        settle(&mut [&mut window, &mut own], 40);
                        if let Some(&(x, y, _)) = watched.borrow().last() {
                            window.set_drop_hint(window.bar_contains(x, y));
                        }
                    }
                    let _ = queqiao_display::save_window_picture(
                        window.hwnd(),
                        &folder.join("title_bar_drop_hint.bmp"),
                    );
                    let moved = own.screen_origin_for_test();
                    mouse(&["mouseup", "1"]);
                    settle(&mut [&mut window, &mut own], 400);
                    window.set_drop_hint(false);
                    let watched = watched.borrow().clone();
                    println!(
                        "its own window moved {shown_at:?} -> {moved:?}; watched {} places, last {:?}",
                        watched.len(),
                        watched.last()
                    );
                    match watched.last() {
                        Some(&(x, y, true)) if window.bar_contains(x, y) => {
                            println!("let go over the bar at {x}, {y}");
                        }
                        last => failed.push(format!(
                            "its own window was not let go over the bar: {last:?} (moved {shown_at:?} -> {moved:?})"
                        )),
                    }
                    if shown_at == moved {
                        failed.push("its own window did not follow the pointer".into());
                    }
                    let _ = queqiao_display::save_window_picture(
                        own.hwnd(),
                        &folder.join("title_bar_own_window.bmp"),
                    );
                    // Its top right button, then closing it (the window manager's Alt+F4): both put it back.
                    if let Some(button) = point(&own, "merge") {
                        to(button);
                        settle(&mut [&mut window, &mut own], 150);
                        mouse(&["click", "1"]);
                        let events = settle(&mut [&mut window, &mut own], 400);
                        if events.contains(&screen(&ScreenAction::Merge)) {
                            println!("its button: Merge");
                        } else {
                            failed.push(format!("its button clicked: {events:?}"));
                        }
                    } else {
                        failed.push("its own window has no button to put it back".into());
                    }
                    own.take_keyboard_from_queqiao();
                    settle(&mut [&mut window, &mut own], 300);
                    mouse(&["key", "alt+F4"]);
                    let events = settle(&mut [&mut window, &mut own], 600);
                    let alive = own.pump();
                    if events.contains(&screen(&ScreenAction::Merge)) && alive {
                        println!("closed: Merge, the window still there for the session to end");
                    } else {
                        failed.push(format!("its own window closed: {events:?}, alive {alive}"));
                    }
                }
            }
        }
        None => failed.push("no tab 0 on the bar".into()),
    }

    // Full screen: no bar, the picture on the whole screen.
    window.take_keyboard_from_queqiao();
    window.set_full_screen(true);
    settle(&mut [&mut window], 1000);
    let size = window.client_size();
    println!(
        "full screen: {size:?}, bar at {:?}",
        point(&window, "tab 0").map(|_| "shown")
    );
    if window.bar_contains(10, 10) {
        failed.push("the bar still counted in full screen".into());
    }
    window.set_full_screen(false);
    settle(&mut [&mut window], 800);
    let back = window.client_size();
    println!("full screen left: {back:?}");
    if back != (960, 540) {
        failed.push(format!("after full screen the drawing area is {back:?}"));
    }
    let _ = queqiao_display::save_window_picture(window.hwnd(), &folder.join("title_bar_end.bmp"));

    if failed.is_empty() {
        println!("TITLE_BAR_PASS");
    } else {
        for why in &failed {
            println!("  {why}");
        }
        println!("TITLE_BAR_FAIL");
    }
}

#[cfg(not(target_os = "linux"))]
fn main() {}
