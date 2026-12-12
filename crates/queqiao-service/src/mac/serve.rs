//! The service's socket on macOS (docs/MACOS.md): one connection per agent, each on a thread of its own. Who an agent
//! is comes from the system, never from what it says: its process (it must be Queqiao's agent, the program beside this
//! service in the app, which only root may change), its user, and whether that user is the one at the Mac's screen
//! (the console's owner) or the login window's agent (root, with nobody signed in).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, SyncSender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use queqiao_local::socket::{Connection, Peer};
use queqiao_local::{FromService, ToService, Writer};

use super::{RUNTIME, log, logon, system, update};

/// Replies waiting unread before the connection is closed (as on Windows and Linux).
const MAX_REPLIES: usize = 64;
/// Agents connected at once at most (each person's, the login window's, a few started by hand).
const MAX_CONNECTIONS: usize = 32;

/// Agents connected now. launchd stops the service with SIGTERM, which ends it as it is: the socket and the process
/// number are made anew at the next start.
static CONNECTED: AtomicUsize = AtomicUsize::new(0);

/// Who an agent is.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Agent {
    /// A person's agent: their number and account name, and whether they are at the Mac's screen.
    Person {
        uid: u32,
        account: String,
        at_screen: bool,
    },
    /// The login window's agent (root, nobody signed in).
    LoginWindow,
}

fn account_name(uid: u32) -> Option<String> {
    let mut entry: libc::passwd = unsafe { std::mem::zeroed() };
    let mut buffer = vec![0 as libc::c_char; 16384];
    let mut found = std::ptr::null_mut();
    unsafe {
        libc::getpwuid_r(
            uid,
            &mut entry,
            buffer.as_mut_ptr(),
            buffer.len(),
            &mut found,
        )
    };
    (!found.is_null() && !entry.pw_name.is_null()).then(|| {
        unsafe { std::ffi::CStr::from_ptr(entry.pw_name) }
            .to_string_lossy()
            .into_owned()
    })
}

/// The program a process runs, as the kernel names it.
fn program_of(pid: i32) -> Option<PathBuf> {
    let mut buffer = vec![0u8; 4096];
    let length =
        unsafe { libc::proc_pidpath(pid, buffer.as_mut_ptr().cast(), buffer.len() as u32) };
    if length <= 0 {
        return None;
    }
    buffer.truncate(length as usize);
    use std::os::unix::ffi::OsStringExt;
    Some(PathBuf::from(std::ffi::OsString::from_vec(buffer)))
}

/// Queqiao's agent: the program beside this service.
fn agent_program() -> Option<PathBuf> {
    let here = std::env::current_exe().ok()?.canonicalize().ok()?;
    Some(here.with_file_name("queqiao-agent"))
}

/// Who the peer is, or why it is not served.
fn identify(peer: Peer) -> Result<Agent, String> {
    let program = program_of(peer.pid).ok_or("its program is not known")?;
    let program = program.canonicalize().unwrap_or(program);
    if Some(&program) != agent_program().as_ref() {
        return Err(format!("{} is not Queqiao's agent", program.display()));
    }
    // The person at the Mac's screen (None at the login window): the system configuration's, not /dev/console's
    // owner, which stayed root on macOS 27 while they were signed in.
    let console = queqiao_core::platform::console_user().map(|(uid, _)| uid);
    if peer.uid == 0 {
        return if console.is_none_or(|uid| uid == 0) {
            Ok(Agent::LoginWindow)
        } else {
            Err("an agent run as root outside the login window".into())
        };
    }
    Ok(Agent::Person {
        uid: peer.uid,
        account: account_name(peer.uid).ok_or("its user is not known")?,
        at_screen: console == Some(peer.uid),
    })
}

/// Replies to an agent, written by a thread of their own (an agent that stopped reading cannot hold the service).
#[derive(Clone)]
struct Outbox(SyncSender<Vec<u8>>);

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

    fn send(&self, reply: FromService) -> bool {
        self.0.try_send(reply.encode()).is_ok()
    }

    fn reply(&self, text: impl Into<String>) -> bool {
        self.send(FromService::Reply(text.into()))
    }
}

