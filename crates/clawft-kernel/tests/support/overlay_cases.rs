//! Overlay-merge DRT cases: the Rust mirror of `formal/tools/OverlayDrtGen.lean`.
//!
//! Tables, draw order and outcome text must match the Lean side; the `GOLD`
//! lines check the first two. This module only builds inputs and prints what
//! the real code returned. Expected outcomes come from the Lean model.

use std::collections::BTreeMap;

use clawft_kernel::governance::{OVERLAY_APPROVAL_TAG, OVERLAY_DENY_TAG};
use clawft_kernel::governance_overlay::{Effective, Overlay};
use clawft_kernel::overlay_runtime::DEFAULT_RISK_THRESHOLD;
use clawft_kernel::parent_policy::{PARENT_SCHEMA, ParentPolicy};
use clawft_kernel::{
    EffectVector, GovernanceBranch, GovernanceEngine, GovernanceRequest, GovernanceRule,
    GovernanceRuleType, RuleSeverity,
};
use clawft_types::config::overlay::{Limits, OverlayApproval, OverlayDeny, OverlayFile};

use super::drt_rules::{SplitMix, code};

const SPAWN: &str = "tool.agent_spawn";
const BINDING: &str = "soul.binding_thread_intact";

const PARENT_IDS: [&str; 9] = [
    "p1",
    "P2 ",
    SPAWN,
    BINDING,
    "d1",
    "overlay.approval[0]",
    "d2[0]",
    "x-9",
    "overlay.approval[0]#2",
];
const PARENT_ACTIONS: [&str; 7] = [
    "",
    "tool.*",
    SPAWN,
    "workload.place*",
    "net.fetch",
    "a*b",
    "*",
];
const OVERLAY_IDS: ([&str; 7], [&str; 5]) = (
    ["D2", "n.3", "n.4", "n.5", "n.6", "n.7", "q:8"],
    ["d1", "d2", "p2", "bad id", ""],
);
const GLOBS: ([&str; 10], [&str; 4]) = (
    [
        "tool.shell*",
        SPAWN,
        "workload.*",
        "workload.placement.x",
        "net.fetch",
        "x.y*",
        "soul.*",
        "tool.shell_exec",
        "x.y.z",
        "cron.*",
    ],
    ["*", "a*b", "has space", ""],
);
const ACTIONS: [&str; 7] = [
    SPAWN,
    "tool.shell_exec",
    "workload.place",
    "workload.placement.x",
    BINDING,
    "net.fetch",
    "x.y.z",
];
const N: Option<f64> = None;
const RISKS: [Option<f64>; 16] = [
    N,
    N,
    N,
    N,
    Some(0.0),
    Some(0.25),
    Some(0.5),
    Some(0.5),
    Some(0.7),
    Some(0.75),
    Some(0.75),
    Some(1.0),
    Some(1.0),
    Some(1.0),
    Some(1.0),
    Some(1.5),
];
const OVERLAY_RISKS: [Option<f64>; 16] = [
    N,
    N,
    N,
    N,
    N,
    N,
    N,
    N,
    Some(0.0),
    Some(0.0),
    Some(0.25),
    Some(0.25),
    Some(0.5),
    Some(0.75),
    Some(f64::NAN),
    Some(-0.5),
];
const SCORES: [f64; 7] = [0.0, 0.25, 0.5, 0.75, 1.0, 1.5, f64::NAN];

/// The PRNG plus a trace of every value drawn.
struct Draws {
    rng: SplitMix,
    trace: Vec<String>,
}

impl Draws {
    fn draw(&mut self, n: usize) -> usize {
        let v = self.rng.draw(n as u64);
        self.trace.push(v.to_string());
        v as usize
    }

    fn pick<T: Copy>(&mut self, table: &[T]) -> T {
        table[self.draw(table.len())]
    }

    /// `nones` empty slots, then `values`.
    fn optional(&mut self, nones: usize, values: &[&str]) -> Option<String> {
        let i = self.draw(nones + values.len());
        i.checked_sub(nones).map(|i| values[i].to_owned())
    }

    /// Three copies of `good`, one of `bad`.
    fn mostly(&mut self, (good, bad): (&[&str], &[&str])) -> String {
        let i = self.draw(3 * good.len() + bad.len());
        match i.checked_sub(3 * good.len()) {
            Some(j) => bad[j].to_owned(),
            None => good[i % good.len()].to_owned(),
        }
    }

