//! The `leader` adapter: a Tapestry supervised leader process as a workload
//! (engine-shape option B; the contract is the Tapestry doc
//! `optionb-supervised-leader.md`).
//!
//! The adapter starts `<binary> agent leader --no-exit-on-disconnect` through
//! [`Supervised`], the process supervisor every native workload shares, so it adds
//! no spawn site of its own: argv only, a cleared environment, its own process
//! group, no shell. The argv is fixed. In particular a leader is never started with
//! `--relay-on-demand`, the flag that marks a leader a client auto-spawned and so
//! may reclaim.
//!
//! # Per-principal isolation
//!
//! Each instance (`leader-<principal>`) gets a directory under the adapter's root:
//!
//! ```text
//! <root>/leader-<principal>/          0700, the leader's working directory
//!     home/                           TAPESTRY_HOME (sessions, journal state)
//!     leader.sock                     TAPESTRY_LEADER_SOCKET
//!     client.env                      what a client of this leader must set
//! ```
//!
//! The leader's session list is its home's, so two principals never share one: the
//! adapter refuses a second instance whose home equals or nests with another's.
//!
//! # Clients
//!
//! A client of a supervised leader must run with `TAPESTRY_LEADER_NO_SPAWN=1`:
//! otherwise a client that never connected to the leader (it starts after a crash)
//! spawns its own inside the supervisor's restart delay and the restarts then lose
//! the lock in a storm. [`LeaderRuntime::client_env`] returns the pair of variables
//! (`TAPESTRY_LEADER_SOCKET`, `TAPESTRY_LEADER_NO_SPAWN`) and the adapter writes
//! them to `client.env`, one `KEY=VALUE` per line.
//!
//! # Health
//!
//! Alive and answering means: the process runs and its socket accepts a
//! connection and holds it for a moment (a leader that closes at once is not
//! serving). A start waits up to the spec's `startup_wait` for that, and fails,
//! killing what it started, when the leader exits first or never answers. After
//! a start, a leader whose socket stops answering reports `Degraded`, and the
//! host's health heartbeat restarts it within the usual restart budget.
//!
//! # Stop
//!
//! SIGTERM to the recorded process group, a wait of at least the spec's grace for
//! the leader to write its session-journal entry and exit (it writes it only on a
//! graceful stop), then SIGKILL of that same group. Nothing is ever signalled by
//! name or pattern. The caller's grace can lengthen the wait, never shorten it
//! below the spec's: the host's restart path passes two seconds, far less than a
//! leader needs.

use std::collections::HashMap;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use clawft_types::placement::{AttrValue, Capability, CapabilityId, Provenance};
use tokio::io::AsyncReadExt;
use tokio::net::UnixStream;
use tokio::sync::Mutex;

use super::evidence::RunEvidence;
use super::supervise::{LaunchSpec, ProcLimits, Supervised};
use super::types::{
    Admission, ControlMode, InstanceHandle, InstanceState, InstanceStatus, LeaderPayload,
    RuntimeError, VerifiedWorkload, WorkloadConfig, WorkloadRuntime, WorkloadSource,
};
use crate::workload_governance::NetworkPolicy;
use crate::workload_kind::CAP_LEADER_TAPESTRY;

/// Adapter id (what `LeaderKind::adapters()` names).
pub const LEADER_ID: &str = "leader";

/// The fixed argument list. No caller can add to it.
pub const LEADER_ARGS: [&str; 3] = ["agent", "leader", "--no-exit-on-disconnect"];

/// Longest socket path. A Unix socket address holds 104 bytes on macOS and 108 on
/// Linux, including the terminator.
const MAX_SOCKET_PATH: usize = 100;
/// Longest wait for a connection to the leader socket.
const PROBE_CONNECT: Duration = Duration::from_secs(1);
/// How long a probe holds the connection to see whether the leader drops it.
const PROBE_HOLD: Duration = Duration::from_millis(100);
/// Pause between probes during a start.
const START_POLL: Duration = Duration::from_millis(50);
/// Bytes of a leader's output kept as evidence.
const OUTPUT_LIMIT: usize = 64 * 1024;

