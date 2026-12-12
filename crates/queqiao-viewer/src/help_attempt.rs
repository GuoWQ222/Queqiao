//! A help code can be used only once. Two viewers racing to use it would
//! give the helper both a session and a "wrong code" dialog. Claim the ID
//! before login, and release it on refusal so the code can be corrected.
use std::path::{Path, PathBuf};

use windows::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE};
use windows::Win32::System::Threading::CreateMutexW;
use windows::core::PCWSTR;

struct Pending(HANDLE);

impl Drop for Pending {
    fn drop(&mut self) {
        let _ = unsafe { CloseHandle(self.0) };
    }
}

#[derive(Default)]
pub(super) struct Attempt {
    pending: Option<Pending>,
    latest: Option<(PathBuf, String)>,
}

impl Attempt {
    /// None means another viewer in this Windows session already has the ID.
    /// The object lives only as long as its handles. Never put a code in it.
    pub(super) fn begin(id: Option<&str>, lines: &mut Vec<String>) -> Option<Self> {
        Self::begin_in(id, queqiao_core::config_folder().ok().as_deref(), lines)
    }

    fn begin_in(id: Option<&str>, folder: Option<&Path>, lines: &mut Vec<String>) -> Option<Self> {
        let pending = if let Some(id) = id {
            let name: Vec<u16> = format!("Local\\QueqiaoHelp-{id}")
                .encode_utf16()
                .chain(Some(0))
                .collect();
            match unsafe { CreateMutexW(None, false, PCWSTR(name.as_ptr())) } {
                Ok(handle) => {
                    let exists = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
                    let guard = Pending(handle);
                    if exists {
                        lines.push("help request: duplicate submission ignored".into());
                        return None;
                    }
                    Some(guard)
                }
                Err(_) => {
                    lines.push("help request: could not claim the invitation".into());
                    None
                }
            }
        } else {
            None
        };
        let latest = folder.and_then(mark_latest);
        Some(Self { pending, latest })
    }

    pub(super) fn show_error(mut self) {
        // Permit a corrected code even while this error is still open.
        self.pending = None;
        queqiao_display::show_help_error_while(|| self.current());
    }

    fn current(&self) -> bool {
        self.latest.as_ref().is_none_or(|(path, ours)| {
            std::fs::read_to_string(path).map_or(true, |value| value.is_empty() || value == *ours)
        })
    }
}

// The main window and each viewer are separate processes. A new submission
// supersedes an earlier error, including one still on screen. Only a random
// generation is stored, never a help ID, a code, or a digest of either.
fn mark_latest(folder: &Path) -> Option<(PathBuf, String)> {
    let path = folder.join("help_attempt");
    let token = queqiao_account::new_session_id();
    std::fs::write(&path, &token).ok()?;
    Some((path, token))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn duplicate_does_not_supersede_the_first_or_block_a_new_invitation() {
        let id = queqiao_account::new_session_id();
        let other = queqiao_account::new_session_id();
        let folder = std::env::temp_dir().join(format!("qq_attempt_{id}"));
        std::fs::create_dir(&folder).unwrap();
        let start = |id: &str| Attempt::begin_in(Some(id), Some(&folder), &mut Vec::new());
        let mut first = start(&id).unwrap();
        assert!(first.pending.is_some() && first.latest.is_some());
        assert!(start(&id).is_none());
        assert!(first.current());
        let next = start(&other).unwrap();
        assert!(next.current() && !first.current());
        // Refusal frees the ID before the error dialog closes.
        first.pending = None;
        let corrected = start(&id).unwrap();
        assert!(!next.current() && corrected.current());
        drop(corrected);
        assert!(start(&id).is_some());
        std::fs::remove_file(folder.join("help_attempt")).unwrap();
        std::fs::remove_dir(folder).unwrap();
    }
}