    fn many<T>(&mut self, below: usize, item: impl Fn(&mut Self) -> T) -> Vec<T> {
        let n = self.draw(below);
        (0..n).map(|_| item(self)).collect()
    }

    fn parent_rule(&mut self) -> GovernanceRule {
        let id = self.pick(&PARENT_IDS);
        let description = self.pick(&["quiet guard", "spawn guard"]);
        let rule_type = match self.draw(3) {
            0 => GovernanceRuleType::BrowserPolicy,
            1 => GovernanceRuleType::BindingThread,
            _ => GovernanceRuleType::General,
        };
        let severity = match self.draw(6) {
            0 => RuleSeverity::Advisory,
            1 => RuleSeverity::Warning,
            5 => RuleSeverity::Critical,
            _ => RuleSeverity::Blocking,
        };
        let active = self.draw(6) != 0;
        let sop_category = match self.draw(5) {
            2 => Some(OVERLAY_DENY_TAG.to_owned()),
            3 => Some(OVERLAY_APPROVAL_TAG.to_owned()),
            4 => Some("other".to_owned()),
            _ => None,
        };
        GovernanceRule {
            id: id.into(),
            description: description.into(),
            branch: GovernanceBranch::Legislative,
            severity,
            active,
            reference_url: None,
            sop_category,
            rule_type,
            action_selector: self.optional(3, &PARENT_ACTIONS),
            tool_selector: self.optional(4, &["agent_spawn", "sh*"]),
            principal_selector: self.optional(3, &["agent-1", "bot*", "no body"]),
            force_on_match: self.draw(2) == 1,
        }
    }

    fn actions(&mut self) -> Vec<String> {
        let empty = self.draw(24) == 0;
        let n = self.draw(2) + 1;
        (0..if empty { 0 } else { n })
            .map(|_| self.mostly((&GLOBS.0, &GLOBS.1)))
            .collect()
    }

    fn overlay_id(&mut self) -> String {
        self.mostly((&OVERLAY_IDS.0, &OVERLAY_IDS.1))
    }

    fn reason(&mut self) -> Option<String> {
        (self.draw(2) == 1).then(|| "why".to_owned())
    }

    fn overlay_principal(&mut self) -> Option<String> {
        self.optional(9, &["agent-1", "agent-1", "bot*", "bot*", "b!d"])
    }

    fn deny(&mut self) -> OverlayDeny {
        OverlayDeny {
            id: self.overlay_id(),
            actions: self.actions(),
            reason: self.reason(),
            principal: self.overlay_principal(),
        }
    }

    fn approval(&mut self) -> OverlayApproval {
        let named = self.draw(2) == 1;
        let id = self.overlay_id();
        OverlayApproval {
            id: named.then_some(id),
            actions: self.actions(),
            reason: self.reason(),
            principal: self.overlay_principal(),
        }
    }

    fn limits(&mut self, risks: &[Option<f64>], human: [Option<bool>; 4]) -> Limits {
        let max_processes = |i| match i {
            0..=7 => None,
            8 | 9 => Some(4),
            15 => Some(0),
            _ => Some(16),
        };
        Limits {
            risk_threshold: self.pick(risks),
            max_processes: max_processes(self.draw(16)),
            spawn_budget: self.pick(&[None, None, None, None, None, Some(0), Some(1), Some(8)]),
            human_approval_required: self.pick(&human),
        }
    }

    /// Every request comes from a browser and carries a binding mismatch.
    fn request(&mut self) -> GovernanceRequest {
        let agent = self.pick(&["agent-1", "bot-7"]);
        let action = self.pick(&ACTIONS);
        let tool: &[(&str, &str)] = match self.draw(4) {
            0 => &[],
            1 => &[("tool", "agent_spawn")],
            2 => &[("gate_action", "shell")],
            _ => &[("tool", "shell"), ("gate_action", "agent_spawn")],
        };
        let effect = EffectVector {
            risk: self.pick(&SCORES),
            ..Default::default()
        };
        let mut req = GovernanceRequest::new(agent, action).with_effect(effect);
        let fixed = [
            ("platform", "browser"),
            ("binding_thread_status", "mismatch"),
        ];
        for (k, v) in fixed.iter().chain(tool) {
            req.context.insert((*k).into(), (*v).into());
        }
        req
    }
}

pub struct Case {
    pub parent: ParentPolicy,
    pub overlay: Overlay,
    pub requests: Vec<GovernanceRequest>,
    /// The drawn values, comma separated.
    pub trace: String,
}

