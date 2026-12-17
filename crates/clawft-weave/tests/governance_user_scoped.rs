//! An asker-scoped rule defined at the USER level (ADR-103 A18, owner decision N21), end to end:
//! `<runtime root>/user-overlay.toml` on the user daemon -> its effective policy -> the signed
//! policy `governance.parent.push` writes for a child -> that child, where asker A is denied and
//! asker B is allowed.
//!
//! The user daemon and the child are real kernels booted in process (the child from a child root
//! built by the kernel's own test builder, certificate and pins all checked). The push is the
//! daemon's `push_policy`, signed with the user daemon's own chain key (seeded to the key the
//! child fixture pins, so the child verifies it exactly as a real child would). No process, no
//! network; the child is not running when the push lands, so it reads the policy at boot.
//!
//! One-test binary: it sets process-wide state and enters the project profile after the user
//! kernel is up.

// The in-process daemon speaks over unix domain sockets; there is no Windows transport.
#![cfg(unix)]

use std::sync::Arc;
use std::time::Duration;

use clawft_kernel::boot::Kernel;
use clawft_platform::NativePlatform;
use clawft_types::config::overlay::Limits;
use clawft_types::config::{ChainConfig, Config, KernelConfig, KernelProfile};
use clawft_types::runtime_paths::RuntimePaths;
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

async fn decision(sock: &std::path::Path, who: &str, tool: &str) -> String {
    let r = rpc(sock, "governance.check", json!({"agent_id": who, "tool": tool})).await;
    assert_eq!(r["ok"], true, "{who}/{tool}: {r}");
    r["result"]["decision"].as_str().unwrap().to_owned()
}

fn serve(kernel: Arc<RwLock<Kernel<NativePlatform>>>, sock: &std::path::Path) {
    let listener = UnixListener::bind(sock).unwrap();
    let (tx, _rx) = watch::channel(false);
    tokio::spawn(async move {
        while let Ok((s, _)) = listener.accept().await {
            tokio::spawn(clawft_weave::daemon::handle_connection(s, Arc::clone(&kernel), tx.clone()));
        }
    });
}

#[tokio::test(flavor = "multi_thread")]
async fn a_user_level_scoped_rule_reaches_a_child_through_parent_push() {
    let run = tempfile::tempdir().unwrap();
    clawft_types::runtime_paths::set_user_profile_at(run.path());

    // The child's root, and a user key the child pins: seed the user daemon's chain key to it so
    // the policy the user daemon signs verifies on the child.
    let child_paths = clawft_kernel::overlay_runtime::test_support::install_child_fixture(run.path());
    let child_id = clawft_kernel::overlay_runtime::test_support::FIXTURE_PROJECT_ID;
    let user_chain = tempfile::tempdir().unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        let key = user_chain.path().join("chain.key");
        std::fs::write(&key, [7u8; 32]).unwrap();
        std::fs::set_permissions(&key, std::fs::Permissions::from_mode(0o600)).unwrap();
    }

    // 1. The operator's user-level overlay: bot-a may not run a shell.
    let user_overlay = RuntimePaths::resolve().user_overlay();
    std::fs::write(
        &user_overlay,
        "[[deny]]\nid = \"user.bot-a-no-shell\"\nactions = [\"tool.shell_exec\"]\nprincipal = \"bot-a\"\n\
         reason = \"bot-a may not run a shell\"\n",
    )
    .unwrap();

    let mut ucfg = Config::default();
    let ukc = KernelConfig {
        chain: Some(ChainConfig::isolated_in(user_chain.path())),
        ..KernelConfig::default()
    };
    ucfg.kernel = ukc.clone();
    let user = Kernel::boot_with_node_key(ucfg, ukc, Arc::new(NativePlatform::new()), Some([5u8; 32]))
        .await
        .expect("the user daemon boots with the user overlay");
    let user = Arc::new(RwLock::new(user));
    let usock = run.path().join("user.sock");
    serve(Arc::clone(&user), &usock);
    tokio::time::sleep(Duration::from_millis(30)).await;

    // The user daemon's own answers (the scoped rule is in its engine).
    assert_eq!(decision(&usock, "bot-a", "shell_exec").await, "deny");
    assert_eq!(decision(&usock, "bot-b", "shell_exec").await, "permit");

    // 2. Its effective policy (what push exports) contains the scoped rule.
    let (snapshot, key) = {
        let k = user.read().await;
        let mut s = k.governance_gate().and_then(|g| g.governance_snapshot()).expect("engine snapshot");
        s.limits = clawft_kernel::gate::parent_limits_of(k.kernel_config());
        (s, k.chain_manager().and_then(|c| c.signing_key_clone()).expect("chain key"))
    };
    let scoped: Vec<_> = snapshot
        .rules
        .iter()
        .filter(|r| serde_json::to_value(r).unwrap()["principal_selector"] == "bot-a")
        .collect();
    assert_eq!(scoped.len(), 1, "the effective policy carries the scoped rule");

    // 3. governance.parent.push to the child writes a signed policy that carries it.
    let run_root = run.path().join("run");
    let pushed = clawft_weave::governance_push::push_policy(&run_root, child_id, snapshot, &Limits::default(), &key)
        .await
        .unwrap_or_else(|_| panic!("push"));
    assert_eq!(pushed["written"], true, "{pushed}");
    let written: Value = serde_json::from_slice(&std::fs::read(child_paths.parent_policy()).unwrap()).unwrap();
    let carried = written["rules"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["principal_selector"] == "bot-a")
        .count();
    assert_eq!(carried, 1, "the pushed policy carries the scoped rule");

    // 4. The child boots on the pushed policy: bot-a denied, bot-b allowed.
    let mut config = Config::default();
    let mut kc = KernelConfig {
        profile: Some(KernelProfile::Project),
        chain: Some(ChainConfig::isolated_in(&tempfile::tempdir().unwrap().keep())),
        ..KernelConfig::default()
    };
    config.kernel = kc.clone();
    clawft_weave::project_hooks::adjust_services(&mut config, &mut kc);
    let child = Kernel::boot_with_node_key(config, kc, Arc::new(NativePlatform::new()), Some([3u8; 32]))
        .await
        .expect("the child boots on the policy the user daemon pushed");
    let csock = run.path().join("child.sock");
    serve(Arc::new(RwLock::new(child)), &csock);
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert_eq!(decision(&csock, "bot-a", "shell_exec").await, "deny", "bot-a is denied on the child");
    assert_eq!(decision(&csock, "bot-b", "shell_exec").await, "permit", "bot-b is allowed on the child");
    assert_eq!(decision(&csock, "tapestry", "shell_exec").await, "permit");
}
