//! Parent-policy file handling and the gate swap under concurrency
//! (ADR-103 D8, package E).

use std::path::PathBuf;
use std::sync::Arc;

use clawft_types::config::overlay::Limits;

use crate::gate::{GateBackend, GateDecision};
use crate::governance::{GovernanceDecision, QuotaCaller, RuleSeverity};
use crate::governance_overlay_tests::{base_parent, parent_with, rule, user_key};
use crate::overlay_runtime_tests::{Fixture, Running, fixture, start, start_with};
use crate::parent_policy::write_atomic_0600;
use crate::rate_limit::RateLimitConfig;
use serde_json::json;

fn check(g: &Arc<dyn GateBackend>, action: &str) -> GateDecision {
    g.check("agent-1", action, &json!({}))
}

#[test]
fn write_atomic_is_private_and_leaves_no_temp_file() {
    let t = tempfile::tempdir().unwrap();
    let p: PathBuf = t.path().join("sub").join("f.json");
    write_atomic_0600(&p, b"one").unwrap();
    write_atomic_0600(&p, b"two").unwrap();
    assert_eq!(std::fs::read(&p).unwrap(), b"two");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&p).unwrap().permissions().mode() & 0o777, 0o600);
    }
    let names: Vec<_> = std::fs::read_dir(p.parent().unwrap())
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    assert_eq!(names, ["f.json"]);
}

#[test]
fn export_to_continues_the_version_and_never_goes_backwards() {
    let t = tempfile::tempdir().unwrap();
    let path = t.path().join("run").join("parent-policy.json");
    let engine = crate::governance::GovernanceEngine::new(0.8, false);
    let a = crate::parent_policy::export_to(&path, &engine, &Limits::default(), &user_key()).unwrap();
    let b = crate::parent_policy::export_to(&path, &engine, &Limits::default(), &user_key()).unwrap();
    assert!(b.version > a.version);
    let loaded = crate::parent_policy::load_parent_policy(&path).unwrap();
    assert_eq!(loaded.version, b.version);
    crate::parent_policy::verify_parent_policy(&loaded, &user_key().verifying_key().to_bytes())
        .unwrap();
}

// ── a decision is never chained with the other generation's hash ─────────

#[test]
fn concurrent_checks_and_swaps_never_pair_a_decision_with_the_wrong_hash() {
    // Policy A denies net.fetch; policy B permits it. Whatever interleaving,
    // a `governance.deny` event must carry A's hash and a `governance.permit`
    // event B's.
    let a_rules = {
        let mut r = base_parent().rules;
        r.push(rule("NET", RuleSeverity::Blocking, Some("net.*"), true, true));
        r
    };
    let policy_a = |v| parent_with(a_rules.clone(), base_parent().limits, v);
    let policy_b = |v| parent_with(base_parent().rules, base_parent().limits, v);
    let f = fixture(&policy_a(1), None);
    let r = start(&f);
    let hash_a = r.rt.rule_hash().unwrap();
    r.rt.apply_parent_update(policy_b(2)).unwrap();
    let hash_b = r.rt.rule_hash().unwrap();
    assert_ne!(hash_a, hash_b);

    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let checkers: Vec<_> = (0..3)
        .map(|_| {
            let (g, stop) = (Arc::clone(&r.gate), Arc::clone(&stop));
            std::thread::spawn(move || {
                let mut n = 0u32;
                while !stop.load(std::sync::atomic::Ordering::Relaxed) && n < 40_000 {
                    check(&g, "net.fetch");
                    n += 1;
                }
            })
        })
        .collect();
    for v in 3..60u64 {
        let p = if v % 2 == 1 { policy_a(v) } else { policy_b(v) };
        r.rt.apply_parent_update(p).unwrap();
    }
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    for c in checkers {
        c.join().unwrap();
    }

    let (mut denies, mut permits) = (0, 0);
    for e in r.cm.tail(0) {
        match e.kind.as_str() {
            "governance.deny" => {
                denies += 1;
                assert_eq!(e.rule_hash, Some(hash_a), "deny chained with the wrong hash");
            }
            "governance.permit" => {
                permits += 1;
                assert_eq!(e.rule_hash, Some(hash_b), "permit chained with the wrong hash");
            }
            _ => {}
        }
    }
    assert!(denies > 0 && permits > 0, "both generations must have been exercised");
}

