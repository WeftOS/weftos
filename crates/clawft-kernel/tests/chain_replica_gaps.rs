//! Open defects in chain replication found while modelling it in Lean
//! (`formal/WeftGov/Chain.lean`, `formal/SPEC-GAPS.md` items C1 to C7).
//!
//! Every ignored test states the behaviour we want and fails today. Remove the
//! `#[ignore]` with the fix, and update the model and the gap list with it. Run
//! them with `scripts/build.sh test clawft-kernel --test chain_replica_gaps --ignored --no-fail-fast`.

use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, TimeDelta, Utc};
use clawft_kernel::chain::{
    AppendSignedError, EVENT_KIND_CONFIG_SET, is_caller_reserved_kind, is_caller_reserved_source,
};
use clawft_kernel::key_rotation::{KIND_KEY_ROTATION, SOURCE_IDENTITY};
use clawft_kernel::mesh_chain::ChainSyncResponse;
use clawft_kernel::{ChainEvent, ChainManager, MeshRuntime};
use ed25519_dalek::SigningKey;
use serde_json::{Value, json};

#[path = "support/chain_events.rs"]
mod chain_events;

use chain_events::{genesis, next_event, peer, rehash, trusted};

fn start() -> DateTime<Utc> {
    DateTime::from_timestamp(1_700_000_000, 0).expect("a valid time")
}

/// A chain that holds only `genesis(7)`, and that genesis.
fn sink() -> (ChainManager, ChainEvent) {
    let g = genesis(7, start());
    let cm = ChainManager::from_events(vec![g.clone()], 0).expect("genesis loads");
    (cm, g)
}

/// Deliver `events` through the real JSON sync path. The peer signs the head.
fn sync(cm: Arc<ChainManager>, events: &[ChainEvent]) -> Result<usize, String> {
    let rt = MeshRuntime::new("sink".into());
    rt.set_chain_manager(cm);
    rt.set_chain_replication(peer(), Arc::new(trusted()));
    let head = events.last().expect("a batch has events");
    let response = ChainSyncResponse {
        chain_id: head.chain_id,
        events: events
            .iter()
            .map(|e| serde_json::to_value(e).expect("event serializes"))
            .collect(),
        has_more: false,
        tip_sequence: head.sequence,
        tip_hash: String::new(),
        proof: Some(peer().sign_event(head).expect("ed25519 signs")),
    };
    let wire = serde_json::to_vec(&response).expect("response serializes");
    rt.handle_chain_sync_response(&wire)
        .map_err(|e| e.to_string())
}

/// The helper's own hash layout is the kernel's, or the tests below prove nothing.
#[test]
fn hand_built_events_are_accepted() {
    let (cm, g) = sink();
    let a = next_event(&g, "mesh", "peer.join", Some(json!({"n": 1})));
    let b = next_event(&a, "mesh", "peer.join", None);
    assert_eq!(sync(Arc::new(cm), &[a, b]), Ok(2));
}

#[test]
#[ignore = "C1: the event hash covers whole seconds only, so a relay can edit the sub-second time"]
fn an_edited_sub_second_time_is_refused() {
    let (cm, g) = sink();
    let signed = next_event(&g, "mesh", "peer.join", None);
    let proof = peer().sign_event(&signed).expect("ed25519 signs");
    let mut edited = signed;
    edited.timestamp += TimeDelta::milliseconds(999);
    assert!(cm.append_signed(edited, &proof, &trusted()).is_err());
}

// C2, fixed: replication drops the key.
#[test]
fn a_planted_idempotency_key_does_not_swallow_a_local_append() {
    let (cm, g) = sink();
    let signed = next_event(&g, "mesh", "peer.join", None);
    let proof = peer().sign_event(&signed).expect("ed25519 signs");
    let mut planted = signed;
    planted.idempotency_key = Some([5; 32]);
    let stored = cm
        .append_signed(planted, &proof, &trusted())
        .expect("the event itself is fine");
    assert_eq!(stored.idempotency_key, None);
    let local = cm.append_idempotent("kernel", "audit", None, Some([5; 32]));
    assert_eq!(local.kind, "audit", "the local event was never appended");
}

// C3, fixed: replication and every append door keep NUL out of the names.
#[test]
fn a_moved_source_kind_boundary_is_refused() {
    let (cm, g) = sink();
    let signed = next_event(&g, "a", "b\0c", None);
    let proof = peer().sign_event(&signed).expect("ed25519 signs");
    let mut moved = signed;
    moved.source = "a\0b".into();
    moved.kind = "c".into();
    assert!(cm.append_signed(moved, &proof, &trusted()).is_err());
}