pub fn run() -> Result<(), String> {
    if unsafe { libc::geteuid() } != 0 {
        return Err(
            "the Queqiao service runs as root (launchd starts it: com.queqiao.service)".into(),
        );
    }
    make_runtime_folder()?;
    let listener = queqiao_local::socket::listen(&Path::new(RUNTIME).join("service.sock"))?;
    let _ = std::fs::write(
        Path::new(RUNTIME).join("service.pid"),
        std::process::id().to_string(),
    );
    write_status();
    log::line(&format!(
        "service started ({})",
        queqiao_core::banner(env!("CARGO_PKG_NAME"))
    ));
    let failures = Arc::new(Mutex::new(Vec::new()));
    loop {
        let connection = match listener.accept() {
            Ok(connection) => connection,
            Err(error) => {
                log::line(&error);
                std::thread::sleep(Duration::from_millis(200));
                continue;
            }
        };
        if CONNECTED.load(Ordering::SeqCst) >= MAX_CONNECTIONS {
            log::line("too many agents connected: one more refused");
            continue;
        }
        let failures = failures.clone();
        CONNECTED.fetch_add(1, Ordering::SeqCst);
        std::thread::spawn(move || {
            serve(connection, failures);
            CONNECTED.fetch_sub(1, Ordering::SeqCst);
        });
    }
}

/// /var/run/queqiao: root's, readable by all (the agents reach the socket in it), nobody else may write in it.
fn make_runtime_folder() -> Result<(), String> {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o755)
        .create(RUNTIME)
        .map_err(|e| format!("{RUNTIME}: {e}"))?;
    std::fs::set_permissions(RUNTIME, std::fs::Permissions::from_mode(0o755))
        .map_err(|e| format!("{RUNTIME}: {e}"))
}

/// What `status` shows, and what an update checks after it installed (the new service's version).
fn write_status() {
    let text = format!(
        "version={}\npid={}\n",
        queqiao_core::VERSION,
        std::process::id()
    );
    let _ = std::fs::write(Path::new(RUNTIME).join("status"), text);
}

pub fn status() -> String {
    match std::fs::read_to_string(Path::new(RUNTIME).join("status")) {
        Ok(text) => text.trim_end().to_string(),
        Err(_) => "the Queqiao service does not run".into(),
    }
}

/// One agent's connection, until it closes.
fn serve(connection: Connection, failures: Arc<Mutex<Vec<Instant>>>) {
    let Connection {
        mut reader,
        writer,
        peer,
    } = connection;
    let agent = match identify(peer) {
        Ok(agent) => agent,
        Err(error) => {
            log::line(&format!(
                "process {} (user {}) refused: {error}",
                peer.pid, peer.uid
            ));
            return;
        }
    };
    let to_agent = Outbox::new(writer);
    match &agent {
        // The login window's agent learns who it is first (the device the person handed over), if anyone did.
        Agent::LoginWindow => match logon::load() {
            Some(handed) => {
                to_agent.send(FromService::Identity(handed));
            }
            None => {
                log::line("the login window's agent: control at the login window is not set up");
                return;
            }
        },
        // The person at the screen: what happened at the login window while no notice could be shown there.
        Agent::Person {
            account,
            at_screen: true,
            ..
        } => {
            for notice in logon::take_notices() {
                log::line(&format!("notice handed to {account}: {notice}"));
                to_agent.send(FromService::Notice(notice));
            }
        }
        Agent::Person { .. } => {}
    }
    log::line(&format!("agent {} connected: {agent:?}", peer.pid));
    while let Ok(message) = reader.read() {
        let Some(request) = ToService::decode(&message) else {
            log::line("an agent sent a request the service does not know: closed");
            break;
        };
        if !handle(request, &agent, peer, &to_agent, &failures) {
            log::line("an agent did not read what the service sent it: closed");
            break;
        }
    }
    log::line(&format!("agent {} disconnected", peer.pid));
}

