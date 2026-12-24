//! `governance.check`: ask the daemon's live governance engine whether an
//! action would be allowed, without doing it (Tapestry R9).
//!
//! | field | meaning |
//! |---|---|
//! | `agent_id` (alias `principal`) | who is acting; required, non-empty. A rule with a `principal_selector` (ADR-103 A18) applies only to matching ids; rules without one apply to every id. Self-declared by the caller, so a selector scopes policy and does not authenticate |
//! | `action` | the gate action string, e.g. `tool.shell_exec` |
//! | `tool` | tool name; when `action` is absent the action is `tool.<tool>`; also set as the `tool` context key for tool selectors |
//! | `context` | optional object; string values pass through, others are stringified (the gate's own rule) |
//! | `effect` | optional `{risk, fairness, privacy, novelty, security}`; a malformed one is refused, never defaulted |
//!
//! The reply is `{decision, reason, evaluated_rules, grant_applied}` with
//! `decision` one of `permit`, `permit_with_warning`, `escalate_to_human`,
//! `deny`. The request is built by the same code as `GateBackend::check`
//! (`GovernanceGate::build_request`) and evaluated by the same engine, so the
//! verdict is the one a real gate check would reach. Unlike `check` it writes
//! nothing to the chain.
//!
//! Fails closed: a missing gate, a gate with no engine and any malformed
//! parameter answer with an error and `ok: false`. The reply is never
//! `ok: true` with a `permit` unless the engine said so.
//!
//! Capability `Read`, local caller (see `capability.rs` and `scope_gate.rs`):
//! it changes no rule and no decision state, and it exposes only the verdict
//! for the asked action plus the names of the rules evaluated. The one side
//! effect is the engine's per-principal evaluation quota (WEFT-148), which
//! a check consumes exactly as a real gate check does; an exhausted quota
//! answers `deny`.

use clawft_kernel::gate::GateBackend;
use clawft_kernel::governance::GovernanceDecision;
use clawft_rpc::Response;
use serde_json::{Map, Value, json};

use crate::rpc_ext::{ExtCall, ExtFuture};

fn invalid(msg: impl Into<String>) -> Response {
    Response::error_with_kind("invalid_params", msg)
}

/// What a check asks, after validation.
struct Query {
    agent_id: String,
    action: String,
    context: Value,
}

fn parse(params: &Value) -> Result<Query, String> {
    let obj = params.as_object().ok_or("params must be an object")?;
    let agent_id = match (obj.get("agent_id"), obj.get("principal")) {
        (Some(Value::String(s)), _) | (None, Some(Value::String(s))) if !s.trim().is_empty() => {
            s.trim().to_owned()
        }
        _ => return Err("`agent_id` (or `principal`) must be a non-empty string".into()),
    };
    let str_field = |k: &str| -> Result<Option<String>, String> {
        match obj.get(k) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::String(s)) if !s.trim().is_empty() => Ok(Some(s.trim().to_owned())),
            Some(_) => Err(format!("`{k}` must be a non-empty string")),
        }
    };
    let tool = str_field("tool")?;
    let action = match (str_field("action")?, &tool) {
        (Some(a), _) => a,
        (None, Some(t)) => format!("tool.{t}"),
        (None, None) => return Err("needs `action` or `tool`".into()),
    };
    let mut ctx: Map<String, Value> = match obj.get("context") {
        None | Some(Value::Null) => Map::new(),
        Some(Value::Object(m)) => m.clone(),
        Some(_) => return Err("`context` must be an object".into()),
    };
    if let Some(t) = tool {
        ctx.insert("tool".into(), Value::String(t));
    }
    // `effect` rides inside the gate context, as `GateBackend::check` expects.
    // Without a top-level one, a `context.effect` stays for the gate to judge.
    match obj.get("effect") {
        None | Some(Value::Null) => {}
        Some(e) => {
            serde_json::from_value::<clawft_kernel::governance::EffectVector>(e.clone())
                .map_err(|err| format!("`effect`: {err}"))?;
            ctx.insert("effect".into(), e.clone());
        }
    }
    Ok(Query { agent_id, action, context: Value::Object(ctx) })
}