// C4, fixed: the marker is a reserved kind.
#[test]
fn a_replicated_cutover_marker_does_not_stop_an_ed25519_node_saving() {
    let (cm, g) = sink();
    let cm = Arc::new(cm.with_signing_key(SigningKey::from_bytes(&[3; 32])));
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("chain.rvf");
    cm.save_to_rvf(&path).expect("saves before the event");
    let applied = sync(cm.clone(), &[next_event(&g, "chain", "pq.cutover", None)]);
    assert_eq!(applied, Ok(0), "the batch stops at the marker");
    assert_eq!(cm.len(), 1);
    cm.save_to_rvf(&path).expect("still saves after the event");
}

#[test]
fn a_local_append_never_stores_a_nul_in_a_name() {
    let cm = ChainManager::new(7, 0);
    let e = cm.append("a\0b", "c\0", None);
    assert_eq!((e.source.as_str(), e.kind.as_str()), ("a\u{FFFD}b", "c\u{FFFD}"));
    assert!(cm.verify_integrity().valid);
    assert!(is_caller_reserved_source("a\0b"));
    assert!(is_caller_reserved_kind("c\0"));
}

/// A chain that already holds such a name still loads and verifies.
#[test]
fn a_stored_chain_with_a_nul_name_still_loads() {
    let g = genesis(7, start());
    let old = next_event(&g, "a\0b", "c", None);
    let cm = ChainManager::from_events(vec![g, old], 0).expect("loads");
    assert_eq!(cm.len(), 2);
    assert!(cm.verify_integrity().valid);
}

/// The caller doors (`chain.append`, the tracing bridge, a wasm guest) are
/// closed too, under any source and with padding.
#[test]
fn a_caller_cannot_append_a_cutover_marker() {
    assert!(is_caller_reserved_kind("pq.cutover"));
    assert!(is_caller_reserved_kind(" pq.cutover\n"));
}

/// Every source, kind and payload key some fold on a node believes.
#[test]
fn replication_refuses_everything_a_node_folds() {
    let folded = [
        // Client-store gate events and snapshot records.
        ("store.client", "store.client.gate.grant", None),
        ("store.client", "store.snapshot", None),
        ("placement", EVENT_KIND_CONFIG_SET, None),
        ("spatial_bvh", "bvh.insert", None),
        ("tree", "tree.checkpoint", Some(json!({"root_hash": "ff"}))),
        ("tree", "checkpoint", Some(json!({"root_hash": "ff"}))),
        ("mesh", "peer.note", Some(json!({"tree_root_hash": "ff"}))),
        (SOURCE_IDENTITY, KIND_KEY_ROTATION, None),
        ("mesh", KIND_KEY_ROTATION, None),
        ("mesh", "project.genesis", None),
        (" store.client\n", "store.snapshot", None),
    ];
    for (source, kind, payload) in folded {
        let (cm, g) = sink();
        let cm = Arc::new(cm);
        let event = next_event(&g, source, kind, payload);
        assert_eq!(sync(cm.clone(), std::slice::from_ref(&event)), Ok(0), "{source:?} {kind}");
        assert_eq!(cm.len(), 1, "{source:?} {kind}");
        let proof = peer().sign_event(&event).expect("ed25519 signs");
        let refused = cm.append_signed(event, &proof, &trusted());
        assert!(matches!(refused, Err(AppendSignedError::ReservedSource { .. })), "{source:?} {kind}");
    }
}

/// The names beside those still replicate.
#[test]
fn replication_still_takes_what_no_node_folds() {
    let (cm, g) = sink();
    let mut events = Vec::new();
    let mut tip = g;
    for (source, kind) in [
        ("config", EVENT_KIND_CONFIG_SET),
        ("placement", "workload.placed"),
        ("tree", "tree.insert"),
        ("governance", "governance.permit"),
        ("mesh", "checkpoint"),
    ] {
        tip = next_event(&tip, source, kind, Some(json!({"root_hash": "ff"})));
        events.push(tip.clone());
    }
    assert_eq!(sync(Arc::new(cm), &events), Ok(events.len()));
}

