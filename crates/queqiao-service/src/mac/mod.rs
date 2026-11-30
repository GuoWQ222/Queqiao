//! The macOS program (docs/MACOS.md): the Queqiao service, a LaunchDaemon (root) that launchd keeps running
//! (`/Library/LaunchDaemons/com.queqiao.service.plist`). As on Windows and Linux it has no network of its own:
//! everything from the network goes through the agent. Unlike them it starts no agents: launchd does, from the
//! package's LaunchAgent, in each person's session and at the login window. The agents connect to the service's socket
//! (`/var/run/queqiao/service.sock`) for what only root may do:
//!
//! - restart or shut down the Mac, and set "keep this Mac awake" (pmset), for the agent at the Mac's screen;
//! - put Queqiao's virtual microphone where Core Audio loads it and restart Core Audio;
//! - install updates (`installer -pkg`) after checking them itself (the release key's signature, size, SHA-256);
//! - check a password with Open Directory (the lock screen's gate, the login window), with a limit for all agents;
//! - keep the device the person hands over for the login window, and give it to the agent there.
//!
//! - `queqiao-service run`: what launchd starts.
//! - `queqiao-service install-update <package> <version>`: installs an update the service checked, apart from the
//!   service (installing the package replaces it), and puts the earlier package back if the new one does not run.
//! - `queqiao-service status`: whether it runs.

mod log;
#[path = "../linux/logon.rs"]
mod logon;
mod serve;
mod system;
mod update;

/// The service's state (root's; readable by all, its private files 0600): the device for the login window, the
/// notices for the next person, updates, the sleep settings it changed.
pub const STATE: &str = "/Library/Application Support/Queqiao";
/// While it runs: its process number, its status and its socket.
pub const RUNTIME: &str = "/var/run/queqiao";

fn usage() -> String {
    format!(
        "{}\nusage: queqiao-service run | status\n(launchd starts `run` as com.queqiao.service; `install-update` is for the service only.)",
        queqiao_core::banner(env!("CARGO_PKG_NAME"))
    )
}

pub fn main() {
    queqiao_core::platform::install_crash_log("queqiao-service");
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        Some("run") => serve::run(),
        Some("install-update") => update::install(&args[1..]),
        Some("status") => {
            println!("{}", serve::status());
            Ok(())
        }
        Some("--version" | "--help") | None => {
            println!("{}", usage());
            Ok(())
        }
        _ => Err(usage()),
    };
    if let Err(error) = result {
        log::line(&error);
        std::process::exit(1);
    }
}
