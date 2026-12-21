//! This node's bot host (mesh bots Phase A): starts, stops and lists the
//! bots that live here.
//!
//! A start order ("start definition D as bot U with grants G") arrives from
//! the local `mesh.bot.start` RPC (Admin) or from a controller on the signed
//! `workload.ctl` wire (node-admin method, controller key and pinned tier
//! checked by the host). Then, in order:
//!
//! 1. the order is validated and the bot's durable key loaded or created;
//! 2. its grants are installed in the grant registry, chained, with the
//!    controller as grantor (never-class capabilities are refused here);
//! 3. an `agent` workload is built ([`prepare_agent`]) and run through a
//!    [`WorkloadHost`] whose only permit is the bot host's: the workload gate
//!    and the chain see every transition;
//! 4. the `agent` adapter's launcher spawns a supervised native agent whose
//!    gate is the bot's grants in front of the gate it would otherwise get;
//! 5. the directory records the bot.
//!
//! See `docs/grok-build-fork/phase-a-design.md`.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use async_trait::async_trait;
use chrono::Utc;
use clawft_kernel::mesh_bot::{
    ApproversFile, BotDirectory, BotGrantGate, BotJournal, BotKeyStore, GrantRegistry, bots_dir,
    load_approvers,
};
use clawft_kernel::workload_governance::{
    BOT_HOST_PRINCIPAL, NodeTrustTier, WorkloadGate, agent_host_permit,
};
use clawft_kernel::workload_kind::prepare_agent;
use clawft_kernel::workload_runtime::{
    AgentLauncher, AgentRuntime, AgentSpec, HostContract, InstanceHandle, RunMode, RuntimeError,
    WorkloadConfig, WorkloadHost,
};
use clawft_kernel::{GateBackend, ProcessState, ProcessTable, SpawnRequest};
use clawft_types::mesh_bot::{ApproverSet, BotRecord, BotStartOrder, BotState, BotUri, Grantor};
use serde_json::json;
use tokio::sync::Mutex;

use crate::rpc_ext::KernelRef;

/// Chain kind of a bot start.
pub const EVENT_BOT_START: &str = "mesh_bot.start";
/// Chain kind of a bot stop.
pub const EVENT_BOT_STOP: &str = "mesh_bot.stop";
/// Grace for a stop.
const STOP_GRACE: Duration = Duration::from_secs(5);

static HOST: OnceLock<Arc<BotHost>> = OnceLock::new();

/// The running bot host, once [`init`] ran.
pub fn global() -> Option<Arc<BotHost>> {
    HOST.get().cloned()
}

/// Spawns bots as supervised native agents with their grants in front of the
/// agent gate.
struct DaemonLauncher {
    kernel: KernelRef,
    processes: Arc<ProcessTable>,
    grants: Arc<GrantRegistry>,
    journal: Arc<dyn BotJournal>,
}

#[async_trait]
impl AgentLauncher for DaemonLauncher {
    async fn spawn(&self, spec: &AgentSpec) -> Result<u64, RuntimeError> {
        let k = self.kernel.read().await;
        let request = SpawnRequest {
            agent_id: spec.bot_uri.clone(),
            capabilities: None,
            parent_pid: None,
            env: HashMap::from([
                ("WEFTOS_BOT_URI".to_string(), spec.bot_uri.clone()),
                ("WEFTOS_BOT_KEY_ID".to_string(), spec.bot_key_id.clone()),
                ("WEFTOS_BOT_DEFINITION".to_string(), spec.definition.clone()),
            ]),
            backend: None,
        };
        let (key_id, uri, grants, journal) = (
            spec.bot_key_id.clone(),
            spec.bot_uri.clone(),
            self.grants.clone(),
            self.journal.clone(),
        );
        let result = crate::native_agent_spawn::spawn_native(&k, request, move |inner| {
            Some(
                Arc::new(BotGrantGate::new(&key_id, &uri, grants, inner, journal))
                    as Arc<dyn GateBackend>,
            )
        })
        .map_err(|e| RuntimeError::Backend(format!("spawn: {e}")))?;
        k.event_log().info(
            "mesh_bot",
            format!("started {} as PID {}", spec.bot_uri, result.pid),
        );
        Ok(result.pid)
    }

    async fn stop(&self, pid: u64, _grace: Duration) -> Result<(), RuntimeError> {
        let k = self.kernel.read().await;
        k.supervisor()
            .stop(pid, true)
            .map_err(|e| RuntimeError::Backend(format!("stop: {e}")))
    }

    fn alive(&self, pid: u64) -> bool {
        self.processes
            .get(pid)
            .is_some_and(|e| !matches!(e.state, ProcessState::Exited(_)))
    }
}

