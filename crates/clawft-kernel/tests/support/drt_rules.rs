//! What every DRT target shares: the PRNG, one drawn rule, the probe request and
//! the engine call. The Rust mirror of `formal/WeftGov/DrtCase.lean`; the draw
//! order and text encoding must match it, and the `GOLD` lines check that.

use clawft_kernel::governance::{OVERLAY_APPROVAL_TAG, OVERLAY_DENY_TAG};
use clawft_kernel::{
    EffectVector, GovernanceBranch, GovernanceDecision, GovernanceEngine, GovernanceRequest,
    GovernanceRule, GovernanceRuleType, RuleSeverity,
};

pub const AGENT: &str = "agent-1";
/// Every random case asks about this action; binding rules fire by naming it.
pub const ACTION: &str = "tool.agent_spawn";
/// Effect variant 1 sits exactly on this, variant 2 above it.
pub const THRESHOLD: f64 = 0.7;

const GAMMA: u64 = 0x9E37_79B9_7F4A_7C15;

fn mix(z: u64) -> u64 {
    let z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    let z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

pub struct SplitMix(u64);

impl SplitMix {
    /// Each case has its own stream, so any block can be rebuilt on its own.
    pub fn for_case(seed: u64, index: u64) -> Self {
        Self(mix(seed.wrapping_add(index)))
    }

    pub fn draw(&mut self, n: u64) -> u64 {
        self.0 = self.0.wrapping_add(GAMMA);
        mix(self.0) % n
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Drawn {
    pub kind: u64,
    pub sev: u64,
    pub tag: u64,
    pub pred: u64,
    pub force: u64,
    pub sel: u64,
    pub active: u64,
}

impl Drawn {
    pub fn draw(g: &mut SplitMix) -> Self {
        Self {
            kind: g.draw(3),
            sev: g.draw(8),
            tag: g.draw(4),
            pred: g.draw(2),
            force: g.draw(2),
            sel: g.draw(16),
            active: g.draw(8),
        }
    }

    pub fn encode(&self) -> String {
        format!(
            "{}{}{}{}{}.{}.{}",
            self.kind, self.sev, self.tag, self.pred, self.force, self.sel, self.active
        )
    }

    pub fn rule(&self, index: usize) -> GovernanceRule {
        let fires = self.pred == 1;
        let rule_type = match self.kind {
            0 => GovernanceRuleType::BrowserPolicy,
            1 => GovernanceRuleType::BindingThread,
            _ => GovernanceRuleType::General,
        };
        // A binding rule fires when its id is the action; a browser rule when
        // its description names spawning.
        let id = if self.kind == 1 && fires {
            ACTION.into()
        } else {
            format!("r{index}")
        };
        let description = if self.kind == 0 && fires {
            "spawn guard"
        } else {
            "quiet guard"
        };
        let severity = match self.sev {
            0..=2 => RuleSeverity::Advisory,
            3..=5 => RuleSeverity::Warning,
            6 => RuleSeverity::Blocking,
            _ => RuleSeverity::Critical,
        };
        let sop_category = match self.tag {
            1 => Some(OVERLAY_DENY_TAG.into()),
            2 => Some(OVERLAY_APPROVAL_TAG.into()),
            3 => Some("other".into()),
            _ => None,
        };
        let pick = |want: u64, s: &str| (self.sel == want).then(|| s.to_owned());
        GovernanceRule {
            id,
            description: description.into(),
            branch: GovernanceBranch::Judicial,
            severity,
            active: self.active != 0,
            reference_url: None,
            sop_category,
            rule_type,
            action_selector: pick(0, "nope.*").or(pick(3, ACTION)).or(pick(4, "tool.*")),
            tool_selector: pick(1, "nope").or(pick(5, "agent_spawn")),
            force_on_match: self.force == 1,
            // `sel` 0, 1, 2 miss this request on one selector each.
            principal_selector: pick(2, "nobody").or(pick(6, AGENT)),
        }
    }
}

fn effect_vector(variant: u64) -> EffectVector {
    match variant {
        0 => EffectVector {
            risk: 0.05,
            ..Default::default()
        },
        1 => EffectVector {
            risk: THRESHOLD,
            ..Default::default()
        },
        _ => EffectVector {
            risk: 0.95,
            security: 0.95,
            ..Default::default()
        },
    }
}

/// Context that makes browser rules eligible and binding rules see a mismatch.
fn context() -> [(&'static str, &'static str); 3] {
    [
        ("tool", "agent_spawn"),
        ("platform", "browser"),
        ("binding_thread_status", "mismatch"),
    ]
}

pub fn request(effect: u64) -> GovernanceRequest {
    let mut req = GovernanceRequest::new(AGENT, ACTION).with_effect(effect_vector(effect));
    for (k, v) in context() {
        req.context.insert(k.into(), v.into());
    }
    req
}

/// Verdict digit used by the vector file.
pub fn code(d: &GovernanceDecision) -> u8 {
    match d {
        GovernanceDecision::Permit => 0,
        GovernanceDecision::PermitWithWarning(_) => 1,
        GovernanceDecision::EscalateToHuman(_) => 2,
        GovernanceDecision::Deny(_) => 3,
        other => panic!("decision kind the model does not know: {other:?}"),
    }
}

/// A fresh engine per evaluation, so the rate limit never bleeds between cases.
pub fn engine_verdict<'a>(
    human: bool,
    rules: impl IntoIterator<Item = &'a GovernanceRule>,
    request: &GovernanceRequest,
) -> u8 {
    let mut engine = GovernanceEngine::new(THRESHOLD, human);
    for r in rules {
        engine.add_rule(r.clone());
    }
    code(&engine.evaluate(request).decision)
}
