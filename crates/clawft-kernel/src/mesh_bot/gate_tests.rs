//! Gate, directory and approvers-file tests (split from `tests.rs` to keep
//! each file under 500 lines). Shared fixtures live in `tests.rs`.

use std::sync::Arc;

use chrono::{Duration, Utc};
use clawft_types::mesh_bot::{ApproverSet, BotEngine, BotRecord, BotState, GrantRequest};
use serde_json::{Value, json};

use super::tests::{Rec, owner, owner_key, registry, uri};
use super::*;
use crate::gate::{GateBackend, GateDecision};

// ── gate ─────────────────────────────────────────────────────────────

struct Fixed(GateDecision);
impl GateBackend for Fixed {
    fn check(&self, _a: &str, _b: &str, _c: &Value) -> GateDecision {
        self.0.clone()
    }
}

fn permit() -> Arc<dyn GateBackend> {
    Arc::new(Fixed(GateDecision::Permit { token: None }))
}

#[test]
fn gate_denies_ungranted_and_hard_limits_even_if_inner_permits() {
    let d = tempfile::tempdir().unwrap();
    let (g, _) = registry(d.path());
    let rec = Arc::new(Rec::default());
    let gate = BotGrantGate::new(
        "bot1",
        "weftos://mesh.bot.dev",
        g,
        Some(permit()),
        rec.clone(),
    );
    assert!(gate.check("a", "tool.write_file", &json!({})).is_deny());
    assert!(gate.check("a", "repo.trunk.write", &json!({})).is_deny());
    assert!(rec.kinds().iter().all(|k| k == gate::EVENT_BOT_GATE));
}

#[test]
fn gate_auto_grant_defers_to_inner_and_inner_deny_wins() {
    let d = tempfile::tempdir().unwrap();
    let (g, _) = registry(d.path());
    g.grant(
        &owner(),
        "bot1",
        &GrantRequest::auto("tool.*"),
        None,
        Utc::now(),
    )
    .unwrap();
    let ok = BotGrantGate::new("bot1", "u", g.clone(), Some(permit()), Arc::new(NoJournal));
    assert!(ok.check("a", "tool.read_file", &json!({})).is_permit());
    let inner_deny: Arc<dyn GateBackend> = Arc::new(Fixed(GateDecision::Deny {
        reason: "rule".into(),
        receipt: None,
    }));
    let no = BotGrantGate::new("bot1", "u", g, Some(inner_deny), Arc::new(NoJournal));
    assert!(no.check("a", "tool.read_file", &json!({})).is_deny());
}

