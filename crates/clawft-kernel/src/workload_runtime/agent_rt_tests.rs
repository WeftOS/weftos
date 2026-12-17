//! The `agent` adapter and its permit (mesh bots Phase A).

use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;

use super::agent_rt::{AgentLauncher, AgentRuntime, AgentSpec};
use super::types::{
    InstanceState, RunMode, RuntimeError, WorkloadConfig, WorkloadRuntime, WorkloadSource,
};
use super::{HostContract, WorkloadHost};
use crate::gate::GateBackend;
use crate::workload_governance::{
    BOT_HOST_PRINCIPAL, NodeTrustTier, WorkloadGate, agent_host_permit, project_supervisor_permit,
};
use crate::workload_kind::prepare_agent;

#[derive(Default)]
struct Fake {
    log: Mutex<Vec<String>>,
    live: Mutex<Vec<u64>>,
}

#[async_trait]
impl AgentLauncher for Fake {
    async fn spawn(&self, spec: &AgentSpec) -> Result<u64, RuntimeError> {
        self.log
            .lock()
            .unwrap()
            .push(format!("spawn {} {}", spec.bot_uri, spec.definition));
        self.live.lock().unwrap().push(77);
        Ok(77)
    }
    async fn stop(&self, pid: u64, _grace: Duration) -> Result<(), RuntimeError> {
        self.log.lock().unwrap().push(format!("stop {pid}"));
        self.live.lock().unwrap().retain(|p| *p != pid);
        Ok(())
    }
    fn alive(&self, pid: u64) -> bool {
        self.live.lock().unwrap().contains(&pid)
    }
}

fn cfg() -> WorkloadConfig {
    WorkloadConfig {
        mode: RunMode::Listener,
        args: Vec::new(),
        host: HostContract::default_feed(),
        node_id: "node".into(),
    }
}

fn bot() -> super::VerifiedWorkload {
    prepare_agent(
        "weftos://mesh.bot.dev",
        "k1",
        "developer",
        None,
        "native",
        "ctl-node",
    )
}

fn gate() -> Arc<dyn GateBackend> {
    Arc::new(
        WorkloadGate::exempt(0.95, false, "test")
            .with_permit(agent_host_permit())
            .unwrap(),
    )
}

#[tokio::test]
async fn the_host_runs_a_bot_end_to_end_only_for_the_bot_host() {
    let fake = Arc::new(Fake::default());
    let host = WorkloadHost::new(
        Arc::new(AgentRuntime::new(fake.clone())),
        gate(),
        BOT_HOST_PRINCIPAL,
        NodeTrustTier::Pinned,
    );
    let h = host.load(&bot(), &cfg()).await.unwrap();
    host.start(&h).await.unwrap();
    assert!(host.start(&h).await.is_err(), "one live process per bot");
    assert_eq!(host.status(&h).await.state, InstanceState::Running);
    host.stop(&h, Duration::from_millis(1)).await.unwrap();
    host.unload(h).await.unwrap();
    assert_eq!(
        *fake.log.lock().unwrap(),
        ["spawn weftos://mesh.bot.dev developer", "stop 77"]
    );

    let other = WorkloadHost::new(
        Arc::new(AgentRuntime::new(Arc::new(Fake::default()))),
        gate(),
        "mallory",
        NodeTrustTier::Pinned,
    );
    assert!(matches!(
        other.load(&bot(), &cfg()).await.unwrap_err(),
        RuntimeError::Governance(_)
    ));
}

#[tokio::test]
async fn the_project_supervisor_permit_does_not_reach_agents() {
    let g: Arc<dyn GateBackend> = Arc::new(
        WorkloadGate::exempt(0.95, false, "test")
            .with_permit(project_supervisor_permit())
            .unwrap(),
    );
    let host = WorkloadHost::new(
        Arc::new(AgentRuntime::new(Arc::new(Fake::default()))),
        g,
        crate::workload_governance::SUPERVISOR_PRINCIPAL,
        NodeTrustTier::Pinned,
    );
    assert!(matches!(
        host.load(&bot(), &cfg()).await.unwrap_err(),
        RuntimeError::Governance(_)
    ));
}

#[tokio::test]
async fn adapter_refuses_other_workloads_and_unbuilt_engines() {
    let rt = AgentRuntime::new(Arc::new(Fake::default()));
    let mut w = bot();
    w.source = WorkloadSource::StorePin {
        registry: "r".into(),
        sha256: None,
    };
    assert!(matches!(
        rt.admit(&w).await,
        Err(RuntimeError::AdmissionRefused(_))
    ));
    let tap = prepare_agent("weftos://mesh.bot.t", "k2", "d", None, "tapestry", "c");
    assert!(matches!(
        rt.admit(&tap).await,
        Err(RuntimeError::Unsupported(_))
    ));
}

#[tokio::test]
async fn unload_refuses_while_the_bot_runs_and_status_sees_a_dead_bot() {
    let fake = Arc::new(Fake::default());
    let rt = AgentRuntime::new(fake.clone());
    let h = rt.load(&bot(), &cfg()).await.unwrap();
    rt.start(&h).await.unwrap();
    assert!(matches!(
        rt.unload(h.clone()).await,
        Err(RuntimeError::InvalidState(_))
    ));
    fake.live.lock().unwrap().clear();
    assert_eq!(rt.status(&h).await.state, InstanceState::Exited);
    rt.unload(h).await.unwrap();
}
