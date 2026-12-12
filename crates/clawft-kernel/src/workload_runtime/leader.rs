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
//! adapter refuses a second instance whose home equals or nests with another's. A
//! placed order cannot move a home at all; only the operator's file can
//! ([`LeaderConfig::with_home`]), and even then not into the runtime directory or
//! under another principal's directory ([`leader_fs::check_home`]).
//!
//! # What may run
//!
//! The binary must be on the operator's allowlist, and it and every directory
//! above it must be owned by root or the daemon's user and not writable by anyone
//! else ([`leader_fs::check_trusted`]): the check and the exec are separate steps,
//! so a file others can replace is refused. Only variable names the operator
//! listed ([`LeaderConfig::with_env_allow`]) are forwarded. `run_as` is refused:
//! the instance directories are created by the daemon and not handed over, so a
//! leader dropped to another user could neither write its home nor bind its socket.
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
//! connection from that process (the listener's pid is the spawned pid) and
//! holds it for a moment (a leader that closes at once is not serving). A start
//! waits up to the spec's `startup_wait` for that, and fails, killing what it
//! started, when the leader exits first or never answers. A start refuses when
//! something already answers on the socket (a leader that outlived its daemon):
//! it is named, never adopted and never signalled. A socket file nobody listens
//! on is removed. After a start, a leader whose socket stops answering reports
//! `Degraded`, and the host's health heartbeat restarts it within the usual
//! restart budget.
//!
//! # Stop
//!
//! SIGTERM to the recorded process group, a wait of at least the spec's grace for
//! the leader to write its session-journal entry and exit (it writes it only on a
//! graceful stop), then SIGKILL of that same group. Nothing is ever signalled by
//! name or pattern. The caller's grace can lengthen the wait, never shorten it
//! below the spec's: the host's restart path passes two seconds, far less than a
//! leader needs. [`LeaderRuntime::shutdown`] stops every leader and then refuses
//! further starts, so the host's health restart cannot bring one back while the
//! daemon is exiting.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use clawft_types::placement::{AttrValue, Capability, CapabilityId, Provenance};
use tokio::sync::Mutex;

use super::evidence::RunEvidence;
use super::leader_config::LeaderConfig;
use super::leader_fs::write_private_file;
use super::leader_probe::probe;
use super::leader_proc::{Exit, State, client_env_of, describe, free_socket, limits, reap};
use super::supervise::{LaunchSpec, Supervised};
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
/// Pause between probes during a start.
const START_POLL: Duration = Duration::from_millis(50);
/// Bytes of a leader's output kept as evidence.
const OUTPUT_LIMIT: usize = 64 * 1024;

pub(super) struct Instance {
    payload: LeaderPayload,
    binary: PathBuf,
    dir: PathBuf,
    home: PathBuf,
    socket: PathBuf,
    state: Mutex<State>,
}

/// The adapter.
pub struct LeaderRuntime {
    pub(super) cfg: LeaderConfig,
    instances: Mutex<HashMap<String, Arc<Instance>>>,
    /// Set by [`Self::shutdown`]: nothing starts or loads afterwards.
    closed: AtomicBool,
}

fn instance_id(principal: &str) -> String {
    format!("leader-{principal}")
}

pub(super) fn refuse(m: impl Into<String>) -> RuntimeError {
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

impl LeaderRuntime {
    /// An adapter under `cfg`.
    pub fn new(cfg: LeaderConfig) -> Self {
        Self {
            cfg,
            instances: Mutex::new(HashMap::new()),
            closed: AtomicBool::new(false),
        }
    }

    fn ensure_open(&self) -> Result<(), RuntimeError> {
        if self.closed.load(Ordering::SeqCst) {
            return Err(RuntimeError::InvalidState(
                "the leader adapter is shut down".into(),
            ));
        }
        Ok(())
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
    ///
    /// The adapter then refuses every start and load, so the host's health restart
    /// cannot bring a leader back while the daemon exits.
    pub async fn shutdown(&self) {
        self.closed.store(true, Ordering::SeqCst);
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
            .filter(|n| self.cfg.env_allow.contains(n))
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
        self.check_payload(p)?;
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
        self.ensure_open()?;
        let payload = payload_of(w)?.clone();
        self.check_payload(&payload)?;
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
        let home = self.resolve_home(&payload.principal, &dir)?;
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
        write_private_file(&dir.join("client.env"), &env_file)?;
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
        self.ensure_open()?;
        let inst = self.get(h).await?;
        let mut st = inst.state.lock().await;
        reap(&mut st).await;
        if st.proc.is_some() {
            return Err(RuntimeError::InvalidState("already running".into()));
        }
        // The binary may have changed since load: the same checks, every start.
        self.check_binary(&inst.binary)?;
        free_socket(&inst.socket).await?;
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
            let pid = st.proc.as_ref().and_then(Supervised::pid);
            if probe(&inst.socket, pid).await.is_ok() {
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
        let Some(pid) = st.proc.as_ref().map(Supervised::pid) else {
            return match st.last_exit {
                None => InstanceStatus::of(InstanceState::Loaded),
                Some(e) => InstanceStatus {
                    state: InstanceState::Exited,
                    exit_code: e.code,
                    detail: Some(describe(e)),
                },
            };
        };
        let shown = pid.map_or_else(|| "?".into(), |p| p.to_string());
        let socket = inst.socket.display();
        match probe(&inst.socket, pid).await {
            Ok(()) => InstanceStatus {
                state: InstanceState::Running,
                exit_code: None,
                detail: Some(format!("pid {shown}, socket {socket}")),
            },
            Err(why) => InstanceStatus {
                state: InstanceState::Degraded,
                exit_code: None,
                detail: Some(format!("pid {shown}, socket {socket} not answering: {why}")),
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
