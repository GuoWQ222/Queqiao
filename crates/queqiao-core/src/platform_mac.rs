//! Process set-up that every Queqiao program on macOS does first (docs/MACOS.md), with the names of Linux' and
//! Windows' platform.rs: the crash log and the private runtime folder, in the places macOS gives a person's programs.
//! Windows' DPI awareness and power-throttling opt-out have no counterpart (AppKit gives real pixels by itself;
//! App Nap is kept off by the agent's own activity, see the agent's keep_awake.rs).

use std::path::PathBuf;

/// Nothing to set on macOS; returns the notes Windows gives for steps that failed (none).
pub fn prepare_process() -> Vec<String> {
    Vec::new()
}

/// When the program panics, a crash report (what panicked, where, and the call stack) goes into
/// `~/Library/Logs/Queqiao/crashes/<program>-<Unix time>.txt` (Console.app lists that folder); the newest 20 are kept.
/// Nothing leaves the Mac.
pub fn install_crash_log(program: &'static str) {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let backtrace = std::backtrace::Backtrace::force_capture();
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |since| since.as_secs());
        if let Some(folder) = crash_folder() {
            let _ = std::fs::create_dir_all(&folder);
            let report = format!(
                "{program} {} crashed (Unix time {stamp})\n{info}\n\n{backtrace}\n",
                crate::VERSION
            );
            // Appended: a panic inside a window procedure (or another function that cannot unwind) panics a
            // second time at its boundary within the same second, and that report alone ("panic in a function
            // that cannot unwind") would replace the first, which says what went wrong (an agent's report from a
            // user, 2026-12-07, its tray menu).
            let _ = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(folder.join(format!("{program}-{stamp}.txt")))
                .and_then(|mut file| std::io::Write::write_all(&mut file, report.as_bytes()));
            keep_newest(&folder, 20);
        }
        previous(info);
    }));
}

/// The home folder: $HOME (launchd sets it for agents and daemons), else the account's own from the user database.
pub fn home_folder() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(account_home)
}

/// The account's own home folder, from the user database (whatever $HOME says).
pub fn account_home() -> Option<PathBuf> {
    let mut entry: libc::passwd = unsafe { std::mem::zeroed() };
    let mut buffer = vec![0 as libc::c_char; 16384];
    let mut found = std::ptr::null_mut();
    unsafe {
        libc::getpwuid_r(
            libc::geteuid(),
            &mut entry,
            buffer.as_mut_ptr(),
            buffer.len(),
            &mut found,
        )
    };
    if found.is_null() || entry.pw_dir.is_null() {
        return None;
    }
    let home = unsafe { std::ffi::CStr::from_ptr(entry.pw_dir) };
    use std::os::unix::ffi::OsStrExt;
    Some(PathBuf::from(std::ffi::OsStr::from_bytes(home.to_bytes())))
}

/// `~/Library/Application Support/Queqiao`: where this person's Queqiao keeps its files (`crate::config_folder`, unless
/// the program was given a folder of its own).
pub fn support_folder() -> Option<PathBuf> {
    Some(
        home_folder()?
            .join("Library")
            .join("Application Support")
            .join("Queqiao"),
    )
}

/// A folder only this user can reach, for the agent's single-instance lock and its sockets: `queqiao` in the user's
/// own temporary folder (`/var/folders/.../T/`, which macOS makes for each user, theirs only). None when it is not
/// private: owned by someone else, or others may write in it.
pub fn runtime_folder() -> Option<PathBuf> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt};
    let folder = user_temporary_folder()?.join("queqiao");
    let _ = std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&folder);
    let me = unsafe { libc::geteuid() };
    let found = std::fs::symlink_metadata(&folder).ok()?;
    (found.is_dir() && found.uid() == me && found.mode() & 0o077 == 0).then_some(folder)
}

/// The per-user temporary folder (`confstr(_CS_DARWIN_USER_TEMP_DIR)`), as the system names it (not $TMPDIR, which
/// anything that started this program may have set).
fn user_temporary_folder() -> Option<PathBuf> {
    let mut buffer = vec![0u8; 1024];
    let length = unsafe {
        libc::confstr(
            libc::_CS_DARWIN_USER_TEMP_DIR,
            buffer.as_mut_ptr().cast(),
            buffer.len(),
        )
    };
    if length == 0 || length > buffer.len() {
        return None;
    }
    buffer.truncate(length - 1);
    use std::os::unix::ffi::OsStringExt;
    let folder = PathBuf::from(std::ffi::OsString::from_vec(buffer));
    folder.is_absolute().then_some(folder)
}

/// Where crash reports go: `~/Library/Logs/Queqiao/crashes`.
pub fn crash_folder() -> Option<PathBuf> {
    Some(
        home_folder()?
            .join("Library")
            .join("Logs")
            .join("Queqiao")
            .join("crashes"),
    )
}

