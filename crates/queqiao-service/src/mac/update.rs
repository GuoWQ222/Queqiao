//! Updates of the installed package on macOS, asked for by the person's agent with what it downloaded. As on Windows
//! and Linux, everything is checked here again, whatever the agent says: the manifest's signature by the release key
//! built into this service, the package's size and SHA-256, that it is a later version and an installer package (a
//! .pkg, a xar archive). Only then is it written where only root may write (`/Library/Application Support/Queqiao/
//! updates`, made new each time and emptied once it was installed or put back) and installed by `queqiao-service install-update`, started apart from this service
//! (a session of its own, which launchd leaves running when it stops the service: the LaunchDaemon's
//! AbandonProcessGroup), because installing replaces the service. It waits for the new service to run, and otherwise
//! puts back the package an earlier update installed. A version tried that way is not tried again for a week
//! (`update_tried.txt`, which the agents read).

use std::os::unix::fs::DirBuilderExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime};

use super::{RUNTIME, STATE, log, system};

/// A product archive (productbuild's .pkg) is a xar archive.
fn is_package(bytes: &[u8]) -> bool {
    bytes.starts_with(b"xar!")
}

fn updates_folder() -> PathBuf {
    Path::new(STATE).join("updates")
}

/// Checks the update and starts its installation; the version it installs.
pub fn start(manifest: &[u8], signature: &str, installer: &[u8]) -> Result<String, String> {
    let manifest = queqiao_update::verify_manifest(manifest, signature)?;
    queqiao_update::check_installer(&manifest, installer)?;
    if !queqiao_update::newer(&manifest.version, queqiao_core::VERSION) {
        return Err(format!(
            "{} is not later than this service ({})",
            manifest.version,
            queqiao_core::VERSION
        ));
    }
    let tried = Path::new(STATE).join("update_tried.txt");
    let now = queqiao_update::unix_now();
    if std::fs::read_to_string(&tried)
        .is_ok_and(|note| queqiao_update::tried_recently(&note, &manifest.version, now))
    {
        return Err(format!(
            "{} was tried here in the last week and did not keep running: not again yet",
            manifest.version
        ));
    }
    let name = &manifest.installer;
    if !is_package(installer)
        || name.contains('/')
        || name.starts_with('.')
        || !name.ends_with(".pkg")
    {
        return Err(format!("the update {name:?} is not an installer package"));
    }
    // Made new for each update, root's only: nothing else can have changed it before it is installed.
    let folder = updates_folder();
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&folder)
        .map_err(|e| format!("{}: {e}", folder.display()))?;
    let path = folder.join(name);
    system::write_private(&path, installer)?;
    std::fs::write(&tried, queqiao_update::tried_note(&manifest.version, now))
        .map_err(|e| format!("{}: {e}", tried.display()))?;
    let program = std::env::current_exe().map_err(|e| format!("this program: {e}"))?;
    let log_file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open("/Library/Logs/Queqiao/update.log")
        .ok();
    let mut command = Command::new(program);
    command
        .arg("install-update")
        .arg(&path)
        .arg(&manifest.version)
        .stdin(Stdio::null())
        .stdout(Stdio::null());
    match log_file {
        Some(file) => command.stderr(file),
        None => command.stderr(Stdio::null()),
    };
    // A session of its own: launchd's stop of this service (the package's scripts do that) leaves it running.
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    command
        .spawn()
        .map_err(|e| format!("starting the update: {e}"))?;
    Ok(manifest.version)
}

/// `installer -pkg <package> -target /`.
fn install_package(path: &Path) -> Result<(), String> {
    let output = Command::new("/usr/sbin/installer")
        .arg("-pkg")
        .arg(path)
        .args(["-target", "/"])
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("installer: {e}"))?;
    if output.status.success() {
        return Ok(());
    }
    let error = String::from_utf8_lossy(&output.stderr);
    Err(format!(
        "installing {}: {}",
        path.display(),
        error
            .lines()
            .rev()
            .find(|l| !l.trim().is_empty())
            .unwrap_or("failed")
    ))
}

