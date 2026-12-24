//! An effect that cannot be read counts as over the threshold; an absent one
//! stays zero (card 664c81f2).

use serde_json::{Value, json};

use crate::environment::{Environment, EnvironmentClass, GovernanceScope};
use crate::gate::{GateBackend, GateDecision, GovernanceGate};
use crate::governance::{
    EffectVector, GovernanceBranch, GovernanceDecision, GovernanceEngine, GovernanceRequest,
    GovernanceRule, GovernanceRuleType, RuleSeverity,
};

const DIMENSIONS: [&str; 5] = ["risk", "fairness", "privacy", "novelty", "security"];

fn rule(id: &str, severity: RuleSeverity, rule_type: GovernanceRuleType) -> GovernanceRule {
    GovernanceRule {
        id: id.into(),
        description: "effect guard".into(),
        branch: GovernanceBranch::Judicial,
        severity,
        active: true,
        reference_url: None,
        sop_category: None,
        rule_type,
        action_selector: None,
        tool_selector: None,
        force_on_match: false,
        principal_selector: None,
    }
}

/// A blocking rule that fires only when the effect is over `threshold`.
fn blocking_gate(threshold: f64, human: bool) -> GovernanceGate {
    GovernanceGate::new(threshold, human).add_rule(rule(
        "r1",
        RuleSeverity::Blocking,
        GovernanceRuleType::General,
    ))
}

/// Effects that are present and cannot be read, whole or in one dimension.
fn unreadable_effects() -> Vec<Value> {
    let mut all = vec![
        json!("high"),
        json!(0.95),
        json!(true),
        Value::Null,
        json!([]),
        json!([0.0, 0.0, 0.0, 0.0, 0.0]),
    ];
    for dim in DIMENSIONS {
        for bad in [json!("0.0"), Value::Null, json!([0.0]), json!({}), json!(false)] {
            let mut effect = json!({"risk": 0.0});
            effect[dim] = bad;
            all.push(effect);
        }
    }
    all
}

#[test]
fn an_unreadable_effect_is_denied_like_one_over_the_threshold() {
    // The threshold 1.0 gate shows the count is over any threshold, not 1.0.
    for gate in [blocking_gate(0.5, false), blocking_gate(1.0, false)] {
        for effect in unreadable_effects() {
            let ctx = json!({ "effect": effect });
            let decision = gate.check("agent-1", "tool.x", &ctx);
            assert!(decision.is_deny(), "{ctx} gave {decision:?}");
            let detailed = gate.check_detailed("agent-1", "tool.x", &ctx).unwrap();
            assert!(
                matches!(&detailed.decision, GovernanceDecision::Deny(r) if r.contains("non-finite")),
                "{ctx} gave {:?}",
                detailed.decision
            );
        }
    }
}

#[test]
fn an_unreadable_effect_is_deferred_under_human_approval_and_warns() {
    let gate = blocking_gate(0.5, true);
    let ctx = json!({"effect": {"risk": "0.95"}});
    assert!(matches!(
        gate.check("agent-1", "tool.x", &ctx),
        GateDecision::Defer { .. }
    ));
    let warning = GovernanceGate::new(0.5, false).add_rule(rule(
        "w1",
        RuleSeverity::Warning,
        GovernanceRuleType::General,
    ));
    let verdict = warning.check_detailed("agent-1", "tool.x", &ctx).unwrap();
    assert!(matches!(
        verdict.decision,
        GovernanceDecision::PermitWithWarning(_)
    ));
}

#[test]
fn absent_and_partial_effects_keep_their_value() {
    let gate = blocking_gate(0.5, false);
    for ctx in [
        json!({}),
        json!({"tool": "x"}),
        json!(null),
        json!({"effect": {}}),
        json!({"effect": {"risk": 0.1}}),
        json!({"effect": {"risk": 0.1, "security": 0.1, "privacy": 0.1}}),
        json!({"effect": {"risk": 0, "fairness": 0}}),
        json!({"effect": {"not_a_dimension": "x"}}),
    ] {
        let decision = gate.check("agent-1", "tool.x", &ctx);
        assert!(decision.is_permit(), "{ctx} gave {decision:?}");
    }
    let over = json!({"effect": {"risk": 0.9}});
    assert!(gate.check("agent-1", "tool.x", &over).is_deny());
}

/// Every vector with one non-finite dimension.
fn non_finite_vectors() -> Vec<EffectVector> {
    let mut all = Vec::new();
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        for dim in 0..DIMENSIONS.len() {
            let mut d = [0.0; 5];
            d[dim] = bad;
            let [risk, fairness, privacy, novelty, security] = d;
            all.push(EffectVector {
                risk,
                fairness,
                privacy,
                novelty,
                security,
            });
        }
    }
    all
}

#[test]
fn the_engine_counts_a_non_finite_dimension_as_over_the_threshold() {
    let mut engine = GovernanceEngine::new(0.5, false);
    engine.add_rule(rule("r1", RuleSeverity::Blocking, GovernanceRuleType::General));
    let env = Environment {
        id: "dev".into(),
        name: "dev".into(),
        class: EnvironmentClass::Development,
        governance: GovernanceScope::default(),
        labels: Default::default(),
    };
    for effect in non_finite_vectors() {
        let request = GovernanceRequest::new("agent-1", "tool.x").with_effect(effect.clone());
        let result = engine.evaluate(&request);
        assert!(result.threshold_exceeded, "{effect:?}");
        assert!(
            matches!(result.decision, GovernanceDecision::Deny(_)),
            "{effect:?} gave {:?}",
            result.decision
        );
        let in_env = GovernanceEngine::new(0.5, false).evaluate_in_environment(&request, &env);
        assert!(
            matches!(in_env.decision, GovernanceDecision::Deny(_)),
            "{effect:?} in an environment gave {:?}",
            in_env.decision
        );
    }
}

#[test]
fn a_binding_thread_rule_sees_an_unreadable_effect() {
    let gate = GovernanceGate::new(0.5, false).add_rule(rule(
        "soul.binding_thread_intact",
        RuleSeverity::Blocking,
        GovernanceRuleType::BindingThread,
    ));
    let action = "soul.binding_thread_intact";
    // Security is what the rule reads even when the status says ok.
    for ctx in [
        json!({"effect": "high"}),
        json!({"effect": {"security": "1.0"}, "binding_thread_status": "ok"}),
        json!({"effect": {"risk": null}}),
    ] {
        assert!(gate.check("agent-1", action, &ctx).is_deny(), "{ctx}");
    }
    for ctx in [
        json!({}),
        json!({"effect": {"risk": 0.1}}),
        json!({"effect": {"risk": "x"}, "binding_thread_status": "ok"}),
    ] {
        assert!(gate.check("agent-1", action, &ctx).is_permit(), "{ctx}");
    }
}

#[test]
fn the_chain_records_an_unreadable_dimension_as_null_and_over_threshold() {
    let cm = std::sync::Arc::new(crate::chain::ChainManager::new(0, 100));
    let gate = blocking_gate(0.5, false).with_chain(std::sync::Arc::clone(&cm));
    gate.check("agent-1", "tool.x", &json!({"effect": {"risk": "very"}}));
    let event = cm.tail(1).pop().unwrap();
    assert_eq!(event.kind, "governance.deny");
    let payload = event.payload.unwrap();
    assert_eq!(payload["effect"]["risk"], Value::Null);
    assert_eq!(payload["effect"]["security"], 0.0);
    assert_eq!(payload["threshold_exceeded"], true);
}