/// Where the adapter looks up an environment variable it is asked to forward.
pub type EnvLookup = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

/// What the adapter needs.
#[derive(Clone)]
pub struct LeaderConfig {
    /// Directory the per-principal instance directories are created under.
    pub root: PathBuf,
    /// The binaries this node may run as a leader, by path. A body naming any
    /// other is refused: without this list any caller who may place a leader would
    /// choose what the daemon executes. Compared after symlinks are resolved.
    pub allowed_binaries: Vec<PathBuf>,
    /// `(uid, gid)` to drop to when the host runs as root.
    pub run_as: Option<(u32, u32)>,
    env: EnvLookup,
}

impl LeaderConfig {
    /// A config under `root` that runs only `allowed_binaries`, forwarding
    /// variables from the daemon's own environment.
    pub fn new(
        root: impl Into<PathBuf>,
        allowed_binaries: impl IntoIterator<Item = PathBuf>,
    ) -> Self {
        Self {
            root: root.into(),
            allowed_binaries: allowed_binaries.into_iter().collect(),
            run_as: None,
            env: Arc::new(|n| std::env::var(n).ok()),
        }
    }

    /// Drop to `(uid, gid)` when running as root.
    pub fn with_run_as(mut self, uid: u32, gid: u32) -> Self {
        self.run_as = Some((uid, gid));
        self
    }

    /// Read forwarded variables from `lookup` instead of the process environment.
    pub fn with_env_lookup(mut self, lookup: EnvLookup) -> Self {
        self.env = lookup;
        self
    }
}

/// How an exited leader ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Exit {
    code: Option<i32>,
    signal: Option<i32>,
}

#[derive(Default)]
struct State {
    proc: Option<Supervised>,
    last_exit: Option<Exit>,
}

struct Instance {
    payload: LeaderPayload,
    binary: PathBuf,
    dir: PathBuf,
    home: PathBuf,
    socket: PathBuf,
    state: Mutex<State>,
}

/// The adapter.
pub struct LeaderRuntime {
    cfg: LeaderConfig,
    instances: Mutex<HashMap<String, Arc<Instance>>>,
}

fn instance_id(principal: &str) -> String {
    format!("leader-{principal}")
}

fn refuse(m: impl Into<String>) -> RuntimeError {
    RuntimeError::AdmissionRefused(m.into())
}

fn payload_of(w: &VerifiedWorkload) -> Result<&LeaderPayload, RuntimeError> {
    match &w.source {
        WorkloadSource::Leader(p) => Ok(p),
        _ => Err(refuse(format!(
            "{LEADER_ID} runs only tapestry-leader workloads"
        ))),
    }
}

