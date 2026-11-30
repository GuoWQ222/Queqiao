//! "Start when I sign in" on macOS (Windows: autostart.rs and its Run key; Linux: an XDG autostart entry). The package
//! installs a LaunchAgent for every account (`/Library/LaunchAgents/com.queqiao.agent.plist`, also at the login window):
//! launchd starts Queqiao in each session. The person's choice is then a mark in their own Queqiao folder
//! (`autostart_off`): launchd's start at sign-in sees it and leaves at once (exit 0, which launchd does not repeat).
//! Without the package (a build run by hand) the choice is a LaunchAgent of the person's own in
//! `~/Library/LaunchAgents`, naming this program.

use std::path::{Path, PathBuf};

/// launchd's name for the agent (the LaunchAgent's Label); launchd tells its jobs their label in XPC_SERVICE_NAME.
pub const AGENT_LABEL: &str = "com.queqiao.agent";
/// The package's LaunchAgent.
const SYSTEM_AGENT: &str = "/Library/LaunchAgents/com.queqiao.agent.plist";
const OFF_MARK: &str = "autostart_off";

/// The error when another agent runs for this user.
pub const ALREADY_RUNNING: &str = "Queqiao is running already";

/// Whether launchd started this process from the package's LaunchAgent (at sign-in, at the login window, or again
/// after it ended unexpectedly).
pub fn launched_by_launchd() -> bool {
    std::env::var("XPC_SERVICE_NAME").is_ok_and(|label| label == AGENT_LABEL)
}

fn package_installed() -> bool {
    Path::new(SYSTEM_AGENT).is_file()
}

fn off_mark() -> Option<PathBuf> {
    queqiao_core::config_folder()
        .ok()
        .map(|folder| folder.join(OFF_MARK))
}

fn own_agent() -> Option<PathBuf> {
    Some(
        queqiao_core::platform::home_folder()?
            .join("Library")
            .join("LaunchAgents")
            .join(format!("{AGENT_LABEL}.plist")),
    )
}

/// Whether Queqiao starts when this person signs in.
pub fn enabled() -> bool {
    if package_installed() {
        return !off_mark().is_some_and(|mark| mark.exists());
    }
    let (Some(plist), Ok(program)) = (own_agent(), std::env::current_exe()) else {
        return false;
    };
    std::fs::read_to_string(plist)
        .is_ok_and(|text| text.contains(&xml_text(&program.to_string_lossy())))
}

pub fn set(on: bool) -> Result<(), String> {
    if package_installed() {
        let mark = off_mark().ok_or("no Queqiao folder for this account")?;
        return if on {
            match std::fs::remove_file(&mark) {
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                    Err(error.to_string())
                }
                _ => Ok(()),
            }
        } else {
            std::fs::write(&mark, "Queqiao does not start when this person signs in.\n")
                .map_err(|e| e.to_string())
        };
    }
    let plist = own_agent().ok_or("no home folder")?;
    if !on {
        return match std::fs::remove_file(&plist) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error.to_string()),
            _ => Ok(()),
        };
    }
    let program = std::env::current_exe().map_err(|e| e.to_string())?;
    if let Some(folder) = plist.parent() {
        std::fs::create_dir_all(folder).map_err(|e| e.to_string())?;
    }
    std::fs::write(&plist, own_agent_plist(&program.to_string_lossy())).map_err(|e| e.to_string())
}

/// The person's own LaunchAgent: this program at sign-in, in their desktop session only.
fn own_agent_plist(program: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>{AGENT_LABEL}</string>
    <key>ProgramArguments</key>
    <array>
        <string>{}</string>
    </array>
    <key>RunAtLoad</key>
    <true/>
    <key>LimitLoadToSessionType</key>
    <string>Aqua</string>
    <key>ProcessType</key>
    <string>Interactive</string>
</dict>
</plist>
"#,
        xml_text(program)
    )
}

/// Text as XML holds it.
fn xml_text(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// launchd's start at sign-in, which the person turned off: this process leaves at once.
pub fn turned_off_for_this_start() -> bool {
    launched_by_launchd() && package_installed() && off_mark().is_some_and(|mark| mark.exists())
}

/// Whether the Queqiao service runs.
pub fn service_runs() -> bool {
    crate::mac::daemon::runs()
}

/// Claims "the agent of this user" (a lock on agent.lock in the private runtime folder); an error when another agent
/// has it. Kept for the process's life: the system lets go of it when the process ends, however it ends.
pub fn claim_single_instance() -> Result<(), String> {
    let folder = queqiao_core::platform::runtime_folder()
        .ok_or("no private folder for the single-instance lock (the user's temporary folder)")?;
    let file = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(folder.join("agent.lock"))
        .map_err(|e| e.to_string())?;
    match file.try_lock() {
        Ok(()) => {
            std::mem::forget(file);
            Ok(())
        }
        Err(std::fs::TryLockError::WouldBlock) => Err(ALREADY_RUNNING.into()),
        Err(std::fs::TryLockError::Error(error)) => Err(error.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_own_launch_agent_names_this_program_safely() {
        let plist = own_agent_plist("/Users/a&b/Queqiao <test>.app/Contents/MacOS/queqiao-agent");
        assert!(plist.contains(
            "<string>/Users/a&amp;b/Queqiao &lt;test&gt;.app/Contents/MacOS/queqiao-agent</string>"
        ));
        assert!(plist.contains("<string>com.queqiao.agent</string>"));
        assert!(plist.contains("<string>Aqua</string>"));
    }
}
