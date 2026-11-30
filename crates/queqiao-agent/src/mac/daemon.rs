//! The Queqiao service on macOS, as the agent reaches it (docs/MACOS.md): a LaunchDaemon (root) listening on a socket in
//! a folder only root may change. The agent checks that the socket's other end is root before it sends anything (a
//! program of the person cannot stand in for the service), and the service checks the agent likewise (its program and
//! whose session it serves). Most requests go over the agent's one connection (crate::service_link); a few (restart,
//! keep awake) open one of their own from wherever they are made.

use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::time::Duration;

use queqiao_local::socket::Connection;
use queqiao_local::{FromService, ToService};

/// The service's folder while it runs (root's, readable by all) and its socket in it.
pub const RUNTIME: &str = "/var/run/queqiao";
pub const SOCKET: &str = "/var/run/queqiao/service.sock";
/// The service's process number while it runs.
pub const PID_FILE: &str = "/var/run/queqiao/service.pid";

/// A connection to the service, once its folder and its other end are root's.
pub fn connect() -> Result<Connection, String> {
    let folder = std::fs::symlink_metadata(RUNTIME)
        .map_err(|_| "the Queqiao service is not installed or does not run".to_string())?;
    // A folder another user made or may write in could hold a socket of theirs.
    if !folder.is_dir() || folder.uid() != 0 || folder.mode() & 0o022 != 0 {
        return Err(format!("{RUNTIME} is not the Queqiao service's own folder"));
    }
    let connection = queqiao_local::socket::connect(Path::new(SOCKET))
        .map_err(|error| format!("the Queqiao service: {error}"))?;
    if connection.peer.uid != 0 {
        return Err("the socket of the Queqiao service is not root's: not used".into());
    }
    Ok(connection)
}

/// One request on a connection of its own, and the service's answer within `wait`.
pub fn request(message: &ToService, wait: Duration) -> Result<FromService, String> {
    let Connection {
        mut reader,
        mut writer,
        ..
    } = connect()?;
    writer.write(&message.encode())?;
    let (sender, answer) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = sender.send(reader.read());
    });
    match answer.recv_timeout(wait) {
        Ok(Ok(bytes)) => FromService::decode(&bytes)
            .ok_or_else(|| "the Queqiao service answered something unknown".into()),
        Ok(Err(error)) => Err(format!("the Queqiao service: {error}")),
        Err(_) => Err("the Queqiao service did not answer".into()),
    }
}

/// [`request`] for requests answered with a text: the text, or an error when it says "refused".
pub fn ask(message: &ToService, wait: Duration) -> Result<String, String> {
    match request(message, wait)? {
        FromService::Reply(reply) if reply.starts_with("refused") => Err(reply),
        FromService::Reply(reply) => Ok(reply),
        _ => Err("the Queqiao service answered something else".into()),
    }
}

/// Whether the service runs (its process number written by it, and that process still there).
pub fn runs() -> bool {
    std::fs::read_to_string(PID_FILE)
        .ok()
        .and_then(|pid| pid.trim().parse::<i32>().ok())
        .is_some_and(|pid| {
            pid > 1
                && (unsafe { libc::kill(pid, 0) } == 0
                    || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM))
        })
}
