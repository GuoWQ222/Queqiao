//! What the service does as root on macOS for its agents (docs/MACOS.md): restart or shut down the Mac, the "keep this
//! Mac awake" setting (pmset), Queqiao's virtual microphone (a Core Audio driver), and password checks (Open
//! Directory).

use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use queqiao_local::AwakeMode;

use super::{STATE, log};

/// Wrong passwords the service checks for all agents together within PASSWORD_WINDOW: the agents' own gate allows
/// fewer per session; this holds whatever an agent asks (as on Linux).
const PASSWORD_TRIES: usize = 10;
const PASSWORD_WINDOW: Duration = Duration::from_secs(15 * 60);

/// Restarts (or shuts down) the Mac in `delay` seconds (at most a minute), from a thread of its own.
pub fn power(restart: bool, delay: u32) -> String {
    let delay = delay.min(60);
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_secs(u64::from(delay)));
        log::line(if restart {
            "restarting the Mac (asked by the agent at its screen)"
        } else {
            "shutting the Mac down (asked by the agent at its screen)"
        });
        let result = Command::new("/sbin/shutdown")
            .arg(if restart { "-r" } else { "-h" })
            .arg("now")
            .stdin(Stdio::null())
            .output();
        if let Err(error) = result {
            log::line(&format!("shutdown: {error}"));
        }
    });
    format!(
        "the Mac {} in {delay} s",
        if restart { "restarts" } else { "shuts down" }
    )
}

/// The sleep settings before Queqiao changed them ("ac=<minutes>", "battery=<minutes>"), so "never" puts them back.
fn saved_sleep() -> PathBuf {
    Path::new(STATE).join("sleep_before.txt")
}

/// The system sleep timer of each power source pmset knows (`pmset -g custom`): ("AC Power" or "Battery Power",
/// minutes).
fn sleep_timers(custom: &str) -> Vec<(String, u32)> {
    let mut timers = Vec::new();
    let mut source = None;
    for line in custom.lines() {
        if !line.starts_with(' ') && line.trim_end().ends_with(':') {
            source = Some(line.trim().trim_end_matches(':').to_string());
            continue;
        }
        let mut words = line.split_whitespace();
        if words.next() == Some("sleep")
            && let (Some(source), Some(minutes)) =
                (source.clone(), words.next().and_then(|v| v.parse().ok()))
        {
            timers.push((source, minutes));
        }
    }
    timers
}

/// pmset's flag for a power source.
fn flag(source: &str) -> Option<&'static str> {
    match source {
        "AC Power" => Some("-c"),
        "Battery Power" => Some("-b"),
        "UPS Power" => Some("-u"),
        _ => None,
    }
}

fn pmset(args: &[&str]) -> Result<String, String> {
    let output = Command::new("/usr/bin/pmset")
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("pmset: {e}"))?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    } else {
        Err(format!(
            "pmset: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ))
    }
}

/// "Keep this Mac awake": the system's own sleep timer set to never (for all power sources, or the adapter only), the
/// timers seen before kept to be put back; "never" puts them back.
pub fn keep_awake(mode: AwakeMode) -> Result<String, String> {
    let saved = saved_sleep();
    if !saved.exists() && mode != AwakeMode::Never {
        let before: Vec<String> = sleep_timers(&pmset(&["-g", "custom"])?)
            .into_iter()
            .map(|(source, minutes)| format!("{source}={minutes}"))
            .collect();
        make_state_folder()?;
        std::fs::write(&saved, before.join("\n"))
            .map_err(|e| format!("{}: {e}", saved.display()))?;
    }
    let before: Vec<(String, u32)> = std::fs::read_to_string(&saved)
        .unwrap_or_default()
        .lines()
        .filter_map(|line| {
            let (source, minutes) = line.split_once('=')?;
            Some((source.to_string(), minutes.parse().ok()?))
        })
        .collect();
    // Each source as it was first, then the mode's own.
    for (source, minutes) in &before {
        if let Some(flag) = flag(source) {
            pmset(&[flag, "sleep", &minutes.to_string()])?;
        }
    }
    match mode {
        AwakeMode::Never => {
            let _ = std::fs::remove_file(&saved);
            Ok("keep awake: the Mac's own sleep settings".into())
        }
        AwakeMode::Always => {
            pmset(&["-a", "sleep", "0"])?;
            Ok("keep awake: the Mac never sleeps by itself".into())
        }
        AwakeMode::OnPower => {
            pmset(&["-c", "sleep", "0"])?;
            Ok("keep awake: the Mac does not sleep by itself on the power adapter".into())
        }
    }
}

fn make_state_folder() -> Result<(), String> {
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o755)
        .create(STATE)
        .map_err(|e| format!("{STATE}: {e}"))
}

