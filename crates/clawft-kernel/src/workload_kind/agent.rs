//! The `agent` kind (mesh bots Phase A, owner decision 2): a mesh bot, and
//! later openclaw and other agents that have to start on another node.
//!
//! Authority comes from a controller's start order, not from a signed
//! package, so [`WorkloadKind::load`] always refuses and the bot host builds
//! the workload with [`prepare_agent`] instead (the `project` kind's
//! pattern). Governance: the only permit is
//! [`agent_host_permit`](crate::workload_governance::agent_host_permit),
//! limited to the bot host principal. Bots are not migrated automatically:
//! moving one is an explicit act (MB-4).

#[cfg(all(feature = "workload-runtime", feature = "mesh", unix))]
use std::path::Path;

#[cfg(all(feature = "workload-runtime", feature = "mesh", unix))]
use clawft_types::placement::engine::{PlacementPolicy, WorkloadRequirements, WorkloadSpec};
#[cfg(all(feature = "workload-runtime", feature = "mesh", unix))]
use clawft_types::placement::{CapabilityId, MemoryDemand, Requirement};

#[cfg(all(feature = "workload-runtime", feature = "mesh", unix))]
use crate::workload_ctl::PlaneError;
#[cfg(all(feature = "workload-runtime", feature = "mesh", unix))]
use crate::workload_pkg::TrustAnchors;
use crate::workload_pkg::{ManifestEnvelope, ManifestError};
#[cfg(all(feature = "workload-runtime", feature = "mesh", unix))]
use crate::workload_runtime::{AgentPayload, CAP_AGENT_NATIVE, VerifiedWorkload, WorkloadSource};

#[cfg(all(feature = "workload-runtime", feature = "mesh", unix))]
use super::KindRegistry;
use super::WorkloadKind;

/// Manifest kind string.
pub const KIND_AGENT: &str = "agent";

/// Mesh bots and other agents placed on a node.
#[derive(Debug, Clone, Copy, Default)]
pub struct AgentKind;

impl WorkloadKind for AgentKind {
    fn id(&self) -> &'static str {
        KIND_AGENT
    }

    fn health(&self) -> super::HealthSpec {
        super::HealthSpec {
            interval_ms: 10_000,
            miss_limit: 2,
        }
    }

    /// Moving a bot moves its key, grants and state: an explicit act in v1.
    fn migratable(&self) -> bool {
        false
    }

    fn validate(&self, _envelope: &ManifestEnvelope) -> Result<(), ManifestError> {
        Err(ManifestError::Invalid(
            "agent workloads have no signed package; a controller's start order starts them (mesh.bot.start)".into(),
        ))
    }

    #[cfg(all(feature = "workload-runtime", feature = "mesh", unix))]
    fn load(
        &self,
        _package_dir: &Path,
        _anchors: &TrustAnchors,
        _kinds: &KindRegistry,
    ) -> Result<VerifiedWorkload, PlaneError> {
        Err(PlaneError::Package(
            "agent workloads are authorised by a start order, not a package; use `mesh.bot.start`"
                .into(),
        ))
    }

    #[cfg(all(feature = "workload-runtime", feature = "mesh", unix))]
    fn spec(&self, workload: &VerifiedWorkload) -> Result<WorkloadSpec, String> {
        let WorkloadSource::Agent(_) = &workload.source else {
            return Err("not an agent workload".into());
        };
        let id = CapabilityId::new(CAP_AGENT_NATIVE).map_err(|e| e.to_string())?;
        let spec = WorkloadSpec {
            kind: workload.kind.clone(),
            name: workload.id.clone(),
            requirements: WorkloadRequirements {
                common: vec![Requirement::exact(id)],
                variants: Vec::new(),
                memory: MemoryDemand::default(),
            },
            policy: PlacementPolicy::default(),
        };
        spec.validate().map_err(|e| e.to_string())?;
        Ok(spec)
    }

    #[cfg(all(feature = "workload-runtime", feature = "mesh", unix))]
    fn adapters(&self) -> &'static [&'static str] {
        &["agent"]
    }
}

/// Build the `agent` workload for a bot from a validated start order.
#[cfg(all(feature = "workload-runtime", feature = "mesh", unix))]
pub fn prepare_agent(
    bot_uri: &str,
    bot_key_id: &str,
    definition: &str,
    definition_version: Option<&str>,
    engine: &str,
    controller: &str,
) -> VerifiedWorkload {
    VerifiedWorkload {
        kind: KIND_AGENT.into(),
        id: bot_uri.into(),
        version: definition_version.unwrap_or("0").into(),
        source: WorkloadSource::Agent(AgentPayload {
            bot_uri: bot_uri.into(),
            bot_key_id: bot_key_id.into(),
            definition: definition.into(),
            engine: engine.into(),
            controller: controller.into(),
        }),
    }
}
