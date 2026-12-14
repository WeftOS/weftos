//! Single-host lock (GW-10): the four acquisition outcomes and the stale lock after kill -9.
//! Node N17.
//!
//! A lock file names the host process by its id, start time and command line, so a reused
//! process id is never mistaken for the old host. Acquisition ends in one of four ways:
//! created; reclaimed from a dead process; reclaimed from a foreign process; taken over from a
//! live host, which is terminated and waited for (3 s, polling every 100 ms, up to 5
//! attempts). Only a process whose command line is the host entry is ever terminated. If
//! the termination fails, the new host does not start and the error says why.
//!
//! v1: the lock is a **local guard only**. It holds no fencing token and grants no lease, so
//! it never authorizes agent writes; pool-wide ownership is the fenced lease (GW-15).

use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

/// How a process is identified (GW-10): its id plus its start time and command line.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ProcessIdentity {
    /// The process id.
    pub pid: u32,
    /// The process start time as the system reports it.
    pub start_time: String,
    /// The full command line.
    pub command: String,
}

/// What looking up one process found. "Could not tell" is its own answer: the lock treats it
/// as alive, never as dead, so a failing `ps` can not make a live host's lock reclaimable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Probe {
    /// The process runs.
    Running(ProcessIdentity),
    /// The system says no such process runs.
    Gone,
    /// The lookup failed or its answer could not be read; the reason is for the error text.
    Unknown(String),
}

/// The view of running processes the lock needs. [`SystemProcesses`] is the real one.
pub trait ProcessTable {
    /// The identity of the running process `pid`, or `None` when no such process runs.
    fn identity(&mut self, pid: u32) -> Option<ProcessIdentity>;

    /// Looks up `pid`, telling "gone" from "could not tell". The default trusts
    /// [`ProcessTable::identity`] (a table that cannot fail); the real table overrides it.
    fn probe(&mut self, pid: u32) -> Probe {
        match self.identity(pid) {
            Some(identity) => Probe::Running(identity),
            None => Probe::Gone,
        }
    }

    /// Asks process `pid` to terminate.
    ///
    /// # Errors
    ///
    /// The system refused or the request could not be sent.
    fn terminate(&mut self, pid: u32) -> io::Result<()>;
}

/// The process table of an embedding daemon: it does not run `ps` or `kill`, so it can neither
/// tell whether a lock holder runs nor terminate one. A lock that names a process is therefore
/// never reclaimed through it ([`Probe::Unknown`]); the daemon that embeds the host clears a
/// stale lock itself, by its own liveness check, before it starts the host.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemProcesses;

impl ProcessTable for SystemProcesses {
    fn identity(&mut self, _pid: u32) -> Option<ProcessIdentity> {
        None
    }

    fn probe(&mut self, _pid: u32) -> Probe {
        Probe::Unknown("this build does not inspect other processes".to_owned())
    }

    fn terminate(&mut self, _pid: u32) -> io::Result<()> {
        Err(io::Error::new(
            ErrorKind::Unsupported,
            "this build does not terminate other processes",
        ))
    }
}

/// Takeover limits (GW-10 limits table: 3 s wait, 100 ms polls, 5 attempts; tunable).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Takeover {
    /// How long to wait for a terminated host to exit, per attempt.
    pub wait: Duration,
    /// How often to look while waiting.
    pub poll: Duration,
    /// Termination attempts before giving up.
    pub attempts: u32,
    /// The host entry: a live holder is terminated only if its command line contains it.
    pub host_entry: String,
}

impl Default for Takeover {
    fn default() -> Self {
        Self {
            wait: Duration::from_secs(3),
            poll: Duration::from_millis(100),
            attempts: 5,
            host_entry: "bot-hostd".to_owned(),
        }
    }
}

impl Takeover {
    /// Polls per attempt: `wait / poll`, at least one.
    fn polls(&self) -> u128 {
        let poll = self.poll.as_millis().max(1);
        (self.wait.as_millis() / poll).max(1)
    }
}