/// Evaluate `params` against `gate`. Pure of daemon state so tests can drive
/// it with a gate they built.
pub fn check(gate: Option<&dyn GateBackend>, params: &Value) -> Response {
    check_as(gate, None, params)
}

/// [`check`] for a transport-identified caller. `caller` comes from the
/// connection (never the request body) and scopes the evaluation quota, so
/// one caller cannot spend the budget of the principal it names, and the
/// socket peer's aggregate ceiling bounds the load it can drive by
/// reconnecting or spawning new processes under the same uid. Windows named
/// pipes and the child-only socket carry no peer key and so no aggregate
/// ceiling (open item). `None` (in-process, no connection) is left as it was: the
/// engine's own per-principal bucket and no aggregate ceiling, because such a
/// caller is the daemon itself, not an unauthenticated peer.
pub fn check_as(
    gate: Option<&dyn GateBackend>,
    caller: Option<&clawft_kernel::governance::QuotaCaller<'_>>,
    params: &Value,
) -> Response {
    let q = match parse(params) {
        Ok(q) => q,
        Err(e) => return invalid(e),
    };
    let Some(gate) = gate else {
        return Response::error_with_kind(
            "no_governance_gate",
            "this kernel has no governance gate; cannot decide",
        );
    };
    let verdict = match caller {
        Some(c) => gate.check_detailed_for_caller(c, &q.agent_id, &q.action, &q.context),
        None => gate.check_detailed(&q.agent_id, &q.action, &q.context),
    };
    let Some(v) = verdict else {
        return Response::error_with_kind(
            "no_governance_engine",
            "the kernel's gate has no governance engine; cannot decide",
        );
    };
    let (decision, reason) = match &v.decision {
        GovernanceDecision::Permit => ("permit", String::new()),
        GovernanceDecision::PermitWithWarning(w) => ("permit_with_warning", w.clone()),
        GovernanceDecision::EscalateToHuman(r) => ("escalate_to_human", r.clone()),
        GovernanceDecision::Deny(r) => ("deny", r.clone()),
        // `GovernanceDecision` may grow; an unknown verdict is not a permit.
        #[allow(unreachable_patterns)]
        other => ("deny", format!("unrecognised governance decision: {other}")),
    };
    Response::success(json!({
        "decision": decision,
        "reason": reason,
        "evaluated_rules": v.evaluated_rules,
        "grant_applied": v.grant_applied,
        "agent_id": q.agent_id,
        "action": q.action,
    }))
}

