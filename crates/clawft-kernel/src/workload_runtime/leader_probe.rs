//! How the `leader` adapter tells whether a leader is serving its socket, and
//! whether something else already holds that socket.
//!
//! A socket that accepts is not proof that the leader we started is the one
//! answering: a leader that outlived its daemon (a SIGKILL, or a re-exec on
//! SIGHUP, leaves it running in its own process group) still listens on the
//! socket path. So a probe also reads the listener's pid from the kernel
//! (`peer_cred`, a safe tokio call) and accepts it only when it is the pid of the
//! process the adapter spawned.

use std::path::Path;
use std::time::Duration;

use tokio::io::AsyncReadExt;
use tokio::net::UnixStream;

/// Longest wait for a connection to the leader socket.
const PROBE_CONNECT: Duration = Duration::from_secs(1);
/// How long a probe holds the connection to see whether the leader drops it.
const PROBE_HOLD: Duration = Duration::from_millis(100);

/// The pid of the process that listens on the far end of `s`, when the OS says.
fn listener_pid(s: &UnixStream) -> Option<i32> {
    s.peer_cred().ok().and_then(|c| c.pid())
}

async fn connect(socket: &Path) -> Result<UnixStream, std::io::Error> {
    match tokio::time::timeout(PROBE_CONNECT, UnixStream::connect(socket)).await {
        Ok(r) => r,
        Err(_) => Err(std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            "connect timed out",
        )),
    }
}

/// Whether the leader with process id `leader_pid` serves `socket`: the socket
/// accepts, its listener is that process, and it keeps the connection for a moment
/// (a leader that closes at once is not serving).
///
/// # Errors
///
/// Why it is not serving: nobody accepts, a different process answers, the
/// listener cannot be identified, or it closed the connection.
pub(super) async fn probe(socket: &Path, leader_pid: Option<u32>) -> Result<(), String> {
    let mut s = connect(socket).await.map_err(|e| format!("connect: {e}"))?;
    let (Some(want), Some(got)) = (leader_pid, listener_pid(&s)) else {
        return Err("cannot tell which process answers the socket".into());
    };
    if u32::try_from(got) != Ok(want) {
        return Err(format!(
            "the socket is answered by pid {got}, not by the leader (pid {want})"
        ));
    }
    let mut b = [0u8; 1];
    match tokio::time::timeout(PROBE_HOLD, s.read(&mut b)).await {
        // Nothing said and still open: serving.
        Err(_) => Ok(()),
        Ok(Ok(0)) => Err("the leader closed the connection".into()),
        Ok(Ok(_)) => Ok(()),
        Ok(Err(e)) => Err(format!("read: {e}")),
    }
}

/// What is at a leader socket path before a start.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Occupant {
    /// Nothing there.
    Absent,
    /// A socket file nobody listens on (a leader that died without cleaning up).
    Stale,
    /// A process accepts connections there; its pid when the OS gave it.
    Answering(Option<i32>),
}

/// Look at `socket` without changing it.
///
/// # Errors
///
/// The path is not a socket, or what is there cannot be told apart from a live
/// listener (a connect that fails for another reason than "refused").
pub(super) async fn occupant(socket: &Path) -> Result<Occupant, String> {
    use std::os::unix::fs::FileTypeExt;
    let meta = match std::fs::symlink_metadata(socket) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Occupant::Absent),
        Err(e) => return Err(format!("{}: {e}", socket.display())),
    };
    if !meta.file_type().is_socket() {
        return Err(format!("{} exists and is not a socket", socket.display()));
    }
    match connect(socket).await {
        Ok(s) => Ok(Occupant::Answering(listener_pid(&s))),
        Err(e) if e.kind() == std::io::ErrorKind::ConnectionRefused => Ok(Occupant::Stale),
        Err(e) => Err(format!("{}: {e}", socket.display())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener;

    fn own_pid() -> u32 {
        std::process::id()
    }

    #[tokio::test]
    async fn a_listener_that_is_the_expected_process_is_serving() {
        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("s");
        let _l = UnixListener::bind(&sock).unwrap();
        probe(&sock, Some(own_pid())).await.unwrap();
    }

    #[tokio::test]
    async fn a_listener_that_is_another_process_is_not_the_leader() {
        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("s");
        let _l = UnixListener::bind(&sock).unwrap();
        let why = probe(&sock, Some(own_pid() + 1)).await.unwrap_err();
        assert!(why.contains("not by the leader"), "{why}");
        let why = probe(&sock, None).await.unwrap_err();
        assert!(why.contains("cannot tell"), "{why}");
    }

    #[tokio::test]
    async fn the_occupant_of_a_socket_path_is_told_apart() {
        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("s");
        assert_eq!(occupant(&sock).await.unwrap(), Occupant::Absent);
        let l = UnixListener::bind(&sock).unwrap();
        assert_eq!(
            occupant(&sock).await.unwrap(),
            Occupant::Answering(i32::try_from(own_pid()).ok())
        );
        drop(l);
        // The file stays after the listener is gone: a dead leader's socket.
        assert_eq!(occupant(&sock).await.unwrap(), Occupant::Stale);
        let plain = dir.path().join("plain");
        std::fs::write(&plain, "x").unwrap();
        assert!(occupant(&plain).await.unwrap_err().contains("not a socket"));
    }
}
