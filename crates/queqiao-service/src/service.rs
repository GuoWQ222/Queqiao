//! The service: what Windows' service manager sees (start, stop, session changes), and the supervisor that keeps
//! the desktop helper and the agent running in the console session while someone is signed in there.
//!
//! The two are started together, with a fresh channel between them, and end together: when either ends, the
//! session at the screen changes, or the agent asks to be restarted. The agent's exit code says whether to start
//! it again: 0 (the person quit it) and 3 (not logged in to an account) wait for the next sign-in; anything else is
//! a failure, tried again after 1, 2, 4 ... 60 s.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::mpsc::{self, SyncSender};
use std::time::{Duration, Instant};

use queqiao_local::{FromService, ToService, Writer};

use crate::logon;
use windows::Win32::Foundation::{
    ERROR_CALL_NOT_IMPLEMENTED, ERROR_FAILED_SERVICE_CONTROLLER_CONNECT, HANDLE, NO_ERROR,
    WAIT_OBJECT_0,
};
use windows::Win32::Security::Authentication::Identity::SendSAS;
use windows::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW};
use windows::Win32::System::RemoteDesktop::WTSGetActiveConsoleSessionId;
use windows::Win32::System::Services::{
    RegisterServiceCtrlHandlerExW, SERVICE_ACCEPT_SESSIONCHANGE, SERVICE_ACCEPT_SHUTDOWN,
    SERVICE_ACCEPT_STOP, SERVICE_CONTROL_INTERROGATE, SERVICE_CONTROL_SESSIONCHANGE,
    SERVICE_CONTROL_SHUTDOWN, SERVICE_CONTROL_STOP, SERVICE_RUNNING, SERVICE_START_PENDING,
    SERVICE_STATUS, SERVICE_STATUS_CURRENT_STATE, SERVICE_STATUS_HANDLE, SERVICE_STOP_PENDING,
    SERVICE_STOPPED, SERVICE_TABLE_ENTRYW, SERVICE_WIN32_OWN_PROCESS, SetServiceStatus,
    StartServiceCtrlDispatcherW,
};
use windows::Win32::System::Threading::{
    CreateEventW, OpenEventW, SYNCHRONIZATION_SYNCHRONIZE, SetEvent, WaitForMultipleObjects,
};
use windows::core::{PCWSTR, PWSTR};

use crate::launch::{self, Child, Job, Owned, wide};
use crate::log;

/// Where the service keeps its settings (written by `install`, administrators only).
pub const PARAMETERS: &str = r"SYSTEM\CurrentControlSet\Services\Queqiao\Parameters";

/// The agent's exit codes that mean "do not start me again until the next sign-in".
const AGENT_QUIT: u32 = 0;
const AGENT_NOT_LOGGED_IN: u32 = 3;

/// No session at the screen (WTSGetActiveConsoleSessionId while it changes).
const NO_SESSION: u32 = u32::MAX;

/// How long an agent whose desktop helper ended may take to leave by itself: it lets its helper go as it leaves, so
/// the helper can end first.
const AGENT_LEAVING: Duration = Duration::from_secs(5);

struct Shared {
    status: SERVICE_STATUS_HANDLE,
    stop: Owned,
    wake: Owned,
}

// Handles: usable from the handler's thread and the service's.
unsafe impl Send for Shared {}
unsafe impl Sync for Shared {}

static SHARED: Mutex<Option<Shared>> = Mutex::new(None);

/// A Queqiao started by hand asked for the service's ([`queqiao_local::CONTROL_START`]): taken by `supervise`.
static START_ASKED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Runs as the service; `Ok(false)` when Windows did not start this program as one (started by hand).
pub fn dispatch() -> Result<bool, String> {
    let mut name = wide(crate::NAME);
    let table = [
        SERVICE_TABLE_ENTRYW {
            lpServiceName: PWSTR(name.as_mut_ptr()),
            lpServiceProc: Some(service_main),
        },
        SERVICE_TABLE_ENTRYW::default(),
    ];
    match unsafe { StartServiceCtrlDispatcherW(table.as_ptr()) } {
        Ok(()) => Ok(true),
        Err(error) if error.code() == ERROR_FAILED_SERVICE_CONTROLLER_CONNECT.to_hresult() => {
            Ok(false)
        }
        Err(error) => Err(format!("StartServiceCtrlDispatcherW: {}", error.message())),
    }
}