/// `governance.check` (user daemon or project kernel; `Read`).
pub fn handle(call: ExtCall) -> ExtFuture {
    Box::pin(async move {
        let gate = call.ctx.kernel.read().await.governance_gate().cloned();
        let conn = call.ctx.connection.map(|c| format!("conn:{c}"));
        let caller = conn.as_deref().map(|connection| clawft_kernel::governance::QuotaCaller {
            connection,
            peer: call.ctx.peer_key.as_deref(),
        });
        check_as(gate.as_deref(), caller.as_ref(), &call.params)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use clawft_kernel::gate::{CapabilityGate, GovernanceGate};
    use clawft_kernel::governance::{GovernanceBranch, GovernanceRule, RuleSeverity};

    fn rule(id: &str, tool: Option<&str>, severity: RuleSeverity) -> GovernanceRule {
        GovernanceRule {
            id: id.into(),
            description: format!("test rule {id}"),
            branch: GovernanceBranch::Judicial,
            severity,
            active: true,
            reference_url: None,
            sop_category: None,
            rule_type: Default::default(),
            action_selector: None,
            tool_selector: tool.map(String::from),
            force_on_match: false,
            principal_selector: None,
        }
    }

    fn deny_gate() -> GovernanceGate {
        GovernanceGate::new(0.5, false).add_rule(rule("block-shell", None, RuleSeverity::Blocking))
    }

    fn high() -> Value {
        json!({"risk": 0.8, "security": 0.6})
    }

    fn result(r: &Response) -> &Value {
        assert!(r.ok, "expected ok, got {:?}", r.error);
        r.result.as_ref().unwrap()
    }

    #[test]
    fn deny_rule_returns_deny_with_reason_and_rules() {
        let g = deny_gate();
        let r = check(
            Some(&g),
            &json!({"agent_id": "tapestry", "tool": "shell_exec", "effect": high()}),
        );
        let v = result(&r);
        assert_eq!(v["decision"], "deny");
        assert!(!v["reason"].as_str().unwrap().is_empty());
        assert_eq!(v["action"], "tool.shell_exec");
        assert!(v["evaluated_rules"].as_array().unwrap().iter().any(|x| x == "block-shell"));
    }

    #[test]
    fn tool_selector_deny_needs_no_effect_and_spares_other_tools() {
        let mut r = rule("no-shell", Some("shell_exec"), RuleSeverity::Blocking);
        r.force_on_match = true;
        let g = GovernanceGate::new(0.7, false).add_rule(r);
        let denied = check(Some(&g), &json!({"agent_id": "tapestry", "tool": "shell_exec"}));
        assert_eq!(result(&denied)["decision"], "deny");
        let allowed = check(Some(&g), &json!({"agent_id": "tapestry", "tool": "read_file"}));
        assert_eq!(result(&allowed)["decision"], "permit");
    }

    #[test]
    fn low_effect_permits() {
        let g = deny_gate();
        let r = check(
            Some(&g),
            &json!({"agent_id": "tapestry", "action": "tool.read_file", "effect": {"risk": 0.1}}),
        );
        assert_eq!(result(&r)["decision"], "permit");
    }

    #[test]
    fn human_approval_engine_escalates() {
        let g = GovernanceGate::new(0.5, true).add_rule(rule("r", None, RuleSeverity::Blocking));
        let r = check(Some(&g), &json!({"principal": "tapestry", "action": "tool.x", "effect": high()}));
        assert_eq!(result(&r)["decision"], "escalate_to_human");
    }

    #[test]
    fn matches_the_real_gate_check() {
        let g = deny_gate();
        let ctx = json!({"effect": high(), "tool": "shell_exec"});
        assert!(g.check("tapestry", "tool.shell_exec", &ctx).is_deny());
        let r = check(Some(&g), &json!({"agent_id": "tapestry", "tool": "shell_exec", "effect": high()}));
        assert_eq!(result(&r)["decision"], "deny");
    }

    #[test]
    fn missing_gate_and_engineless_gate_refuse() {
        let p = json!({"agent_id": "a", "action": "tool.x"});
        let r = check(None, &p);
        assert!(!r.ok);
        assert_eq!(r.error_kind.as_deref(), Some("no_governance_gate"));
        assert!(r.result.is_none());

        let cap = CapabilityGate::new(std::sync::Arc::new(clawft_kernel::process::ProcessTable::new(4)));
        let r = check(Some(&cap), &p);
        assert!(!r.ok);
        assert_eq!(r.error_kind.as_deref(), Some("no_governance_engine"));
        assert!(r.result.is_none());
    }

    #[test]
    fn malformed_params_refuse_never_permit() {
        let g = GovernanceGate::open();
        for bad in [
            json!("nope"),
            json!({}),
            json!({"action": "tool.x"}),
            json!({"agent_id": "  ", "action": "tool.x"}),
            json!({"agent_id": 7, "action": "tool.x"}),
            json!({"agent_id": "a"}),
            json!({"agent_id": "a", "action": ""}),
            json!({"agent_id": "a", "action": "tool.x", "context": "str"}),
            json!({"agent_id": "a", "action": "tool.x", "effect": "high"}),
            json!({"agent_id": "a", "action": "tool.x", "effect": {"risk": "very"}}),
        ] {
            let r = check(Some(&g), &bad);
            assert!(!r.ok, "must refuse {bad}");
            assert_eq!(r.error_kind.as_deref(), Some("invalid_params"), "{bad}");
            assert!(r.result.is_none());
        }
    }

    #[test]
    fn check_does_not_chain_log() {
        let cm = std::sync::Arc::new(clawft_kernel::chain::ChainManager::new(0, 100));
        let g = deny_gate().with_chain(std::sync::Arc::clone(&cm));
        let before = cm.tail(0).len();
        let _ = check(Some(&g), &json!({"agent_id": "a", "action": "tool.x", "effect": high()}));
        assert_eq!(cm.tail(0).len(), before);
    }

    #[test]
    fn routed_as_read_and_allowed_outside_a_project() {
        use crate::capability::{Capability, required_capability};
        assert_eq!(required_capability("governance.check"), Capability::Read);
        assert!(crate::scope_gate::READ_ONLY_ALLOW.contains(&"governance.check"));
    }

    /// The Tapestry R16 "strictest wins" scenario, through the real RPC path
    /// (`authorize_with` then `dispatch_ext_with`, one booted kernel): the
    /// session principal is permitted, the asker's directory id is denied by
    /// a rule scoped to it. Before the principal selector no rule could tell
    /// the two apart, so both answers were always equal.
    #[tokio::test]
    async fn rpc_a_rule_scoped_to_the_asker_denies_it_while_the_session_principal_is_allowed() {
        use crate::capability::CallerCapabilities;
        use crate::rpc_ext::{CallerCtx, ExtRegistry, KernelRef, authorize_with, dispatch_ext_with};
        use clawft_platform::NativePlatform;
        use clawft_types::config::{ChainConfig, Config, KernelConfig};

        let kcfg = KernelConfig {
            chain: Some(ChainConfig::isolated_in(&tempfile::tempdir().unwrap().keep())),
            ..KernelConfig::default()
        };
        let mut booted =
            clawft_kernel::boot::Kernel::boot(Config::default(), kcfg, std::sync::Arc::new(NativePlatform::new()))
                .await
                .expect("kernel boots");
        let scoped: GovernanceRule = serde_json::from_value(json!({
            "id": "asker-no-shell",
            "description": "the mesh agent may not run a shell",
            "branch": "Judicial",
            "severity": "Blocking",
            "force_on_match": true,
            "tool_selector": "shell_exec",
            "principal_selector": "mesh-agent-7",
        }))
        .unwrap();
        booted.set_governance_gate_for_test(std::sync::Arc::new(
            GovernanceGate::new(0.7, false).add_rule(scoped),
        ));
        let kernel: KernelRef = std::sync::Arc::new(tokio::sync::RwLock::new(booted));

        let reg = ExtRegistry::builtin();
        let caps = CallerCapabilities::from_scopes(["read"]);
        let caller = CallerCtx::from_auth(Some("read".into()));
        let ask = |who: &'static str, tool: &'static str| {
            let (reg, caps, kernel, caller) = (reg.clone(), caps.clone(), kernel.clone(), caller.clone());
            async move {
                let params = json!({"agent_id": who, "tool": tool});
                authorize_with(&reg, &caller, &caps, "governance.check", &params, &kernel)
                    .await
                    .expect("read caller may call governance.check");
                let r = dispatch_ext_with(&reg, &caller, &caps, "governance.check", &params, &kernel)
                    .await
                    .expect("governance.check is routed");
                assert!(r.ok, "{who}/{tool}: {:?}", r.error);
                result(&r)["decision"].as_str().unwrap().to_owned()
            }
        };

        assert_eq!(ask("tapestry", "shell_exec").await, "permit", "the session principal");
        assert_eq!(ask("mesh-agent-7", "shell_exec").await, "deny", "the asker, by the scoped rule");
        assert_eq!(ask("mesh-agent-7", "read_file").await, "permit", "the rule is about shell only");
        assert_eq!(ask("mesh-agent-8", "shell_exec").await, "permit", "another asker");
    }

    /// Drives the quota problem through the real RPC path: `authorize_with`
    /// then `dispatch_ext_with` on the builtin registry, against one booted
    /// kernel (one governance gate, one limiter). Two callers are two
    /// `CallerCtx` values with their own `Read` caps; nothing in the request
    /// but `agent_id` names who is asked about, and the handler never looks
    /// at the caller. Caller A spends the per-principal quota naming
    /// `victim`; caller B then checks as `victim` and is refused.
    #[tokio::test]
    async fn rpc_governance_check_quota_is_not_spendable_by_another_caller() {
        use crate::capability::CallerCapabilities;
        use crate::rpc_ext::{CallerCtx, ExtRegistry, KernelRef, authorize_with, dispatch_ext_with};
        use clawft_platform::NativePlatform;
        use clawft_types::config::{ChainConfig, Config, KernelConfig};

        let kcfg = KernelConfig {
            chain: Some(ChainConfig::isolated_in(&tempfile::tempdir().unwrap().keep())),
            ..KernelConfig::default()
        };
        let kernel: KernelRef = std::sync::Arc::new(tokio::sync::RwLock::new(
            clawft_kernel::boot::Kernel::boot(Config::default(), kcfg, std::sync::Arc::new(NativePlatform::new()))
                .await
                .expect("kernel boots"),
        ));
        let limit = clawft_kernel::rate_limit::DEFAULT_GOVERNANCE_EVAL_RATE.max_per_window as usize;

        let reg = ExtRegistry::builtin();
        let caps = CallerCapabilities::from_scopes(["read"]);
        let caller_a = CallerCtx::from_auth(Some("read".into())).with_connection(CallerCtx::next_connection_id());
        let caller_b = CallerCtx::from_auth(Some("read".into())).with_connection(CallerCtx::next_connection_id());
        let params = json!({"agent_id": "victim", "action": "tool.read_file"});

        let call = |caller: CallerCtx| {
            let (reg, caps, params, kernel) = (reg.clone(), caps.clone(), params.clone(), kernel.clone());
            async move {
                authorize_with(&reg, &caller, &caps, "governance.check", &params, &kernel)
                    .await
                    .expect("read caller may call governance.check");
                dispatch_ext_with(&reg, &caller, &caps, "governance.check", &params, &kernel)
                    .await
                    .expect("governance.check is routed")
            }
        };
        let limited = |r: &Response| {
            r.ok && result(r)["reason"].as_str().is_some_and(|s| s.contains("rate limited"))
        };

        // Caller A spends the whole quota and one more, all naming `victim`.
        for i in 0..=limit {
            let r = call(caller_a.clone()).await;
            assert!(r.ok, "check {i} must answer: {:?}", r.error);
            assert_eq!(limited(&r), i == limit, "A's check {i}: quota should trip only past {limit}");
        }

        // Caller B is `victim` itself and has spent nothing.
        let r = call(caller_b).await;
        assert!(r.ok, "B's check must answer: {:?}", r.error);
        assert!(
            !limited(&r),
            "victim's own first check was rate limited by another caller's spend: {}",
            result(&r)["reason"]
        );
    }

    /// Reconnecting must not mint fresh budgets (card 9f8f872e): several
    /// connections from one socket peer, each under the per-principal limit
    /// but together over the peer's aggregate ceiling, are denied past the
    /// ceiling, through the real RPC path; a connection from another peer
    /// still gets its answer.
    #[tokio::test]
    async fn rpc_governance_check_peer_ceiling_binds_reconnecting_callers() {
        use crate::capability::CallerCapabilities;
        use crate::rpc_ext::{CallerCtx, ExtRegistry, KernelRef, authorize_with, dispatch_ext_with};
        use clawft_platform::NativePlatform;
        use clawft_types::config::{ChainConfig, Config, KernelConfig};

        let kcfg = KernelConfig {
            chain: Some(ChainConfig::isolated_in(&tempfile::tempdir().unwrap().keep())),
            ..KernelConfig::default()
        };
        let kernel: KernelRef = std::sync::Arc::new(tokio::sync::RwLock::new(
            clawft_kernel::boot::Kernel::boot(Config::default(), kcfg, std::sync::Arc::new(NativePlatform::new()))
                .await
                .expect("kernel boots"),
        ));
        let ceiling = clawft_kernel::rate_limit::DEFAULT_GOVERNANCE_PEER_EVAL_RATE.max_per_window as usize;
        let per_conn = clawft_kernel::rate_limit::DEFAULT_GOVERNANCE_EVAL_RATE.max_per_window as usize - 56;
        let reg = ExtRegistry::builtin();
        let caps = CallerCapabilities::from_scopes(["read"]);
        let params = json!({"agent_id": "victim", "action": "tool.read_file"});
        let call = |caller: CallerCtx| {
            let (reg, caps, params, kernel) = (reg.clone(), caps.clone(), params.clone(), kernel.clone());
            async move {
                authorize_with(&reg, &caller, &caps, "governance.check", &params, &kernel).await.expect("read");
                dispatch_ext_with(&reg, &caller, &caps, "governance.check", &params, &kernel)
                    .await
                    .expect("routed")
            }
        };
        // Same uid, different processes: a new pid must not be a new budget.
        let conn = |uid: u32, pid: i32| {
            CallerCtx::from_auth(Some("read".into()))
                .with_connection(CallerCtx::next_connection_id())
                .with_peer_key(Some(crate::child_peer::peer_key(uid, Some(pid))))
        };
        let limited = |r: &Response| r.ok && result(r)["decision"] == "deny";

        let (mut allowed, mut denied) = (0usize, 0usize);
        for i in 0..(ceiling / per_conn + 2) {
            let c = conn(1000, 100 + i as i32);
            for _ in 0..per_conn {
                let r = call(c.clone()).await;
                assert!(r.ok, "{:?}", r.error);
                if limited(&r) { denied += 1 } else { allowed += 1 }
            }
        }
        assert_eq!(allowed, ceiling, "exactly the aggregate ceiling is admitted");
        assert!(denied > 0, "checks past the ceiling are denied");
        let r = call(conn(1001, 100)).await;
        assert!(!limited(&r), "another peer must be unaffected: {}", result(&r)["reason"]);
    }

    #[test]
    fn an_effect_sent_in_context_is_judged_as_the_gate_judges_it() {
        let g = deny_gate();
        for effect in [json!({"risk": 0.95}), json!("high"), Value::Null] {
            let ctx = json!({"effect": effect});
            assert!(g.check("a", "tool.x", &ctx).is_deny(), "control: {effect}");
            for params in [
                json!({"agent_id": "a", "action": "tool.x", "context": ctx}),
                json!({"agent_id": "a", "action": "tool.x", "context": ctx, "effect": null}),
            ] {
                let r = check(Some(&g), &params);
                assert_eq!(result(&r)["decision"], "deny", "{params}");
            }
        }
    }

    /// The gate is the reference: whatever shape the effect has and wherever
    /// it is sent, the RPC decides what the gate decides on the effect that
    /// applies (the top-level one unless absent or null, else the context's).
    #[test]
    fn every_effect_shape_is_decided_as_the_gate_decides_it() {
        let shapes = [
            None,
            Some(Value::Null),
            Some(json!({})),
            Some(json!({"risk": 0.1})),
            Some(json!({"risk": 0.95})),
            Some(json!({"security": 0.4, "privacy": 0.4})),
            Some(json!({"rsik": 0.95})),
            Some(json!({"risk": null})),
            Some(json!({"risk": "high"})),
            Some(json!("high")),
            Some(json!([0.95])),
            Some(json!(0.95)),
        ];
        let mut denied = 0;
        let mut permitted = 0;
        for top in &shapes {
            for inner in &shapes {
                let mut params = json!({"agent_id": "a", "action": "tool.x", "context": {}});
                if let Some(e) = inner {
                    params["context"]["effect"] = e.clone();
                }
                if let Some(e) = top {
                    params["effect"] = e.clone();
                }
                // A fresh gate each time: one evaluation, no quota carried over.
                let response = check(Some(&deny_gate()), &params);

                let top = top.as_ref().filter(|e| !e.is_null());
                let typed = |e: &Value| {
                    serde_json::from_value::<clawft_kernel::governance::EffectVector>(e.clone())
                };
                if top.is_some_and(|e| typed(e).is_err()) {
                    assert!(!response.ok, "a top-level effect that is not one is refused: {params}");
                    continue;
                }
                let mut context = json!({});
                if let Some(e) = top.or(inner.as_ref()) {
                    context["effect"] = e.clone();
                }
                let want = deny_gate().check("a", "tool.x", &context);
                let got = result(&response)["decision"].as_str().unwrap().to_owned();
                if want.is_deny() {
                    assert_eq!(got, "deny", "{params}");
                    denied += 1;
                } else {
                    assert_eq!(got, "permit", "{params}");
                    permitted += 1;
                }
            }
        }
        assert!(denied > 10 && permitted > 10, "both outcomes are exercised: {denied} {permitted}");
    }
}