#[test]
fn gate_go_grant_defers_naming_the_object() {
    let d = tempfile::tempdir().unwrap();
    let (g, _) = registry(d.path());
    g.grant(
        &owner(),
        "bot1",
        &GrantRequest::auto("release.cut"),
        None,
        Utc::now(),
    )
    .unwrap();
    let gate = BotGrantGate::new("bot1", "u", g, Some(permit()), Arc::new(NoJournal));
    match gate.check("a", "release.cut", &json!({"tag": "v1"})) {
        GateDecision::Defer { reason } => {
            assert!(reason.contains(r#"release.cut {"tag":"v1"}"#), "{reason}")
        }
        d => panic!("{d:?}"),
    }
}

#[test]
fn gate_respects_object_scope() {
    let d = tempfile::tempdir().unwrap();
    let (g, _) = registry(d.path());
    let mut r = GrantRequest::auto("tool.write_file");
    r.object_scope = Some("/work/dev/".into());
    g.grant(&owner(), "bot1", &r, None, Utc::now()).unwrap();
    let gate = BotGrantGate::new("bot1", "u", g, None, Arc::new(NoJournal));
    assert!(
        gate.check("a", "tool.write_file", &json!({"path": "/work/dev/a.rs"}))
            .is_permit()
    );
    assert!(
        gate.check("a", "tool.write_file", &json!({"path": "/etc/passwd"}))
            .is_deny()
    );
}

/// Grant escalation through the gate: a scoped grant is not widened by a
/// long path whose `..` sits past any truncation point, nor by a context
/// that names one object for the scope check and another for the tool.
#[test]
fn gate_scope_cannot_be_escaped_by_long_paths_or_two_objects() {
    let d = tempfile::tempdir().unwrap();
    let (g, _) = registry(d.path());
    let mut r = GrantRequest::auto("tool.write_file");
    r.object_scope = Some("/work/dev".into());
    g.grant(&owner(), "bot1", &r, None, Utc::now()).unwrap();
    let gate = BotGrantGate::new("bot1", "u", g, None, Arc::new(NoJournal));
    let long = format!("/work/dev/{}/../../../etc/passwd", "a".repeat(400));
    assert!(
        gate.check("a", "tool.write_file", &json!({ "path": long }))
            .is_deny()
    );
    assert!(
        gate.check(
            "a",
            "tool.write_file",
            &json!({"object": "/work/dev/a.rs", "path": "/etc/passwd"})
        )
        .is_deny()
    );
    assert!(
        gate.check(
            "a",
            "tool.write_file",
            &json!({"object": "/work/dev/a.rs", "path": "/work/dev/a.rs"})
        )
        .is_permit()
    );
}

// ── directory ────────────────────────────────────────────────────────

fn record(u: &str, node: &str, pid: Option<u64>) -> BotRecord {
    let now = Utc::now();
    BotRecord {
        uri: uri(u),
        key_id: format!("k-{u}"),
        pubkey: "00".repeat(32),
        node_id: node.into(),
        definition: "developer".into(),
        definition_version: None,
        engine: BotEngine::Native,
        state: BotState::Running,
        reason: None,
        pid,
        instance_id: None,
        last_heartbeat: now,
        current_task: None,
        grants: vec![],
        started_at: now,
    }
}

#[test]
fn directory_persists_and_restart_marks_bots_dead_until_re_registered() {
    let d = tempfile::tempdir().unwrap();
    let dir = BotDirectory::open(d.path()).unwrap();
    dir.upsert(record("dev", "n1", Some(7))).unwrap();
    assert_eq!(dir.lookup(&uri("dev")).unwrap().state, BotState::Running);
    let reopened = BotDirectory::open(d.path()).unwrap();
    let r = reopened.lookup(&uri("dev")).unwrap();
    assert_eq!(r.state, BotState::Dead);
    assert!(r.reason.unwrap().contains("restarted"));
}

#[test]
fn reconcile_marks_gone_processes_dead() {
    let d = tempfile::tempdir().unwrap();
    let dir = BotDirectory::open(d.path()).unwrap();
    dir.upsert(record("a", "n1", Some(1))).unwrap();
    dir.upsert(record("b", "n1", Some(2))).unwrap();
    assert_eq!(dir.reconcile(|pid| pid == 1, Utc::now()), 1);
    assert_eq!(dir.lookup(&uri("a")).unwrap().state, BotState::Running);
    assert_eq!(dir.lookup(&uri("b")).unwrap().state, BotState::Dead);
}

#[test]
fn mesh_merge_names_unreachable_nodes_without_stale_bots() {
    let now = Utc::now();
    let view = merge_mesh(vec![
        NodeListing::answered("pg", vec![record("dev", "pg", Some(1))], now),
        NodeListing::unreachable("mac", "connection refused", now),
        // A node may not speak for another node's bot.
        NodeListing::answered("x", vec![record("spoof", "pg", Some(2))], now),
    ]);
    assert_eq!(view.bots.len(), 1);
    assert_eq!(view.bots[0].uri, uri("dev"));
    let mac = view.nodes.iter().find(|n| n.node_id == "mac").unwrap();
    assert!(!mac.reachable && mac.bots.is_empty());
    assert_eq!(mac.error.as_deref(), Some("connection refused"));
}

#[test]
fn mesh_merge_reports_a_uri_claimed_by_two_nodes() {
    let now = Utc::now();
    let mut older = record("dev", "a", Some(1));
    older.last_heartbeat = now - Duration::minutes(1);
    let view = merge_mesh(vec![
        NodeListing::answered("a", vec![older], now),
        NodeListing::answered("b", vec![record("dev", "b", Some(1))], now),
    ]);
    assert_eq!(view.conflicts, vec!["weftos://mesh.bot.dev".to_string()]);
    assert_eq!(view.bots[0].node_id, "b");
}

// ── approvers file ───────────────────────────────────────────────────

#[test]
fn approvers_file_absent_valid_and_unusable() {
    let d = tempfile::tempdir().unwrap();
    assert_eq!(load_approvers(d.path()), ApproversFile::Absent);
    let set = ApproverSet::from_keys(&[(owner_key().verifying_key().to_bytes(), "owner")]);
    std::fs::write(
        d.path().join(APPROVERS_FILE),
        serde_json::to_vec(&set).unwrap(),
    )
    .unwrap();
    assert!(matches!(load_approvers(d.path()), ApproversFile::Set(_)));
    std::fs::write(
        d.path().join(APPROVERS_FILE),
        b"{\"approvers\":{\"bad\":{\"pubkey\":\"00\"}}}",
    )
    .unwrap();
    assert!(matches!(
        load_approvers(d.path()),
        ApproversFile::Unusable(_)
    ));
    std::fs::write(d.path().join(APPROVERS_FILE), b"{}").unwrap();
    assert!(matches!(
        load_approvers(d.path()),
        ApproversFile::Unusable(_)
    ));
}

/// Different request: two long objects that share their first 256 bytes
/// still name different GOs (the shortened form carries a digest).
#[test]
fn long_go_objects_that_share_a_prefix_stay_distinct() {
    let base = "a".repeat(400);
    let one = gate::go_object("write_file", &json!({ "path": format!("{base}/one") }));
    let two = gate::go_object("write_file", &json!({ "path": format!("{base}/two") }));
    assert_ne!(one, two);
    assert!(one.len() <= 256, "{}", one.len());
    assert!(one.contains(" sha256:"));
    let short = gate::go_object("write_file", &json!({ "path": "/repo/a" }));
    assert!(!short.contains("sha256:"), "{short}");
}