fn report(state: SERVICE_STATUS_CURRENT_STATE) {
    let Ok(shared) = SHARED.lock() else { return };
    let Some(shared) = shared.as_ref() else {
        return;
    };
    let accepted = if state == SERVICE_RUNNING {
        SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN | SERVICE_ACCEPT_SESSIONCHANGE
    } else {
        0
    };
    let status = SERVICE_STATUS {
        dwServiceType: SERVICE_WIN32_OWN_PROCESS,
        dwCurrentState: state,
        dwControlsAccepted: accepted,
        dwWin32ExitCode: NO_ERROR.0,
        dwServiceSpecificExitCode: 0,
        dwCheckPoint: 0,
        dwWaitHint: if state == SERVICE_RUNNING || state == SERVICE_STOPPED {
            0
        } else {
            10_000
        },
    };
    let _ = unsafe { SetServiceStatus(shared.status, &status) };
}

fn signal(which: impl Fn(&Shared) -> HANDLE) {
    if let Ok(shared) = SHARED.lock()
        && let Some(shared) = shared.as_ref()
    {
        let _ = unsafe { SetEvent(which(shared)) };
    }
}

unsafe extern "system" fn handler(
    control: u32,
    _event: u32,
    _data: *mut core::ffi::c_void,
    _context: *mut core::ffi::c_void,
) -> u32 {
    match control {
        SERVICE_CONTROL_STOP | SERVICE_CONTROL_SHUTDOWN => {
            report(SERVICE_STOP_PENDING);
            signal(|shared| shared.stop.0);
            NO_ERROR.0
        }
        SERVICE_CONTROL_SESSIONCHANGE => {
            signal(|shared| shared.wake.0);
            NO_ERROR.0
        }
        queqiao_local::CONTROL_START => {
            START_ASKED.store(true, std::sync::atomic::Ordering::Relaxed);
            signal(|shared| shared.wake.0);
            NO_ERROR.0
        }
        SERVICE_CONTROL_INTERROGATE => NO_ERROR.0,
        _ => ERROR_CALL_NOT_IMPLEMENTED.0,
    }
}

unsafe extern "system" fn service_main(_count: u32, _arguments: *mut PWSTR) {
    let name = wide(crate::NAME);
    let Ok(status) =
        (unsafe { RegisterServiceCtrlHandlerExW(PCWSTR(name.as_ptr()), Some(handler), None) })
    else {
        return;
    };
    let events = unsafe {
        (
            CreateEventW(None, true, false, PCWSTR::null()),
            CreateEventW(None, false, false, PCWSTR::null()),
        )
    };
    let (Ok(stop), Ok(wake)) = events else {
        return;
    };
    let (stop, wake) = (Owned(stop), Owned(wake));
    let (stop_handle, wake_handle) = (stop.0, wake.0);
    if let Ok(mut shared) = SHARED.lock() {
        *shared = Some(Shared { status, stop, wake });
    }
    report(SERVICE_START_PENDING);
    report(SERVICE_RUNNING);
    log::line(&format!(
        "service started ({})",
        queqiao_core::banner(env!("CARGO_PKG_NAME"))
    ));
    supervise(stop_handle, wake_handle);
    log::line("service stopped");
    report(SERVICE_STOPPED);
}

/// The service's settings, read again before every start.
struct Settings {
    /// Added to the agent's command line (tests: a test server and account; normally empty: the saved login).
    agent_arguments: String,
    /// Start the agent again after a failure (tests turn this off, so a test agent runs once).
    restart_agent: bool,
    /// Added to the command line of the agent for the sign-in screen (tests: how long, a report).
    logon_arguments: String,
}

/// Extra options for the agents, stored by the tests (`install --agent-arguments ...`): read only in builds with the
/// `test-switches` feature. A shipping service starts its agents with nothing but their channels.
fn test_arguments(value: &str) -> String {
    if cfg!(feature = "test-switches") {
        read_string(PARAMETERS, value).unwrap_or_default()
    } else {
        String::new()
    }
}

