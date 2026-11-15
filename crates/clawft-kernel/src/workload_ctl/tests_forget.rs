//! A `Lost` row carries `lost_at_ms` and stays until it recovers or the
//! operator forgets it (`workload.forget`): never dropped automatically,
//! refused for any instance that is not `Lost`, governed and chained.

use std::sync::Arc;

use super::lifecycle::LifecycleState;
use super::plane::{PlaneError, PlacementRecord};
use super::test_support::*;
use super::tests_life_plane::{Rig, actions, chained, past_dead_after, rig};
use crate::chain::EVENT_KIND_WORKLOAD_FORGET;
use crate::workload_governance::{NetworkPolicy, WorkloadGate, WorkloadPermitRule};
use crate::workload_runtime::RunMode;

/// An instance pinned to node `a`, then `a` killed past `dead_after`: it is
/// `Lost` (a pin holds it in place, so it is alerted, not moved).
async fn lost(r: &Rig) -> PlacementRecord {
    let mut o = mode_order(&r.pkg, RunMode::Listener, Some(&r.a.id));
    o.pin = Some(r.a.id.clone());
    let placed = r.plane.place(&o).await.unwrap().placed.unwrap();
    r.net.kill(&r.addr_a);
    r.plane.lifecycle_tick().await;
    past_dead_after().await;
    let ev = r.plane.lifecycle_tick().await;
    assert_eq!(actions(&ev), ["lost", "alert"], "{ev:#?}");
    placed
}

#[tokio::test]
async fn lost_at_is_set_on_entering_lost_and_cleared_on_recovery() {
    let r = rig().await;
    let before = super::plane::now_ms();
    let placed = r.plane.place(&{
        let mut o = mode_order(&r.pkg, RunMode::Listener, Some(&r.a.id));
        o.pin = Some(r.a.id.clone());
        o
    })
    .await
    .unwrap()
    .placed
    .unwrap();
    assert_eq!(r.plane.lost_at_ms(&placed.instance_id), None, "running: not lost");

    r.net.kill(&r.addr_a);
    r.plane.lifecycle_tick().await;
    past_dead_after().await;
    r.plane.lifecycle_tick().await;
    assert_eq!(r.plane.lifecycle_of(&placed.instance_id), Some(LifecycleState::Lost));
    let at = r.plane.lost_at_ms(&placed.instance_id).expect("lost_at set");
    assert!(at >= before && at <= super::plane::now_ms(), "{at}");
    let summary = r.plane.life_summary(&placed.instance_id).unwrap();
    assert_eq!(summary["lost_at_ms"], at);
    // Further ticks while it stays lost do not move the timestamp.
    r.plane.lifecycle_tick().await;
    assert_eq!(r.plane.lost_at_ms(&placed.instance_id), Some(at));

    r.net.revive(&r.addr_a);
    let ev = r.plane.lifecycle_tick().await;
    assert!(actions(&ev).contains(&"recovered"), "{ev:#?}");
    assert_eq!(r.plane.lifecycle_of(&placed.instance_id), Some(LifecycleState::Running));
    assert_eq!(r.plane.lost_at_ms(&placed.instance_id), None, "recovery clears it");
    assert_eq!(r.plane.life_summary(&placed.instance_id).unwrap()["lost_at_ms"], serde_json::Value::Null);
}

#[tokio::test]
async fn a_state_file_without_lost_at_reads_it_from_when_the_state_began() {
    let r = rig().await;
    let placed = lost(&r).await;
    r.plane.update_life(&placed.instance_id, |c| c.lost_at_ms = None);
    let c = r.plane.life_of(&placed.instance_id).unwrap();
    assert_eq!(r.plane.lost_at_ms(&placed.instance_id), Some(c.life.since_ms));
}

#[tokio::test]
async fn forget_removes_a_lost_row_and_chains_it() {
    let r = rig().await;
    let placed = lost(&r).await;
    let at = r.plane.lost_at_ms(&placed.instance_id).unwrap();

    let out = r.plane.forget(&placed.instance_id).unwrap();
    assert_eq!(out["forgotten"], placed.instance_id.as_str());
    assert_eq!(out["lost_at_ms"], at);
    assert!(out["decision_id"].as_str().is_some_and(|d| d.len() == 64), "{out}");

    assert!(r.plane.placements().iter().all(|p| p.instance_id != placed.instance_id));
    assert!(r.plane.lifecycle_of(&placed.instance_id).is_none());
    // The gate chains its own decision under the same kind; ours is the `forget` phase.
    let all = chained(&r.chain, EVENT_KIND_WORKLOAD_FORGET);
    assert!(all.iter().any(|p| p["decision"] == "permit" && p["action"] == "workload.forget"), "{all:#?}");
    let ev: Vec<_> = all.into_iter().filter(|p| p["phase"] == "forget").collect();
    assert_eq!(ev.len(), 1, "{ev:#?}");
    assert_eq!(ev[0]["instance_id"], placed.instance_id.as_str());
    assert_eq!(ev[0]["node"], r.a.id.as_str());
    assert_eq!(ev[0]["phase"], "forget");
    assert_eq!(ev[0]["lost_at_ms"], at);
    // Gone for good: another forget finds nothing, and the lifecycle has nothing to do.
    assert!(matches!(r.plane.forget(&placed.instance_id), Err(PlaneError::Unknown(_))));
    assert!(r.plane.lifecycle_tick().await.is_empty());
}

#[tokio::test]
async fn forget_of_a_running_row_is_refused_and_changes_nothing() {
    let r = rig().await;
    let placed = r.plane.place(&mode_order(&r.pkg, RunMode::Listener, Some(&r.a.id))).await.unwrap().placed.unwrap();
    let e = r.plane.forget(&placed.instance_id).unwrap_err();
    assert!(matches!(e, PlaneError::Invalid(_)), "{e:?}");
    assert!(e.to_string().contains("not lost"), "{e}");
    assert_eq!(r.plane.lifecycle_of(&placed.instance_id), Some(LifecycleState::Running));
    assert!(r.plane.placements().iter().any(|p| p.instance_id == placed.instance_id));
    assert!(chained(&r.chain, EVENT_KIND_WORKLOAD_FORGET).is_empty(), "refused before the gate: nothing chained");
    assert!(matches!(r.plane.forget("no-such-instance"), Err(PlaneError::Unknown(_))));
}

#[tokio::test]
async fn forget_is_governed_a_denial_keeps_the_row() {
    let mut r = rig().await;
    let placed = lost(&r).await;
    // A gate that permits every verb but forget.
    let mut p = WorkloadPermitRule::new(
        "no-forget",
        ["workload.place", "workload.load", "workload.start", "workload.stop", "workload.unload"],
        ["cog"],
    );
    p.max_network = NetworkPolicy::Egress;
    r.plane.gate = Arc::new(WorkloadGate::exempt(0.95, false, "test").with_permit(p).unwrap().with_chain(r.chain.clone()));

    let e = r.plane.forget(&placed.instance_id).unwrap_err();
    assert!(matches!(e, PlaneError::Governance(_)), "{e:?}");
    assert_eq!(r.plane.lifecycle_of(&placed.instance_id), Some(LifecycleState::Lost));
    assert!(r.plane.placements().iter().any(|p| p.instance_id == placed.instance_id));
    // No removal was chained; the gate's own record of the denial is.
    let ev = chained(&r.chain, EVENT_KIND_WORKLOAD_FORGET);
    assert!(ev.iter().all(|p| p["phase"] != "forget"), "{ev:#?}");
    assert!(ev.iter().any(|p| p["decision"] == "deny" && p["action"] == "workload.forget"), "{ev:#?}");
}
