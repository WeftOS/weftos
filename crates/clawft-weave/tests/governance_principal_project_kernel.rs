//! A principal-scoped rule (ADR-103 A18) through the daemon's own connection handler, on a REAL
//! project-profile kernel: asker A is denied and asker B is allowed, from an overlay `principal`
//! and from a user-signed parent policy pushed to the live kernel with `governance.parent.update`.
//!
//! Same harness as `governance_check_project_kernel.rs`: the kernel is booted in-process from a
//! child root built by the kernel's own test builder (certificate, signed parent policy and pins
//! all checked), and every call goes over a Unix socket into `daemon::handle_connection`, so
//! routing, the capability check and the real handlers are on the path. No daemon process.
//!
//! One-test binary: it sets process-wide state and enters the project profile.

// The in-process daemon speaks over unix domain sockets; there is no Windows transport.
#![cfg(unix)]

use std::sync::Arc;
use std::time::Duration;

use clawft_kernel::boot::Kernel;
use clawft_platform::NativePlatform;
use clawft_types::config::overlay::Limits;
use clawft_types::config::{ChainConfig, Config, KernelConfig, KernelProfile};
use ed25519_dalek::SigningKey;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{RwLock, watch};

async fn rpc(sock: &std::path::Path, method: &str, params: Value) -> Value {
    let (r, mut w) = UnixStream::connect(sock).await.unwrap().into_split();
    let req = json!({"id": "t", "proto": 1, "method": method, "params": params, "auth": "admin"});
    w.write_all(format!("{req}\n").as_bytes()).await.unwrap();
    let mut line = String::new();
    BufReader::new(r).read_line(&mut line).await.unwrap();
    serde_json::from_str(line.trim()).unwrap()
}