fn read_string(key: &str, value: &str) -> Option<String> {
    let (key, value) = (wide(key), wide(value));
    let mut buffer = vec![0u16; 4096];
    let mut size = (buffer.len() * 2) as u32;
    unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            PCWSTR(key.as_ptr()),
            PCWSTR(value.as_ptr()),
            RRF_RT_REG_SZ,
            None,
            Some(buffer.as_mut_ptr().cast()),
            Some(&mut size),
        )
    }
    .ok()
    .ok()?;
    let length = (size as usize / 2).saturating_sub(1);
    Some(String::from_utf16_lossy(
        &buffer[..length.min(buffer.len())],
    ))
}

impl Settings {
    fn read() -> Settings {
        Settings {
            agent_arguments: test_arguments("AgentArguments"),
            restart_agent: queqiao_core::platform::machine_dword(PARAMETERS, "RestartAgent")
                .is_none_or(|v| v != 0),
            logon_arguments: test_arguments("LogonArguments"),
        }
    }
}

/// The helper and the agent of one console session.
struct Pair {
    id: u64,
    session: u32,
    /// The agent for the sign-in screen (nobody signed in), not the person's.
    logon: bool,
    /// Whose session it is: the SID and "DOMAIN\user" of the person signed in (empty for the sign-in screen's).
    sid: String,
    account: String,
    /// A job each: every process of a job must be in the job's session, and the agent for the sign-in screen
    /// (session 0) was refused the helper's (the console session's) with "access denied".
    helper_job: Job,
    agent_job: Job,
    helper: Child,
    agent: Child,
    to_agent: Outbox,
    started: Instant,
    /// Super Screen: the virtual display driver opened for this agent's monitors. They go when it is dropped (the
    /// driver removes a handle's monitors when it closes): with the pair, or when the agent asks.
    virtual_display: Option<queqiao_vdisplay::VirtualDisplay>,
}

/// Replies to the agent, written by a thread of their own (the security review of 2026-11-22: an agent that stopped
/// reading its channel filled the pipe, and the service's next write waited for ever, every session with it). When
/// MAX_REPLIES wait unread, the pair is ended.
struct Outbox(SyncSender<Vec<u8>>);

const MAX_REPLIES: usize = 64;
/// Requests from the agent waiting for the service: past that the agent's writes wait (an update carries an installer).
const MAX_REQUESTS: usize = 16;

impl Outbox {
    fn new(mut writer: Writer) -> Outbox {
        let (sender, replies) = mpsc::sync_channel::<Vec<u8>>(MAX_REPLIES);
        std::thread::spawn(move || {
            while let Ok(reply) = replies.recv() {
                if writer.write(&reply).is_err() {
                    break;
                }
            }
        });
        Outbox(sender)
    }

    /// False when the agent left MAX_REPLIES unread, or is gone.
    fn send(&self, reply: Vec<u8>) -> bool {
        self.0.try_send(reply).is_ok()
    }
}

impl Pair {
    fn end(self, reason: &str) {
        self.agent_job.end();
        self.helper_job.end();
        log::line(&format!(
            "session {}: helper {} and agent {} ended: {reason}",
            self.session, self.helper.pid, self.agent.pid
        ));
    }
}

fn folder() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf))
        .unwrap_or_default()
}