#[test]
fn a_swapped_gate_keeps_the_configured_rate_limit() {
    // `start` configures an unlimited quota; the default would start denying
    // ("rate limited") well inside this loop.
    let f = fixture(&base_parent(), None);
    let r = start(&f);
    r.rt.apply_parent_update(parent_with(base_parent().rules, base_parent().limits, 2)).unwrap();
    for i in 0..30_000 {
        assert!(
            matches!(check(&r.gate, "tool.read_file"), GateDecision::Permit { .. }),
            "denied at check {i}"
        );
    }
}

// ── quota: per caller, and carried across a swap (card e64d3f96) ─────────

/// A running project gate with `per_principal` and `per_peer` evaluations per
/// minute. The long window keeps the counts independent of machine load. The
/// fixture owns the project files a later update re-checks.
fn limited(per_principal: u32, per_peer: u32) -> (Fixture, Running) {
    let f = fixture(&base_parent(), None);
    let r = start_with(&f, |g| {
        g.engine()
            .set_peer_eval_rate_limit(RateLimitConfig::per_minute(per_peer));
        g.with_eval_rate_limit(RateLimitConfig::per_minute(per_principal))
    });
    (f, r)
}

/// The engine's reason when `connection` is refused, `None` when permitted.
fn refusal(g: &Arc<dyn GateBackend>, connection: &str) -> Option<String> {
    let caller = QuotaCaller {
        connection,
        peer: Some("501"),
    };
    let v = g
        .check_detailed_for_caller(&caller, "agent-1", "tool.read_file", &json!({}))
        .expect("an engine-backed gate");
    match v.decision {
        GovernanceDecision::Deny(why) => Some(why),
        _ => None,
    }
}

#[test]
fn a_project_gate_scopes_the_quota_to_the_caller() {
    let (_f, r) = limited(1, 100);
    assert_eq!(refusal(&r.gate, "c1"), None);
    assert_eq!(refusal(&r.gate, "c2"), None, "c2 has its own bucket");
    let why = refusal(&r.gate, "c1").expect("c1 spent its bucket");
    assert!(why.contains("principal 'agent-1'"), "{why}");
}

#[test]
fn a_project_gate_applies_the_peer_ceiling_across_connections() {
    let (_f, r) = limited(100, 2);
    assert_eq!(refusal(&r.gate, "c1"), None);
    assert_eq!(refusal(&r.gate, "c2"), None);
    let why = refusal(&r.gate, "c3").expect("the peer is over its ceiling");
    assert!(why.contains("peer aggregate"), "{why}");
}

#[test]
fn a_swapped_gate_keeps_the_spent_rate_limit_budget() {
    let (_f, r) = limited(2, 100);
    let update = |v| parent_with(base_parent().rules, base_parent().limits, v);
    for _ in 0..2 {
        assert!(matches!(check(&r.gate, "tool.read_file"), GateDecision::Permit { .. }));
    }
    assert!(matches!(check(&r.gate, "tool.read_file"), GateDecision::Deny { .. }));
    r.rt.apply_parent_update(update(2)).unwrap();
    match check(&r.gate, "tool.read_file") {
        GateDecision::Deny { reason, .. } => assert!(reason.contains("rate limited"), "{reason}"),
        d => panic!("a rule rebuild let a rate-limited principal through: {d:?}"),
    }
}

#[test]
fn a_swapped_gate_keeps_the_spent_peer_budget() {
    let (_f, r) = limited(100, 1);
    assert_eq!(refusal(&r.gate, "c1"), None);
    r.rt.apply_parent_update(parent_with(base_parent().rules, base_parent().limits, 2))
        .unwrap();
    let why = refusal(&r.gate, "c2").expect("the peer is still over its ceiling");
    assert!(why.contains("peer aggregate"), "{why}");
}
