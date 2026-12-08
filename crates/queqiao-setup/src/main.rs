//! queqiao-setup: installs Queqiao for the person using this PC (no administrator needed), and removes it again.
//!
//! - `queqiao-setup` (as downloaded): a window with the choices, then Install.
//! - `--quiet [--autostart] [--service] [--report <file>]`: the same without a window (tests, updates).
//! - `--update [--report <file>]`: what an installed agent runs for an update it downloaded and checked: quiet, the
//!   person's choices kept, the earlier version put back if the new agent does not keep running.
//! - `--service-update [--report <file>]`: run as SYSTEM by the Queqiao service for an update it checked: its
//!   programs in %ProgramFiles%\Queqiao replaced, put back if its new agent does not keep running.
//! - `--uninstall [--quiet] [--report <file>]`: removes everything it put on this PC (Settings > Apps runs this).
//! - `--install-service`: run as an administrator (UAC) by the install when the service is chosen: the service and
//!   its agent from this installer's own files, through a folder in Program Files (install::install_service).
//! - `--remove-service`: run as an administrator by `--uninstall` when the service is installed.
//! - `--install-display-driver [<folder>]`: as an administrator, the virtual display driver (Super Screen) from this
//!   installer's own files (or an administrator's folder holding them, for tests): its certificate trusted, the driver
//!   installed or updated (display_driver). `--install-service` and `--service-update` do the same after their step.
//! - `--install-gamepad-driver`: as an administrator, ViGEmBus (the game controllers' bus) from this installer's own
//!   setup where none runs (gamepad_driver). `--install-service` and `--service-update` do the same after their step.
//! - `--install-virtual-cable`: as an administrator, VB-CABLE (the virtual audio cable a viewer's microphone is heard
//!   through) from this installer's own package where no cable is (virtual_cable). `--install-service` and
//!   `--service-update` do the same after their step; `--remove-service` takes it away if Queqiao put it in.
//! - `--remove-display-driver`: as an administrator, the driver, its device, packages and display records, and the
//!   certificate removed (`--remove-service` does the same).
//! - `--ui-picture <file>`: shows the window, saves a picture of each page and leaves without installing (tests).
//! - `--ui-auto [--report <file>]`: the window goes through its pages by itself (Install, then Finish) with what it
//!   suggests: an install through the window as a person's clicks would make it (tests; pictures beside the report).
//! - `pack --output <installer> <file>...`: this program with those files as its resource (they are installed; see
//!   payload); sign the result afterwards (scripts\package.ps1).
//! - `release-key --output <file> [--dpapi]`: a new release key sealed with a passphrase (asked twice in Windows'
//!   password dialog); prints its public half (for queqiao_update::RELEASE_KEY) and saves it as <file>.pub.
//!   `--dpapi`: a test key, encrypted for this Windows user only (queqiao_update::TEST_KEY).
//! - `release --key <file> --installer <file> --version <x.y.z> --output <folder> [--notes <text>]`: the update feed
//!   for that installer: the installer as queqiao-setup-<x.y.z>.exe, queqiao-update.json and its signature.
//! - `release-package --key <file> --package <name> --size <bytes> --sha256 <hex> --version <x.y.z> --output <folder>`:
//!   the manifest and signature for a Linux package (queqiao-update-deb.json or -rpm.json); the package goes beside.
//! - `release-all --key <file> --version <x.y.z> --installers <folder> --url <address> --output <folder>
//!   [--notes-file <file>]`: every installer of a release signed after one passphrase (see win.rs).
#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)]
mod display_driver;
#[cfg(windows)]
mod gamepad_driver;
#[cfg(windows)]
mod install;
#[cfg(windows)]
mod payload;
#[cfg(windows)]
mod service_update;
#[cfg(windows)]
mod virtual_cable;
#[cfg(windows)]
mod win;

#[cfg(windows)]
fn main() {
    win::main()
}

/// Not yet written for this system (docs/LINUX.md): the banner for `--version`, otherwise a short notice.
#[cfg(not(windows))]
fn main() {
    let banner = queqiao_core::banner(env!("CARGO_PKG_NAME"));
    if std::env::args().any(|argument| argument == "--version") {
        println!("{banner}");
        return;
    }
    eprintln!("{banner}: not available on this system yet (docs/LINUX.md)");
    std::process::exit(2);
}