fn status_value(text: &str, name: &str) -> Option<String> {
    text.lines()
        .find_map(|line| line.strip_prefix(&format!("{name}=")))
        .map(str::to_string)
}

/// Whether the service of `version` runs.
fn running_since(since: SystemTime) -> Option<String> {
    let status = Path::new(RUNTIME).join("status");
    // Written when a service starts: one written before is an earlier service's (its process number maybe another's).
    if std::fs::metadata(&status).and_then(|m| m.modified()).ok()? < since {
        return None;
    }
    let text = std::fs::read_to_string(status).ok()?;
    let alive = status_value(&text, "pid")
        .and_then(|pid| pid.parse::<i32>().ok())
        .is_some_and(|pid| unsafe { libc::kill(pid, 0) } == 0);
    alive.then(|| status_value(&text, "version")).flatten()
}

/// Waits up to three minutes for a service started since `since` whose version `wanted`; that version.
fn wait_for_service(since: SystemTime, wanted: impl Fn(&str) -> bool) -> Option<String> {
    let until = Instant::now() + Duration::from_secs(180);
    loop {
        if let Some(running) = running_since(since).filter(|running| wanted(running)) {
            return Some(running);
        }
        if Instant::now() >= until {
            return None;
        }
        std::thread::sleep(Duration::from_secs(2));
    }
}

/// `install-update <package> <version>`: installs, waits up to three minutes for the new service to run, and puts back
/// the package an earlier update installed otherwise.
pub fn install(args: &[String]) -> Result<(), String> {
    let [path, version] = args else {
        return Err(
            "usage: queqiao-service install-update <package> <version> (the service starts it)"
                .into(),
        );
    };
    if unsafe { libc::geteuid() } != 0 {
        return Err("install-update runs as root (the service starts it)".into());
    }
    let path = PathBuf::from(path);
    if path.parent() != Some(updates_folder().as_path()) {
        return Err(format!(
            "{} is not in the service's update folder",
            path.display()
        ));
    }
    let bytes = std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    if !is_package(&bytes) {
        return Err("not an installer package".into());
    }
    let kept = Path::new(STATE).join("installed.pkg");
    log::line(&format!(
        "update: installing {} ({version})",
        path.display()
    ));
    let since = SystemTime::now();
    let installed = install_package(&path);
    let works = installed.is_ok()
        && wait_for_service(since, |running| running == version.as_str()).is_some();
    if works {
        // Kept for putting it back after a later update that fails: moved there, so that one copy stays, not two.
        if std::fs::rename(&path, &kept).is_err() {
            let _ = std::fs::copy(&path, &kept);
        }
        let _ = std::fs::remove_dir_all(updates_folder());
        log::line(&format!("update: {version} installed and runs"));
        return Ok(());
    }
    let why = match installed {
        Err(error) => error,
        Ok(()) => format!("{version} did not keep running"),
    };
    if kept.is_file() {
        // Seen running, not only installed: the installer left an earlier app out without an error when the failed
        // version's app was newer (found on a Mac with macOS 27, 2026-12-06; the package now allows that).
        let since = SystemTime::now();
        let back = install_package(&kept).and_then(|()| {
            wait_for_service(since, |running| running != version.as_str())
                .ok_or_else(|| "it was installed, but no earlier service has run since".to_string())
        });
        log::line(&format!(
            "update: {why}; the earlier package {}",
            match back {
                Ok(running) => format!("was put back: {running} runs"),
                Err(error) => format!("could not be put back: {error}"),
            }
        ));
    } else {
        log::line(&format!(
            "update: {why}; no earlier package kept here to put back"
        ));
    }
    let _ = std::fs::remove_dir_all(updates_folder());
    Err(why)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packages_are_known_by_their_first_bytes() {
        assert!(is_package(b"xar!\0\x1c\0\x01"));
        assert!(!is_package(b"!<arch>\ndebian-binary"));
        assert_eq!(
            status_value("version=1.2.3\npid=4\n", "version").as_deref(),
            Some("1.2.3")
        );
        assert_eq!(status_value("version=1.2.3\n", "pid"), None);
    }
}