/// An unsigned parent policy: `merge` reads the rules, limits and version only.
pub fn parent_policy(rules: Vec<GovernanceRule>, limits: Limits) -> ParentPolicy {
    ParentPolicy {
        schema: PARENT_SCHEMA,
        user_key_id: String::new(),
        version: 1,
        issued_at: String::new(),
        rules,
        limits,
        rule_hash: String::new(),
        sig: String::new(),
    }
}

pub fn case_at(seed: u64, index: u64) -> Case {
    let mut g = Draws {
        rng: SplitMix::for_case(seed, index),
        trace: Vec::new(),
    };
    let rules = g.many(5, Draws::parent_rule);
    let limits = g.limits(&RISKS, [None, Some(false), Some(true), Some(false)]);
    let form = g.draw(32);
    let file = OverlayFile {
        schema: if form == 0 { 2 } else { 1 },
        extra: match form {
            1 => BTreeMap::from([("permit".to_owned(), toml::Value::Boolean(true))]),
            2 => BTreeMap::from([("surprise".to_owned(), toml::Value::Boolean(true))]),
            _ => BTreeMap::new(),
        },
        deny: g.many(3, Draws::deny),
        require_approval: g.many(3, Draws::approval),
        limits: g.limits(&OVERLAY_RISKS, [None, Some(true), Some(true), Some(false)]),
    };
    let requests = (0..4).map(|_| g.request()).collect();
    Case {
        parent: parent_policy(rules, limits),
        overlay: Overlay::from_file(file),
        requests,
        trace: g.trace.join(","),
    }
}

/// The engine a kernel builds from these rules and limits.
pub fn engine(rules: &[GovernanceRule], limits: &Limits) -> GovernanceEngine {
    let mut e = GovernanceEngine::new(
        limits.risk_threshold.unwrap_or(DEFAULT_RISK_THRESHOLD),
        limits.human_approval_required.unwrap_or(false),
    );
    for r in rules {
        e.add_rule(r.clone());
    }
    e
}

impl Case {
    /// Verdict digits (parent alone, merged) for each request.
    pub fn verdicts(&self, merged: &Effective) -> Vec<(u8, u8)> {
        let parent = engine(&self.parent.rules, &self.parent.limits);
        let merged = engine(&merged.rules, &merged.limits);
        let digit = |e: &GovernanceEngine, q| code(&e.evaluate(q).decision);
        self.requests
            .iter()
            .map(|q| (digit(&parent, q), digit(&merged, q)))
            .collect()
    }

    /// The outcome text of the vector file.
    pub fn outcome(&self, merged: Option<&Effective>) -> String {
        let Some(e) = merged else {
            return "refused".into();
        };
        let rules: Vec<String> = e.rules.iter().map(rule_text).collect();
        let verdicts: Vec<String> = self
            .verdicts(e)
            .iter()
            .map(|(parent, merged)| format!("{parent}{merged}"))
            .collect();
        format!(
            "{}#{}#{}",
            rules.join(";"),
            limits_text(&e.limits),
            verdicts.join(",")
        )
    }
}

fn rule_text(r: &GovernanceRule) -> String {
    let kind = match r.rule_type {
        GovernanceRuleType::BrowserPolicy => 'w',
        GovernanceRuleType::BindingThread => 't',
        _ => 'g',
    };
    let severity = match &r.severity {
        RuleSeverity::Advisory => 'a',
        RuleSeverity::Warning => 'w',
        RuleSeverity::Blocking | RuleSeverity::Critical => 'b',
        other => panic!("severity {other:?} is not in the Lean model"),
    };
    let tag = match r.sop_category.as_deref() {
        Some(OVERLAY_DENY_TAG) => 'd',
        Some(OVERLAY_APPROVAL_TAG) => 'p',
        _ => 'n',
    };
    let selector = |s: &Option<String>| s.as_ref().map_or("-".to_owned(), |s| format!("={s}"));
    format!(
        "{}|{}|{kind}{severity}{tag}{}{}|{}|{}|{}",
        r.id,
        r.description,
        u8::from(r.active),
        u8::from(r.force_on_match),
        selector(&r.action_selector),
        selector(&r.tool_selector),
        selector(&r.principal_selector),
    )
}

fn limits_text(l: &Limits) -> String {
    let number = |n: Option<u64>| n.map_or("-".to_owned(), |n| n.to_string());
    format!(
        "{},{},{},{}",
        number(l.risk_threshold.map(f64::to_bits)),
        number(l.max_processes),
        number(l.spawn_budget),
        number(l.human_approval_required.map(u64::from)),
    )
}
