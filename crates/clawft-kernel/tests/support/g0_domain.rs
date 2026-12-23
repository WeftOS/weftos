//! The G0 domain: rule sets, requests and permutations shared by
//! `g0_rule_order_reverify.rs` and `governance_drt.rs`.
//!
//! `formal/tools/DrtGen.lean` holds the hand-written abstraction of exactly these
//! rule sets and requests; change both together.

use clawft_kernel::governance::{
    OVERLAY_APPROVAL_TAG, OVERLAY_DENY_TAG, binding_thread_default_rules,
    browser_policy_default_rules,
};
use clawft_kernel::{
    EffectVector, GovernanceBranch, GovernanceRequest, GovernanceRule, GovernanceRuleType,
    RuleSeverity,
};

pub fn general(id: &str, severity: RuleSeverity) -> GovernanceRule {
    GovernanceRule {
        id: id.into(),
        description: format!("probe rule {id}"),
        branch: GovernanceBranch::Judicial,
        severity,
        active: true,
        reference_url: None,
        sop_category: None,
        rule_type: GovernanceRuleType::General,
        action_selector: None,
        tool_selector: None,
        force_on_match: false,
        principal_selector: None,
    }
}

pub fn overlay(id: &str, tag: &str) -> GovernanceRule {
    let mut r = general(id, RuleSeverity::Blocking);
    r.sop_category = Some(tag.into());
    r.force_on_match = true;
    r
}

pub fn with_severity(mut r: GovernanceRule, s: RuleSeverity) -> GovernanceRule {
    r.severity = s;
    r
}

pub fn permutations(items: &[GovernanceRule]) -> Vec<Vec<GovernanceRule>> {
    fn go(v: &mut Vec<GovernanceRule>, k: usize, out: &mut Vec<Vec<GovernanceRule>>) {
        if k == v.len() {
            out.push(v.clone());
            return;
        }
        for i in k..v.len() {
            v.swap(k, i);
            go(v, k + 1, out);
            v.swap(k, i);
        }
    }
    let mut v = items.to_vec();
    let mut out = Vec::new();
    go(&mut v, 0, &mut out);
    out
}

pub fn requests() -> Vec<(&'static str, GovernanceRequest)> {
    let high = EffectVector {
        risk: 0.95,
        security: 0.95,
        ..Default::default()
    };
    let low = EffectVector {
        risk: 0.05,
        ..Default::default()
    };

    let mut browser_spawn_low =
        GovernanceRequest::new("agent-1", "tool.agent_spawn").with_effect(low.clone());
    browser_spawn_low
        .context
        .insert("tool".into(), "agent_spawn".into());
    browser_spawn_low
        .context
        .insert("platform".into(), "browser".into());

    let mut browser_spawn_high = browser_spawn_low.clone();
    browser_spawn_high.effect = high.clone();

    let native_high =
        GovernanceRequest::new("agent-1", "tool.file_write").with_effect(high.clone());
    let native_low = GovernanceRequest::new("agent-1", "tool.file_read").with_effect(low);

    let mut binding =
        GovernanceRequest::new("agent-1", "soul.binding_thread_intact").with_effect(high);
    binding
        .context
        .insert("binding_thread_status".into(), "mismatch".into());

    vec![
        ("browser_spawn_low", browser_spawn_low),
        ("browser_spawn_high", browser_spawn_high),
        ("native_high", native_high),
        ("native_low", native_low),
        ("binding_mismatch", binding),
    ]
}

pub fn rule_sets() -> Vec<(&'static str, Vec<GovernanceRule>)> {
    let bp = browser_policy_default_rules();
    let bt = binding_thread_default_rules();
    let warn_bp = with_severity(
        GovernanceRule::browser_policy("BP-002W", "warning-severity spawn rule"),
        RuleSeverity::Warning,
    );
    vec![
        (
            "mixed_blocking",
            vec![
                GovernanceRule::spawn_requires_approval(),
                warn_bp.clone(),
                bp[0].clone(),
                bt[0].clone(),
                general("GEN-BLOCK", RuleSeverity::Blocking),
                general("GEN-WARN", RuleSeverity::Warning),
                general("GEN-ADV", RuleSeverity::Advisory),
                overlay("OVL-APPROVE", OVERLAY_APPROVAL_TAG),
            ],
        ),
        (
            "soft_only",
            vec![
                warn_bp.clone(),
                with_severity(bp[0].clone(), RuleSeverity::Warning),
                with_severity(bt[0].clone(), RuleSeverity::Warning),
                general("GEN-WARN", RuleSeverity::Warning),
                general("GEN-ADV", RuleSeverity::Advisory),
                overlay("OVL-APPROVE", OVERLAY_APPROVAL_TAG),
                GovernanceRule::spawn_requires_approval(),
            ],
        ),
        (
            // No blocking or approval rule at all: reaches Permit and
            // PermitWithWarning, the outcomes G0 could wrongly produce.
            "warnings_only",
            vec![
                with_severity(
                    GovernanceRule::browser_policy("BP-002W", "warning-severity spawn rule"),
                    RuleSeverity::Warning,
                ),
                with_severity(bp[0].clone(), RuleSeverity::Warning),
                with_severity(bt[0].clone(), RuleSeverity::Warning),
                general("GEN-WARN", RuleSeverity::Warning),
                general("GEN-WARN-2", RuleSeverity::Warning),
                general("GEN-ADV", RuleSeverity::Advisory),
                with_severity(
                    general("GEN-BLOCK-OFF", RuleSeverity::Blocking),
                    RuleSeverity::Advisory,
                ),
            ],
        ),
        (
            "overlay_deny_vs_approval",
            vec![
                overlay("OVL-APPROVE", OVERLAY_APPROVAL_TAG),
                overlay("OVL-DENY", OVERLAY_DENY_TAG),
                warn_bp,
                with_severity(bt[0].clone(), RuleSeverity::Warning),
                general("GEN-WARN", RuleSeverity::Warning),
                general("GEN-ADV", RuleSeverity::Advisory),
                general("GEN-BLOCK", RuleSeverity::Blocking),
            ],
        ),
    ]
}
