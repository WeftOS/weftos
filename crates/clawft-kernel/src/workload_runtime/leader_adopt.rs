//! Adoption of a leader that outlived its daemon.
//!
//! A SIGKILL or a SIGHUP re-exec of the daemon leaves its leaders running, each in
//! its own process group and still listening on `leader.sock`. A new daemon that
//! finds such a socket does not refuse it when it can show the process behind it is
//! the leader this instance would have started; it then supervises it by pid: the
//! health probe is the same, and a stop signals the leader's own process group with
//! the same grace and SIGKILL rules as a child's.
//!
//! "Show" means every one of these holds, read from the kernel and not from the
//! process (Linux `/proc`; a platform without it adopts nothing):
//!
//! 1. the socket's listener is a process other than the daemon;
//! 2. its executable canonicalises to a binary on the operator's allowlist, and to
//!    the very binary this instance is configured with;
//! 3. its real and effective uid are the daemon's;
//! 4. it leads its own process group (the adapter starts a leader with
//!    `process_group(0)`), so signalling the group reaches nothing foreign;
//! 5. its command line ends with the fixed leader arguments, so it is not a
//!    `--relay-on-demand` leader a client spawned;
//! 6. its environment names this instance's principal, home and socket, which the
//!    adapter sets and no one else would.
//!
//! Anything that does not verify stays refused and is named. A process that goes
//! away and whose pid is reused is told apart by its start time.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use super::evidence::RunEvidence;
use super::leader::{Instance, LEADER_ARGS, LeaderRuntime};
use super::leader_probe::probe;
use super::leader_proc::State;
use super::supervise::Supervised;
use super::types::RuntimeError;

/// How often an adopted leader's liveness is polled while it stops.
const STOP_POLL: Duration = Duration::from_millis(25);
/// How long the adapter waits for a SIGKILLed leader to disappear.
const KILL_WAIT: Duration = Duration::from_secs(3);

/// What the kernel says about one process.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ProcInfo {
    /// Canonical path of the executable, when it can be resolved (a binary
    /// replaced or deleted since it started cannot).
    pub(super) exe: Option<PathBuf>,
    pub(super) uid: u32,
    pub(super) euid: u32,
    pub(super) pgid: i32,
    /// `/proc/<pid>/stat` state letter; `Z` is a zombie.
    pub(super) state: char,
    /// Start time in clock ticks since boot: with the pid it names one process.
    pub(super) started: u64,
    pub(super) argv: Vec<String>,
    pub(super) env: HashMap<String, String>,
}

/// What this instance expects of the process behind its socket.
pub(super) struct Expect<'a> {
    /// The binary this instance is configured with (already checked and canonical).
    pub(super) binary: &'a Path,
    /// Whether that binary is on the operator's allowlist.
    pub(super) allowlisted: bool,
    pub(super) uid: u32,
    pub(super) principal: &'a str,
    pub(super) home: &'a Path,
    pub(super) socket: &'a Path,
}

/// Read what the kernel knows about `pid`.
///
/// # Errors
///
/// The process is gone, its files cannot be read (another user's process, or no
/// `/proc` on this platform), or they are not in the expected shape.
pub(super) fn read_proc(pid: i32) -> Result<ProcInfo, String> {
    let dir = PathBuf::from(format!("/proc/{pid}"));
    let read = |name: &str| {
        std::fs::read(dir.join(name)).map_err(|e| format!("cannot read /proc/{pid}/{name}: {e}"))
    };
    let stat = String::from_utf8_lossy(&read("stat")?).into_owned();
    let (state, pgid, started) =
        parse_stat(&stat).ok_or_else(|| format!("/proc/{pid}/stat is not in the usual shape"))?;
    let status = String::from_utf8_lossy(&read("status")?).into_owned();
    let (uid, euid) = parse_uids(&status)
        .ok_or_else(|| format!("/proc/{pid}/status has no readable Uid line"))?;
    let exe = std::fs::read_link(dir.join("exe"))
        .and_then(std::fs::canonicalize)
        .ok();
    let nul_split = |b: Vec<u8>| -> Vec<String> {
        b.split(|c| *c == 0)
            .filter(|s| !s.is_empty())
            .map(|s| String::from_utf8_lossy(s).into_owned())
            .collect()
    };
    let argv = nul_split(read("cmdline")?);
    let env = nul_split(read("environ")?)
        .into_iter()
        .filter_map(|kv| {
            kv.split_once('=')
                .map(|(k, v)| (k.to_owned(), v.to_owned()))
        })
        .collect();
    Ok(ProcInfo {
        exe,
        uid,
        euid,
        pgid,
        state,
        started,
        argv,
        env,
    })
}

