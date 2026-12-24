//! A project overlay merged onto the shipped workload rules, read by both
//! gates that see the result: `WorkloadGate` and the plain engine.

use std::path::PathBuf;
use std::sync::Arc;

use serde_json::{Value, json};

use crate::gate::{GateBackend, GateDecision, GovernanceGate};
use crate::governance_overlay::{Effective, merge};
use crate::governance_overlay_tests::{ov, parent_with};
use clawft_types::config::overlay::Limits;
use crate::revocation::RevocationList;
use crate::workload_governance::{
    DEFAULT_DENY_RULE_ID, WorkloadGate, WorkloadPermitRule, default_rules,
};

const HUMAN: &str = "[limits]\nhuman_approval_required = true\n";

fn cog_ctx(resource_cost: f64) -> Value {
    json!({"workload": {
        "kind": "cog",
        "package_trust": "pinned_signer",
        "node_tier": "paired",
        "network": "lan",
        "secrets": false,
        "emulated": false,
        "resource_cost": resource_cost,
        "package_id": "cog.fall-detect",
        "signer_keys": ["ab".repeat(32)],
        "artifact_hashes": ["01".repeat(32)],
    }})
}

/// The shipped workload rules under an overlay that raises human approval.
fn raised() -> Effective {
    let parent = parent_with(default_rules(), Limits::default(), 1);
    merge(&parent, &ov(HUMAN)).expect("merge")
}

fn workload_gate(rules: Effective, threshold: f64) -> WorkloadGate {
    let human = rules.human_approval(false);
    let list = Arc::new(RevocationList::new(PathBuf::from("unused/revoked_hosts.json")));
    WorkloadGate::with_rules(threshold, human, rules.rules, list)
        .with_permit(WorkloadPermitRule::new(
            "p",
            ["workload.place", "workload.stop"],
            ["cog"],
        ))
        .expect("permit")
}

#[test]
fn raising_human_approval_leaves_a_permitted_workload_permitted() {
    let gate = workload_gate(raised(), 0.7);
    let ctx = cog_ctx(0.2);
    let place = gate.check("agent-1", "workload.place", &ctx);
    assert!(matches!(place, GateDecision::Permit { .. }), "{place:?}");
    let stop = gate.check_teardown("agent-1", "workload.stop", &ctx);
    assert!(matches!(stop, GateDecision::Permit { .. }), "{stop:?}");
}

#[test]
fn raising_human_approval_keeps_the_workload_default_deny() {
    let gate = workload_gate(raised(), 0.7);
    // No permit names `workload.migrate`: still denied, by the shipped rule.
    match gate.check("agent-1", "workload.migrate", &cog_ctx(0.2)) {
        GateDecision::Deny { reason, .. } => {
            assert!(reason.contains(DEFAULT_DENY_RULE_ID), "{reason}");
            assert!(!reason.contains("built-in"), "{reason}");
        }
        other => panic!("expected deny, got {other:?}"),
    }
}

#[test]
fn raising_human_approval_keeps_the_ceiling_a_deny_for_a_permitted_workload() {
    // Permitted, but over the ceiling: the parent denies, so the child must
    // not offer an approval.
    let gate = workload_gate(raised(), 0.1);
    let d = gate.check("agent-1", "workload.place", &cog_ctx(1.0));
    assert!(d.is_deny(), "{d:?}");
}

#[test]
fn the_plain_gate_never_softens_the_workload_default_deny() {
    // A project kernel's plain gate holds the same merged rules. The parent
    // denies `workload.*` there, so the child may not defer it instead.
    let eff = raised();
    let mut gate = GovernanceGate::new(eff.risk_threshold(0.7), eff.human_approval(false));
    for r in eff.into_rules() {
        gate = gate.add_rule(r);
    }
    let d = gate.check("agent-1", "workload.place", &json!({}));
    assert!(d.is_deny(), "{d:?}");
}

#[test]
fn a_grandchild_of_a_raised_overlay_still_honours_permits() {
    let child = raised();
    let parent = parent_with(child.rules, child.limits, 2);
    let grandchild = merge(&parent, &ov("")).expect("merge");
    let gate = workload_gate(grandchild, 0.7);
    let d = gate.check("agent-1", "workload.place", &cog_ctx(0.2));
    assert!(matches!(d, GateDecision::Permit { .. }), "{d:?}");
}
