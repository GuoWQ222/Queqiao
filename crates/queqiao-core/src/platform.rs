//! Process set-up that every Queqiao program on Windows does first.

/// Per-monitor DPI awareness (screen sizes and positions in real pixels) and no power throttling:
/// Windows otherwise runs a windowless process on slow efficiency cores (measured on a 12th-gen Intel
/// laptop: OpenH264 2.7x slower). Returns a note for each step that failed (older Windows).
pub fn prepare_process() -> Vec<String> {
    use windows::Win32::System::Threading::{
        GetCurrentProcess, PROCESS_POWER_THROTTLING_CURRENT_VERSION,
        PROCESS_POWER_THROTTLING_EXECUTION_SPEED, PROCESS_POWER_THROTTLING_STATE,
        ProcessPowerThrottling, SetProcessInformation,
    };
    use windows::Win32::UI::HiDpi::{
        DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
    };
    let mut notes = Vec::new();
    let state = PROCESS_POWER_THROTTLING_STATE {
        Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
        ControlMask: PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
        StateMask: 0,
    };
    let throttling = unsafe {
        SetProcessInformation(
            GetCurrentProcess(),
            ProcessPowerThrottling,
            (&raw const state).cast(),
            size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32,
        )
    };
    if let Err(error) = throttling {
        notes.push(format!("power throttling opt-out: {}", error.message()));
    }
    let dpi = unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    if let Err(error) = dpi {
        notes.push(format!("per-monitor DPI awareness: {}", error.message()));
    }
    notes
}

/// When the program panics, a crash report (what panicked, where, and the call stack) goes into
/// %APPDATA%\Queqiao\crashes\<program>-<Unix time>.txt; the newest 20 are kept. Nothing leaves the PC.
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

/// DLLs loaded by name come from System32 only, never from the program's own folder or the current one: for the
/// programs that run as an administrator or as SYSTEM (the installer, the service) wherever their file lies. Their
/// own imports are bound to System32 at link time (/DEPENDENTLOADFLAG, .cargo\config.toml).
pub fn system32_dlls_only() {
    use windows::Win32::System::LibraryLoader::{
        LOAD_LIBRARY_SEARCH_SYSTEM32, SetDefaultDllDirectories,
    };
    let _ = unsafe { SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32) };
}

/// Whether this process runs as LocalService (S-1-5-19). The Queqiao service starts the agent for the sign-in
/// screen so; no program of a person can.
/// Integrity levels: the last part of a token's label (S-1-16-...).
pub const MEDIUM_INTEGRITY: u32 = 0x2000;
pub const HIGH_INTEGRITY: u32 = 0x3000;

/// A token handle closed when dropped.
struct Token(windows::Win32::Foundation::HANDLE);

impl Drop for Token {
    fn drop(&mut self) {
        let _ = unsafe { windows::Win32::Foundation::CloseHandle(self.0) };
    }
}

fn own_token(access: windows::Win32::Security::TOKEN_ACCESS_MASK) -> Option<Token> {
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    let mut token = windows::Win32::Foundation::HANDLE::default();
    unsafe { OpenProcessToken(GetCurrentProcess(), access, &mut token) }.ok()?;
    Some(Token(token))
}

/// The token's user, as a SID string (S-1-5-21-...).
pub fn user_sid(token: windows::Win32::Foundation::HANDLE) -> Result<String, String> {
    use windows::Win32::Foundation::{HLOCAL, LocalFree};
    use windows::Win32::Security::Authorization::ConvertSidToStringSidW;
    use windows::Win32::Security::{GetTokenInformation, TOKEN_USER, TokenUser};
    use windows::core::PWSTR;
    let mut size = 0u32;
    let _ = unsafe { GetTokenInformation(token, TokenUser, None, 0, &mut size) };
    // u64s: TOKEN_USER holds pointers.
    let mut buffer = vec![0u64; (size as usize).div_ceil(8).max(1)];
    unsafe {
        GetTokenInformation(
            token,
            TokenUser,
            Some(buffer.as_mut_ptr().cast()),
            (buffer.len() * 8) as u32,
            &mut size,
        )
    }
    .map_err(|e| format!("GetTokenInformation(TokenUser): {e}"))?;
    let user = unsafe { &*(buffer.as_ptr() as *const TOKEN_USER) };
    let mut text = PWSTR::null();
    unsafe { ConvertSidToStringSidW(user.User.Sid, &mut text) }
        .map_err(|e| format!("ConvertSidToStringSidW: {e}"))?;
    let sid = unsafe { text.to_string() }.map_err(|e| e.to_string());
    unsafe { LocalFree(Some(HLOCAL(text.0.cast()))) };
    sid
}