/// `(state, pgrp, starttime)` of a `/proc/<pid>/stat` body. The command name is in
/// parentheses and may hold spaces, so fields are counted after the last `)`.
fn parse_stat(stat: &str) -> Option<(char, i32, u64)> {
    let rest = &stat[stat.rfind(')')? + 1..];
    let mut f = rest.split_whitespace();
    let state = f.next()?.chars().next()?;
    // After the state: ppid, pgrp, session, tty_nr, tpgid, flags, minflt, cminflt,
    // majflt, cmajflt, utime, stime, cutime, cstime, priority, nice, num_threads,
    // itrealvalue, starttime.
    let pgid = f.nth(1)?.parse().ok()?;
    let started = f.nth(16)?.parse().ok()?;
    Some((state, pgid, started))
}

/// Real and effective uid of a `/proc/<pid>/status` body.
fn parse_uids(status: &str) -> Option<(u32, u32)> {
    let mut f = status
        .lines()
        .find_map(|l| l.strip_prefix("Uid:"))?
        .split_whitespace();
    Some((f.next()?.parse().ok()?, f.next()?.parse().ok()?))
}

/// Check `info`, the process `pid` that answers the socket, against `want`.
///
/// # Errors
///
/// The first thing that does not match, as a sentence.
pub(super) fn verify(pid: i32, info: &ProcInfo, want: &Expect<'_>) -> Result<(), String> {
    if u32::try_from(pid) == Ok(std::process::id()) {
        return Err("the process that answers is the daemon itself".into());
    }
    if info.state == 'Z' {
        return Err("the process is a zombie".into());
    }
    match &info.exe {
        None => return Err("its executable cannot be resolved (replaced or deleted?)".into()),
        Some(exe) if !want.allowlisted || exe != want.binary => {
            return Err(format!(
                "its executable {} is not the instance's allowlisted binary {}",
                exe.display(),
                want.binary.display()
            ));
        }
        Some(_) => {}
    }
    if info.uid != want.uid || info.euid != want.uid {
        return Err(format!(
            "it runs as uid {}/{} (real/effective), not the expected uid {}",
            info.uid, info.euid, want.uid
        ));
    }
    if info.pgid != pid {
        return Err(format!(
            "it is in process group {}, not leading its own: signalling the group could reach other processes",
            info.pgid
        ));
    }
    if !info.argv.ends_with(&LEADER_ARGS.map(String::from)) {
        return Err(format!(
            "its command line does not end with `{}`",
            LEADER_ARGS.join(" ")
        ));
    }
    let env = |k: &str| info.env.get(k).map(String::as_str);
    let path = |p: &Path| p.to_str().unwrap_or_default().to_owned();
    for (name, expected) in [
        ("TAPESTRY_PRINCIPAL", want.principal.to_owned()),
        ("TAPESTRY_HOME", path(want.home)),
        ("TAPESTRY_LEADER_SOCKET", path(want.socket)),
    ] {
        if env(name) != Some(expected.as_str()) {
            return Err(format!(
                "its {name} is {:?}, not this instance's {expected:?}",
                env(name).unwrap_or("(unset)")
            ));
        }
    }
    Ok(())
}