fn start_pair(
    id: u64,
    session: u32,
    settings: &Settings,
    requests: &SyncSender<(u64, ToService)>,
    wake: HANDLE,
    requested_by: Option<&str>,
) -> Result<Pair, String> {
    let folder = folder();
    // The person signed in at the screen, as them; nobody signed in: the agent for the sign-in screen as
    // LocalService in session 0 (on a window station of its own: nothing it shows is seen), when the person allowed
    // it (the device was handed over).
    let (token, sid, logon_identity) = match launch::user_token(session) {
        Ok(user) => {
            let sid = queqiao_core::platform::user_sid(user.0)?;
            if requested_by != Some(&sid)
                && !queqiao_core::platform::service_autostart_enabled(&sid)
            {
                return Err("automatic start is off for this account".into());
            }
            let agent = launch::raised(&user)?;
            // The privacy screen above the shell's surfaces; without it, as before (under them).
            if let Err(error) = launch::set_ui_access(&agent) {
                log::line(&format!("the agent starts without UIAccess: {error}"));
            }
            (agent, sid, None)
        }
        Err(nobody) => {
            if !logon::stored() {
                return Err(format!(
                    "{nobody}; control at the sign-in screen is not set up"
                ));
            }
            let identity = logon::load().ok_or(
                "the device for the sign-in screen cannot be read (made anew at the next sign-in)",
            )?;
            if !queqiao_core::platform::service_autostart_enabled(&identity.owner_sid) {
                return Err("automatic start is off for the sign-in screen's owner".into());
            }
            (
                launch::without_privileges(
                    &launch::local_service_token()?,
                    launch::LOGON_AGENT_PRIVILEGES,
                )?,
                "S-1-5-19".to_string(),
                Some(identity),
            )
        }
    };
    let logon = logon_identity.is_some();
    let account = if logon {
        String::new()
    } else {
        launch::user_account(&token).unwrap_or_default()
    };
    let owner_sid = if logon { String::new() } else { sid.clone() };
    // The helper and the sign-in agent start no programs: jobs of one process each. The person's agent does (the
    // viewer, a command line).
    let helper_job = Job::single()?;
    let agent_job = if logon { Job::single()? } else { Job::new()? };
    let (helper_ends, agent_desktop_ends) = queqiao_local::channel()?;
    let system =
        launch::without_privileges(&launch::system_token(session)?, launch::HELPER_PRIVILEGES)?;
    let helper = launch::start(
        &system,
        &folder.join("queqiao-service.exe"),
        &format!("desktop --channel {}", helper_ends.argument()),
        &helper_ends.for_child()?,
        None,
        launch::INTERACTIVE,
        &helper_job,
    )?;
    drop(helper_ends);
    let (ours, theirs) = queqiao_local::channel()?;
    let mut inherit = theirs.for_child()?.to_vec();
    inherit.extend(agent_desktop_ends.for_child()?);
    let arguments = if logon {
        format!(
            "--logon {} --service-channel {} --desktop-channel {}",
            settings.logon_arguments,
            theirs.argument(),
            agent_desktop_ends.argument()
        )
    } else {
        format!(
            "{} --service-channel {} --desktop-channel {}",
            settings.agent_arguments,
            theirs.argument(),
            agent_desktop_ends.argument()
        )
    };
    let desktop = if logon {
        launch::OWN_WINDOW_STATION
    } else {
        launch::INTERACTIVE
    };
    let agent = match launch::start(
        &token,
        &folder.join("queqiao-agent.exe"),
        arguments.trim_start(),
        &inherit,
        Some(&sid),
        desktop,
        &agent_job,
    ) {
        Ok(agent) => agent,
        Err(error) => {
            helper_job.end();
            return Err(error);
        }
    };
    drop((theirs, agent_desktop_ends));
    let (mut from_agent, mut to_agent) = ours.split();
    // The agent for the sign-in screen learns who it is first.
    if let Some(identity) = logon_identity
        && let Err(error) = to_agent.write(&FromService::Identity(identity).encode())
    {
        agent_job.end();
        helper_job.end();
        return Err(format!("handing over the device: {error}"));
    }
    let requests = requests.clone();
    let wake = wake.0 as usize;
    std::thread::spawn(move || {
        while let Ok(message) = from_agent.read() {
            match ToService::decode(&message) {
                Some(request) => {
                    if requests.send((id, request)).is_err() {
                        break;
                    }
                    let _ = unsafe { SetEvent(HANDLE(wake as *mut core::ffi::c_void)) };
                }
                None => {
                    log::line("the agent sent a request the service does not know: ignored");
                }
            }
        }
    });
    log::line(&format!(
        "session {session}: started the desktop helper ({}) and {} ({}) as {sid}",
        helper.pid,
        if logon {
            "the agent for the sign-in screen"
        } else {
            "the agent"
        },
        agent.pid
    ));
    Ok(Pair {
        id,
        session,
        logon,
        sid: owner_sid,
        account,
        helper_job,
        agent_job,
        helper,
        agent,
        to_agent: Outbox::new(to_agent),
        started: Instant::now(),
        virtual_display: None,
    })
}

/// When the display driver was last set up again here (at most once in REPAIR_GAP: a driver that does not start is
/// not reinstalled at every Super Screen asked for).
static LAST_REPAIR: std::sync::Mutex<Option<Instant>> = std::sync::Mutex::new(None);
const REPAIR_GAP: Duration = Duration::from_secs(10 * 60);
/// How long a driver set up again has to start (its interface there).
const REPAIR_START: Duration = Duration::from_secs(20);