/// How the lock was acquired (GW-10).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Acquired {
    /// No lock existed.
    Created,
    /// The recorded holder no longer runs.
    ReclaimedDead {
        /// The recorded holder.
        previous: ProcessIdentity,
    },
    /// The lock file names no process (it is empty or unreadable): reclaimed as from a dead
    /// process, and nobody is terminated.
    ReclaimedUnreadable,
    /// The recorded process id runs, but it is another process (another start time, or a
    /// command line that is not the host entry). It is never terminated.
    ReclaimedForeign {
        /// The recorded holder.
        previous: ProcessIdentity,
    },
    /// A live host was terminated and the lock taken over.
    TakenOver {
        /// The host that was terminated.
        previous: ProcessIdentity,
        /// Termination attempts used.
        attempts: u32,
    },
}

/// Why the lock could not be acquired.
#[derive(Debug, thiserror::Error)]
pub enum LockError {
    /// The live host could not be terminated; the new host must not start.
    #[error("cannot take over from host pid {}: {reason}", holder.pid)]
    TakeoverFailed {
        /// The host still holding the lock.
        holder: ProcessIdentity,
        /// Why.
        reason: String,
    },
    /// The lock names a process and the system could not say whether it runs. The lock is not
    /// reclaimed: a live host may hold it.
    #[error("cannot tell whether host pid {pid} still runs: {reason}")]
    HolderUnknown {
        /// The recorded holder's process id.
        pid: u32,
        /// Why the lookup failed.
        reason: String,
    },
    /// Other hosts kept replacing the lock file while this one tried to take it.
    #[error("the lock file kept changing under contention")]
    Contended,
    /// The lock file could not be read or written.
    #[error("lock file i/o: {0}")]
    Io(#[from] io::Error),
    /// The identity could not be encoded.
    #[error("lock file encoding: {0}")]
    Encode(#[from] serde_json::Error),
}

/// Rounds of create-or-reclaim before giving up as contended.
const CONTENTION_ROUNDS: u32 = 3;

/// The held single-host lock. Dropping it releases it on a best-effort basis; prefer
/// [`HostLock::release`], which reports failures.
#[derive(Debug)]
pub struct HostLock {
    path: PathBuf,
    me: ProcessIdentity,
    released: bool,
}

impl HostLock {
    /// Acquires the lock at `path` for `me` (GW-10). `sleep` waits between polls during a
    /// takeover; tests pass a no-op.
    ///
    /// # Errors
    ///
    /// [`LockError::TakeoverFailed`] when a live host cannot be terminated (the caller must
    /// not start), [`LockError::Contended`] when other hosts keep replacing the file, or an
    /// I/O failure.
    pub fn acquire(
        path: &Path,
        me: ProcessIdentity,
        table: &mut impl ProcessTable,
        takeover: &Takeover,
        mut sleep: impl FnMut(Duration),
    ) -> Result<(Self, Acquired), LockError> {
        // A reclaim removes the stale file and goes back to the exclusive create, so of two
        // hosts reclaiming at once only the one whose create wins holds the lock.
        let mut reclaimed = None;
        for _ in 0..CONTENTION_ROUNDS {
            if create_new(path, &me)? {
                let how = reclaimed.unwrap_or(Acquired::Created);
                return Ok((Self::held(path, me), how));
            }
            let seen = read_holder(path)?;
            let how = match &seen {
                Holder::Gone => continue,
                Holder::Unreadable => Acquired::ReclaimedUnreadable,
                Holder::Named(previous) => classify(previous.clone(), table, takeover, &mut sleep)?,
            };
            remove_if_still(path, &seen)?;
            reclaimed = Some(how);
        }
        Err(LockError::Contended)
    }

    fn held(path: &Path, me: ProcessIdentity) -> Self {
        Self {
            path: path.to_owned(),
            me,
            released: false,
        }
    }

    /// The process holding the lock: this host.
    #[must_use]
    pub fn identity(&self) -> &ProcessIdentity {
        &self.me
    }

    /// The lock file.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Releases the lock: removes the file, but only while it still names this host.
    ///
    /// # Errors
    ///
    /// The file could not be read or removed.
    pub fn release(mut self) -> Result<(), LockError> {
        self.released = true;
        remove_if_mine(&self.path, &self.me)
    }
}

impl Drop for HostLock {
    fn drop(&mut self) {
        if !self.released {
            // Best effort: a failure here leaves a stale lock, which the next host reclaims.
            let _ignored = remove_if_mine(&self.path, &self.me);
        }
    }
}

/// What the lock file says.
#[derive(Debug, PartialEq, Eq)]
enum Holder {
    /// The file is gone (removed between our create attempt and this read).
    Gone,
    /// The file names no process.
    Unreadable,
    /// The file names a process.
    Named(ProcessIdentity),
}

fn read_holder(path: &Path) -> Result<Holder, LockError> {
    match fs::read(path) {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes).map_or(Holder::Unreadable, Holder::Named)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(Holder::Gone),
        Err(e) => Err(e.into()),
    }
}

/// Decides how to reclaim from the recorded holder, terminating it only when it is a live
/// host entry with the recorded start time.
fn classify(
    previous: ProcessIdentity,
    table: &mut impl ProcessTable,
    takeover: &Takeover,
    sleep: &mut impl FnMut(Duration),
) -> Result<Acquired, LockError> {
    let live = match table.probe(previous.pid) {
        Probe::Running(live) => live,
        Probe::Gone => return Ok(Acquired::ReclaimedDead { previous }),
        Probe::Unknown(reason) => {
            return Err(LockError::HolderUnknown {
                pid: previous.pid,
                reason,
            });
        }
    };
    let same_process = live.start_time == previous.start_time;
    let is_host = live.command.contains(&takeover.host_entry);
    if !(same_process && is_host) {
        return Ok(Acquired::ReclaimedForeign { previous });
    }
    let attempts = terminate_and_wait(&previous, table, takeover, sleep)?;
    Ok(Acquired::TakenOver { previous, attempts })
}

/// Terminates the live host and waits for it to exit; returns the attempts used.
fn terminate_and_wait(
    holder: &ProcessIdentity,
    table: &mut impl ProcessTable,
    takeover: &Takeover,
    sleep: &mut impl FnMut(Duration),
) -> Result<u32, LockError> {
    for attempt in 1..=takeover.attempts {
        table
            .terminate(holder.pid)
            .map_err(|e| LockError::TakeoverFailed {
                holder: holder.clone(),
                reason: format!("termination refused: {e}"),
            })?;
        for _ in 0..takeover.polls() {
            sleep(takeover.poll);
            let still_there = match table.probe(holder.pid) {
                Probe::Running(p) => p.start_time == holder.start_time,
                Probe::Gone => false,
                // Not knowing is not a death: keep waiting, and fail the takeover if it lasts.
                Probe::Unknown(_) => true,
            };
            if !still_there {
                return Ok(attempt);
            }
        }
    }
    Err(LockError::TakeoverFailed {
        holder: holder.clone(),
        reason: format!(
            "still running after {} attempts of {:?}",
            takeover.attempts, takeover.wait
        ),
    })
}

/// Creates the lock file only if none exists; `false` when one does.
///
/// The identity is written and synced to a sibling first and then hard-linked into place,
/// so the lock file never exists without its full contents (an empty file would read as
/// unreadable and be reclaimed while its creator still runs).
fn create_new(path: &Path, me: &ProcessIdentity) -> Result<bool, LockError> {
    let tmp = path.with_extension(format!("tmp-{}", me.pid));
    let mut file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(&tmp)?;
    write_identity(&mut file, me)?;
    drop(file);
    let linked = fs::hard_link(&tmp, path);
    // Best effort: a leftover sibling is overwritten by this host's next attempt.
    let _ignored = fs::remove_file(&tmp);
    match linked {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == ErrorKind::AlreadyExists => Ok(false),
        Err(e) => Err(e.into()),
    }
}

/// Removes the lock file while it still says what the reclaim decision was based on.
fn remove_if_still(path: &Path, seen: &Holder) -> Result<(), LockError> {
    if &read_holder(path)? != seen {
        return Ok(());
    }
    match fs::remove_file(path) {
        Err(e) if e.kind() != ErrorKind::NotFound => Err(e.into()),
        _ => Ok(()),
    }
}

fn write_identity(file: &mut File, me: &ProcessIdentity) -> Result<(), LockError> {
    file.write_all(&serde_json::to_vec(me)?)?;
    file.sync_all()?;
    Ok(())
}

fn remove_if_mine(path: &Path, me: &ProcessIdentity) -> Result<(), LockError> {
    match read_holder(path)? {
        Holder::Named(holder) if &holder == me => match fs::remove_file(path) {
            Err(e) if e.kind() != ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        },
        _ => Ok(()),
    }
}