pub fn machine_dword(key: &str, value: &str) -> Option<u32> {
    registry_dword(
        windows::Win32::System::Registry::HKEY_LOCAL_MACHINE,
        key,
        value,
    )
}

fn registry_dword(
    hive: windows::Win32::System::Registry::HKEY,
    key: &str,
    value: &str,
) -> Option<u32> {
    use windows::Win32::System::Registry::{RRF_RT_REG_DWORD, RegGetValueW};
    use windows::core::PCWSTR;
    let wide = |s: &str| s.encode_utf16().chain(Some(0)).collect::<Vec<_>>();
    let (key, value) = (wide(key), wide(value));
    let mut data = 0u32;
    let mut size = 4u32;
    unsafe {
        RegGetValueW(
            hive,
            PCWSTR(key.as_ptr()),
            PCWSTR(value.as_ptr()),
            RRF_RT_REG_DWORD,
            None,
            Some((&raw mut data).cast()),
            Some(&mut size),
        )
    }
    .ok()
    .ok()?;
    Some(data)
}

/// Per-account opt-outs, kept under the service key across application upgrades. Only the service writes here.
pub const AUTOSTART_KEY: &str =
    r"SYSTEM\CurrentControlSet\Services\Queqiao\Parameters\AutostartOff";

/// The supervisor supplies the SID of the session that made the request over its private channel.
pub fn set_service_autostart(sid: &str, on: bool) -> Result<(), String> {
    store_service_autostart(
        windows::Win32::System::Registry::HKEY_LOCAL_MACHINE,
        AUTOSTART_KEY,
        sid,
        on,
    )
}

fn store_service_autostart(
    hive: windows::Win32::System::Registry::HKEY,
    key: &str,
    sid: &str,
    on: bool,
) -> Result<(), String> {
    use windows::Win32::System::Registry::{REG_DWORD, RegSetKeyValueW};
    use windows::core::PCWSTR;
    let wide = |s: &str| s.encode_utf16().chain(Some(0)).collect::<Vec<_>>();
    let (key, sid) = (wide(key), wide(sid));
    let off = u32::from(!on);
    unsafe {
        RegSetKeyValueW(
            hive,
            PCWSTR(key.as_ptr()),
            PCWSTR(sid.as_ptr()),
            REG_DWORD.0,
            Some((&raw const off).cast()),
            size_of_val(&off) as u32,
        )
    }
    .ok()
    .map_err(|error| error.to_string())
}

pub fn service_autostart_enabled(sid: &str) -> bool {
    machine_dword(AUTOSTART_KEY, sid).unwrap_or(0) == 0
}

pub fn own_service_autostart_enabled() -> bool {
    own_token(windows::Win32::Security::TOKEN_QUERY)
        .and_then(|token| user_sid(token.0).ok())
        .is_none_or(|sid| service_autostart_enabled(&sid))
}

/// A token's integrity level (MEDIUM_INTEGRITY, HIGH_INTEGRITY, ...).
pub fn integrity_level(token: windows::Win32::Foundation::HANDLE) -> Option<u32> {
    use windows::Win32::Security::{
        GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, TOKEN_MANDATORY_LABEL,
        TokenIntegrityLevel,
    };
    let mut size = 0u32;
    let _ = unsafe { GetTokenInformation(token, TokenIntegrityLevel, None, 0, &mut size) };
    let mut buffer = vec![0u64; (size as usize).div_ceil(8).max(4)];
    unsafe {
        GetTokenInformation(
            token,
            TokenIntegrityLevel,
            Some(buffer.as_mut_ptr().cast()),
            (buffer.len() * 8) as u32,
            &mut size,
        )
    }
    .ok()?;
    let label = unsafe { &*(buffer.as_ptr() as *const TOKEN_MANDATORY_LABEL) };
    let count = unsafe { *GetSidSubAuthorityCount(label.Label.Sid) };
    let last = u32::from(count.checked_sub(1)?);
    Some(unsafe { *GetSidSubAuthority(label.Label.Sid, last) })
}