/// One request; false when the agent no longer reads the answers.
fn handle(
    request: ToService,
    agent: &Agent,
    peer: Peer,
    to_agent: &Outbox,
    failures: &Arc<Mutex<Vec<Instant>>>,
) -> bool {
    // What changes the Mac itself: only the agent at its screen (or the login window's).
    let at_screen = matches!(
        agent,
        Agent::LoginWindow
            | Agent::Person {
                at_screen: true,
                ..
            }
    );
    match request {
        ToService::SendSas => to_agent.reply(
            "Ctrl+Alt+Del has no meaning on macOS: lock that Mac or use the login window instead",
        ),
        ToService::Restart => {
            // launchd starts the agent again (it keeps its LaunchAgent alive unless it quits with 0).
            log::line(&format!("agent {}: restarting it as it asked", peer.pid));
            unsafe { libc::kill(peer.pid, libc::SIGTERM) };
            true
        }
        ToService::LogonIdentity(_) | ToService::ForgetLogon
            if !matches!(
                agent,
                Agent::Person {
                    at_screen: true,
                    ..
                }
            ) =>
        {
            log::line(
                "only the agent of the person at the Mac's screen hands over the login window: ignored",
            );
            true
        }
        ToService::LogonIdentity(mut identity) => {
            let Agent::Person { uid, account, .. } = agent else {
                return true;
            };
            let owner = uid.to_string();
            let kept_owner = logon::load().map(|kept| kept.owner_sid);
            if logon::may_hand_over(kept_owner.as_deref(), &owner) {
                // Whose it is: from the connection's user, never from what the agent says.
                identity.owner_sid = owner;
                identity.owner_account = account.clone();
                match logon::save(&identity) {
                    Ok(()) => log::line(&format!(
                        "the login window: device {} kept for it, for {account}",
                        identity.device_id
                    )),
                    Err(error) => log::line(&format!("the login window: not kept: {error}")),
                }
            } else {
                log::line(
                    "the login window stays with the account that set it up: another's device refused",
                );
            }
            true
        }
        ToService::ForgetLogon => {
            let Agent::Person { uid, .. } = agent else {
                return true;
            };
            let kept_owner = logon::load().map(|kept| kept.owner_sid);
            if logon::stored() && !logon::may_hand_over(kept_owner.as_deref(), &uid.to_string()) {
                log::line(
                    "the login window stays with the account that set it up: another cannot take it back",
                );
            } else if logon::stored() {
                logon::forget();
                log::line(
                    "the login window: the device was forgotten (the person does not allow it)",
                );
            }
            true
        }
        ToService::Update { .. } if !at_screen || *agent == Agent::LoginWindow => to_agent
            .reply("refused: only the agent of the person at the Mac's screen hands over updates"),
        ToService::Update {
            manifest,
            signature,
            installer,
        } => {
            let reply = match update::start(&manifest, &signature, &installer) {
                Ok(version) => {
                    log::line(&format!(
                        "update to {version} checked (signed by the release key); installing it restarts this service"
                    ));
                    format!("installing {version}")
                }
                Err(error) => {
                    log::line(&format!("update refused: {error}"));
                    format!("refused: {error}")
                }
            };
            to_agent.reply(reply)
        }
        ToService::CheckPassword(password) => {
            // Whose password: the person's own, or at the login window the one who set it up; never what the agent
            // names.
            let account = match agent {
                Agent::LoginWindow => logon::load()
                    .map(|kept| kept.owner_account)
                    .unwrap_or_default(),
                Agent::Person { account, .. } => account.clone(),
            };
            let outbox = to_agent.clone();
            system::check_password(account, password, failures.clone(), move |right| {
                outbox.send(FromService::Password(right));
            });
            true
        }
        ToService::Notice(notice) if *agent == Agent::LoginWindow => {
            log::line(&format!("the login window: {notice}"));
            if let Err(error) = logon::keep_notice(&notice) {
                log::line(&format!("the notice was not kept: {error}"));
            }
            true
        }
        ToService::Notice(_) => true,
        // Windows' Super Screen (its display driver): on macOS the agent makes its virtual screen itself.
        ToService::AddMonitor { .. } => to_agent.send(FromService::Monitor {
            luid_low: 0,
            luid_high: 0,
            target: 0,
            error: "on macOS the agent makes Super Screen's virtual screen itself".into(),
        }),
        ToService::RemoveMonitors | ToService::RemoveMonitor(_) => true,
        // Windows' (a laptop's lid action): not answered.
        ToService::LidClosed(_) => true,
        ToService::SetAutostart(_) => to_agent.reply("refused: launchd manages startup on macOS"),
        ToService::Power { .. } | ToService::KeepAwake(_) if !at_screen => {
            to_agent.reply("refused: only the agent of the person at the Mac's screen may do that")
        }
        ToService::Power { restart, delay } => to_agent.reply(system::power(restart, delay)),
        ToService::KeepAwake(mode) => to_agent.reply(match system::keep_awake(mode) {
            Ok(done) => {
                log::line(&done);
                done
            }
            Err(error) => format!("refused: {error}"),
        }),
        ToService::InstallMicrophone => to_agent.reply(match system::install_microphone() {
            Ok(done) => done,
            Err(error) => {
                log::line(&error);
                format!("refused: {error}")
            }
        }),
    }
}