fn keep_newest(folder: &std::path::Path, count: usize) {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return;
    };
    let mut reports: Vec<(std::time::SystemTime, PathBuf)> = entries
        .flatten()
        .filter_map(|entry| Some((entry.metadata().ok()?.modified().ok()?, entry.path())))
        .collect();
    reports.sort();
    let extra = reports.len().saturating_sub(count);
    for (_, path) in reports.into_iter().take(extra) {
        let _ = std::fs::remove_file(path);
    }
}

/// The person's first preferred language as macOS keeps it ("zh-Hans-CN", "en-US"): System Settings' language list,
/// which programs started by launchd see too (they get no LANG).
pub fn preferred_language() -> Option<String> {
    use std::ffi::c_void;
    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFLocaleCopyPreferredLanguages() -> *const c_void;
        fn CFArrayGetCount(array: *const c_void) -> isize;
        fn CFArrayGetValueAtIndex(array: *const c_void, index: isize) -> *const c_void;
        fn CFStringGetCString(
            string: *const c_void,
            buffer: *mut std::ffi::c_char,
            size: isize,
            encoding: u32,
        ) -> u8;
        fn CFRelease(object: *const c_void);
    }
    const UTF8: u32 = 0x0800_0100;
    let languages = unsafe { CFLocaleCopyPreferredLanguages() };
    if languages.is_null() {
        return None;
    }
    let mut buffer = [0 as std::ffi::c_char; 64];
    let first = (unsafe { CFArrayGetCount(languages) } > 0).then(|| {
        let tag = unsafe { CFArrayGetValueAtIndex(languages, 0) };
        let copied = !tag.is_null()
            && unsafe { CFStringGetCString(tag, buffer.as_mut_ptr(), buffer.len() as isize, UTF8) }
                != 0;
        copied.then(|| {
            unsafe { std::ffi::CStr::from_ptr(buffer.as_ptr()) }
                .to_string_lossy()
                .into_owned()
        })
    });
    unsafe { CFRelease(languages) };
    first.flatten()
}

/// The person signed in at the Mac's screen (their account number and name), as the system's configuration keeps it
/// (`SCDynamicStoreCopyConsoleUser`, what `scutil`'s State:/Users/ConsoleUser shows); None at the login window (nobody
/// signed in). Not the owner of /dev/console: on macOS 27 that stayed root while the person was signed in (after the
/// screen was locked and unlocked; found 2026-12-06), which made a signed-in Mac look like its login window.
pub fn console_user() -> Option<(u32, String)> {
    use std::ffi::c_void;
    #[link(name = "SystemConfiguration", kind = "framework")]
    unsafe extern "C" {
        fn SCDynamicStoreCopyConsoleUser(
            store: *const c_void,
            uid: *mut u32,
            gid: *mut u32,
        ) -> *const c_void;
    }
    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFStringGetCString(
            string: *const c_void,
            buffer: *mut std::ffi::c_char,
            size: isize,
            encoding: u32,
        ) -> u8;
        fn CFRelease(object: *const c_void);
    }
    const UTF8: u32 = 0x0800_0100;
    let (mut uid, mut gid) = (0u32, 0u32);
    // SAFETY: no store (the function opens its own), out pointers valid; a name returned is +1, released below.
    let name = unsafe { SCDynamicStoreCopyConsoleUser(std::ptr::null(), &mut uid, &mut gid) };
    if name.is_null() {
        return None;
    }
    let mut buffer = [0 as std::ffi::c_char; 256];
    // SAFETY: a CFString and a buffer of the size given.
    let copied =
        unsafe { CFStringGetCString(name, buffer.as_mut_ptr(), buffer.len() as isize, UTF8) } != 0;
    // SAFETY: the name returned above, owned here.
    unsafe { CFRelease(name) };
    let account = copied.then(|| {
        unsafe { std::ffi::CStr::from_ptr(buffer.as_ptr()) }
            .to_string_lossy()
            .into_owned()
    })?;
    // The login window: "loginwindow" (as root), or no name.
    (uid != 0 && !account.is_empty() && account != "loginwindow").then_some((uid, account))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_places_are_the_persons_own() {
        let run = runtime_folder().expect("a private folder in the user's temporary folder");
        assert!(run.ends_with("queqiao"));
        assert!(
            support_folder()
                .unwrap()
                .ends_with("Library/Application Support/Queqiao")
        );
        assert!(
            crash_folder()
                .unwrap()
                .ends_with("Library/Logs/Queqiao/crashes")
        );
        // A tag such as "en-US" or "zh-Hans-CN".
        let language = preferred_language().expect("the preferred languages");
        assert!(language.len() >= 2, "{language}");
    }
}