/// This process's integrity level.
pub fn own_integrity_level() -> Option<u32> {
    integrity_level(own_token(windows::Win32::Security::TOKEN_QUERY)?.0)
}

/// An integrity level's name: Low, Medium, High, System.
pub fn integrity_name(level: u32) -> &'static str {
    match level {
        0..0x1000 => "Untrusted",
        0x1000..0x2000 => "Low",
        0x2000..0x3000 => "Medium",
        0x3000..0x4000 => "High",
        _ => "System",
    }
}

/// Sets a token's integrity level (lowering needs nothing; raising needs SeTcbPrivilege, which the service has).
pub fn set_integrity_level(
    token: windows::Win32::Foundation::HANDLE,
    level: u32,
) -> windows::core::Result<()> {
    use windows::Win32::Security::{
        PSID, SECURITY_MANDATORY_LABEL_AUTHORITY, SID, SID_AND_ATTRIBUTES, SetTokenInformation,
        TOKEN_MANDATORY_LABEL, TokenIntegrityLevel,
    };
    let mut sid = SID {
        Revision: 1,
        SubAuthorityCount: 1,
        IdentifierAuthority: SECURITY_MANDATORY_LABEL_AUTHORITY,
        SubAuthority: [level],
    };
    let label = TOKEN_MANDATORY_LABEL {
        Label: SID_AND_ATTRIBUTES {
            Sid: PSID((&raw mut sid).cast()),
            // SE_GROUP_INTEGRITY.
            Attributes: 0x20,
        },
    };
    unsafe {
        SetTokenInformation(
            token,
            TokenIntegrityLevel,
            (&raw const label).cast(),
            (size_of::<TOKEN_MANDATORY_LABEL>() + size_of::<SID>()) as u32,
        )
    }
}

/// Whether this process runs above the person's own level: at High integrity without being elevated. The service
/// starts the person's agent so (the security review of 2026-11-22): the person's other programs, at Medium, can then
/// not hook it, send its windows messages or open its threads. (An administrator's full token is High already.)
/// Exactly High, the level the service sets: a service account's own System level is not raised (the agent for the
/// sign-in screen, as LocalService, reported "raised by the service" on the test laptop on 2026-11-23).
pub fn runs_raised() -> bool {
    use windows::Win32::Security::{
        GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation,
    };
    let Some(token) = own_token(TOKEN_QUERY) else {
        return false;
    };
    let mut elevation = TOKEN_ELEVATION::default();
    let mut size = 0u32;
    let elevated = unsafe {
        GetTokenInformation(
            token.0,
            TokenElevation,
            Some((&raw mut elevation).cast()),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut size,
        )
    }
    .map_or(true, |()| elevation.TokenIsElevated != 0);
    !elevated && integrity_level(token.0) == Some(HIGH_INTEGRITY)
}

/// Whether this process's token has UIAccess: the service gives it to the person's agent, so that its privacy screen
/// stays above the shell's own surfaces (Task View, Start, Show desktop).
pub fn has_ui_access() -> bool {
    own_token(windows::Win32::Security::TOKEN_QUERY).is_some_and(|token| ui_access(token.0))
}

/// Whether `token` has UIAccess.
fn ui_access(token: windows::Win32::Foundation::HANDLE) -> bool {
    use windows::Win32::Security::{GetTokenInformation, TokenUIAccess};
    let mut value = 0u32;
    let mut size = 0u32;
    unsafe {
        GetTokenInformation(
            token,
            TokenUIAccess,
            Some((&raw mut value).cast()),
            size_of::<u32>() as u32,
            &mut size,
        )
    }
    .is_ok()
        && value != 0
}