/// This node's bots.
pub struct BotHost {
    node_id: String,
    keys: BotKeyStore,
    grants: Arc<GrantRegistry>,
    directory: BotDirectory,
    host: WorkloadHost,
    runtime: Arc<AgentRuntime>,
    launcher: Arc<dyn AgentLauncher>,
    handles: Mutex<HashMap<String, InstanceHandle>>,
    journal: Arc<dyn BotJournal>,
}

/// Build the bot host for this daemon (idempotent; the first call wins).
pub async fn init(
    kernel: &KernelRef,
    runtime_dir: &Path,
    node_id: &str,
) -> Result<Arc<BotHost>, String> {
    if let Some(h) = global() {
        return Ok(h);
    }
    let (processes, chain) = {
        let k = kernel.read().await;
        (k.process_table().clone(), k.chain_manager().cloned())
    };
    let journal = journal_for(chain.as_ref())?;
    let approvers = match load_approvers(runtime_dir) {
        ApproversFile::Set(s) => s,
        ApproversFile::Legacy { set, path } => {
            clawft_kernel::mesh_bot::warn_legacy_location_once(&path);
            set
        }
        ApproversFile::Absent => Arc::new(ApproverSet::default()),
        ApproversFile::Unusable(e) => {
            tracing::warn!(error = %e, "approver keys unusable: no owner grants or GOs verify (fail closed)");
            Arc::new(ApproverSet::default())
        }
    };
    let dir = bots_dir(runtime_dir);
    let grants =
        Arc::new(GrantRegistry::open(&dir, approvers, journal.clone()).map_err(|e| e.to_string())?);
    let launcher: Arc<dyn AgentLauncher> = Arc::new(DaemonLauncher {
        kernel: kernel.clone(),
        processes,
        grants: grants.clone(),
        journal: journal.clone(),
    });
    let host = BotHost::build(node_id, &dir, grants, launcher, journal, chain)?;
    let host = Arc::new(host);
    let _ = HOST.set(host.clone());
    Ok(global().unwrap_or(host))
}

/// The journal every start, stop, grant and gate verdict is recorded on.
/// A daemon without a chain gets no bot host: bot authority changes must
/// never go unrecorded.
fn journal_for(
    chain: Option<&Arc<clawft_kernel::ChainManager>>,
) -> Result<Arc<dyn BotJournal>, String> {
    match chain {
        Some(cm) => Ok(cm.clone() as Arc<dyn BotJournal>),
        None => Err(
            "mesh bots need the chain (exochain) so every start, stop and grant is recorded; \
                     the bot host is not started"
                .into(),
        ),
    }
}

const WHY: &str =
    "bot start orders have no package; a bot is revoked by stopping it and revoking its grants";

fn cfg(node_id: &str) -> WorkloadConfig {
    WorkloadConfig {
        mode: RunMode::Listener,
        args: Vec::new(),
        host: HostContract::default_feed(),
        node_id: node_id.into(),
    }
}

impl BotHost {
    /// A host over explicit parts (tests use a fake launcher).
    pub fn build(
        node_id: &str,
        dir: &Path,
        grants: Arc<GrantRegistry>,
        launcher: Arc<dyn AgentLauncher>,
        journal: Arc<dyn BotJournal>,
        chain: Option<Arc<clawft_kernel::ChainManager>>,
    ) -> Result<Self, String> {
        let mut gate = WorkloadGate::exempt(0.95, false, WHY).with_permit(agent_host_permit())?;
        if let Some(cm) = &chain {
            gate = gate.with_chain(cm.clone());
        }
        let runtime = Arc::new(AgentRuntime::new(launcher.clone()));
        let mut host = WorkloadHost::new(
            runtime.clone(),
            Arc::new(gate),
            BOT_HOST_PRINCIPAL,
            NodeTrustTier::Pinned,
        );
        if let Some(cm) = chain {
            host = host.with_chain(cm);
        }
        Ok(Self {
            node_id: node_id.to_string(),
            keys: BotKeyStore::open(dir).map_err(|e| e.to_string())?,
            grants,
            directory: BotDirectory::open(dir)?,
            host,
            runtime,
            launcher,
            handles: Mutex::new(HashMap::new()),
            journal,
        })
    }

    /// This node's id.
    pub fn node_id(&self) -> &str {
        &self.node_id
    }