/// The decision `governance.check` gives `who` for `tool`.
async fn decision(sock: &std::path::Path, who: &str, tool: &str) -> String {
    let r = rpc(sock, "governance.check", json!({"agent_id": who, "tool": tool})).await;
    assert_eq!(r["ok"], true, "{who}/{tool}: {r}");
    r["result"]["decision"].as_str().unwrap().to_owned()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_principal_scoped_rule_denies_one_asker_and_not_another_through_the_daemon_handler() {
    let run = tempfile::tempdir().unwrap();
    clawft_types::runtime_paths::set_user_profile_at(run.path());

    let mut config = Config::default();
    let mut kc = KernelConfig {
        profile: Some(KernelProfile::Project),
        chain: Some(ChainConfig::isolated_in(&tempfile::tempdir().unwrap().keep())),
        ..KernelConfig::default()
    };
    config.kernel = kc.clone();
    clawft_weave::project_hooks::adjust_services(&mut config, &mut kc);
    assert!(clawft_weave::project_profile::is_project_profile());

    let paths = clawft_kernel::overlay_runtime::test_support::install_child_fixture(run.path());
    // Overlay: `bot-a` may not run a shell; an unscoped approval rule applies to everyone.
    std::fs::write(
        paths.overlay().expect("overlay path"),
        "[[deny]]\nid = \"a-no-shell\"\nactions = [\"tool.shell_exec\"]\nprincipal = \"bot-a\"\n\
         reason = \"bot-a may not run a shell\"\n\n\
         [[require_approval]]\nactions = [\"cron.add\"]\n",
    )
    .unwrap();

    let kernel = Kernel::boot_with_node_key(config, kc, Arc::new(NativePlatform::new()), Some([3u8; 32]))
        .await
        .expect("project kernel boots with the scoped overlay");
    let kernel = Arc::new(RwLock::new(kernel));
    let sock = run.path().join("kernel.sock");
    let listener = UnixListener::bind(&sock).unwrap();
    let (tx, _rx) = watch::channel(false);
    let (k, t) = (Arc::clone(&kernel), tx.clone());
    tokio::spawn(async move {
        while let Ok((s, _)) = listener.accept().await {
            tokio::spawn(clawft_weave::daemon::handle_connection(s, Arc::clone(&k), t.clone()));
        }
    });
    tokio::time::sleep(Duration::from_millis(30)).await;

    // 1. Overlay `principal`: A is denied (naming the rule), B and the default principal are allowed.
    let denied = rpc(&sock, "governance.check", json!({"agent_id": "bot-a", "tool": "shell_exec"})).await;
    assert_eq!(denied["result"]["decision"], "deny", "{denied}");
    let named = denied["result"]["reason"].to_string() + &denied["result"]["evaluated_rules"].to_string();
    assert!(named.contains("a-no-shell"), "the deny must name the scoped overlay rule: {denied}");
    assert_eq!(decision(&sock, "bot-b", "shell_exec").await, "permit", "asker B is not covered by the scoped rule");
    assert_eq!(decision(&sock, "tapestry", "shell_exec").await, "permit", "nor is the session principal");
    assert_eq!(decision(&sock, "bot-a", "read_file").await, "permit", "the rule is about shell only");
    // An unscoped overlay rule still reaches every asker.
    for who in ["bot-a", "bot-b"] {
        let r = rpc(&sock, "governance.check", json!({"agent_id": who, "action": "cron.add"})).await;
        assert_eq!(r["result"]["decision"], "escalate_to_human", "{who}: {r}");
    }

    // 2. A user-signed parent policy with a rule scoped to B, pushed to the LIVE kernel the way
    //    `governance.parent.push` delivers it (`governance.parent.update`), applies there: B is now
    //    denied `read_file`, A is not, and the overlay's deny for A is still in force on top.
    let user_key = SigningKey::from_bytes(&[7u8; 32]);
    let scoped_parent: clawft_kernel::governance::GovernanceRule = serde_json::from_value(json!({
        "id": "parent-b-no-read",
        "description": "bot-b may not read files",
        "branch": "Judicial",
        "severity": "Blocking",
        "force_on_match": true,
        "tool_selector": "read_file",
        "principal_selector": "bot-b",
    }))
    .unwrap();
    let version = u64::try_from(chrono::Utc::now().timestamp()).unwrap() + 100;
    let policy = clawft_kernel::parent_policy::export_rules(
        vec![scoped_parent],
        0.8,
        false,
        &Limits::default(),
        &user_key,
        version,
        chrono::Utc::now(),
    )
    .expect("sign the policy");
    let pushed = rpc(&sock, "governance.parent.update", json!({"policy": policy})).await;
    assert_eq!(pushed["ok"], true, "the live kernel applies a signed policy with a scoped rule: {pushed}");

    assert_eq!(decision(&sock, "bot-b", "read_file").await, "deny", "the pushed rule applies to B on the child");
    assert_eq!(decision(&sock, "bot-a", "read_file").await, "permit", "and not to A");
    assert_eq!(decision(&sock, "tapestry", "read_file").await, "permit", "nor to the session principal");
    assert_eq!(decision(&sock, "bot-a", "shell_exec").await, "deny", "the overlay deny for A still applies");
    assert_eq!(decision(&sock, "bot-b", "shell_exec").await, "permit", "and still does not reach B");

    // 3. A pushed rule with a selector the engine cannot read is refused, and nothing changes.
    let mut bad: clawft_kernel::governance::GovernanceRule = serde_json::from_value(json!({
        "id": "bad", "description": "d", "branch": "Judicial", "severity": "Blocking",
        "force_on_match": true, "tool_selector": "read_file",
    }))
    .unwrap();
    bad.principal_selector = Some("bot b".into());
    let refused_policy = clawft_kernel::parent_policy::export_rules(
        vec![bad],
        0.8,
        false,
        &Limits::default(),
        &user_key,
        version + 1,
        chrono::Utc::now(),
    );
    match refused_policy {
        // The exporter may refuse it up front.
        Err(e) => assert!(e.key().contains("principal_selector"), "{e}"),
        // Or it signs it, and the child's verify is what must refuse it.
        Ok(p) => {
            let r = rpc(&sock, "governance.parent.update", json!({"policy": p})).await;
            assert_eq!(r["ok"], false, "a malformed principal selector is refused on the child: {r}");
        }
    }
    assert_eq!(decision(&sock, "bot-b", "read_file").await, "deny", "the running rules stayed");
}