/// Super Screen found Queqiao's display driver missing or stopped (no device interface: 0x80070490, ERROR_NOT_FOUND,
/// as a user's PC had it on 2026-12-02): set up again from the package the install kept for this service
/// (`Program Files\Queqiao\driver`, queqiao-setup's display_driver::KEPT_FOLDER; only administrators may change it),
/// on the device it makes if missing, then waited for. Errors are the notes the viewer is shown
/// (`SUPER_DRIVER_*`); Windows' own go to this log.
fn repair_driver() -> Result<(), String> {
    use queqiao_core::protocol::{
        SUPER_DRIVER_MISSING, SUPER_DRIVER_NOT_STARTED, SUPER_DRIVER_RESTART,
    };
    let inf = queqiao_core::platform::program_files()
        .join("Queqiao")
        .join("driver")
        .join("QueqiaoIdd.inf");
    if !inf.is_file() {
        log::line(&format!(
            "Super Screen: no display driver package kept at {}",
            inf.display()
        ));
        return Err(SUPER_DRIVER_MISSING.into());
    }
    {
        let mut last = LAST_REPAIR
            .lock()
            .map_err(|_| SUPER_DRIVER_NOT_STARTED.to_string())?;
        if last.is_some_and(|at| at.elapsed() < REPAIR_GAP) {
            log::line("Super Screen: the display driver was set up again lately: not again yet");
            return Err(SUPER_DRIVER_NOT_STARTED.into());
        }
        *last = Some(Instant::now());
    }
    let started = Instant::now();
    match queqiao_vdisplay::install::ensure_installed(&inf) {
        Ok(true) => {
            log::line(
                "Super Screen: the display driver was set up again; Windows asks for a restart",
            );
            return Err(SUPER_DRIVER_RESTART.into());
        }
        Ok(false) => {}
        Err(error) => {
            log::line(&format!(
                "Super Screen: setting the display driver up again failed: {}",
                queqiao_vdisplay::install::describe(&error)
            ));
            return Err(SUPER_DRIVER_NOT_STARTED.into());
        }
    }
    while !matches!(queqiao_vdisplay::interface_path(), Ok(Some(_))) {
        if started.elapsed() >= REPAIR_START {
            log::line("Super Screen: the display driver was set up again but did not start");
            return Err(SUPER_DRIVER_NOT_STARTED.into());
        }
        std::thread::sleep(Duration::from_millis(300));
    }
    log::line(&format!(
        "Super Screen: the display driver was set up again and started in {:.1} s",
        started.elapsed().as_secs_f64()
    ));
    Ok(())
}

/// Super Screen: monitor `id` at `mode` (width, height, Hz), `size_mm` (0: 96 DPI) on the driver opened for the agent
/// (opened now when it is not yet); an earlier monitor of that id is replaced.
fn add_monitor(
    driver: &mut Option<queqiao_vdisplay::VirtualDisplay>,
    id: u32,
    mode: (u32, u32, u32),
    size_mm: (u32, u32),
) -> Result<queqiao_vdisplay::MonitorInfo, String> {
    use queqiao_vdisplay::{Mode, MonitorConfig, VirtualDisplay};
    if driver.is_none() {
        let opened = match VirtualDisplay::open() {
            Ok(opened) => opened,
            Err(error) => {
                log::line(&format!(
                    "Super Screen: the display driver cannot be opened ({error}): setting it up again"
                ));
                repair_driver()?;
                VirtualDisplay::open().map_err(|error| {
                    log::line(&format!(
                        "Super Screen: the display driver still cannot be opened ({error})"
                    ));
                    queqiao_core::protocol::SUPER_DRIVER_NOT_STARTED.to_string()
                })?
            }
        };
        *driver = Some(opened);
    }
    let Some(driver) = driver.as_ref() else {
        return Err("no display driver".into());
    };
    let config = MonitorConfig::new(id.max(1), Mode::new(mode.0, mode.1, mode.2))
        .physical_size_mm(size_mm.0, size_mm.1);
    let _ = driver.remove_monitor(id.max(1));
    driver.add_monitor(&config).map_err(|e| e.message())
}