/// The token for the programs this process starts: when it runs raised, a copy at Medium again (the viewer, Explorer
/// and command lines run as the person's programs do; files dragged from Explorer reach the viewer); with UIAccess, a
/// copy without it (the person's programs must not drive windows above their own level); None: as this process.
fn program_token() -> windows::core::Result<Option<Token>> {
    use windows::Win32::Security::{
        DuplicateTokenEx, SecurityImpersonation, SetTokenInformation, TOKEN_ALL_ACCESS,
        TOKEN_ASSIGN_PRIMARY, TOKEN_DUPLICATE, TOKEN_QUERY, TokenPrimary, TokenUIAccess,
    };
    let raised = runs_raised();
    let ui_access = has_ui_access();
    if !raised && !ui_access {
        return Ok(None);
    }
    let own = own_token(TOKEN_DUPLICATE | TOKEN_QUERY | TOKEN_ASSIGN_PRIMARY)
        .ok_or_else(windows::core::Error::from_thread)?;
    let mut copy = windows::Win32::Foundation::HANDLE::default();
    unsafe {
        DuplicateTokenEx(
            own.0,
            TOKEN_ALL_ACCESS,
            None,
            SecurityImpersonation,
            TokenPrimary,
            &mut copy,
        )
    }?;
    let copy = Token(copy);
    if raised {
        set_integrity_level(copy.0, MEDIUM_INTEGRITY)?;
    }
    if ui_access {
        // Clearing it takes no privilege (setting it does); a program that would keep it is not started.
        let off: u32 = 0;
        unsafe {
            SetTokenInformation(
                copy.0,
                TokenUIAccess,
                (&raw const off).cast(),
                size_of::<u32>() as u32,
            )
        }?;
    }
    Ok(Some(copy))
}

/// CreateProcessW (no application name, no new environment), at Medium integrity when this process runs raised and
/// without UIAccess when it has it: how the agent and its command lines start programs.
///
/// # Safety
/// `startup` and `information` as for CreateProcessW: valid for the call, `startup` filled in for `flags`.
pub unsafe fn create_process(
    command_line: windows::core::PWSTR,
    inherit: bool,
    flags: windows::Win32::System::Threading::PROCESS_CREATION_FLAGS,
    folder: windows::core::PCWSTR,
    startup: *const windows::Win32::System::Threading::STARTUPINFOW,
    information: *mut windows::Win32::System::Threading::PROCESS_INFORMATION,
) -> windows::core::Result<()> {
    use windows::Win32::System::Threading::{CreateProcessAsUserW, CreateProcessW};
    use windows::core::PCWSTR;
    match program_token()? {
        Some(token) => unsafe {
            CreateProcessAsUserW(
                Some(token.0),
                PCWSTR::null(),
                Some(command_line),
                None,
                None,
                inherit,
                flags,
                None,
                folder,
                startup,
                information,
            )
        },
        None => unsafe {
            CreateProcessW(
                PCWSTR::null(),
                Some(command_line),
                None,
                None,
                inherit,
                flags,
                None,
                folder,
                startup,
                information,
            )
        },
    }
}

/// Starts `program` with `arguments` (the rest of its command line, each part quote()d) as create_process does; its
/// process id, integrity level and whether it has UIAccess.
pub fn start_program(
    program: &std::path::Path,
    arguments: &str,
) -> Result<(u32, Option<u32>, bool), String> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::Security::TOKEN_QUERY;
    use windows::Win32::System::Threading::{
        OpenProcessToken, PROCESS_CREATION_FLAGS, PROCESS_INFORMATION, STARTUPINFOW,
    };
    use windows::core::{PCWSTR, PWSTR};
    let mut command: Vec<u16> = format!("{} {arguments}", quote(&program.to_string_lossy()))
        .trim_end()
        .encode_utf16()
        .chain(Some(0))
        .collect();
    let startup = STARTUPINFOW {
        cb: size_of::<STARTUPINFOW>() as u32,
        ..Default::default()
    };
    let mut information = PROCESS_INFORMATION::default();
    unsafe {
        create_process(
            PWSTR(command.as_mut_ptr()),
            false,
            PROCESS_CREATION_FLAGS(0),
            PCWSTR::null(),
            &startup,
            &mut information,
        )
    }
    .map_err(|e| format!("starting {}: {}", program.display(), e.message()))?;
    let mut token = windows::Win32::Foundation::HANDLE::default();
    let (level, raised_access) =
        match unsafe { OpenProcessToken(information.hProcess, TOKEN_QUERY, &mut token) } {
            Ok(()) => {
                let token = Token(token);
                (integrity_level(token.0), ui_access(token.0))
            }
            Err(_) => (None, false),
        };
    let _ = unsafe { CloseHandle(information.hThread) };
    let _ = unsafe { CloseHandle(information.hProcess) };
    Ok((information.dwProcessId, level, raised_access))
}