fn limits() -> ProcLimits {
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

fn private_dir(p: &Path) -> Result<(), RuntimeError> {
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(p)
        .map_err(|e| RuntimeError::Backend(format!("create {}: {e}", p.display())))
}

/// Whether the leader at `socket` accepts a connection and keeps it.
async fn probe(socket: &Path) -> Result<(), String> {
    let mut s = match tokio::time::timeout(PROBE_CONNECT, UnixStream::connect(socket)).await {
        Err(_) => return Err("connect timed out".into()),
        Ok(Err(e)) => return Err(format!("connect: {e}")),
        Ok(Ok(s)) => s,
    };
    let mut b = [0u8; 1];
    match tokio::time::timeout(PROBE_HOLD, s.read(&mut b)).await {
        // Nothing said and still open: serving.
        Err(_) => Ok(()),
        Ok(Ok(0)) => Err("the leader closed the connection".into()),
        Ok(Ok(_)) => Ok(()),
        Ok(Err(e)) => Err(format!("read: {e}")),
    }
}

/// Collect an exit the leader made by itself, if it did. Returns its evidence.
async fn reap(st: &mut State) -> Option<RunEvidence> {
    st.proc.as_mut()?.try_exit()?;
    // Already gone: `terminate` only collects how it ended.
    let ev = st.proc.take()?.terminate(Duration::ZERO).await;
    st.last_exit = Some(Exit {
        code: ev.exit_code,
        signal: ev.signal,
    });
    Some(ev)
}

fn describe(e: Exit) -> String {
    match (e.code, e.signal) {
        (Some(c), _) => format!("exit code {c}"),
        (None, Some(s)) => format!("signal {s}"),
        _ => "an unknown status".into(),
    }
}

impl LeaderRuntime {
    /// The binary must be on the allowlist, exist, be a regular file and be
    /// executable. Returns the resolved path, which is what gets run, so a symlink
    /// swapped afterwards changes nothing.
    fn check_binary(&self, p: &Path) -> Result<PathBuf, RuntimeError> {
        let shown = p.display();
        let real =
            std::fs::canonicalize(p).map_err(|e| refuse(format!("leader binary {shown}: {e}")))?;
        let listed = self
            .cfg
            .allowed_binaries
            .iter()
            .any(|a| std::fs::canonicalize(a).is_ok_and(|a| a == real));
        if !listed {
            return Err(refuse(format!(
                "leader binary {shown} is not on this node's allowlist"
            )));
        }
        let meta =
            std::fs::metadata(&real).map_err(|e| refuse(format!("leader binary {shown}: {e}")))?;
        if !meta.is_file() {
            return Err(refuse(format!(
                "leader binary {shown} is not a regular file"
            )));
        }
        if meta.permissions().mode() & 0o111 == 0 {
            return Err(refuse(format!("leader binary {shown} is not executable")));
        }
        Ok(real)
    }

    /// An adapter under `cfg`.
    pub fn new(cfg: LeaderConfig) -> Self {
        Self {
            cfg,
            instances: Mutex::new(HashMap::new()),
        }
    }

    async fn get(&self, h: &InstanceHandle) -> Result<Arc<Instance>, RuntimeError> {
        self.instances
            .lock()
            .await
            .get(&h.instance_id)
            .cloned()
            .ok_or_else(|| RuntimeError::UnknownInstance(h.instance_id.clone()))
    }

    /// The environment a client of this instance's leader must set: its socket, and
    /// `TAPESTRY_LEADER_NO_SPAWN` so it never starts a leader of its own.
    pub async fn client_env(&self, h: &InstanceHandle) -> Option<Vec<(String, String)>> {
        let inst = self.instances.lock().await.get(&h.instance_id).cloned()?;
        Some(client_env_of(&inst.socket))
    }

    /// Stop every running leader gracefully, each with its own grace, in parallel.
    /// A daemon calls this before it exits: a leader writes its session-journal
    /// entry only on a graceful stop, and dropping the adapter kills it outright.
    pub async fn shutdown(&self) {
        let all: Vec<Arc<Instance>> = self.instances.lock().await.values().cloned().collect();
        let stops: Vec<_> = all
            .into_iter()
            .map(|inst| {
                tokio::spawn(async move {
                    let mut st = inst.state.lock().await;
                    if let Some(p) = st.proc.take() {
                        let ev = p.terminate(inst.payload.grace).await;
                        st.last_exit = Some(Exit {
                            code: ev.exit_code,
                            signal: ev.signal,
                        });
                    }
                })
            })
            .collect();
        for s in stops {
            let _ = s.await;
        }
    }

    fn launch(&self, inst: &Instance) -> Result<LaunchSpec, RuntimeError> {
        let utf8 = |p: &Path| {
            p.to_str()
                .map(str::to_owned)
                .ok_or_else(|| RuntimeError::InvalidConfig("path is not UTF-8".into()))
        };
        let mut env: Vec<(String, String)> = inst
            .payload
            .env_passthrough
            .iter()
            .filter_map(|n| (self.cfg.env)(n).map(|v| (n.clone(), v)))
            .collect();
        // Last, so they win: the kind refuses to forward these names anyway.
        env.push(("TAPESTRY_HOME".into(), utf8(&inst.home)?));
        env.push(("TAPESTRY_LEADER_SOCKET".into(), utf8(&inst.socket)?));
        env.push(("TAPESTRY_PRINCIPAL".into(), inst.payload.principal.clone()));
        Ok(LaunchSpec {
            program: inst.binary.clone(),
            args: LEADER_ARGS.iter().map(|a| (*a).to_owned()).collect(),
            env,
            cwd: inst.dir.clone(),
            limits: limits(),
            output_limit: OUTPUT_LIMIT,
            run_as: self.cfg.run_as,
            groups: Vec::new(),
        })
    }
}

fn client_env_of(socket: &Path) -> Vec<(String, String)> {
    vec![
        (
            "TAPESTRY_LEADER_SOCKET".into(),
            socket.to_string_lossy().into_owned(),
        ),
        ("TAPESTRY_LEADER_NO_SPAWN".into(), "1".into()),
    ]
}

#[async_trait]
impl WorkloadRuntime for LeaderRuntime {
    fn id(&self) -> &str {
        LEADER_ID
    }

    fn provides(&self) -> Vec<Capability> {
        let Ok(id) = CapabilityId::new(CAP_LEADER_TAPESTRY) else {
            return Vec::new();
        };
        vec![
            Capability::new(id, Provenance::Probed)
                .with_attr("os", AttrValue::from(std::env::consts::OS)),
        ]
    }

    async fn admit(&self, w: &VerifiedWorkload) -> Result<Admission, RuntimeError> {
        let p = payload_of(w)?;
        let real = self.check_binary(&p.binary)?;
        Ok(Admission {
            runtime: LEADER_ID.into(),
            arch: std::env::consts::ARCH.into(),
            emulated: false,
            notes: vec![format!("principal {} runs {}", p.principal, real.display())],
        })
    }

    async fn load(
        &self,
        w: &VerifiedWorkload,
        _cfg: &WorkloadConfig,
    ) -> Result<InstanceHandle, RuntimeError> {
        let payload = payload_of(w)?.clone();
        let binary = self.check_binary(&payload.binary)?;
        let iid = instance_id(&payload.principal);
        let dir = self.cfg.root.join(&iid);
        let socket = dir.join("leader.sock");
        if socket.as_os_str().len() > MAX_SOCKET_PATH {
            return Err(refuse(format!(
                "the leader socket path {} is longer than {MAX_SOCKET_PATH} bytes",
                socket.display()
            )));
        }
        let mut map = self.instances.lock().await;
        if map.contains_key(&iid) {
            return Err(RuntimeError::InvalidState(format!(
                "{iid} is already loaded"
            )));
        }
        private_dir(&dir)?;
        let home = payload.home.clone().unwrap_or_else(|| dir.join("home"));
        private_dir(&home)?;
        let home = std::fs::canonicalize(&home)
            .map_err(|e| RuntimeError::Backend(format!("resolve {}: {e}", home.display())))?;
        // One session list per principal: no two homes may be, or contain, one another.
        if let Some(other) = map
            .values()
            .find(|o| o.home.starts_with(&home) || home.starts_with(&o.home))
        {
            return Err(refuse(format!(
                "home {} overlaps the home of leader {}: principals must not share a session list",
                home.display(),
                other.payload.principal
            )));
        }
        let env_file = client_env_of(&socket)
            .into_iter()
            .map(|(k, v)| format!("{k}={v}\n"))
            .collect::<String>();
        std::fs::write(dir.join("client.env"), env_file)
            .map_err(|e| RuntimeError::Backend(format!("write client.env: {e}")))?;
        map.insert(
            iid.clone(),
            Arc::new(Instance {
                payload,
                binary,
                dir,
                home,
                socket,
                state: Mutex::new(State::default()),
            }),
        );
        Ok(InstanceHandle {
            runtime: LEADER_ID.into(),
            instance_id: iid,
            workload_id: w.id.clone(),
            store_installed: false,
        })
    }

    /// Spawn the leader and wait, up to the spec's startup wait, for its socket to
    /// answer. A leader that exits first, or never answers, is cleaned up and the
    /// start fails.
    async fn start(&self, h: &InstanceHandle) -> Result<(), RuntimeError> {
        let inst = self.get(h).await?;
        let mut st = inst.state.lock().await;
        reap(&mut st).await;
        if st.proc.is_some() {
            return Err(RuntimeError::InvalidState("already running".into()));
        }
        // The binary may have changed since load: the same checks, every start.
        self.check_binary(&inst.binary)?;
        st.proc = Some(Supervised::spawn(self.launch(&inst)?)?);
        st.last_exit = None;
        let wait = inst.payload.startup_wait;
        let deadline = Instant::now() + wait;
        loop {
            reap(&mut st).await;
            if st.proc.is_none() {
                let how = st.last_exit.map_or_else(|| "unknown".into(), describe);
                return Err(RuntimeError::Backend(format!(
                    "the leader exited during startup ({how})"
                )));
            }
            if probe(&inst.socket).await.is_ok() {
                return Ok(());
            }
            if Instant::now() >= deadline {
                break;
            }
            tokio::time::sleep(START_POLL).await;
        }
        if let Some(p) = st.proc.take() {
            let ev = p.terminate(inst.payload.grace).await;
            st.last_exit = Some(Exit {
                code: ev.exit_code,
                signal: ev.signal,
            });
        }
        Err(RuntimeError::Backend(format!(
            "the leader socket did not answer within {}s",
            wait.as_secs()
        )))
    }

    async fn stop(&self, h: &InstanceHandle, grace: Duration) -> Result<RunEvidence, RuntimeError> {
        let inst = self.get(h).await?;
        let mut st = inst.state.lock().await;
        let mut ev = match reap(&mut st).await {
            Some(ev) => ev,
            None => match st.proc.take() {
                Some(p) => {
                    let ev = p.terminate(grace.max(inst.payload.grace)).await;
                    st.last_exit = Some(Exit {
                        code: ev.exit_code,
                        signal: ev.signal,
                    });
                    ev
                }
                None => RunEvidence::default(),
            },
        };
        ev.runtime = LEADER_ID.into();
        ev.instance_id = h.instance_id.clone();
        Ok(ev)
    }

    /// Forget the instance. Its directory, and so its sessions, stay on disk.
    async fn unload(&self, h: InstanceHandle) -> Result<(), RuntimeError> {
        let inst = self.get(&h).await?;
        let mut st = inst.state.lock().await;
        reap(&mut st).await;
        if st.proc.is_some() {
            return Err(RuntimeError::InvalidState(
                "stop the leader before unloading".into(),
            ));
        }
        drop(st);
        self.instances.lock().await.remove(&h.instance_id);
        Ok(())
    }

    async fn status(&self, h: &InstanceHandle) -> InstanceStatus {
        let Ok(inst) = self.get(h).await else {
            return InstanceStatus::of(InstanceState::Unknown);
        };
        // A start or a stop holds the lock for as long as it waits; say so rather
        // than queue behind it.
        let Ok(mut st) = inst.state.try_lock() else {
            return InstanceStatus {
                state: InstanceState::Running,
                exit_code: None,
                detail: Some("starting or stopping".into()),
            };
        };
        reap(&mut st).await;
        let Some(pid) = st.proc.as_ref().map(|p| p.pid()) else {
            return match st.last_exit {
                None => InstanceStatus::of(InstanceState::Loaded),
                Some(e) => InstanceStatus {
                    state: InstanceState::Exited,
                    exit_code: e.code,
                    detail: Some(describe(e)),
                },
            };
        };
        let pid = pid.map_or_else(|| "?".into(), |p| p.to_string());
        let socket = inst.socket.display();
        match probe(&inst.socket).await {
            Ok(()) => InstanceStatus {
                state: InstanceState::Running,
                exit_code: None,
                detail: Some(format!("pid {pid}, socket {socket}")),
            },
            Err(why) => InstanceStatus {
                state: InstanceState::Degraded,
                exit_code: None,
                detail: Some(format!("pid {pid}, socket {socket} not answering: {why}")),
            },
        }
    }

    fn control_mode(&self) -> ControlMode {
        ControlMode::Managed
    }

    /// A leader reaches its model gateway.
    fn network_exposure(&self) -> NetworkPolicy {
        NetworkPolicy::Egress
    }

    async fn console(
        &self,
        _h: &InstanceHandle,
        _command: &str,
    ) -> Result<RunEvidence, RuntimeError> {
        Err(RuntimeError::Unsupported(
            "a leader has no console cycle".into(),
        ))
    }
}
