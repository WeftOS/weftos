//! The `agent` adapter: a mesh bot as a workload (mesh bots Phase A, owner
//! decision 2).
//!
//! Like `logical`, it owns no process. It admits a [`WorkloadSource::Agent`]
//! workload and delegates the start to an [`AgentLauncher`] that the daemon
//! implements (a supervised native agent loop today; Tapestry sessions and
//! external agents such as openclaw get their own launchers later). Every
//! transition still goes through [`super::WorkloadHost`]: the workload gate
//! and the chain.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use clawft_types::placement::{AttrValue, Capability, CapabilityId, Provenance};
use tokio::sync::Mutex;

use super::evidence::RunEvidence;
use super::types::{
    Admission, ControlMode, InstanceHandle, InstanceState, InstanceStatus, RuntimeError,
    VerifiedWorkload, WorkloadConfig, WorkloadRuntime, WorkloadSource,
};
use crate::workload_governance::NetworkPolicy;

/// Adapter id.
pub const AGENT_ADAPTER_ID: &str = "agent";
/// Capability the adapter advertises and the `agent` kind requires.
pub const CAP_AGENT_NATIVE: &str = "runtime.agent.native";

/// What a launcher needs to start one bot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentSpec {
    /// Bot URI.
    pub bot_uri: String,
    /// Bot key id.
    pub bot_key_id: String,
    /// Agent definition id.
    pub definition: String,
    /// Engine.
    pub engine: String,
}

/// The daemon side of the `agent` adapter.
#[async_trait]
pub trait AgentLauncher: Send + Sync {
    /// Start the bot; returns its supervisor PID.
    async fn spawn(&self, spec: &AgentSpec) -> Result<u64, RuntimeError>;
    /// Stop it (graceful first, forced after `grace`).
    async fn stop(&self, pid: u64, grace: Duration) -> Result<(), RuntimeError>;
    /// Whether `pid` is still a live agent.
    fn alive(&self, pid: u64) -> bool;
}

struct Instance {
    spec: AgentSpec,
    pid: Option<u64>,
}

/// The adapter.
pub struct AgentRuntime {
    launcher: Arc<dyn AgentLauncher>,
    instances: Mutex<HashMap<String, Instance>>,
}

impl AgentRuntime {
    /// An adapter over `launcher`.
    pub fn new(launcher: Arc<dyn AgentLauncher>) -> Self {
        Self {
            launcher,
            instances: Mutex::new(HashMap::new()),
        }
    }

    /// PID of a started instance.
    pub async fn pid(&self, h: &InstanceHandle) -> Option<u64> {
        self.instances
            .lock()
            .await
            .get(&h.instance_id)
            .and_then(|i| i.pid)
    }
}

/// Instance id of a bot (by key id, so a rename cannot alias another bot).
pub fn agent_instance_id(bot_key_id: &str) -> String {
    format!("agent-{bot_key_id}")
}

fn spec_of(w: &VerifiedWorkload) -> Result<AgentSpec, RuntimeError> {
    match &w.source {
        WorkloadSource::Agent(p) => Ok(AgentSpec {
            bot_uri: p.bot_uri.clone(),
            bot_key_id: p.bot_key_id.clone(),
            definition: p.definition.clone(),
            engine: p.engine.clone(),
        }),
        _ => Err(RuntimeError::AdmissionRefused(format!(
            "{AGENT_ADAPTER_ID} runs only agent workloads"
        ))),
    }
}

#[async_trait]
impl WorkloadRuntime for AgentRuntime {
    fn id(&self) -> &str {
        AGENT_ADAPTER_ID
    }

    fn provides(&self) -> Vec<Capability> {
        let Ok(id) = CapabilityId::new(CAP_AGENT_NATIVE) else {
            return Vec::new();
        };
        vec![
            Capability::new(id, Provenance::Probed)
                .with_attr("os", AttrValue::from(std::env::consts::OS)),
        ]
    }

