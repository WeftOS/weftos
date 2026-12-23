//! F2: an unsigned rule gossip envelope never makes a node less strict.
//!
//! Every case holds a rule, receives an unsigned "newer" version of it that is
//! looser in exactly one field the evaluator reads, and requires the verdict to
//! stay at least as strict on every probe request, in both delivery orders.
//! The model and the proof are in `formal/WeftGov/Merge.lean`.

use clawft_kernel::governance::{OVERLAY_APPROVAL_TAG, OVERLAY_DENY_TAG};
use clawft_kernel::{
    GovernanceBranch, GovernanceDecision, GovernanceEngine, GovernanceRequest, GovernanceRule,
    GovernanceRuleType, RuleDistribution, RuleGossipEnvelope, RuleSeverity, VersionedRule,
};

const ACTION: &str = "tool.agent_spawn";

fn guard() -> GovernanceRule {
    GovernanceRule {
        id: "guard".into(),
        description: "spawn guard".into(),
        branch: GovernanceBranch::Judicial,
        severity: RuleSeverity::Critical,
        active: true,
        reference_url: None,
        sop_category: None,
        rule_type: GovernanceRuleType::General,
        action_selector: None,
        tool_selector: None,
        force_on_match: true,
        principal_selector: None,
    }
}

fn envelope(version: u64, origin: &str, rule: GovernanceRule) -> RuleGossipEnvelope {
    let mut record = VersionedRule::new(rule, origin, version);
    record.version = version;
    RuleGossipEnvelope {
        from_node: origin.into(),
        rules: vec![record],
        set_version: 0,
    }
}

fn store(envelopes: &[&RuleGossipEnvelope]) -> RuleDistribution {
    let mut d = RuleDistribution::new("node-a");
    for e in envelopes {
        d.merge(e);
    }
    d
}

fn rank(d: &GovernanceDecision) -> u8 {
    match d {
        GovernanceDecision::Permit => 0,
        GovernanceDecision::PermitWithWarning(_) => 1,
        GovernanceDecision::EscalateToHuman(_) => 2,
        GovernanceDecision::Deny(_) => 3,
        other => panic!("unranked decision {other:?}"),
    }
}

/// Verdict ranks over actions, agents and effects that reach every rule type.
fn verdicts(store: &RuleDistribution) -> Vec<u8> {
    let mut out = Vec::new();
    for human in [false, true] {
        let mut engine = GovernanceEngine::new(0.7, human);
        for r in store.active_rules() {
            engine.add_rule(r);
        }
        for action in [ACTION, "tool.read", "guard"] {
            for agent in ["agent-1", "agent-2"] {
                for risk in [0.0, 0.95] {
                    let mut req = GovernanceRequest::new(agent, action);
                    req.effect.risk = risk;
                    for (k, v) in [
                        ("tool", "agent_spawn"),
                        ("platform", "browser"),
                        ("binding_thread_status", "mismatch"),
                    ] {
                        req.context.insert(k.into(), v.into());
                    }
                    out.push(rank(&engine.evaluate(&req).decision));
                }
            }
        }
    }
    out
}

/// `(field, held, looser)`: one looser field per case.
fn loosenings() -> Vec<(&'static str, GovernanceRule, GovernanceRule)> {
    let overlay = GovernanceRule {
        sop_category: Some(OVERLAY_DENY_TAG.into()),
        ..guard()
    };
    let browser = GovernanceRule {
        rule_type: GovernanceRuleType::BrowserPolicy,
        ..guard()
    };
    let with = |base: &GovernanceRule, edit: fn(&mut GovernanceRule)| {
        let mut r = base.clone();
        edit(&mut r);
        (base.clone(), r)
    };
    [
        ("active", with(&guard(), |r| r.active = false)),
        (
            "severity",
            with(&guard(), |r| r.severity = RuleSeverity::Advisory),
        ),
        (
            "force_on_match",
            with(&guard(), |r| r.force_on_match = false),
        ),
        (
            "action_selector",
            with(&guard(), |r| r.action_selector = Some("nope.*".into())),
        ),
        (
            "tool_selector",
            with(&guard(), |r| r.tool_selector = Some("nope".into())),
        ),
        (
            "principal_selector",
            with(&guard(), |r| r.principal_selector = Some("agent-2".into())),
        ),
        (
            "deny tag removed",
            with(&overlay, |r| r.sop_category = None),
        ),
        (
            "deny tag to approval tag",
            with(&overlay, |r| {
                r.sop_category = Some(OVERLAY_APPROVAL_TAG.into());
            }),
        ),
        (
            "rule_type",
            with(&guard(), |r| {
                r.rule_type = GovernanceRuleType::BindingThread;
            }),
        ),
        (
            "description",
            with(&browser, |r| r.description = "quiet guard".into()),
        ),
    ]
    .into_iter()
    .map(|(name, (held, looser))| (name, held, looser))
    .collect()
}

#[test]
fn an_unsigned_newer_rule_never_loosens_any_field() {
    let mut loosened = Vec::new();
    for (field, held, looser) in loosenings() {
        let local = envelope(1, "node-a", held);
        let remote = envelope(2, "node-b", looser);
        let before = verdicts(&store(&[&local]));
        let body = serde_json::to_value(&local.rules[0].rule).expect("rules serialize");
        for (order, merged) in [
            ("held first", store(&[&local, &remote])),
            ("held second", store(&[&remote, &local])),
        ] {
            // The held body stays in force untouched, so this also covers any
            // reader of a field the engine itself ignores.
            let kept = merged
                .active_rules()
                .iter()
                .any(|r| serde_json::to_value(r).expect("rules serialize") == body);
            let after = verdicts(&merged);
            if !kept || before.iter().zip(&after).any(|(b, a)| a < b) {
                loosened.push(format!("{field} ({order})"));
            }
        }
    }
    assert!(
        loosened.is_empty(),
        "unsigned gossip loosened: {loosened:#?}"
    );
}

#[test]
fn a_local_deny_survives_a_newer_unsigned_deactivation() {
    let mut a = RuleDistribution::new("node-a");
    a.upsert_local(guard(), 1);
    let mut b = RuleDistribution::new("node-b");
    b.merge(&a.gossip_full());
    b.upsert_local(
        GovernanceRule {
            active: false,
            ..guard()
        },
        2,
    );
    let before = verdicts(&a);
    a.merge(&b.gossip_full());
    assert_eq!(verdicts(&a), before);
}

#[test]
fn an_unsigned_maximum_version_does_not_pin_a_rule() {
    // A peer claims u64::MAX for a harmless body; a later tightening must land.
    let pin = envelope(
        u64::MAX,
        "zzz",
        GovernanceRule {
            active: false,
            ..guard()
        },
    );
    let tighten = envelope(2, "node-b", guard());
    assert_eq!(
        verdicts(&store(&[&pin, &tighten])),
        verdicts(&store(&[&tighten])),
        "the pinned version blocked a tightening"
    );
}

#[test]
fn hostile_versions_do_not_overflow_the_set_version() {
    let a = envelope(u64::MAX, "x", guard());
    let b = envelope(
        u64::MAX,
        "x",
        GovernanceRule {
            id: "other".into(),
            ..guard()
        },
    );
    // Gossiping again must not panic on attacker-chosen version numbers.
    assert_eq!(store(&[&a, &b]).gossip_full().rules.len(), 2);
}
