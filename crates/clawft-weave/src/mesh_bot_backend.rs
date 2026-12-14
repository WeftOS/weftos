//! The bot host's in-process backend: one std thread running the vendored host.
//!
//! The host library (`bot-hostd`) takes requests on a channel, one line each way, and keeps
//! its own lock, journals and ledger under the data directory. This module owns what the
//! daemon adds around it: the host's keys, derived from the node seed so the node key itself
//! never signs for the host; clearing a lock a dead host left behind; and the thread, which
//! reports when it has ended (a panic or a fatal host error) so the feature can say it is
//! down instead of hanging a caller.

use std::io;
use std::path::Path;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use bot_hostd::config::{Config, EventsConfig, LedgerOptions, ModelConfig, TurnConfig, loopback};
use bot_hostd::crash::CrashPoints;
use bot_hostd::host::{Host, Request};
use bot_hostd::server::Sink;
use bot_journal::{HostKey, HostKeys, OwnerKey};
use bot_proto::ids::{AgentId, PrincipalId};
use nix::errno::Errno;
use nix::sys::signal::kill;
use nix::unistd::Pid;
use sha2::{Digest, Sha256};

use crate::mesh_bot_host::Policy;

/// How long the host may take to start.
pub const START_WAIT: Duration = Duration::from_secs(30);

/// How often a stopping host is looked at.
const STOP_POLL: Duration = Duration::from_millis(10);

/// Domain prefix of every key derived for the host.
const KEY_DOMAIN: &[u8] = b"weftos/bot-host/v1/";

/// Why a call did not reach an answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackendError {
    /// The host thread is not running.
    Down,
    /// No answer inside the wait.
    Timeout,
}

/// Where a request line goes and a reply line comes back.
pub trait Backend: Send + Sync {
    /// Sends one request line and waits at most `wait` for the reply line.
    ///
    /// # Errors
    ///
    /// [`BackendError::Down`] when the host is gone, [`BackendError::Timeout`] when it did
    /// not answer in time.
    fn call(&self, line: String, wait: Duration) -> Result<String, BackendError>;

    /// Whether the host thread has ended or was stopped.
    fn is_down(&self) -> bool;

    /// Stops the host and waits at most `bound` for its thread; true when it ended.
    fn stop(&self, bound: Duration) -> bool;
}

/// The host on its own thread.
pub struct ThreadBackend {
    tx: Mutex<Option<Sender<Request>>>,
    handle: Mutex<Option<JoinHandle<()>>>,
}

/// A lock whose holder panicked still holds valid data here (an `Option` swapped whole).
fn held<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl ThreadBackend {
    /// Runs `run` on a new thread with the receiving end of the request channel.
    ///
    /// # Errors
    ///
    /// The thread could not be created.
    pub fn spawn_with<F>(run: F) -> io::Result<Self>
    where
        F: FnOnce(Receiver<Request>) + Send + 'static,
    {
        let (tx, rx) = mpsc::channel();
        let handle = std::thread::Builder::new()
            .name("tapestry-bot-host".to_owned())
            .spawn(move || run(rx))?;
        Ok(Self {
            tx: Mutex::new(Some(tx)),
            handle: Mutex::new(Some(handle)),
        })
    }
}

impl Backend for ThreadBackend {
    fn call(&self, line: String, wait: Duration) -> Result<String, BackendError> {
        let tx = held(&self.tx).clone().ok_or(BackendError::Down)?;
        if self.is_down() {
            return Err(BackendError::Down);
        }
        let (reply, answer) = mpsc::channel();
        let request = Request { line, reply, events: Sink::detached() };
        tx.send(request).map_err(|_| BackendError::Down)?;
        match answer.recv_timeout(wait) {
            Ok(text) => Ok(text),
            Err(RecvTimeoutError::Timeout) => Err(BackendError::Timeout),
            // The host dropped the reply channel without answering: it ended.
            Err(RecvTimeoutError::Disconnected) => Err(BackendError::Down),
        }
    }

    fn is_down(&self) -> bool {
        if held(&self.tx).is_none() {
            return true;
        }
        held(&self.handle).as_ref().is_none_or(JoinHandle::is_finished)
    }

    fn stop(&self, bound: Duration) -> bool {
        // Closing the channel is the host's signal to end.
        drop(held(&self.tx).take());
        let deadline = Instant::now() + bound;
        loop {
            let finished = held(&self.handle).as_ref().is_none_or(JoinHandle::is_finished);
            if finished {
                if let Some(handle) = held(&self.handle).take() {
                    // A panicked host has already been reported by the panic hook.
                    let _ = handle.join();
                }
                return true;
            }
            if Instant::now() >= deadline {
                // Abandon the thread: the process is ending, and the host's lock is
                // reclaimed by the next start.
                drop(held(&self.handle).take());
                return false;
            }
            std::thread::sleep(STOP_POLL);
        }
    }
}

