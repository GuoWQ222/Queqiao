//! queqiao-viewer: the controlling side. Shows the remote screen in a window and sends mouse and
//! keyboard input made in that window.
//!
//! With an account (M3), started without options: the login form (once; the login is then saved,
//! DPAPI-encrypted), then the account's devices; double-click one to control it.
//! For tests and scripts:
//!   queqiao-viewer [--server <host:port> --pin <fingerprint> --user <name> --password <password>]
//!                  [--device <name or id> | --list | --logout | --ui-test <name or id>]
//!   --device connects without any window but the session's; --list prints the devices; --logout ends the
//!   saved login; --ui-test goes through the login form and the device list as a user would (filled and
//!   pressed by the program) and saves pictures of both next to the report.
//! By IP address (M2): queqiao-viewer --listen <ip:port> | --connect <agent-ip:port>
//! Common options: [--seconds N] [--width N] [--report <file>] [--input-test] [--force <switches>]
//! --force sets test switches as QUEQIAO_FORCE does (for example network:relay).
//! --input-test sends a fixed sequence instead of the window's input: five pointer moves and a press of
//! F24 (a key no program uses); the agent run with --verify-input checks them. --version prints the
//! version.
#![cfg_attr(windows, windows_subsystem = "windows")]

// On every system (docs/LINUX.md step 3): the command line, the session with an agent, the session's keys.
/// The account mode, on every system.
mod account;
/// Drawing on that PC's screen: the session window's drawing mode (help sessions).
mod annotate;
/// This PC's Caps Lock told to that PC (`Message::CapsLock`).
mod caps_lock;
mod control;
mod decode_fallback;
#[cfg(any(windows, target_os = "linux"))]
mod detached;
mod files_ui;
/// A window draws on the GPU of the screen it is on (Windows).
#[cfg(windows)]
mod gpu_follow;
#[cfg(windows)]
mod help_attempt;
#[cfg(windows)]
mod win_drag;
/// A session thread's signaling through the device list's account (ICE restarts during the session).
mod link;
use queqiao_core::hotkeys;
mod options;
#[cfg(windows)]
mod opening;
mod pads;
mod pointer;
mod port_mapping;
/// Recovery from a lost frame without a keyframe (the agent's recovery frames).
mod recover;
mod session;
mod screen_switch;
mod system_keys;
mod watchdog;
mod watching;
/// One window per device on this PC: a viewer started for a device whose window is open hands over to it.
mod window_claim;

mod video_present;
#[cfg(not(windows))]
mod unix_decode;
#[cfg(not(windows))]
mod unix_present;
#[cfg(not(windows))]
use unix_decode as video_decode;
#[cfg(not(windows))]
use unix_present as presenter;
#[cfg(windows)]
use win_decode as video_decode;
#[cfg(windows)]
use win_present as presenter;
#[cfg(windows)]
mod win;
#[cfg(windows)]
mod win_decode;
#[cfg(windows)]
mod win_present;
/// What the session needs from the system it runs on (`describe`, `create_device`): win.rs, linux.rs or mac.rs.
#[cfg(windows)]
use win as platform;

/// The program on Linux and macOS (the options, the run, the report).
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod unix;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
use linux as platform;

#[cfg(target_os = "macos")]
mod mac;
#[cfg(target_os = "macos")]
use mac as platform;

#[cfg(windows)]
fn main() {
    win::main()
}

#[cfg(target_os = "linux")]
fn main() {
    linux::main()
}

/// macOS: the program runs on a worker while this (the first) thread runs AppKit (queqiao_display::run_main_loop).
#[cfg(target_os = "macos")]
fn main() {
    mac::main()
}
