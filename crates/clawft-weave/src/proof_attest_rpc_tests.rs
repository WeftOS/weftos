//! `chain.attest` over the real request path: capability check, then handler.

use std::sync::Arc;

use clawft_kernel::boot::Kernel;
use clawft_kernel::formal_attestation::{KIND, SOURCE};
use clawft_platform::NativePlatform;
use serde_json::{Value, json};
use tokio::sync::RwLock;

use crate::capability::CallerCapabilities;
use crate::rpc_ext::{CallerCtx, KernelRef, authorize, dispatch_ext};

async fn kernel(dir: &std::path::Path) -> KernelRef {
    use clawft_types::config::{ChainConfig, Config, KernelConfig};
    let kcfg = KernelConfig {
        chain: Some(ChainConfig::isolated_in(dir)),
        ..KernelConfig::default()
    };
    let k = Kernel::boot(Config::default(), kcfg, Arc::new(NativePlatform::new()))
        .await
        .expect("kernel boots");
    Arc::new(RwLock::new(k))
}

async fn call(
    kernel: &KernelRef,
    scope: &str,
    params: Value,
) -> Result<Value, (Option<String>, String)> {
    let caller = CallerCtx::default().with_peer_key(Some("uid:501".into()));
    let caps = CallerCapabilities::from_scopes([scope]);
    if let Err(r) = authorize(&caller, &caps, "chain.attest", &params, kernel).await {
        return Err((r.error_kind.clone(), r.error.unwrap_or_default()));
    }
    let r = dispatch_ext(&caller, &caps, "chain.attest", &params, kernel)
        .await
        .expect("routed");
    if r.ok {
        Ok(r.result.expect("a result"))
    } else {
        Err((r.error_kind.clone(), r.error.unwrap_or_default()))
    }
}

async fn recorded(kernel: &KernelRef) -> usize {
    let k = kernel.read().await;
    let events = k.chain_manager().expect("chain").tail(0);
    events
        .iter()
        .filter(|e| e.source == SOURCE && e.kind == KIND)
        .count()
}

fn attestation() -> Value {
    let file = |path: &str| json!({"path": path, "sha256": "cd".repeat(32)});
    json!({
        "schema": 1,
        "commit": "a".repeat(40),
        "subject": [file("crates/clawft-kernel/src/governance.rs")],
        "spec": [file("formal/WeftGov/Verdict.lean")],
        "theorems": ["WeftGov.hard_is_deny"],
        "axioms": ["propext"],
        "lean": "leanprover/lean4:v4.36.0",
        "checkers": [{"checker": "lean-kernel", "version": "4.36.0", "result": "accepted"}],
    })
}

#[tokio::test]
async fn only_an_admin_records_and_only_a_fit_attestation() {
    let dir = tempfile::tempdir().expect("tempdir");
    let kernel = kernel(dir.path()).await;

    for scope in ["read", "write"] {
        let err = call(&kernel, scope, attestation()).await.expect_err(scope);
        assert!(err.1.contains("permission denied"), "{scope}: {err:?}");
    }
    let mut unfit = attestation();
    unfit["axioms"] = json!(["sorryAx"]);
    let err = call(&kernel, "admin", unfit).await.expect_err("sorry");
    assert_eq!(err.0.as_deref(), Some("attest_invalid"), "{err:?}");
    assert_eq!(recorded(&kernel).await, 0);

    let ok = call(&kernel, "admin", attestation())
        .await
        .expect("recorded");
    assert_eq!(ok["hash"].as_str().map(str::len), Some(64), "{ok}");
    assert_eq!(recorded(&kernel).await, 1);
}