/// As [`start_program`] (at Medium integrity when this process runs raised), then waits up to `limit` for it to end:
/// its exit code (None when it is still running at the limit). The raised agent runs the person's update this way
/// (2026-11-27 security review: started plainly, the installer from the person's own, writable updates folder ran at
/// High integrity, and so did the agent it starts from their own installation: a program of theirs at Medium could
/// have swapped either and been raised).
pub fn run_program_and_wait(
    program: &std::path::Path,
    arguments: &str,
    limit: std::time::Duration,
) -> Result<Option<u32>, String> {
    use windows::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
    use windows::Win32::System::Threading::{
        GetExitCodeProcess, PROCESS_CREATION_FLAGS, PROCESS_INFORMATION, STARTUPINFOW,
        WaitForSingleObject,
    };
    use windows::core::{PCWSTR, PWSTR};
    let mut command: Vec<u16> = format!("{} {arguments}", quote(&program.to_string_lossy()))
        .trim_end()
        .encode_utf16()
        .chain(Some(0))
        .collect();
    let startup = STARTUPINFOW {
        cb: size_of::<STARTUPINFOW>() as u32,
        ..Default::default()
    };
    let mut information = PROCESS_INFORMATION::default();
    unsafe {
        create_process(
            PWSTR(command.as_mut_ptr()),
            false,
            PROCESS_CREATION_FLAGS(0x0800_0000), // CREATE_NO_WINDOW
            PCWSTR::null(),
            &startup,
            &mut information,
        )
    }
    .map_err(|e| format!("starting {}: {}", program.display(), e.message()))?;
    let waited = unsafe {
        WaitForSingleObject(
            information.hProcess,
            limit.as_millis().min(u128::from(u32::MAX - 1)) as u32,
        )
    };
    let mut code = 0u32;
    let ended = waited == WAIT_OBJECT_0
        && unsafe { GetExitCodeProcess(information.hProcess, &mut code) }.is_ok();
    let _ = unsafe { CloseHandle(information.hThread) };
    let _ = unsafe { CloseHandle(information.hProcess) };
    Ok(ended.then_some(code))
}

/// A command line's part as a program reads it back (CommandLineToArgvW's rules): quoted when it has spaces or quotes.
pub fn quote(argument: &str) -> String {
    if !argument.is_empty() && !argument.contains([' ', '\t', '\n', '"']) {
        return argument.to_string();
    }
    let mut quoted = String::from("\"");
    let mut backslashes = 0usize;
    for c in argument.chars() {
        if c == '\\' {
            backslashes += 1;
            continue;
        }
        let times = if c == '"' {
            backslashes * 2 + 1
        } else {
            backslashes
        };
        quoted.extend(std::iter::repeat_n('\\', times));
        quoted.push(c);
        backslashes = 0;
    }
    quoted.extend(std::iter::repeat_n('\\', backslashes * 2));
    quoted.push('"');
    quoted
}

/// The privileges of this process's token, by name (SeChangeNotifyPrivilege, ...).
pub fn own_privileges() -> Vec<String> {
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::Security::TOKEN_QUERY;
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    let mut token = HANDLE::default();
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) }.is_err() {
        return Vec::new();
    }
    let names = token_privileges(token)
        .into_iter()
        .map(|(_, name)| name)
        .collect();
    let _ = unsafe { CloseHandle(token) };
    names
}