/// A leader this daemon did not start, now supervised by pid.
#[derive(Debug)]
pub(super) struct Adopted {
    pid: i32,
    /// Start time, so a reused pid is not mistaken for this leader.
    started: u64,
}

impl Adopted {
    pub(super) fn pid(&self) -> u32 {
        u32::try_from(self.pid).unwrap_or_default()
    }

    /// Whether the leader still runs: its pid exists with the same start time and
    /// is not a zombie (an orphan nobody has waited for stays one).
    pub(super) fn alive(&self) -> bool {
        std::fs::read_to_string(format!("/proc/{}/stat", self.pid))
            .ok()
            .and_then(|s| parse_stat(&s))
            .is_some_and(|(state, _, started)| state != 'Z' && started == self.started)
    }

    /// SIGTERM the leader's process group, wait up to `grace` for it to go, then
    /// SIGKILL the group, as for a child. The group is the leader's own (checked at
    /// adoption), and is signalled again once the leader is gone so nothing it
    /// forked outlives it.
    pub(super) async fn terminate(self, grace: Duration) -> RunEvidence {
        let began = Instant::now();
        // A leader already gone is not signalled at all: its pid may be someone
        // else's by now.
        if self.alive() {
            Supervised::signal_group(Some(self.pid), libc::SIGTERM);
            if !self.wait_gone(grace).await {
                Supervised::signal_group(Some(self.pid), libc::SIGKILL);
                self.wait_gone(KILL_WAIT).await;
            }
            // The leader is gone: nothing it forked may outlive it.
            Supervised::signal_group(Some(self.pid), libc::SIGKILL);
        }
        RunEvidence {
            args: LEADER_ARGS.map(String::from).to_vec(),
            elapsed_ms: u64::try_from(began.elapsed().as_millis()).unwrap_or(u64::MAX),
            ..RunEvidence::default()
        }
    }

    async fn wait_gone(&self, max: Duration) -> bool {
        let end = Instant::now() + max;
        while self.alive() {
            if Instant::now() >= end {
                return false;
            }
            tokio::time::sleep(STOP_POLL).await;
        }
        true
    }
}

impl LeaderRuntime {
    /// Take over the leader `pid` that answers `inst`'s socket, when it verifies.
    /// On success `st` holds it and the instance counts as running; on any failure
    /// nothing changed and the error says why it was refused. The process is never
    /// signalled here.
    pub(super) async fn adopt(
        &self,
        inst: &Instance,
        st: &mut State,
        pid: Option<i32>,
    ) -> Result<(), RuntimeError> {
        let who = pid.map_or_else(String::new, |p| format!(" (pid {p})"));
        let refused = |why: &str| {
            RuntimeError::Backend(format!(
                "a process{who} already answers on {}: an earlier leader outlived its daemon, \
                 but it was not adopted: {why}; stop it, then start again; nothing was started",
                inst.socket.display()
            ))
        };
        let pid = pid.ok_or_else(|| refused("the OS did not say which process answers"))?;
        let info = read_proc(pid).map_err(|e| refused(&e))?;
        let uid = self.daemon_uid()?;
        let allowlisted = self.is_allowlisted(&inst.binary);
        let want = Expect {
            binary: &inst.binary,
            allowlisted,
            uid,
            principal: &inst.payload.principal,
            home: &inst.home,
            socket: &inst.socket,
        };
        verify(pid, &info, &want).map_err(|e| refused(&e))?;
        let adopted = Adopted {
            pid,
            started: info.started,
        };
        probe(&inst.socket, Some(adopted.pid()))
            .await
            .map_err(|e| refused(&format!("it does not serve its socket: {e}")))?;
        tracing::info!(
            principal = %inst.payload.principal,
            pid,
            "adopted a tapestry leader that outlived its daemon"
        );
        st.adopted = Some(adopted);
        st.last_exit = None;
        Ok(())
    }
}

#[cfg(test)]
#[path = "leader_adopt_tests.rs"]
mod tests;
