//! The user daemon's own overlay (ADR-103 A18 follow-up, owner decision N21):
//! `<runtime root>/user-overlay.toml` adds asker-scoped rules to the user
//! daemon's rule set, so `governance.parent.push` carries them to children.
//! These tests pin the rule-level contract; the booted daemon and the push are
//! in `clawft-weave/tests/governance_user_scoped*.rs`.

use crate::governance::{
    GovernanceDecision, GovernanceEngine, GovernanceRequest, GovernanceRule, RuleSeverity,
};
use crate::governance_overlay::{
    Overlay, OverlayError, load_user_overlay_rules, merge, user_overlay_rules,
};
use crate::governance_overlay_tests::{engine_of, ov, parent_with, rule};
use crate::parent_policy::parent_rules_hash;
use clawft_types::config::overlay::Limits;

fn genesis() -> Vec<GovernanceRule> {
    vec![
        rule("GOV-001", RuleSeverity::Blocking, None, false, true),
        rule("WL-DENY", RuleSeverity::Blocking, Some("workload.*"), true, true),
    ]
}

fn ask(e: &GovernanceEngine, who: &str, action: &str) -> GovernanceDecision {
    e.evaluate(&GovernanceRequest::new(who, action)).decision
}

const SCOPED: &str = r#"
[[deny]]
id = "user.bot-a-no-shell"
actions = ["tool.shell_exec"]
principal = "bot-a"
reason = "bot-a may not run a shell"
"#;

#[test]
fn a_user_overlay_adds_a_rule_scoped_to_the_named_asker() {
    let base = genesis();
    let added = user_overlay_rules(&base, &ov(SCOPED)).expect("accepted");
    assert_eq!(added.len(), 1, "exactly the overlay's rule is added");
    assert_eq!(added[0].principal_selector.as_deref(), Some("bot-a"));

    let mut all = base;
    all.extend(added);
    let e = engine_of(all, 0.7, false);
    assert!(matches!(ask(&e, "bot-a", "tool.shell_exec"), GovernanceDecision::Deny(_)));
    assert_eq!(ask(&e, "bot-b", "tool.shell_exec"), GovernanceDecision::Permit);
    assert_eq!(ask(&e, "tapestry", "tool.shell_exec"), GovernanceDecision::Permit);
}

#[test]
fn a_malformed_principal_refuses_the_load_and_names_the_key() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("user-overlay.toml");
    std::fs::write(&p, SCOPED.replace("principal = \"bot-a\"", "principal = \"bot a\"")).unwrap();
    let e = load_user_overlay_rules(&p, &genesis()).expect_err("refused");
    assert!(matches!(e, OverlayError::Overlay(_)), "{e}");
    assert_eq!(e.key(), "deny[0].principal", "{e}");
}

#[test]
fn a_missing_or_empty_file_adds_nothing_and_leaves_the_rule_hash_alone() {
    let base = genesis();
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("absent.toml");
    assert!(load_user_overlay_rules(&missing, &base).unwrap().is_empty());
    let empty = dir.path().join("empty.toml");
    std::fs::write(&empty, "").unwrap();
    assert!(load_user_overlay_rules(&empty, &base).unwrap().is_empty());
    let before = parent_rules_hash(&base, &Limits::default());
    let mut after = base.clone();
    after.extend(load_user_overlay_rules(&empty, &base).unwrap());
    assert_eq!(parent_rules_hash(&after, &Limits::default()), before);
}

#[test]
fn an_unscoped_user_rule_serialises_without_a_principal_key() {
    let added = user_overlay_rules(
        &genesis(),
        &ov("[[deny]]\nid = \"user.no-cron\"\nactions = [\"cron.add\"]\n"),
    )
    .unwrap();
    let v = serde_json::to_value(&added[0]).unwrap();
    assert!(v.get("principal_selector").is_none(), "hash input is unchanged: {v}");
    let e = engine_of(added, 0.7, false);
    for who in ["bot-a", "bot-b", "x"] {
        assert!(matches!(ask(&e, who, "cron.add"), GovernanceDecision::Deny(_)), "{who}");
    }
}

#[test]
fn the_user_overlay_can_only_tighten() {
    let base = genesis();
    for (toml, key) in [
        ("[[permit]]\nactions = [\"workload.x\"]\n", "permit"),
        ("[[deactivate]]\nid = \"GOV-001\"\n", "deactivate"),
        // `limits` belong to project overlays and push limits.
        ("[limits]\nmax_processes = 4\n", "limits"),
        // An id the genesis set already uses (compared case-insensitively).
        ("[[deny]]\nid = \"gov-001\"\nactions = [\"a.b\"]\n", "deny[0].id"),
        // An approval may not turn a base deny into a question.
        ("[[require_approval]]\nactions = [\"workload.place\"]\n", "require_approval[0].actions[0]"),
    ] {
        let err = Overlay::from_toml(toml)
            .and_then(|o| user_overlay_rules(&base, &o))
            .expect_err(toml);
        assert_eq!(err.key(), key, "{toml}: {err}");
    }
}

fn ids(rules: &[GovernanceRule]) -> Vec<&str> {
    rules.iter().map(|r| r.id.as_str()).collect()
}

fn approval(actions: &str) -> Overlay {
    ov(&format!("[[require_approval]]\nactions = [{actions}]\n"))
}

#[test]
fn unnamed_approvals_in_user_and_project_overlays_get_distinct_ids() {
    let mut base = genesis();
    base.extend(user_overlay_rules(&base, &approval("\"net.fetch\"")).expect("user overlay"));

    let parent = parent_with(base, Limits::default(), 1);
    let child = merge(&parent, &approval("\"cron.add\"")).expect("project overlay");
    assert_eq!(ids(&child.rules)[2..], ["overlay.approval[0]", "overlay.approval[0]#2"]);

    let parent = parent_with(child.rules, child.limits, 2);
    let grandchild = merge(&parent, &approval("\"tool.write\"")).expect("nested overlay");
    assert_eq!(ids(&grandchild.rules)[4..], ["overlay.approval[0]#3"]);

    let e = engine_of(grandchild.rules, 0.7, false);
    for action in ["net.fetch", "cron.add", "tool.write"] {
        let d = ask(&e, "agent-1", action);
        assert!(matches!(d, GovernanceDecision::EscalateToHuman(_)), "{action}: {d:?}");
    }
}

#[test]
fn a_generated_approval_id_that_does_not_collide_is_unchanged() {
    // Several globs expand to `[0][0]`, `[0][1]`, which the parent does not
    // hold, so this merge was accepted before and keeps its ids.
    let mut base = genesis();
    base.extend(user_overlay_rules(&base, &approval("\"net.fetch\"")).expect("user overlay"));
    let parent = parent_with(base, Limits::default(), 1);
    let child = merge(&parent, &approval("\"cron.add\", \"cron.remove\"")).expect("merge");
    assert_eq!(ids(&child.rules)[3..], ["overlay.approval[0][0]", "overlay.approval[0][1]"]);
}