/// A token's privileges (whether enabled or not): each one's LUID and name.
pub fn token_privileges(
    token: windows::Win32::Foundation::HANDLE,
) -> Vec<(windows::Win32::Foundation::LUID, String)> {
    use windows::Win32::Security::{
        GetTokenInformation, LUID_AND_ATTRIBUTES, LookupPrivilegeNameW, TOKEN_PRIVILEGES,
        TokenPrivileges,
    };
    use windows::core::{PCWSTR, PWSTR};
    let mut size = 0u32;
    let _ = unsafe { GetTokenInformation(token, TokenPrivileges, None, 0, &mut size) };
    let mut buffer = vec![0u64; (size as usize).div_ceil(8).max(1)];
    let read = unsafe {
        GetTokenInformation(
            token,
            TokenPrivileges,
            Some(buffer.as_mut_ptr().cast()),
            (buffer.len() * 8) as u32,
            &mut size,
        )
    };
    if read.is_err() {
        return Vec::new();
    }
    let header = buffer.as_ptr().cast::<TOKEN_PRIVILEGES>();
    let room = (buffer.len() * 8).saturating_sub(4) / size_of::<LUID_AND_ATTRIBUTES>();
    let count = (unsafe { (*header).PrivilegeCount } as usize).min(room);
    let first = unsafe { std::ptr::addr_of!((*header).Privileges) }.cast::<LUID_AND_ATTRIBUTES>();
    (0..count)
        .map(|index| {
            let luid = unsafe { first.add(index).read_unaligned() }.Luid;
            let mut name = [0u16; 80];
            let mut length = name.len() as u32;
            let looked_up = unsafe {
                LookupPrivilegeNameW(
                    PCWSTR::null(),
                    &luid,
                    Some(PWSTR(name.as_mut_ptr())),
                    &mut length,
                )
            };
            let name = match looked_up {
                Ok(()) => String::from_utf16_lossy(&name[..(length as usize).min(name.len())]),
                Err(_) => format!("LUID {}:{}", luid.HighPart, luid.LowPart),
            };
            (luid, name)
        })
        .collect()
}

pub fn runs_as_local_service() -> bool {
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::Security::{
        GetTokenInformation, IsWellKnownSid, TOKEN_QUERY, TOKEN_USER, TokenUser, WinLocalServiceSid,
    };
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    let mut token = HANDLE::default();
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) }.is_err() {
        return false;
    }
    let mut size = 0u32;
    let _ = unsafe { GetTokenInformation(token, TokenUser, None, 0, &mut size) };
    // u64s: TOKEN_USER holds a pointer.
    let mut buffer = vec![0u64; (size as usize).div_ceil(8).max(1)];
    let read = unsafe {
        GetTokenInformation(
            token,
            TokenUser,
            Some(buffer.as_mut_ptr().cast()),
            (buffer.len() * 8) as u32,
            &mut size,
        )
    };
    let _ = unsafe { CloseHandle(token) };
    if read.is_err() {
        return false;
    }
    let user = unsafe { &*(buffer.as_ptr() as *const TOKEN_USER) };
    unsafe { IsWellKnownSid(user.User.Sid, WinLocalServiceSid) }.as_bool()
}

/// The machine's Program Files folder (HKLM ...\CurrentVersion\ProgramFilesDir). Never from environment variables:
/// an elevated program inherits the person's environment, which any program of theirs can change
/// (HKCU\Environment), as the security review of 2026-11-22 noted.
pub fn program_files() -> std::path::PathBuf {
    machine_folder(
        r"SOFTWARE\Microsoft\Windows\CurrentVersion",
        "ProgramFilesDir",
    )
    .unwrap_or_else(|| system_drive().join("Program Files"))
}

/// The machine's ProgramData folder (HKLM ...\ProfileList\ProgramData, "%SystemDrive%\ProgramData" there, the drive
/// taken from Windows' own folder), never from environment variables.
pub fn program_data() -> std::path::PathBuf {
    machine_folder(
        r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\ProfileList",
        "ProgramData",
    )
    .unwrap_or_else(|| system_drive().join("ProgramData"))
}

/// The drive Windows is on ("C:\"), from Windows itself (GetSystemWindowsDirectoryW).
fn system_drive() -> std::path::PathBuf {
    use windows::Win32::System::SystemInformation::GetSystemWindowsDirectoryW;
    let mut buffer = [0u16; 260];
    let length = unsafe { GetSystemWindowsDirectoryW(Some(&mut buffer)) } as usize;
    let windows = String::from_utf16_lossy(&buffer[..length.min(buffer.len())]);
    match windows.get(..2) {
        Some(drive) if drive.ends_with(':') => std::path::PathBuf::from(format!("{drive}\\")),
        _ => std::path::PathBuf::from("C:\\"),
    }
}

