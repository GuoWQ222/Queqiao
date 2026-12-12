//! The service's socket (macOS, docs/MACOS.md): launchd starts the service (a LaunchDaemon, root) and the agents (a
//! LaunchAgent in each session, as the person, or as root at the login window) apart, so nothing can be handed over
//! at start as on Windows and Linux. The service listens on a Unix socket in a folder only root may change
//! (`/var/run/queqiao`); the agents connect to it. Each side learns who the other is from the system, never from what
//! it says: its user (`getpeereid`; Linux: SO_PEERCRED) and process number (LOCAL_PEERPID), with which the service
//! checks that the program is Queqiao's own agent and whose session it serves. Messages are framed as on the pipes.
//! Built on Linux too, where its tests run.

use std::fs::File;
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;

use super::pipe::Pipe;
use super::{Reader, Writer};

/// Who is at the other end of a connection, as the system says.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Peer {
    pub uid: u32,
    pub pid: i32,
}

/// One connection: its two directions and the other side.
pub struct Connection {
    pub reader: Reader,
    pub writer: Writer,
    pub peer: Peer,
}

pub struct Listener(UnixListener);

/// Listens at `path`, made anew (an earlier socket file there is removed first). Any local program may connect (mode
/// 0666): the service decides by each connection's peer what it answers.
pub fn listen(path: &Path) -> Result<Listener, String> {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::remove_file(path);
    let listener = UnixListener::bind(path).map_err(|e| format!("{}: {e}", path.display()))?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o666))
        .map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(Listener(listener))
}

impl Listener {
    #[cfg(target_os = "linux")]
    pub fn set_nonblocking(&self) -> std::io::Result<()> {
        self.0.set_nonblocking(true)
    }

    #[cfg(target_os = "linux")]
    pub fn next_peer(&self) -> Option<Peer> {
        let (stream, _) = self.0.accept().ok()?;
        peer(&stream).ok()
    }

    /// The next connection (waits for it).
    pub fn accept(&self) -> Result<Connection, String> {
        let (stream, _) = self.0.accept().map_err(|e| format!("accept: {e}"))?;
        connection(stream)
    }
}

/// Connects to the socket at `path`.
pub fn connect(path: &Path) -> Result<Connection, String> {
    let stream = UnixStream::connect(path).map_err(|e| format!("{}: {e}", path.display()))?;
    connection(stream)
}

fn connection(stream: UnixStream) -> Result<Connection, String> {
    let peer = peer(&stream)?;
    let writer = stream.try_clone().map_err(|e| e.to_string())?;
    Ok(Connection {
        reader: Reader(Pipe(File::from(OwnedFd::from(stream)))),
        writer: Writer(Pipe(File::from(OwnedFd::from(writer)))),
        peer,
    })
}

#[cfg(target_os = "linux")]
fn peer(stream: &UnixStream) -> Result<Peer, String> {
    let mut credentials = libc::ucred {
        pid: 0,
        uid: u32::MAX,
        gid: u32::MAX,
    };
    let mut length = size_of::<libc::ucred>() as libc::socklen_t;
    let result = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&raw mut credentials).cast(),
            &mut length,
        )
    };
    if result != 0 {
        return Err(format!("SO_PEERCRED: {}", std::io::Error::last_os_error()));
    }
    Ok(Peer {
        uid: credentials.uid,
        pid: credentials.pid,
    })
}

#[cfg(not(target_os = "linux"))]
fn peer(stream: &UnixStream) -> Result<Peer, String> {
    // <sys/un.h>: the level of a local socket's own options, and the peer's process number.
    const SOL_LOCAL: libc::c_int = 0;
    const LOCAL_PEERPID: libc::c_int = 2;
    let descriptor = stream.as_raw_fd();
    let (mut uid, mut gid) = (u32::MAX, u32::MAX);
    if unsafe { libc::getpeereid(descriptor, &mut uid, &mut gid) } != 0 {
        return Err(format!("getpeereid: {}", std::io::Error::last_os_error()));
    }
    let mut pid: libc::pid_t = 0;
    let mut length = size_of::<libc::pid_t>() as libc::socklen_t;
    let result = unsafe {
        libc::getsockopt(
            descriptor,
            SOL_LOCAL,
            LOCAL_PEERPID,
            (&raw mut pid).cast(),
            &mut length,
        )
    };
    if result != 0 {
        return Err(format!(
            "LOCAL_PEERPID: {}",
            std::io::Error::last_os_error()
        ));
    }
    Ok(Peer { uid, pid })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_sides_learn_who_the_other_is_and_talk() {
        let folder = std::env::temp_dir().join(format!("queqiao-socket-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        let path = folder.join("service.sock");
        let listener = listen(&path).unwrap();
        let client = std::thread::spawn({
            let path = path.clone();
            move || {
                let mut connection = connect(&path).unwrap();
                connection.writer.write(b"hello").unwrap();
                (connection.reader.read().unwrap(), connection.peer)
            }
        });
        let mut served = listener.accept().unwrap();
        let me = Peer {
            uid: unsafe { libc::geteuid() },
            pid: std::process::id() as i32,
        };
        assert_eq!(served.peer, me);
        assert_eq!(served.reader.read().unwrap(), b"hello");
        served.writer.write(b"welcome").unwrap();
        let (reply, server) = client.join().unwrap();
        assert_eq!(reply, b"welcome");
        assert_eq!(server, me);
        // The other side gone: reading ends with an error.
        drop(served.writer);
        drop(listener);
        let _ = std::fs::remove_dir_all(&folder);
    }
}