    async fn admit(&self, w: &VerifiedWorkload) -> Result<Admission, RuntimeError> {
        let spec = spec_of(w)?;
        if spec.engine != "native" {
            return Err(RuntimeError::Unsupported(format!(
                "engine {:?} has no launcher on this node yet (Phase A runs native agents)",
                spec.engine
            )));
        }
        Ok(Admission {
            runtime: AGENT_ADAPTER_ID.into(),
            arch: std::env::consts::ARCH.into(),
            emulated: false,
            notes: vec![format!(
                "bot {} definition {}",
                spec.bot_uri, spec.definition
            )],
        })
    }

    async fn load(
        &self,
        w: &VerifiedWorkload,
        _cfg: &WorkloadConfig,
    ) -> Result<InstanceHandle, RuntimeError> {
        self.admit(w).await?;
        let spec = spec_of(w)?;
        let iid = agent_instance_id(&spec.bot_key_id);
        let mut map = self.instances.lock().await;
        if map.contains_key(&iid) {
            return Err(RuntimeError::InvalidState(format!(
                "{iid} is already loaded"
            )));
        }
        let workload_id = spec.bot_uri.clone();
        map.insert(iid.clone(), Instance { spec, pid: None });
        Ok(InstanceHandle {
            runtime: AGENT_ADAPTER_ID.into(),
            instance_id: iid,
            workload_id,
            store_installed: false,
        })
    }

    async fn start(&self, h: &InstanceHandle) -> Result<(), RuntimeError> {
        let mut map = self.instances.lock().await;
        let inst = map
            .get_mut(&h.instance_id)
            .ok_or_else(|| RuntimeError::UnknownInstance(h.instance_id.clone()))?;
        if inst.pid.is_some_and(|p| self.launcher.alive(p)) {
            return Err(RuntimeError::InvalidState("already running".into()));
        }
        inst.pid = Some(self.launcher.spawn(&inst.spec).await?);
        Ok(())
    }

    async fn stop(&self, h: &InstanceHandle, grace: Duration) -> Result<RunEvidence, RuntimeError> {
        let mut map = self.instances.lock().await;
        let inst = map
            .get_mut(&h.instance_id)
            .ok_or_else(|| RuntimeError::UnknownInstance(h.instance_id.clone()))?;
        let started = std::time::Instant::now();
        if let Some(pid) = inst.pid.take()
            && self.launcher.alive(pid)
        {
            self.launcher.stop(pid, grace).await?;
        }
        Ok(RunEvidence {
            runtime: AGENT_ADAPTER_ID.into(),
            instance_id: h.instance_id.clone(),
            elapsed_ms: started.elapsed().as_millis() as u64,
            ..RunEvidence::default()
        })
    }

    async fn unload(&self, h: InstanceHandle) -> Result<(), RuntimeError> {
        let mut map = self.instances.lock().await;
        let inst = map
            .get(&h.instance_id)
            .ok_or_else(|| RuntimeError::UnknownInstance(h.instance_id.clone()))?;
        if inst.pid.is_some_and(|p| self.launcher.alive(p)) {
            return Err(RuntimeError::InvalidState(
                "stop the bot before unloading".into(),
            ));
        }
        map.remove(&h.instance_id);
        Ok(())
    }

    async fn status(&self, h: &InstanceHandle) -> InstanceStatus {
        let map = self.instances.lock().await;
        let Some(inst) = map.get(&h.instance_id) else {
            return InstanceStatus::of(InstanceState::Unknown);
        };
        match inst.pid {
            Some(pid) if self.launcher.alive(pid) => InstanceStatus {
                state: InstanceState::Running,
                exit_code: None,
                detail: Some(format!("agent pid {pid}")),
            },
            Some(_) => InstanceStatus {
                state: InstanceState::Exited,
                exit_code: None,
                detail: Some("agent is gone".into()),
            },
            None => InstanceStatus::of(InstanceState::Loaded),
        }
    }

    fn control_mode(&self) -> ControlMode {
        ControlMode::Managed
    }

    /// A native agent may call inference and tools that reach the network;
    /// its own grants (`net.egress.*`) narrow that per bot.
    fn network_exposure(&self) -> NetworkPolicy {
        NetworkPolicy::Egress
    }

    async fn console(
        &self,
        _h: &InstanceHandle,
        _command: &str,
    ) -> Result<RunEvidence, RuntimeError> {
        Err(RuntimeError::Unsupported(
            "a bot has no console cycle; send it a task".into(),
        ))
    }
}