/// A folder path from HKLM, "%SystemDrive%" in it replaced by the drive Windows is on; None for anything else
/// with a variable in it, or a value that is not there.
fn machine_folder(key: &str, value: &str) -> Option<std::path::PathBuf> {
    use windows::Win32::System::Registry::{
        HKEY_LOCAL_MACHINE, RRF_NOEXPAND, RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_SZ, RegGetValueW,
    };
    use windows::core::PCWSTR;
    let key: Vec<u16> = key.encode_utf16().chain(Some(0)).collect();
    let value: Vec<u16> = value.encode_utf16().chain(Some(0)).collect();
    let mut buffer = [0u16; 520];
    let mut size = (buffer.len() * 2) as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            PCWSTR(key.as_ptr()),
            PCWSTR(value.as_ptr()),
            RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ | RRF_NOEXPAND,
            None,
            Some(buffer.as_mut_ptr().cast()),
            Some(&mut size),
        )
    };
    if status.is_err() {
        return None;
    }
    let length = (size as usize / 2).min(buffer.len());
    let text = String::from_utf16_lossy(&buffer[..length]);
    let text = text.trim_end_matches('\0');
    let drive = system_drive();
    let drive = drive.to_string_lossy();
    let text = match text.get(..13) {
        Some(start) if start.eq_ignore_ascii_case("%SystemDrive%") => {
            format!("{}{}", drive.trim_end_matches('\\'), &text[13..])
        }
        _ => text.to_string(),
    };
    (!text.contains('%') && text.len() > 3).then(|| std::path::PathBuf::from(text))
}

/// Where queqiao-setup puts Queqiao when the person keeps its suggestion: `%LOCALAPPDATA%\Programs\Queqiao`.
pub fn default_installation_folder() -> std::path::PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from(r"C:\Users\Public\AppData\Local"))
        .join("Programs")
        .join("Queqiao")
}

/// Where this person's Queqiao is installed (the folder chosen in queqiao-setup, 2026-11-27): the Apps entry's
/// InstallLocation (HKCU ...\Uninstall\Queqiao) when it holds queqiao-setup.exe, else the default folder. The agent's
/// updates and its viewer are found there.
pub fn installation_folder() -> std::path::PathBuf {
    use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_SZ, RegGetValueW};
    use windows::core::w;
    let mut buffer = [0u16; 1024];
    let mut size = (buffer.len() * 2) as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!(r"Software\Microsoft\Windows\CurrentVersion\Uninstall\Queqiao"),
            w!("InstallLocation"),
            RRF_RT_REG_SZ,
            None,
            Some(buffer.as_mut_ptr().cast()),
            Some(&mut size),
        )
    };
    if status.is_ok() {
        let length = (size as usize / 2).min(buffer.len());
        let text = String::from_utf16_lossy(&buffer[..length]);
        let folder = std::path::PathBuf::from(text.trim_end_matches('\0'));
        if folder.is_absolute() && folder.join("queqiao-setup.exe").is_file() {
            return folder;
        }
    }
    default_installation_folder()
}

/// Where crash reports go: %APPDATA%\Queqiao\crashes.
pub fn crash_folder() -> Option<std::path::PathBuf> {
    std::env::var_os("APPDATA").map(|folder| {
        std::path::PathBuf::from(folder)
            .join("Queqiao")
            .join("crashes")
    })
}

fn keep_newest(folder: &std::path::Path, count: usize) {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return;
    };
    let mut reports: Vec<(std::time::SystemTime, std::path::PathBuf)> = entries
        .flatten()
        .filter_map(|entry| Some((entry.metadata().ok()?.modified().ok()?, entry.path())))
        .collect();
    reports.sort();
    let extra = reports.len().saturating_sub(count);
    for (_, path) in reports.into_iter().take(extra) {
        let _ = std::fs::remove_file(path);
    }
}

#[cfg(test)]
mod folder_tests {
    use super::*;