/// Where Core Audio loads drivers from, and the virtual microphone's bundle (the drivers area's; the package puts it in
/// the app's resources).
const HAL_FOLDER: &str = "/Library/Audio/Plug-Ins/HAL";
const MICROPHONE: &str = "QueqiaoMicrophone.driver";

/// The microphone as the app holds it: Queqiao.app/Contents/Resources, beside this program's Contents/MacOS.
fn microphone_source() -> Option<PathBuf> {
    let program = std::env::current_exe().ok()?;
    let contents = program.parent()?.parent()?;
    Some(contents.join("Resources").join(MICROPHONE))
}

/// Puts Queqiao's virtual microphone where Core Audio loads it (when it is not there already, the same), then restarts
/// Core Audio so it appears. Only the app's own copy: the app's folder is root's (the package installs it), so no
/// person's program can have changed it.
pub fn install_microphone() -> Result<String, String> {
    let source = microphone_source().ok_or("this program's folder is not known")?;
    if !source.is_dir() {
        return Err(format!(
            "{} is not in this Queqiao ({}): the virtual microphone is not installed",
            MICROPHONE,
            source.display()
        ));
    }
    let target = Path::new(HAL_FOLDER).join(MICROPHONE);
    if same_tree(&source, &target) {
        return Ok("the virtual microphone is installed already".into());
    }
    // Its signature checked first (drivers/queqiao-mac-mic signs it), so nothing changed is put into Core Audio.
    let verified = Command::new("/usr/bin/codesign")
        .args(["--verify", "--strict"])
        .arg(&source)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("codesign: {e}"))?;
    if !verified.status.success() {
        return Err(format!(
            "the virtual microphone in this Queqiao is not intact ({}): not installed",
            String::from_utf8_lossy(&verified.stderr).trim()
        ));
    }
    std::fs::create_dir_all(HAL_FOLDER).map_err(|e| format!("{HAL_FOLDER}: {e}"))?;
    let _ = std::fs::remove_dir_all(&target);
    // ditto keeps the bundle's signature and attributes as they are.
    let output = Command::new("/usr/bin/ditto")
        .arg(&source)
        .arg(&target)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("ditto: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "copying the virtual microphone: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    // root:wheel, and nobody else may change it (folders and the program 755, the other files 644).
    let _ = Command::new("/usr/sbin/chown")
        .args(["-R", "root:wheel"])
        .arg(&target)
        .status();
    let _ = Command::new("/bin/chmod")
        .args(["-R", "go-w"])
        .arg(&target)
        .status();
    // Core Audio loads drivers when it starts.
    let restarted = Command::new("/bin/launchctl")
        .args(["kickstart", "-k", "system/com.apple.audio.coreaudiod"])
        .stdin(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
        || Command::new("/usr/bin/killall")
            .arg("coreaudiod")
            .status()
            .is_ok_and(|status| status.success());
    log::line(&format!(
        "the virtual microphone installed in {HAL_FOLDER}; Core Audio {}",
        if restarted {
            "restarted"
        } else {
            "not restarted"
        }
    ));
    Ok(if restarted {
        "the virtual microphone is installed (programs started before see it once they start again)"
            .into()
    } else {
        "the virtual microphone is installed: it appears after a restart of the Mac".into()
    })
}

/// Whether two folders hold the same files with the same bytes.
fn same_tree(a: &Path, b: &Path) -> bool {
    fn files(root: &Path, folder: &Path, out: &mut Vec<(PathBuf, Vec<u8>)>) -> bool {
        let Ok(entries) = std::fs::read_dir(folder) else {
            return false;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(kind) = entry.file_type() else {
                return false;
            };
            if kind.is_dir() {
                if !files(root, &path, out) {
                    return false;
                }
            } else {
                let Ok(bytes) = std::fs::read(&path) else {
                    return false;
                };
                let Ok(inside) = path.strip_prefix(root) else {
                    return false;
                };
                out.push((inside.to_path_buf(), bytes));
            }
        }
        true
    }
    let (mut left, mut right) = (Vec::new(), Vec::new());
    if !files(a, a, &mut left) || !files(b, b, &mut right) {
        return false;
    }
    left.sort();
    right.sort();
    left == right
}

/// Checks a password with Open Directory on a thread of its own and calls `answer`; at most PASSWORD_TRIES wrong ones
/// in PASSWORD_WINDOW for all agents together.
pub fn check_password(
    account: String,
    password: String,
    failures: Arc<Mutex<Vec<Instant>>>,
    answer: impl FnOnce(bool) + Send + 'static,
) {
    std::thread::spawn(move || {
        let over = failures.lock().map_or(true, |mut failures| {
            failures.retain(|at| at.elapsed() < PASSWORD_WINDOW);
            failures.len() >= PASSWORD_TRIES
        });
        let right = !over
            && !account.is_empty()
            && match queqiao_core::directory::password_ok(&account, &password) {
                Ok(right) => right,
                Err(error) => {
                    log::line(&format!("password check: {error}"));
                    false
                }
            };
        if !right && let Ok(mut failures) = failures.lock() {
            failures.push(Instant::now());
        }
        log::line(&format!(
            "password for {account}: {}",
            if over {
                "not checked (too many wrong ones lately)"
            } else if right {
                "right"
            } else {
                "wrong"
            }
        ));
        answer(right);
    });
}

/// A file only root may read, written whole (for the update's copy).
pub fn write_private(path: &Path, bytes: &[u8]) -> Result<(), String> {
    use std::io::Write;
    let _ = std::fs::remove_file(path);
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .and_then(|mut file| file.write_all(bytes))
        .map_err(|e| format!("{}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sleep_timers_are_read_per_power_source() {
        let custom = "Battery Power:\n lidwake              1\n sleep                1\n displaysleep         2\nAC Power:\n sleep                10\n womp                 1\n";
        assert_eq!(
            sleep_timers(custom),
            vec![("Battery Power".into(), 1), ("AC Power".into(), 10)]
        );
        assert_eq!(flag("AC Power"), Some("-c"));
        assert_eq!(flag("Other"), None);
        // A desktop Mac: one source.
        assert_eq!(
            sleep_timers("AC Power:\n sleep 0\n"),
            vec![("AC Power".into(), 0)]
        );
    }

    #[test]
    fn folders_are_the_same_only_with_the_same_files() {
        let base = std::env::temp_dir().join(format!("queqiao-tree-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (a, b) = (base.join("a"), base.join("b"));
        for folder in [&a, &b] {
            std::fs::create_dir_all(folder.join("Contents")).unwrap();
            std::fs::write(folder.join("Contents/Info.plist"), "x").unwrap();
        }
        assert!(same_tree(&a, &b));
        std::fs::write(b.join("Contents/Info.plist"), "y").unwrap();
        assert!(!same_tree(&a, &b));
        assert!(!same_tree(&a, &base.join("missing")));
        let _ = std::fs::remove_dir_all(&base);
    }
}
