//! `workload.forget <instance_id>`: the operator removes a `Lost` row.
//!
//! A `Lost` instance is never dropped on a timer. It stays on the board, with
//! the time it was lost (`lost_at_ms`), until it recovers or an operator
//! decides it is gone for good. This is that decision. It is a controller
//! operation only: the node is not contacted (a `Lost` row is one whose node
//! cannot be trusted to answer), so nothing is unloaded anywhere. An instance
//! the node still holds becomes one the controller no longer tracks.
//!
//! It is governed like the other operator verbs (the workload gate decides
//! `workload.forget`; a permit must name it or `workload.*`) and chained as a
//! `workload.forget` event carrying the gate's decision id.

use serde_json::{Value, json};

use super::facts::governance_tier;
use super::lifecycle::LifecycleState;
use super::plane::{PlacementControlPlane, PlaneError, now_ms};
use crate::chain;
use crate::gate::GateDecision;
use crate::workload_governance::event_kind_for;
use crate::workload_governance::policy::ACTION_FORGET;

impl PlacementControlPlane {
    /// Remove the controller's row for `instance_id`, which must be `Lost`.
    ///
    /// Refused (nothing changes, nothing is chained) when the instance is
    /// unknown or in any other state: a live instance is taken down with
    /// `unload`, not forgotten. Refused with the gate's reason when
    /// governance denies the verb. Otherwise the decision and the removal are
    /// chained and the row, its lifecycle and any Seed handle are dropped.
    pub fn forget(&self, instance_id: &str) -> Result<Value, PlaneError> {
        let rec = self
            .placements()
            .into_iter()
            .find(|r| r.instance_id == instance_id)
            .ok_or_else(|| PlaneError::Unknown(format!("no placed instance {instance_id}")))?;
        let life = self
            .life_of(instance_id)
            .ok_or_else(|| PlaneError::Unknown(format!("no lifecycle for instance {instance_id}")))?;
        let Some(lost_at_ms) = life.lost_at() else {
            return Err(PlaneError::Invalid(format!(
                "instance {instance_id} is {:?}, not lost: forget only removes a Lost row (use unload for a live instance)",
                life.life.state
            )));
        };
        let (package_id, signer_keys, artifact_hashes) = rec.revocation_refs();
        let ctx = json!({ "workload": {
            "kind": rec.kind, "package_trust": "pinned_signer",
            "node_tier": self.facts.get(&rec.node_id, now_ms() / 1000)
                .map(|c| governance_tier(c.trust_tier))
                .unwrap_or(crate::workload_governance::NodeTrustTier::Discovered),
            "network": "egress", "resource_cost": 0.0,
            "package_id": package_id, "signer_keys": signer_keys,
            "artifact_hashes": artifact_hashes,
        }});
        if let GateDecision::Deny { reason, .. } = self.gate.check(&self.node_id, ACTION_FORGET, &ctx) {
            return Err(PlaneError::Governance(reason));
        }
        // The tick may have moved it while the gate decided: only a row that
        // is still `Lost` is removed.
        if self.lifecycle_of(instance_id) != Some(LifecycleState::Lost) {
            return Err(PlaneError::Invalid(format!(
                "instance {instance_id} is no longer lost: forget only removes a Lost row"
            )));
        }
        let decision_id = self.chain_event(
            event_kind_for(ACTION_FORGET).unwrap_or(chain::EVENT_KIND_WORKLOAD_REFUSE),
            json!({ "phase": "forget", "instance_id": instance_id, "node": rec.node_id,
                    "workload": rec.workload, "lost_at_ms": lost_at_ms, "forgotten_at_ms": now_ms() }),
        );
        self.forget_instances(std::slice::from_ref(&rec.instance_id));
        Ok(json!({ "forgotten": instance_id, "node": rec.node_id, "workload": rec.workload,
                   "lost_at_ms": lost_at_ms, "decision_id": decision_id }))
    }
}
