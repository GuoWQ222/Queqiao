//! The controlled PC's own keyboard and mouse off while its screen is dark (the privacy screen): low-level keyboard
//! and mouse hooks on a thread of their own swallow every event that does not carry Windows' "injected" mark, so the
//! person at the PC cannot type or click unseen, while what the agent injects for the viewer goes through.
//! Ctrl+Alt+Del cannot be hooked: it brings up Windows' own screen, which ends the privacy screen (the agent sees the
//! desktop change) and with it this block. The hooks go when the block is dropped (and with the process).

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread::JoinHandle;

use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, CreateCursor, DestroyCursor, GetMessageW, KBDLLHOOKSTRUCT, LLKHF_INJECTED,
    LLMHF_INJECTED, MSG, MSLLHOOKSTRUCT, OCR_APPSTARTING, OCR_CROSS, OCR_HAND, OCR_HELP, OCR_IBEAM,
    OCR_NO, OCR_NORMAL, OCR_SIZEALL, OCR_SIZENESW, OCR_SIZENS, OCR_SIZENWSE, OCR_SIZEWE, OCR_UP,
    OCR_WAIT, PostThreadMessageW, SPI_SETCURSORS, SPIF_SENDCHANGE, SYSTEM_CURSOR_ID,
    SetSystemCursor, SetWindowsHookExW, SystemParametersInfoW, UnhookWindowsHookEx, WH_KEYBOARD_LL,
    WH_MOUSE_LL, WM_QUIT,
};

/// Events swallowed by the hooks of this process (the hook procedures have no other way to count).
static SWALLOWED: AtomicU64 = AtomicU64::new(0);
/// The cursor is system-wide, while a privacy screen is per session. Keep the shared cursor hidden until every local
/// input block in this process has ended.
static CURSOR_BLOCKS: Mutex<usize> = Mutex::new(0);

const SYSTEM_CURSORS: [SYSTEM_CURSOR_ID; 14] = [
    OCR_NORMAL,
    OCR_IBEAM,
    OCR_WAIT,
    OCR_CROSS,
    OCR_UP,
    OCR_SIZENWSE,
    OCR_SIZENESW,
    OCR_SIZEWE,
    OCR_SIZENS,
    OCR_SIZEALL,
    OCR_NO,
    OCR_HAND,
    OCR_HELP,
    OCR_APPSTARTING,
];

struct HiddenSystemCursors;

impl HiddenSystemCursors {
    fn acquire() -> Result<HiddenSystemCursors, String> {
        let mut blocks = CURSOR_BLOCKS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if *blocks == 0 {
            hide_system_cursors()?;
        }
        *blocks += 1;
        Ok(HiddenSystemCursors)
    }
}

impl Drop for HiddenSystemCursors {
    fn drop(&mut self) {
        let mut blocks = CURSOR_BLOCKS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if *blocks == 0 {
            return;
        }
        *blocks -= 1;
        if *blocks == 0
            && let Err(error) = restore_system_cursors()
        {
            eprintln!("privacy: could not restore the Windows system cursors: {error}");
        }
    }
}

