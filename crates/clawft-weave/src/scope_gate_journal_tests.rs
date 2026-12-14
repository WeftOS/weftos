use std::cell::Cell;
use std::sync::Arc;

use clawft_kernel::boot::Kernel;
use clawft_platform::NativePlatform;
use clawft_types::config::{ChainConfig, Config, GovernanceConfig, KernelConfig, OutsideProjectPolicy};
use serde_json::json;
use tokio::sync::RwLock;

use super::*;
use crate::capability::CallerCapabilities;
use crate::rpc_ext::{CallerCtx, KernelRef, authorize};
use crate::scope_gate::{SCOPE_MESSAGE, TEST_BOUND_LOCK, decide_with_params, init};

fn append(kind: Value) -> Value {
    json!({"source": "tapestry", "record": {"kind": kind, "entries": ["sha256:00"], "hash_before": "", "hash_after": "", "ts": "t"}})
}

fn outside(policy: OutsideProjectPolicy, admin: bool, params: &Value) -> Result<(), crate::rpc_ext::Denial> {
    decide_with_params(policy, "chain.append", params, admin, || false)
}

#[test]
fn only_the_session_journal_kinds_and_the_no_write_probe_pass() {
    for k in SESSION_JOURNAL_KINDS {
        assert!(journal_append_allowed(&append(json!(k))), "{k}");
    }
    assert!(journal_append_allowed(&append(json!(""))), "empty kind: the handler refuses it, nothing is written");
    assert!(journal_append_allowed(&append(json!("  "))));
    for k in ["agent.note", "soul.promote", "tapestry", "tapestry.turn.x", "Tapestry.Turn", " tapestry.turn", "tapestry.turn\n"] {
        assert!(!journal_append_allowed(&append(json!(k))), "{k:?}");
    }
    for p in [json!(null), json!({}), json!({"record": {}}), json!({"record": "tapestry.turn"}), append(json!(7)), append(json!(null)), append(json!(["tapestry.turn"]))] {
        assert!(!journal_append_allowed(&p), "{p}");
    }
}

#[test]
fn admin_outside_a_project_may_append_journal_records_only() {
    let ro = OutsideProjectPolicy::ReadOnly;
    for k in SESSION_JOURNAL_KINDS {
        assert!(outside(ro, true, &append(json!(k))).is_ok(), "{k}");
    }
    assert!(outside(ro, true, &append(json!(""))).is_ok(), "the no-write probe reaches the handler");
    for other in [append(json!("agent.note")), append(json!("soul.promote")), json!({}), json!(null), append(json!(3))] {
        let d = outside(ro, true, &other).unwrap_err();
        assert_eq!((d.kind.as_str(), d.message.as_str()), ("project_required", JOURNAL_ONLY_MESSAGE), "{other}");
    }
}

#[test]
fn the_journal_kind_does_not_widen_who_may_append_or_under_which_policy() {
    let turn = append(json!("tapestry.turn"));
    let d = outside(OutsideProjectPolicy::ReadOnly, false, &turn).unwrap_err();
    assert_eq!((d.kind.as_str(), d.message.as_str()), ("project_required", SCOPE_MESSAGE), "a non-Admin caller");
    assert!(outside(OutsideProjectPolicy::DenyAll, true, &turn).is_err(), "deny_all");
    assert!(outside(OutsideProjectPolicy::AllowAll, true, &append(json!("agent.note"))).is_ok(), "allow_all limits nothing");
}

#[test]
fn inside_a_project_any_kind_and_the_old_rules_stay() {
    let ro = OutsideProjectPolicy::ReadOnly;
    for p in [append(json!("agent.note")), append(json!("tapestry.turn")), json!({})] {
        assert!(decide_with_params(ro, "chain.append", &p, false, || true).is_ok(), "{p}");
        assert!(decide_with_params(ro, "chain.append", &p, true, || true).is_ok(), "{p} as Admin");
    }
    // other methods ignore the params and decide exactly as `decide` does
    assert!(decide_with_params(ro, "kernel.shutdown", &json!(null), true, || false).is_ok());
    assert!(decide_with_params(ro, "chain.checkpoint", &append(json!("agent.note")), true, || false).is_ok());
    assert!(decide_with_params(ro, "agent.spawn", &append(json!("tapestry.turn")), true, || false).is_err());
    assert!(decide_with_params(ro, "chain.append.x", &append(json!("tapestry.turn")), true, || false).is_err());
}