    /// Start a bot here for `controller` (a node id; this node for a local
    /// call).
    pub async fn start(
        &self,
        order: &BotStartOrder,
        controller: &str,
    ) -> Result<BotRecord, String> {
        order.validate()?;
        let mut handles = self.handles.lock().await;
        if let Some(h) = handles.get(order.uri.as_str())
            && let Some(pid) = self.runtime.pid(h).await
            && self.launcher.alive(pid)
        {
            return Err(format!("{} is already running here (pid {pid})", order.uri));
        }
        let id = self
            .keys
            .load_or_create(&order.uri)
            .map_err(|e| e.to_string())?;
        let now = Utc::now();
        let w = prepare_agent(
            order.uri.as_str(),
            &id.key_id,
            &order.definition,
            order.definition_version.as_deref(),
            order.engine.as_str(),
            controller,
        );
        // A previous handle for this bot (dead process) is unloaded first.
        if let Some(old) = handles.remove(order.uri.as_str()) {
            let _ = self.host.unload(old).await;
        }
        // Gate and admit before any grant is written, so a refused order
        // leaves nothing behind.
        let h = self
            .host
            .load(&w, &cfg(&self.node_id))
            .await
            .map_err(|e| e.to_string())?;
        let grantor = Grantor::Controller {
            node_id: controller.to_string(),
        };
        // The order's grant set replaces any controller set from an earlier
        // start; a failed start leaves no controller grant behind.
        if let Err(e) = self.grants.clear_controller_grants(&id.key_id) {
            let _ = self.host.unload(h).await;
            return Err(format!("clearing earlier grants: {e}"));
        }
        for g in &order.grants {
            if let Err(e) = self.grants.grant(&grantor, &id.key_id, g, None, now) {
                let _ = self.grants.clear_controller_grants(&id.key_id);
                let _ = self.host.unload(h).await;
                return Err(format!("grant {}: {e}", g.capability));
            }
        }
        if let Err(e) = self.host.start(&h).await {
            let _ = self.grants.clear_controller_grants(&id.key_id);
            let _ = self.host.unload(h).await;
            self.journal.record(EVENT_BOT_START, json!({ "bot": order.uri, "controller": controller, "ok": false, "error": e.to_string() }));
            return Err(e.to_string());
        }
        let pid = self.runtime.pid(&h).await;
        let rec = BotRecord {
            uri: order.uri.clone(),
            key_id: id.key_id.clone(),
            pubkey: id.pubkey.clone(),
            node_id: self.node_id.clone(),
            definition: order.definition.clone(),
            definition_version: order.definition_version.clone(),
            engine: order.engine,
            state: BotState::Running,
            reason: None,
            pid,
            instance_id: Some(h.instance_id.clone()),
            last_heartbeat: now,
            current_task: None,
            grants: self.grants.list(&id.key_id, now),
            started_at: now,
        };
        handles.insert(order.uri.to_string(), h);
        self.directory.upsert(rec.clone())?;
        self.journal.record(
            EVENT_BOT_START,
            json!({ "bot": order.uri, "key_id": id.key_id, "definition": order.definition, "controller": controller,
                    "pid": pid, "grants": self.grants.digest(&id.key_id, now), "ok": true }),
        );
        Ok(rec)
    }

    /// Stop a bot here.
    pub async fn stop(&self, uri: &BotUri, by: &str) -> Result<BotRecord, String> {
        let mut handles = self.handles.lock().await;
        let h = handles
            .remove(uri.as_str())
            .ok_or_else(|| format!("{uri} is not running on this node"))?;
        let stopped = self.host.stop(&h, STOP_GRACE).await;
        let _ = self.host.unload(h).await;
        // A stopped bot holds no controller grant; the next start order sets them.
        if let Some(rec) = self.directory.lookup(uri) {
            let _ = self.grants.clear_controller_grants(&rec.key_id);
        }
        let now = Utc::now();
        let reason = format!("stopped by {by}");
        self.directory
            .set_state(uri, BotState::Dead, Some(reason), now)?;
        self.journal.record(
            EVENT_BOT_STOP,
            json!({ "bot": uri, "by": by, "ok": stopped.is_ok() }),
        );
        stopped.map_err(|e| e.to_string())?;
        self.directory
            .lookup(uri)
            .ok_or_else(|| "record vanished".into())
    }

    /// This node's bots, reconciled against the process table first.
    pub fn list(&self) -> Vec<BotRecord> {
        self.directory
            .reconcile(|pid| self.launcher.alive(pid), Utc::now());
        self.directory.list()
    }

    /// One bot here.
    pub fn lookup(&self, uri: &BotUri) -> Option<BotRecord> {
        self.directory
            .reconcile(|pid| self.launcher.alive(pid), Utc::now());
        self.directory.lookup(uri)
    }
}

#[cfg(test)]
#[path = "native_bot_host_tests.rs"]
mod tests;
