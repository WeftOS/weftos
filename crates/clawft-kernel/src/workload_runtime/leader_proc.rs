//! Process bookkeeping of the `leader` adapter: how a leader ended, reaping it,
//! its resource limits, and looking at its socket path before a start.

use std::path::Path;
use std::time::Duration;

use super::evidence::RunEvidence;
use super::leader_adopt::Adopted;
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
    /// A leader that outlived an earlier daemon and was taken over; never set
    /// together with `proc`.
    pub(super) adopted: Option<Adopted>,
    pub(super) last_exit: Option<Exit>,
}

impl State {
    /// Whether a leader, started or adopted, is held.
    pub(super) fn running(&self) -> bool {
        self.proc.is_some() || self.adopted.is_some()
    }

    /// The held leader's pid: `None` when there is no leader, `Some(None)` when
    /// the OS has not given one.
    pub(super) fn pid(&self) -> Option<Option<u32>> {
        match (&self.proc, &self.adopted) {
            (Some(p), _) => Some(p.pid()),
            (None, Some(a)) => Some(Some(a.pid())),
            (None, None) => None,
        }
    }

    /// Stop the held leader, started or adopted, with `grace` before SIGKILL, and
    /// record how it ended. `None` when none is held.
    pub(super) async fn terminate(&mut self, grace: Duration) -> Option<RunEvidence> {
        let ev = if let Some(p) = self.proc.take() {
            p.terminate(grace).await
        } else {
            self.adopted.take()?.terminate(grace).await
        };
        self.last_exit = Some(Exit {
            code: ev.exit_code,
            signal: ev.signal,
        });
        Some(ev)
    }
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
    if st.adopted.as_ref().is_some_and(|a| !a.alive()) {
        // Not ours to wait for: all that is known is that it is gone.
        st.adopted = None;
        st.last_exit = Some(Exit {
            code: None,
            signal: None,
        });
        return Some(RunEvidence::default());
    }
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

/// What a start finds at the socket path once a dead leader's file is removed.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Free {
    /// Nothing there: start a leader.
    Clear,
    /// A process answers (its pid when the OS gave it): an earlier leader that
    /// outlived its daemon, to be adopted or refused, never started beside.
    Occupied(Option<i32>),
}

/// Look at `socket` before a start. A socket file nobody listens on is a dead
/// leader's and is removed. Something that answers is left alone and reported.
pub(super) async fn free_socket(socket: &Path) -> Result<Free, RuntimeError> {
    match occupant(socket).await {
        Ok(Occupant::Absent) => Ok(Free::Clear),
        Ok(Occupant::Stale) => std::fs::remove_file(socket)
            .map(|()| Free::Clear)
            .map_err(|e| RuntimeError::Backend(format!("remove stale {}: {e}", socket.display()))),
        Ok(Occupant::Answering(pid)) => Ok(Free::Occupied(pid)),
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