/// The start request's event exists in `session`'s namespace: the request came from a program of that session.
/// `Session\<id>\<name>` is that session's `Local\<name>` (the `Session` link leads to its BaseNamedObjects; with
/// `BaseNamedObjects` written out the path is not found: relay, 2026-11-28). Only programs of that session (and SYSTEM)
/// may make objects there: an administrator in another session was refused (access denied).
fn asked_at_screen(session: u32) -> bool {
    let name = wide(&format!(
        "Session\\{session}\\{}",
        queqiao_local::START_REQUEST
    ));
    match unsafe { OpenEventW(SYNCHRONIZATION_SYNCHRONIZE, false, PCWSTR(name.as_ptr())) } {
        Ok(event) => {
            let _ = unsafe { windows::Win32::Foundation::CloseHandle(event) };
            true
        }
        Err(_) => false,
    }
}

fn supervise(stop: HANDLE, wake: HANDLE) {
    let (requests, incoming) = mpsc::sync_channel::<(u64, ToService)>(MAX_REQUESTS);
    let mut pair: Option<Pair> = None;
    let mut next_id = 1u64;
    let mut failures = 0u32;
    let mut next_start = Instant::now();
    // The session whose agent left by itself (quit, not logged in, or a test run over): not started again until
    // someone signs in anew.
    let mut manual_start: Option<(u32, String)> = None;
    let mut done_in: Option<u32> = None;
    let mut last_error = String::new();
    loop {
        let console = unsafe { WTSGetActiveConsoleSessionId() };
        // A Queqiao started by hand asked for this one (its shortcut, after Quit too): started now, when the request
        // came from the session at the screen (queqiao_local::START_REQUEST).
        if START_ASKED.swap(false, std::sync::atomic::Ordering::Relaxed) {
            if console != NO_SESSION && asked_at_screen(console) {
                log::line("asked to start Queqiao now (a Queqiao started by hand at the screen)");
                manual_start = pair
                    .is_none()
                    .then(|| launch::user_token(console).ok())
                    .flatten()
                    .and_then(|user| queqiao_core::platform::user_sid(user.0).ok())
                    .map(|sid| (console, sid));
                done_in = None;
                failures = 0;
                next_start = Instant::now();
            } else {
                log::line(&format!(
                    "asked to start Queqiao, not from the session at the screen ({console}): ignored"
                ));
            }
        }
        // Set when the agent left the service's replies unread (Outbox).
        let mut stalled = false;
        while let Ok((id, request)) = incoming.try_recv() {
            let Some(current) = pair.as_mut().filter(|p| p.id == id) else {
                continue;
            };
            match request {
                ToService::SendSas => {
                    unsafe { SendSAS(false) };
                    log::line(&format!(
                        "session {}: Ctrl+Alt+Del sent for the agent",
                        current.session
                    ));
                    let reply = FromService::Reply("Ctrl+Alt+Del sent".into());
                    stalled |= !current.to_agent.send(reply.encode());
                }
                ToService::SetAutostart(on) => {
                    let saved = if current.logon {
                        Err("the sign-in screen cannot change startup settings".into())
                    } else {
                        queqiao_core::platform::set_service_autostart(&current.sid, on)
                    };
                    let reply = saved.map_or_else(
                        |error| format!("refused: {error}"),
                        |()| "autostart saved".into(),
                    );
                    stalled |= !current.to_agent.send(FromService::Reply(reply).encode());
                }
                ToService::Restart => {
                    if let Some(old) = pair.take() {
                        if !old.logon {
                            manual_start = Some((old.session, old.sid.clone()));
                        }
                        old.end("the agent asked to restart Queqiao");
                    }
                    failures = 0;
                    done_in = None;
                    next_start = Instant::now();
                }
                // Only the person's own agent hands the device over (or takes it back).
                ToService::LogonIdentity(_) | ToService::ForgetLogon if current.logon => {
                    log::line(
                        "the agent for the sign-in screen tried to change its device: ignored",
                    );
                }
                ToService::LogonIdentity(mut identity) => {
                    let kept_owner = logon::load().map(|kept| kept.owner_sid);
                    if logon::may_hand_over(kept_owner.as_deref(), &current.sid) {
                        // Whose it is: from the session it came from, not from what the agent says.
                        identity.owner_sid = current.sid.clone();
                        identity.owner_account = current.account.clone();
                        match logon::save(&identity) {
                            Ok(()) => log::line(&format!(
                                "session {}: the sign-in screen: device {} kept for it, for {}",
                                current.session, identity.device_id, identity.owner_account
                            )),
                            Err(error) => {
                                log::line(&format!("the sign-in screen: not kept: {error}"))
                            }
                        }
                    } else {
                        log::line(&format!(
                            "session {}: the sign-in screen stays with the Windows user who set it up: another user's device refused",
                            current.session
                        ));
                    }
                }
                // Only the person's own agent asks for updates.
                ToService::Update { .. } if current.logon => {
                    log::line("the agent for the sign-in screen asked for an update: ignored");
                }
                ToService::Update {
                    manifest,
                    signature,
                    installer,
                } => {
                    let reply = match crate::update::start(&manifest, &signature, &installer) {
                        Ok(version) => {
                            log::line(&format!(
                                "session {}: update to {version} checked (signed by the release key); its installer stops and starts this service",
                                current.session
                            ));
                            format!("installing {version}")
                        }
                        Err(error) => {
                            log::line(&format!(
                                "session {}: update refused: {error}",
                                current.session
                            ));
                            format!("refused: {error}")
                        }
                    };
                    stalled |= !current.to_agent.send(FromService::Reply(reply).encode());
                }
                ToService::AddMonitor {
                    id,
                    width,
                    height,
                    refresh,
                    width_mm,
                    height_mm,
                } => {
                    let added = add_monitor(
                        &mut current.virtual_display,
                        id,
                        (width, height, refresh),
                        (width_mm, height_mm),
                    );
                    log::line(&format!(
                        "session {}: virtual monitor {id} {width}x{height} at {refresh} Hz for the agent: {}",
                        current.session,
                        match &added {
                            Ok(_) => "added".to_string(),
                            Err(error) => format!("not added: {error}"),
                        }
                    ));
                    let reply = match added {
                        Ok(info) => FromService::Monitor {
                            luid_low: info.adapter_luid_low,
                            luid_high: info.adapter_luid_high,
                            target: info.target_id,
                            error: String::new(),
                        },
                        Err(error) => FromService::Monitor {
                            luid_low: 0,
                            luid_high: 0,
                            target: 0,
                            error,
                        },
                    };
                    stalled |= !current.to_agent.send(reply.encode());
                }
                // The sign-in screen's agent has no person's setting to bring.
                ToService::LidClosed(_) if current.logon => {}
                ToService::LidClosed(on) => {
                    let done = if on {
                        crate::lid::keep_working()
                    } else {
                        crate::lid::restore()
                    };
                    log::line(&format!(
                        "session {}: keep working with the lid closed: {on}: {}",
                        current.session,
                        done.unwrap_or_else(|error| format!("not done: {error}"))
                    ));
                }
                ToService::RemoveMonitor(id) => {
                    // 0 would be every monitor (the driver's "all"): RemoveMonitors does that.
                    if id > 0
                        && let Some(driver) = current.virtual_display.as_ref()
                    {
                        log::line(&format!(
                            "session {}: the agent's virtual monitor {id}: {}",
                            current.session,
                            match driver.remove_monitor(id) {
                                Ok(()) => "removed".to_string(),
                                Err(error) => format!("not removed: {}", error.message()),
                            }
                        ));
                    }
                }
                ToService::RemoveMonitors => {
                    if current.virtual_display.take().is_some() {
                        log::line(&format!(
                            "session {}: the agent's virtual monitors removed",
                            current.session
                        ));
                    }
                }
                // Linux's (PAM, the sign-in screen's notice) and macOS' (power, sleep, its microphone): Windows' agents
                // check passwords themselves and send none of these.
                ToService::CheckPassword(_)
                | ToService::Notice(_)
                | ToService::KeepAwake(_)
                | ToService::Power { .. }
                | ToService::InstallMicrophone => {
                    log::line("the agent sent a request for the Linux or macOS service: ignored");
                }
                ToService::ForgetLogon => {
                    let kept_owner = logon::load().map(|kept| kept.owner_sid);
                    if logon::stored() && !logon::may_hand_over(kept_owner.as_deref(), &current.sid)
                    {
                        log::line(&format!(
                            "session {}: the sign-in screen stays with the Windows user who set it up: another user cannot take it back",
                            current.session
                        ));
                    } else if logon::stored() {
                        logon::forget();
                        log::line(&format!(
                            "session {}: the sign-in screen: the device was forgotten (the person does not allow it)",
                            current.session
                        ));
                    }
                }
            }
        }

        if stalled && let Some(old) = pair.take() {
            old.end("the agent did not read what the service sent it");
        }
        if let Some(current) = &pair {
            let mut verdict: Option<(String, bool)> = None;
            if current.session != console {
                verdict = Some(("the session at the screen changed".into(), false));
            } else if current.logon && launch::user_token(console).is_ok() {
                // The person's own agent takes over.
                verdict = Some(("someone signed in".into(), false));
            } else if let Some(code) = current.agent.exit_code().or_else(|| {
                // The helper ended: the agent's own exit code decides if it is leaving too (a Quit from the tray was
                // otherwise taken for the helper failing, and Queqiao started again).
                current.helper.exit_code()?;
                current.agent.exit_within(AGENT_LEAVING)
            }) {
                let finished = code == AGENT_QUIT || code == AGENT_NOT_LOGGED_IN;
                verdict = Some((format!("the agent left with code {code}"), !finished));
                if finished || !Settings::read().restart_agent {
                    done_in = Some(current.session);
                }
            } else if current.helper.exit_code().is_some() {
                verdict = Some(("the desktop helper ended".into(), true));
            }
            if let Some((reason, failed)) = verdict {
                let ran = current.started.elapsed();
                if let Some(old) = pair.take() {
                    old.end(&reason);
                }
                if failed {
                    failures = if ran > Duration::from_secs(60) {
                        1
                    } else {
                        failures + 1
                    };
                    let delay = Duration::from_secs(1 << failures.min(6).saturating_sub(1));
                    next_start = Instant::now() + delay.min(Duration::from_secs(60));
                }
            }
        }

        // A new session at the screen, or someone signed in after the agent left: start again there.
        if done_in.is_some_and(|session| session != console) {
            done_in = None;
        }
        if pair.is_none()
            && console != NO_SESSION
            && done_in != Some(console)
            && Instant::now() >= next_start
        {
            let id = next_id;
            next_id += 1;
            let requested = manual_start.take();
            let sid = requested
                .as_ref()
                .filter(|(session, _)| *session == console)
                .map(|(_, sid)| sid.as_str());
            match start_pair(id, console, &Settings::read(), &requests, wake, sid) {
                Ok(started) => {
                    pair = Some(started);
                    last_error.clear();
                }
                Err(error) => {
                    if error != last_error {
                        log::line(&format!("session {console}: not started: {error}"));
                        last_error = error;
                    }
                    next_start = Instant::now() + Duration::from_secs(2);
                }
            }
        }

        let mut handles = vec![stop, wake];
        if let Some(current) = &pair {
            handles.push(current.agent.process.0);
            handles.push(current.helper.process.0);
        }
        let result = unsafe { WaitForMultipleObjects(&handles, false, 2000) };
        if result == WAIT_OBJECT_0 {
            break;
        }
    }
    if let Some(old) = pair.take() {
        old.end("the service stops");
    }
}

#[cfg(test)]
mod outbox_tests {
    use super::*;

    #[test]
    fn an_agent_that_does_not_read_ends_its_pair_instead_of_holding_the_service() {
        let (ours, theirs) = queqiao_local::channel().unwrap();
        // The agent's side, never read.
        let (_their_reader, _their_writer) = theirs.split();
        let (_our_reader, our_writer) = ours.split();
        let outbox = Outbox::new(our_writer);
        let started = Instant::now();
        let reply = vec![7u8; 100_000];
        let sent = (0..1000).take_while(|_| outbox.send(reply.clone())).count();
        assert!(sent < 1000, "the queue has no end");
        // The queue's own places at least; a few more where the writer thread has already moved some into the pipe.
        // Not more than MAX_REPLIES as such (as before 2026-11-28): when the thread had not run yet, exactly
        // MAX_REPLIES fit, and the check failed on a busy PC.
        assert!(sent >= MAX_REPLIES, "the queue holds fewer than its places");
        assert!(started.elapsed() < Duration::from_secs(5), "a send waited");
    }
}
