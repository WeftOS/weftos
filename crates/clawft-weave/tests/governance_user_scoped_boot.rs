//! The user-level overlay at user-daemon boot (owner decision N21): a malformed principal refuses
//! the boot and names the key; no overlay, and an empty one, change neither the rules nor their
//! hash. Boots happen one after another in one process, so this is a one-test binary.

use std::sync::Arc;

use clawft_kernel::boot::Kernel;
use clawft_kernel::parent_policy::parent_rules_hash;
use clawft_platform::NativePlatform;
use clawft_types::config::overlay::Limits;
use clawft_types::config::{ChainConfig, Config, KernelConfig};
use clawft_types::runtime_paths::RuntimePaths;

async fn boot() -> Result<Kernel<NativePlatform>, String> {
    let chain = tempfile::tempdir().unwrap().keep();
    let mut cfg = Config::default();
    let kc = KernelConfig { chain: Some(ChainConfig::isolated_in(&chain)), ..KernelConfig::default() };
    cfg.kernel = kc.clone();
    Kernel::boot_with_node_key(cfg, kc, Arc::new(NativePlatform::new()), Some([5u8; 32]))
        .await
        .map_err(|e| e.to_string())
}

fn rules_of(k: &Kernel<NativePlatform>) -> Vec<clawft_kernel::governance::GovernanceRule> {
    k.governance_gate().and_then(|g| g.governance_snapshot()).expect("engine").rules
}

#[tokio::test(flavor = "multi_thread")]
async fn the_user_overlay_is_fail_closed_and_changes_nothing_when_absent() {
    let run = tempfile::tempdir().unwrap();
    clawft_types::runtime_paths::set_user_profile_at(run.path());
    let file = RuntimePaths::resolve().user_overlay();

    // No user overlay: no scoped rule, and a hash to compare against.
    let plain = rules_of(&boot().await.expect("boots without a user overlay"));
    assert!(!plain.is_empty());
    for r in &plain {
        assert!(serde_json::to_value(r).unwrap().get("principal_selector").is_none(), "{}", r.id);
    }
    let plain_hash = parent_rules_hash(&plain, &Limits::default());

    // An empty file: identical rules, identical hash.
    std::fs::write(&file, "").unwrap();
    let empty = rules_of(&boot().await.expect("boots with an empty user overlay"));
    assert_eq!(empty.len(), plain.len());
    assert_eq!(parent_rules_hash(&empty, &Limits::default()), plain_hash);

    // A scoped rule is added on top and nothing else changes.
    std::fs::write(&file, "[[deny]]\nid = \"user.a\"\nactions = [\"tool.shell_exec\"]\nprincipal = \"bot-a\"\n").unwrap();
    let scoped = rules_of(&boot().await.expect("boots with a scoped user overlay"));
    assert_eq!(scoped.len(), plain.len() + 1);
    assert_ne!(parent_rules_hash(&scoped, &Limits::default()), plain_hash);

    // A malformed principal refuses the boot and names the key.
    std::fs::write(&file, "[[deny]]\nid = \"user.a\"\nactions = [\"tool.shell_exec\"]\nprincipal = \"bot a\"\n").unwrap();
    let err = boot().await.err().expect("a malformed principal refuses the boot");
    assert!(err.contains("deny[0].principal"), "the refusal names the key: {err}");
}