fn hide_system_cursors() -> Result<(), String> {
    let result = (|| {
        let and_mask = [0x80u8, 0];
        let xor_mask = [0u8; 2];
        for id in SYSTEM_CURSORS {
            let cursor = unsafe {
                CreateCursor(
                    None,
                    0,
                    0,
                    1,
                    1,
                    and_mask.as_ptr().cast(),
                    xor_mask.as_ptr().cast(),
                )
            }
            .map_err(|error| error.to_string())?;
            if let Err(error) = unsafe { SetSystemCursor(cursor, id) } {
                let _ = unsafe { DestroyCursor(cursor) };
                return Err(error.to_string());
            }
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = restore_system_cursors();
    }
    result
}

fn restore_system_cursors() -> Result<(), String> {
    unsafe { SystemParametersInfoW(SPI_SETCURSORS, 0, None, SPIF_SENDCHANGE) }
        .map_err(|error| error.to_string())
}

/// Whether a low-level event stays (true) or is swallowed: only injected ones stay.
pub fn keeps(injected: bool) -> bool {
    injected
}

pub struct LocalInputBlock {
    thread_id: u32,
    thread: Option<JoinHandle<()>>,
    start: u64,
    cursors: Option<HiddenSystemCursors>,
}

impl LocalInputBlock {
    /// The hooks set (an error if Windows refused them).
    pub fn start() -> Result<LocalInputBlock, String> {
        let (ready_sender, ready) = std::sync::mpsc::channel::<Result<u32, String>>();
        let thread = std::thread::Builder::new()
            .name("queqiao-block-input".into())
            .spawn(move || {
                let instance = unsafe { GetModuleHandleW(None) }.ok().map(Into::into);
                let keyboard =
                    unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_proc), instance, 0) };
                let mouse =
                    unsafe { SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_proc), instance, 0) };
                let (keyboard, mouse) = match (keyboard, mouse) {
                    (Ok(keyboard), Ok(mouse)) => (keyboard, mouse),
                    (keyboard, mouse) => {
                        let error = [keyboard.as_ref().err(), mouse.as_ref().err()]
                            .into_iter()
                            .flatten()
                            .map(|e| e.message())
                            .next()
                            .unwrap_or_default();
                        for hook in [keyboard.ok(), mouse.ok()].into_iter().flatten() {
                            let _ = unsafe { UnhookWindowsHookEx(hook) };
                        }
                        let _ =
                            ready_sender.send(Err(format!("blocking the local input: {error}")));
                        return;
                    }
                };
                let _ = ready_sender.send(Ok(unsafe { GetCurrentThreadId() }));
                // The hooks are called while this thread waits here; WM_QUIT ends it.
                let mut message = MSG::default();
                while unsafe { GetMessageW(&mut message, None, 0, 0) }.as_bool() {}
                let _ = unsafe { UnhookWindowsHookEx(keyboard) };
                let _ = unsafe { UnhookWindowsHookEx(mouse) };
            })
            .map_err(|e| e.to_string())?;
        let thread_id = ready
            .recv()
            .map_err(|_| "the input block's thread ended".to_string())??;
        let cursors = match HiddenSystemCursors::acquire() {
            Ok(cursors) => Some(cursors),
            Err(error) => {
                eprintln!("privacy: could not hide the Windows system cursor: {error}");
                None
            }
        };
        Ok(LocalInputBlock {
            thread_id,
            thread: Some(thread),
            start: SWALLOWED.load(Ordering::Relaxed),
            cursors,
        })
    }

    /// Local events swallowed since this block started.
    pub fn swallowed(&self) -> u64 {
        SWALLOWED.load(Ordering::Relaxed) - self.start
    }

    /// Whether this privacy block also hid the desktop's system cursors.
    pub fn cursor_suppressed(&self) -> bool {
        self.cursors.is_some()
    }
}

impl Drop for LocalInputBlock {
    fn drop(&mut self) {
        let _ = unsafe { PostThreadMessageW(self.thread_id, WM_QUIT, WPARAM(0), LPARAM(0)) };
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

extern "system" fn keyboard_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 {
        let key = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
        if !keeps(key.flags.0 & LLKHF_INJECTED.0 != 0) {
            SWALLOWED.fetch_add(1, Ordering::Relaxed);
            return LRESULT(1);
        }
    }
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

extern "system" fn mouse_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 {
        let mouse = unsafe { &*(lparam.0 as *const MSLLHOOKSTRUCT) };
        if !keeps(mouse.flags & LLMHF_INJECTED != 0) {
            SWALLOWED.fetch_add(1, Ordering::Relaxed);
            return LRESULT(1);
        }
    }
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

#[cfg(test)]
mod tests {
    use super::*;

    // The hooks themselves are not set here: on a developer's console they would take the keyboard and mouse for
    // the test's length. The agent's privacy session test (run_m4_local.ps1) sets them, with input going through.
    #[test]
    fn only_injected_input_goes_through() {
        assert!(keeps(true));
        assert!(!keeps(false));
    }
}