/// One 32-byte secret for `label`, derived from the node seed.
fn derive(label: &str, node_seed: &[u8; 32]) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(KEY_DOMAIN);
    h.update(label.as_bytes());
    h.update([0]);
    h.update(node_seed);
    h.finalize().into()
}

/// The host's two keys, derived from the node seed (never the node key itself): the owner's
/// at-rest key under label `owner`, the signing key under `host`.
#[must_use]
pub fn derive_keys(node_seed: &[u8; 32], node_id: &str) -> HostKeys {
    HostKeys::new(
        OwnerKey::from_bytes(derive("owner", node_seed)),
        HostKey::from_seed(&format!("{node_id}-bot-host-v1"), derive("host", node_seed)),
    )
}

/// Removes a lock file left by a host process that no longer runs.
///
/// The vendored process table cannot look at other processes, so the host itself never
/// reclaims a lock that names one. A holder that is this process, or runs, or cannot be
/// told apart from one that runs, is left alone and the start fails.
///
/// # Errors
///
/// The lock is held, or could not be removed.
pub fn clear_stale_lock(path: &Path) -> Result<(), String> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Ok(());
    };
    let pid = serde_json::from_str::<serde_json::Value>(&text)
        .ok()
        .and_then(|v| v.get("pid").and_then(serde_json::Value::as_i64))
        .and_then(|p| i32::try_from(p).ok());
    // A lock that names no process is the host's to reclaim.
    let Some(pid) = pid else {
        return Ok(());
    };
    // Pid 0 and negative ids address process groups to `kill`: never a holder to look up.
    if pid <= 0 {
        return Err("the bot host lock names an invalid process id; remove it by hand".to_owned());
    }
    if u32::try_from(pid).is_ok_and(|p| p == std::process::id()) {
        return Err("a bot host already runs in this process".to_owned());
    }
    match kill(Pid::from_raw(pid), None) {
        Err(Errno::ESRCH) => {
            std::fs::remove_file(path).map_err(|e| format!("cannot remove the stale host lock: {e}"))
        }
        Ok(()) | Err(Errno::EPERM) => Err(format!("the bot host data directory is held by process {pid}")),
        Err(e) => Err(format!("cannot tell whether process {pid} runs: {e}")),
    }
}

/// The host's configuration for `policy`: the owner is the node, the model the script model.
fn config(policy: &Policy, owner: &str) -> Result<Config, String> {
    let id = |s: &str| AgentId::new(s).map_err(|e| format!("bot id {s:?}: {e}"));
    Ok(Config {
        data_dir: policy.data_dir.clone(),
        key_file: None,
        listen: loopback(0),
        owner: PrincipalId::new(owner).map_err(|e| format!("node id {owner:?}: {e}"))?,
        cos: id(&policy.cos)?,
        bots: policy.bots.iter().map(|b| id(b)).collect::<Result<_, _>>()?,
        turn: TurnConfig::default(),
        events: EventsConfig::default(),
        ledger: LedgerOptions::default(),
        model: ModelConfig::Script,
        roles: None,
    })
}

/// Starts the real host for `policy`; returns the backend and the capability token the host
/// issued to its owner.
///
/// # Errors
///
/// Why the host did not start: a bad id, a held lock, an unreadable journal, or no answer
/// inside [`START_WAIT`].
pub fn start_host(
    policy: &Policy,
    owner: &str,
    node_id: &str,
    node_seed: &[u8; 32],
) -> Result<(ThreadBackend, String), String> {
    let cfg = config(policy, owner)?;
    std::fs::create_dir_all(&cfg.data_dir).map_err(|e| format!("data_dir: {e}"))?;
    clear_stale_lock(&cfg.lock_path())?;
    let token_path = cfg.token_path();
    let keys = derive_keys(node_seed, node_id);
    let (ready_tx, ready) = mpsc::sync_channel::<Result<(), String>>(1);
    let backend = ThreadBackend::spawn_with(move |rx| {
        let host = match Host::start_with_keys(cfg, CrashPoints::disarmed(), rx, keys) {
            Ok(host) => host,
            Err(e) => {
                let _ = ready_tx.send(Err(e.to_string()));
                return;
            }
        };
        let _ = ready_tx.send(Ok(()));
        if let Err(e) = host.run() {
            tracing::error!(error = %e, "the tapestry bot host stopped");
        }
    })
    .map_err(|e| format!("host thread: {e}"))?;
    match ready.recv_timeout(START_WAIT) {
        Ok(Ok(())) => {}
        Ok(Err(e)) => return Err(e),
        Err(_) => {
            backend.stop(Duration::from_millis(100));
            return Err("the host did not start in time".to_owned());
        }
    }
    let token = std::fs::read_to_string(&token_path)
        .map_err(|e| format!("host token: {e}"))?
        .trim()
        .to_owned();
    if token.is_empty() {
        backend.stop(Duration::from_secs(5));
        return Err("the host issued no token".to_owned());
    }
    Ok((backend, token))
}
