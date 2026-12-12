//! Process bookkeeping of the `leader` adapter: how a leader ended, reaping it,
//! its resource limits, and clearing its socket path before a start.

use std::path::Path;
use std::time::Duration;

use super::evidence::RunEvidence;
use super::leader_probe::{Occupant, occupant};
use super::supervise::{ProcLimits, Supervised};
use super::types::RuntimeError;

/// How an exited leader ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Exit {
    pub(super) code: Option<i32>,
    pub(super) signal: Option<i32>,
}

#[derive(Default)]
pub(super) struct State {
    pub(super) proc: Option<Supervised>,
    pub(super) last_exit: Option<Exit>,
}

pub(super) fn limits() -> ProcLimits {
    // A leader runs model turns and tool calls: the cog limits do not apply. Large
    // finite values, as for the model servers (an explicit RLIM_INFINITY is refused
    // by some kernels).
    ProcLimits {
        mem_bytes: 1 << 46,
        address_space_bytes: None,
        rss_poll: super::supervise::RSS_POLL,
        cpu_secs: None,
        nofile: 4096,
        fsize_bytes: 1 << 44,
        cgroup_memory: false,
        swap_bytes: None,
    }
}

/// Collect an exit the leader made by itself, if it did. Returns its evidence.
pub(super) async fn reap(st: &mut State) -> Option<RunEvidence> {
    st.proc.as_mut()?.try_exit()?;
    // Already gone: `terminate` only collects how it ended.
    let ev = st.proc.take()?.terminate(Duration::ZERO).await;
    st.last_exit = Some(Exit {
        code: ev.exit_code,
        signal: ev.signal,
    });
    Some(ev)
}

pub(super) fn describe(e: Exit) -> String {
    match (e.code, e.signal) {
        (Some(c), _) => format!("exit code {c}"),
        (None, Some(s)) => format!("signal {s}"),
        _ => "an unknown status".into(),
    }
}

/// Make `socket` free for a new leader to bind. A socket file nobody listens on
/// is a dead leader's and is removed. Something that answers is refused and left
/// alone: it is a leader this adapter does not own (one that outlived the
/// daemon), and the adapter will not adopt it, signal it or start beside it.
pub(super) async fn free_socket(socket: &Path) -> Result<(), RuntimeError> {
    match occupant(socket).await {
        Ok(Occupant::Absent) => Ok(()),
        Ok(Occupant::Stale) => std::fs::remove_file(socket)
            .map_err(|e| RuntimeError::Backend(format!("remove stale {}: {e}", socket.display()))),
        Ok(Occupant::Answering(pid)) => {
            let who = pid.map_or_else(String::new, |p| format!(" (pid {p})"));
            Err(RuntimeError::Backend(format!(
                "a process{who} already answers on {}: an earlier leader outlived its daemon? \
                 Stop it, then start again; nothing was started",
                socket.display()
            )))
        }
        Err(why) => Err(RuntimeError::Backend(format!(
            "cannot start: {why}; nothing was started"
        ))),
    }
}

pub(super) fn client_env_of(socket: &Path) -> Vec<(String, String)> {
    vec![
        (
            "TAPESTRY_LEADER_SOCKET".into(),
            socket.to_string_lossy().into_owned(),
        ),
        ("TAPESTRY_LEADER_NO_SPAWN".into(), "1".into()),
    ]
}