/// The local writers append under those names as before.
#[test]
fn a_local_writer_still_appends_what_replication_refuses() {
    let cm = ChainManager::new(7, 0);
    cm.append("store.client", "store.client.gate.grant", None);
    cm.append("placement", EVENT_KIND_CONFIG_SET, None);
    cm.append("kernel", "boot.ready", Some(json!({"tree_root_hash": "ab"})));
    assert_eq!(cm.last_tree_root_hash().as_deref(), Some("ab"));
    assert_eq!(cm.len(), 4);
}

#[test]
#[ignore = "C5: verify_integrity does not check that sequences are consecutive"]
fn a_prefix_with_a_sequence_hole_is_refused() {
    let (_, g) = sink();
    let mut hole = next_event(&g, "mesh", "peer.join", None);
    hole.sequence = 5;
    assert!(ChainManager::from_events(vec![g, rehash(hole)], 0).is_err());
}

#[test]
#[ignore = "C5: verify_integrity does not check that every event names the same chain"]
fn a_prefix_that_mixes_chains_is_refused() {
    let (_, g) = sink();
    let mut other = next_event(&g, "mesh", "peer.join", None);
    other.chain_id = 8;
    assert!(ChainManager::from_events(vec![g, rehash(other)], 0).is_err());
}

#[test]
fn a_null_payload_survives_a_save_and_load() {
    let cm = ChainManager::new(7, 0);
    cm.append("kernel", "note", Some(Value::Null));
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("chain.rvf");
    cm.save_to_rvf(&path).expect("saves");
    ChainManager::load_from_rvf(&path, 0).expect("the node can read its own chain back");
}

#[test]
fn a_local_append_stores_a_null_payload_as_none() {
    let e = ChainManager::new(7, 0).append("kernel", "note", Some(Value::Null));
    assert_eq!(e.payload, None);
}

/// A chain written before the fix can hold a `null` payload. It loads from
/// disk again, and the payload its hash covers is still there.
#[test]
fn a_stored_chain_with_a_null_payload_still_loads() {
    let g = genesis(7, start());
    let old = next_event(&g, "kernel", "note", Some(Value::Null));
    let cm = ChainManager::from_events(vec![g, old], 0).expect("loads");
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("chain.rvf");
    cm.save_to_rvf(&path).expect("saves");
    let loaded = ChainManager::load_from_rvf(&path, 0).expect("reads it back");
    assert_eq!(loaded.tail(1)[0].payload, Some(Value::Null));
}

#[test]
fn a_null_payload_replicates() {
    let (cm, g) = sink();
    let event = next_event(&g, "kernel", "note", Some(Value::Null));
    assert_eq!(sync(Arc::new(cm), &[event]), Ok(1));
}

#[test]
#[ignore = "C7: serde_json parses some floats one step off, so honest replication is refused"]
fn float_payloads_replicate() {
    let (cm, mut tip) = sink();
    let cm = Arc::new(cm);
    // Weyl sequence over [0, 1): ordinary scores, nothing exotic.
    let refused: Vec<f64> = (1..=1000_u32)
        .map(|i| (f64::from(i) * 0.618_033_988_749_894_9).fract())
        .filter(|&score| {
            let event = next_event(&tip, "gate", "score", Some(json!({ "score": score })));
            let ok = sync(cm.clone(), std::slice::from_ref(&event)).is_ok();
            if ok {
                tip = event;
            }
            !ok
        })
        .collect();
    assert!(
        refused.is_empty(),
        "{} of 1000 refused, first {:?}",
        refused.len(),
        refused.first()
    );
}

#[test]
#[ignore = "C7: the write-ahead log is JSON too, so one unlucky float makes a node refuse its own log"]
fn a_float_payload_survives_a_restart_from_the_log() {
    let dir = tempfile::tempdir().expect("temp dir");
    let (wal, rvf) = (dir.path().join("chain.wal"), dir.path().join("chain.rvf"));
    let before = ChainManager::new(7, 0);
    before.attach_wal(&wal, &rvf, None).expect("log attaches");
    // The first value `float_payloads_replicate` reports.
    let event = before.append(
        "gate",
        "score",
        Some(json!({"score": 0.090_169_943_749_474_51})),
    );
    before
        .wait_durable(event.sequence, Duration::from_secs(10))
        .expect("on disk");
    drop(before);
    let after = ChainManager::new(7, 0);
    after
        .attach_wal(&wal, &rvf, None)
        .expect("the node can read its own log back");
}