    #[test]
    fn service_autostart_survives_reopening_and_is_per_user() {
        use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RegDeleteKeyW};
        use windows::core::PCWSTR;
        let key = format!(r"Software\Queqiao\AutostartTest-{}", std::process::id());
        let enabled = |sid| registry_dword(HKEY_CURRENT_USER, &key, sid).unwrap_or(0) == 0;
        let sid = "S-1-5-21-1001";
        assert!(enabled(sid));
        store_service_autostart(HKEY_CURRENT_USER, &key, sid, false).unwrap();
        assert!(!enabled(sid));
        assert!(enabled("S-1-5-21-1002"));
        store_service_autostart(HKEY_CURRENT_USER, &key, sid, true).unwrap();
        assert!(enabled(sid));
        let key: Vec<_> = key.encode_utf16().chain(Some(0)).collect();
        unsafe { RegDeleteKeyW(HKEY_CURRENT_USER, PCWSTR(key.as_ptr())) }
            .ok()
            .unwrap();
    }

    #[test]
    fn machine_folders_come_from_the_registry_not_the_environment() {
        let (files, data) = (program_files(), program_data());
        assert!(
            files.ends_with("Program Files") && files.is_dir(),
            "{}",
            files.display()
        );
        assert!(
            data.ends_with("ProgramData") && data.is_dir(),
            "{}",
            data.display()
        );
        // A program of the person can set these for an elevated program it starts: they must not count.
        unsafe {
            std::env::set_var("ProgramFiles", r"C:\Users\Public\fake");
            std::env::set_var("ProgramData", r"C:\Users\Public\fake");
            std::env::set_var("SystemDrive", "Z:");
        }
        assert_eq!(program_files(), files);
        assert_eq!(program_data(), data);
    }
}

#[cfg(test)]
mod integrity_tests {
    use super::*;

    #[test]
    fn parts_are_quoted_as_programs_read_them() {
        assert_eq!(quote("plain"), "plain");
        assert_eq!(quote(""), r#""""#);
        assert_eq!(quote("two words"), r#""two words""#);
        assert_eq!(quote(r"C:\a b\"), r#""C:\a b\\""#);
        assert_eq!(quote(r#"say "hi""#), r#""say \"hi\"""#);
        assert_eq!(quote(r#"x\"y z"#), r#""x\\\"y z""#);
    }

    #[test]
    fn a_program_run_and_waited_for_gives_its_exit_code() {
        use std::time::{Duration, Instant};
        let cmd = std::path::PathBuf::from(
            std::env::var("ComSpec").unwrap_or_else(|_| r"C:\Windows\System32\cmd.exe".into()),
        );
        assert_eq!(
            run_program_and_wait(&cmd, "/c exit 7", Duration::from_secs(30)),
            Ok(Some(7))
        );
        // Still running at the limit: None, at the limit (ping waits about a second between its tries).
        let started = Instant::now();
        assert_eq!(
            run_program_and_wait(
                &cmd,
                "/c ping -n 4 127.0.0.1 > nul",
                Duration::from_millis(300)
            ),
            Ok(None)
        );
        assert!(started.elapsed() < Duration::from_secs(2));
        assert!(
            run_program_and_wait(
                std::path::Path::new(r"C:\no\such\folder\program.exe"),
                "",
                Duration::from_secs(5)
            )
            .is_err()
        );
    }

    #[test]
    fn a_copy_of_the_token_goes_down_to_medium() {
        use windows::Win32::Security::{
            DuplicateTokenEx, SecurityImpersonation, TOKEN_ALL_ACCESS, TOKEN_DUPLICATE,
            TOKEN_QUERY, TokenPrimary,
        };
        let own = own_token(TOKEN_DUPLICATE | TOKEN_QUERY).unwrap();
        assert!(own_integrity_level().unwrap() >= MEDIUM_INTEGRITY);
        let mut copy = windows::Win32::Foundation::HANDLE::default();
        unsafe {
            DuplicateTokenEx(
                own.0,
                TOKEN_ALL_ACCESS,
                None,
                SecurityImpersonation,
                TokenPrimary,
                &mut copy,
            )
        }
        .unwrap();
        let copy = Token(copy);
        set_integrity_level(copy.0, MEDIUM_INTEGRITY).unwrap();
        assert_eq!(integrity_level(copy.0), Some(MEDIUM_INTEGRITY));
        assert_eq!(integrity_name(MEDIUM_INTEGRITY), "Medium");
        assert_eq!(integrity_name(HIGH_INTEGRITY), "High");
        assert_eq!(integrity_name(0x4000), "System");
    }
}
