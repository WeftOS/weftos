//! Delivers a user-signed parent policy that carries a principal-scoped rule to a LIVE project
//! kernel, with `governance.parent.update` over its socket (what `governance.parent.push` sends).
//! Ignored by default: it needs an isolated daemon pair and signs with that user daemon's own key.
//!
//! ```text
//! GAL_USER_KEY=<user chain.key, 32 raw bytes> GAL_CHILD_SOCK=<project kernel.sock> \
//!   cargo test -p clawft-weave --test governance_principal_live_push -- --ignored --nocapture
//! ```
//!
//! Why it exists: a real user daemon has no operator route to a rule with a `principal_selector`
//! (its rules are the built-in set, and the overlay is read only by project kernels), so
//! `governance.parent.push` from one cannot yet carry such a rule. This signs one directly with the
//! same key, the same exporter and the same wire call, so the child's verify and apply run for real.
//! Refuses to run without both variables, so it cannot reach the owner's daemon.

// The in-process daemon speaks over unix domain sockets; there is no Windows transport.
#![cfg(unix)]

use clawft_types::config::overlay::Limits;
use ed25519_dalek::SigningKey;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;

async fn rpc(sock: &str, method: &str, params: Value) -> Value {
    let (r, mut w) = UnixStream::connect(sock).await.expect("connect to the child kernel").into_split();
    let req = json!({"id": "t", "proto": 1, "method": method, "params": params, "auth": "admin"});
    w.write_all(format!("{req}\n").as_bytes()).await.unwrap();
    let mut line = String::new();
    BufReader::new(r).read_line(&mut line).await.unwrap();
    serde_json::from_str(line.trim()).unwrap()
}

#[tokio::test]
#[ignore = "needs an isolated daemon pair; see the module comment"]
async fn push_a_scoped_policy() {
    let key_path = std::env::var("GAL_USER_KEY").expect("GAL_USER_KEY: the isolated user daemon's chain.key");
    let sock = std::env::var("GAL_CHILD_SOCK").expect("GAL_CHILD_SOCK: the isolated project kernel's socket");
    let seed: [u8; 32] = std::fs::read(&key_path).expect("read the key").try_into().expect("32-byte key");
    let key = SigningKey::from_bytes(&seed);

    let scoped: clawft_kernel::governance::GovernanceRule = serde_json::from_value(json!({
        "id": "parent-b-no-read",
        "description": "bot-b may not read files",
        "branch": "Judicial",
        "severity": "Blocking",
        "force_on_match": true,
        "tool_selector": "read_file",
        "principal_selector": "bot-b",
    }))
    .unwrap();
    // Newer than anything the daemon has pushed (versions are seconds since the epoch).
    let version = u64::try_from(chrono::Utc::now().timestamp()).unwrap() + 100;
    let policy = clawft_kernel::parent_policy::export_rules(
        vec![scoped],
        0.8,
        false,
        &Limits::default(),
        &key,
        version,
        chrono::Utc::now(),
    )
    .expect("sign the policy");
    let r = rpc(&sock, "governance.parent.update", json!({"policy": policy})).await;
    println!("PUSH ok={} version={version} reply={}", r["ok"], r.to_string().chars().take(300).collect::<String>());
    assert_eq!(r["ok"], true, "{r}");
}