#[test]
fn the_project_check_runs_at_most_once() {
    let ro = OutsideProjectPolicy::ReadOnly;
    let calls = Cell::new(0);
    let probe = || {
        calls.set(calls.get() + 1);
        false
    };
    assert!(decide_with_params(ro, "chain.append", &append(json!("agent.note")), true, probe).is_err());
    assert_eq!(calls.get(), 1);
    calls.set(0);
    let probe = || {
        calls.set(calls.get() + 1);
        false
    };
    assert!(decide_with_params(ro, "chain.append", &append(json!("agent.note")), false, probe).is_err());
    assert_eq!(calls.get(), 1, "a non-Admin caller is checked once, not again for the kind");
}

async fn kernel_with(policy: OutsideProjectPolicy) -> KernelRef {
    let kcfg = KernelConfig {
        governance: GovernanceConfig { outside_project: Some(policy), ..Default::default() },
        chain: Some(ChainConfig::isolated_in(&tempfile::tempdir().unwrap().keep())),
        ..KernelConfig::default()
    };
    let k = Kernel::boot(Config::default(), kcfg, Arc::new(NativePlatform::new())).await.expect("kernel boots");
    Arc::new(RwLock::new(k))
}

struct Reset;
impl Drop for Reset {
    fn drop(&mut self) {
        crate::handshake_rpc::set_bound(Default::default());
        init(None, false);
    }
}

/// Through the real gate list on a user-profile daemon with the default read_only policy.
#[tokio::test]
async fn the_gate_chain_lets_an_admin_journal_and_refuses_any_other_kind_outside_a_project() {
    let _serial = TEST_BOUND_LOCK.lock().await;
    let _reset = Reset;
    crate::handshake_rpc::set_bound(Default::default());
    init(None, true);
    let kernel = kernel_with(OutsideProjectPolicy::ReadOnly).await;
    let admin = CallerCtx::from_auth(Some("admin".into()));
    let caps = CallerCapabilities::from_scopes(["admin"]);
    for k in SESSION_JOURNAL_KINDS {
        assert!(authorize(&admin, &caps, "chain.append", &append(json!(k)), &kernel).await.is_ok(), "{k}");
    }
    let e = authorize(&admin, &caps, "chain.append", &append(json!("agent.note")), &kernel).await.unwrap_err();
    assert_eq!(e.error_kind.as_deref(), Some("project_required"));
    assert_eq!(e.error.as_deref(), Some(JOURNAL_ONLY_MESSAGE));
    // a writer without Admin is refused whatever the kind (capability check, then the scope gate)
    let writer = CallerCtx::from_auth(Some("write".into()));
    let wcaps = CallerCapabilities::from_scopes(["write"]);
    assert!(authorize(&writer, &wcaps, "chain.append", &append(json!("tapestry.turn")), &kernel).await.is_err());
}

async fn wire(kernel: &KernelRef, params: Value) -> clawft_rpc::Response {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    let line = json!({"method": "chain.append", "params": params, "auth": "admin", "proto": 1, "id": "1"}).to_string();
    let (client, server) = tokio::io::duplex(64 * 1024);
    let (tx, _rx) = tokio::sync::watch::channel(false);
    tokio::spawn(crate::daemon::handle_connection(server, Arc::clone(kernel), tx));
    let (r, mut w) = tokio::io::split(client);
    w.write_all(format!("{line}\n").as_bytes()).await.unwrap();
    let mut out = String::new();
    BufReader::new(r).read_line(&mut out).await.unwrap();
    serde_json::from_str(&out).unwrap()
}

/// The whole wire path on a user-profile daemon: the gate, then the handler.
#[cfg(feature = "exochain")]
#[tokio::test]
async fn wire_journal_append_lands_on_the_chain_and_the_probe_and_other_kinds_write_nothing() {
    let _serial = TEST_BOUND_LOCK.lock().await;
    let _reset = Reset;
    crate::handshake_rpc::set_bound(Default::default());
    init(None, true);
    let kernel = kernel_with(OutsideProjectPolicy::ReadOnly).await;
    let len = || async { kernel.read().await.chain_manager().map(|c| c.len()).expect("chain enabled") };
    let before = len().await;

    let r = wire(&kernel, append(json!("tapestry.turn"))).await;
    assert!(r.ok, "{:?}", r.error);
    assert_eq!(r.result.as_ref().map(|v| v["kind"].clone()), Some(json!("tapestry.turn")));
    assert_eq!(len().await, before + 1);

    // the no-write probe passes the gate and the handler refuses it
    let r = wire(&kernel, append(json!(""))).await;
    assert_eq!(r.error_kind, None);
    assert!(r.error.as_deref().is_some_and(|e| e.contains("record.kind must be non-empty")), "{:?}", r.error);

    // any other kind stays refused outside a project
    let r = wire(&kernel, append(json!("agent.note"))).await;
    assert_eq!(r.error_kind.as_deref(), Some("project_required"), "{:?}", r.error);
    assert_eq!(len().await, before + 1, "only the journal record was written");
}
