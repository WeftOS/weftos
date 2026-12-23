//! G0 re-verification probe (Tapestry plan Q16, 2026-11-07).
//!
//! G0 was a rule-order bug: a Warning-severity browser_policy match cleared a
//! block set by an earlier rule, so the same rules in a different order could
//! turn a Deny into a Permit. Fixed in `fe59c46ab`; the in-crate test
//! `rule_order_does_not_change_decision` covers one request over 720 orders.
//!
//! This probe widens the check: several rule sets that mix every rule kind and
//! severity the evaluator branches on (general Blocking/Warning/Advisory,
//! overlay approval and overlay deny, browser_policy at Blocking and Warning,
//! binding-thread at Blocking and Warning, force-on-match), several request
//! shapes (browser spawn, high and low effect, binding-thread mismatch), and
//! both `human_approval_required` settings. For every (set, config, request)
//! it evaluates every permutation of the rules and asserts the decision kind
//! never changes. It also reruns the original G0 pair in both orders.

use std::collections::{BTreeMap, BTreeSet};

use clawft_kernel::{GovernanceDecision, GovernanceEngine, GovernanceRequest, GovernanceRule, RuleSeverity};

#[path = "support/g0_domain.rs"]
mod g0_domain;
use g0_domain::{permutations, requests, rule_sets, with_severity};

fn kind(d: &GovernanceDecision) -> &'static str {
    match d {
        GovernanceDecision::Permit => "Permit",
        GovernanceDecision::PermitWithWarning(_) => "PermitWithWarning",
        GovernanceDecision::EscalateToHuman(_) => "EscalateToHuman",
        GovernanceDecision::Deny(_) => "Deny",
        // The enum is #[non_exhaustive]; a new kind must show up, not hide.
        _ => "Other",
    }
}

#[test]
fn original_g0_pair_denies_in_both_orders() {
    let warn_bp = with_severity(
        GovernanceRule::browser_policy("BP-002", "Browser nodes cannot spawn child agents without capability elevation"),
        RuleSeverity::Warning,
    );
    let mut req = GovernanceRequest::new("agent-1", "tool.agent_spawn");
    req.context.insert("tool".into(), "agent_spawn".into());
    req.context.insert("platform".into(), "browser".into());
    for order in [
        vec![GovernanceRule::spawn_requires_approval(), warn_bp.clone()],
        vec![warn_bp.clone(), GovernanceRule::spawn_requires_approval()],
    ] {
        let mut e = GovernanceEngine::new(0.7, false);
        for r in order {
            e.add_rule(r);
        }
        let d = e.evaluate(&req).decision;
        assert!(matches!(d, GovernanceDecision::Deny(_)), "expected Deny, got {d:?}");
    }
}

#[test]
fn decision_kind_never_depends_on_rule_order() {
    let mut summary: BTreeMap<String, BTreeSet<&'static str>> = BTreeMap::new();
    let mut evaluations = 0usize;
    for (set_name, rules) in rule_sets() {
        let perms = permutations(&rules);
        for human in [false, true] {
            for (req_name, req) in requests() {
                let mut kinds = BTreeSet::new();
                for perm in &perms {
                    // A fresh engine per order: the per-principal evaluation
                    // rate limit must not bleed between permutations.
                    let mut e = GovernanceEngine::new(0.7, human);
                    for r in perm {
                        e.add_rule(r.clone());
                    }
                    kinds.insert(kind(&e.evaluate(&req).decision));
                    evaluations += 1;
                }
                assert_eq!(
                    kinds.len(),
                    1,
                    "{set_name} human_approval={human} {req_name}: order changed the decision: {kinds:?}"
                );
                summary.insert(format!("{set_name} human={human} {req_name}"), kinds);
            }
        }
    }
    for (k, v) in &summary {
        println!("G0-REVERIFY {k}: {v:?}");
    }
    let all: BTreeSet<_> = summary.values().flatten().copied().collect();
    println!("G0-REVERIFY evaluations={evaluations} distinct_kinds={all:?}");
    // The probe is only meaningful if it reaches more than one outcome.
    assert!(all.len() >= 3, "probe too narrow: only reached {all:?}");
}
