//! `tapestry-leaders.json` and the daemon's real host: the file is the whole
//! switch, the operator's list is placed at boot through the signed place path
//! with the real gate and the built-in permit, and a leader the journal already
//! restored is not placed twice.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use clawft_kernel::chain::ChainManager;
use clawft_kernel::workload_ctl::{LifecycleState, WorkloadHostService};
use ed25519_dalek::SigningKey;
use serde_json::{Value, json};

use super::{FILE, load, permits, place_configured};
use crate::workload_host_serve::{HostParts, local_host};
use crate::workload_place_rpc::tests::{anchors, exchange};

/// A leader that answers on its socket: enough for the health probe.
const LEADER: &str = r#"#!/usr/bin/env python3
import os, signal, socket, sys, time
path = os.environ["TAPESTRY_LEADER_SOCKET"]
s = socket.socket(socket.AF_UNIX)
s.bind(path)
s.listen(8)
signal.signal(signal.SIGTERM, lambda *_: sys.exit(143))
held = []
while True:
    c, _ = s.accept()
    held.append(c)
"#;

fn write_binary(dir: &Path) -> PathBuf {
    let p = dir.join("fake-tapestry");
    std::fs::write(&p, LEADER).unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    p
}

fn write_file(dir: &Path, v: &Value) {
    let p = dir.join(FILE);
    std::fs::write(&p, v.to_string()).unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600)).unwrap();
}

fn leader_body(bin: &Path, principal: &str) -> Value {
    json!({"binary": bin, "principal": principal, "grace_secs": 5, "startup_secs": 15})
}

#[test]
fn no_file_means_no_leader_adapter_and_no_permit() {
    let tmp = tempfile::tempdir().unwrap();
    assert!(load(tmp.path()).unwrap().is_none());
    assert!(permits("node-a", false).is_empty());
    assert_eq!(permits("node-a", true).len(), 1);
}

#[test]
fn a_bad_file_is_refused_not_half_read() {
    let tmp = tempfile::tempdir().unwrap();
    let bin = write_binary(tmp.path());
    let bad = [
        json!({"allowed_binaries": []}),
        json!({"allowed_binaries": ["relative/tapestry"]}),
        json!({"allowed_binaries": [bin], "surprise": 1}),
        json!({"allowed_binaries": [bin], "leaders": [leader_body(&bin, "Not Valid")]}),
        json!({"allowed_binaries": [bin], "leaders": [leader_body(&bin, "a"), leader_body(&bin, "a")]}),
        json!({"allowed_binaries": [bin], "leaders": [{"binary": bin, "principal": "a", "args": ["x"]}]}),
    ];
    for v in bad {
        write_file(tmp.path(), &v);
        assert!(load(tmp.path()).is_err(), "{v}");
    }
}

#[test]
fn a_group_writable_file_is_refused() {
    let tmp = tempfile::tempdir().unwrap();
    let bin = write_binary(tmp.path());
    write_file(tmp.path(), &json!({"allowed_binaries": [bin]}));
    let p = tmp.path().join(FILE);
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o666)).unwrap();
    assert!(
        load(tmp.path())
            .err()
            .expect("refused")
            .contains("writable")
    );
}

struct Node {
    svc: Arc<WorkloadHostService>,
    chain: Arc<ChainManager>,
    key: SigningKey,
    leaders: Vec<Value>,
    adapter: Arc<clawft_kernel::workload_runtime::LeaderRuntime>,
    _tmp: tempfile::TempDir,
}

/// The daemon's own host, built the way `workload_place_rpc::build` builds it.
fn node(principals: &[&str]) -> Node {
    let tmp = tempfile::tempdir().unwrap();
    let bin = write_binary(tmp.path());
    let list: Vec<Value> = principals.iter().map(|p| leader_body(&bin, p)).collect();
    write_file(
        tmp.path(),
        &json!({"allowed_binaries": [bin], "leaders": list}),
    );
    let setup = load(tmp.path()).unwrap().expect("the file exists");
    let key = SigningKey::from_bytes(&[7; 32]);
    let id = clawft_kernel::node_id_from_pubkey(&key.verifying_key().to_bytes());
    let chain = Arc::new(ChainManager::new(0, 1000));
    let revocations = Arc::new(clawft_kernel::revocation::RevocationList::new(
        tmp.path().join("revoked_hosts.json"),
    ));
    let gate = crate::workload_gate::build_with(
        tmp.path(),
        &chain,
        None,
        revocations.clone(),
        permits(&id, true),
    )
    .unwrap();
    assert!(gate.permits().iter().any(|p| p.id == "LEADER-OWNER-PERMIT"));
    let svc = local_host(HostParts {
        key: &key,
        dir: tmp.path(),
        chain: &chain,
        gate,
        exchange: exchange(&chain),
        anchors: anchors(&key),
        facts: Arc::new(|| None),
        serving: None,
        container: None,
        ingest: None,
        revocations,
        computer: None,
        leader: Some(setup.adapter.clone()),
    })
    .unwrap();
    Node {
        svc: Arc::new(svc),
        chain,
        key,
        leaders: setup.leaders,
        adapter: setup.adapter,
        _tmp: tmp,
    }
}

#[tokio::test]
async fn the_operators_leaders_are_placed_running_and_answering() {
    let n = node(&["mathew", "second"]);
    let routes = n.svc.advertisement().metadata["routes"].clone();
    assert!(
        routes.split(',').any(|r| r == "leader"),
        "the leader route is advertised: {routes}"
    );
    let placed = place_configured(&n.svc, &n.key, &n.chain, &n.leaders).await;
    assert_eq!(
        placed,
        vec![
            ("mathew".to_string(), Ok(())),
            ("second".to_string(), Ok(()))
        ]
    );
    for p in ["mathew", "second"] {
        assert_eq!(
            n.svc.lifecycle_of(&format!("leader-{p}")).await,
            Some(LifecycleState::Running),
            "{p}"
        );
    }
    // The second pass finds both already there and places nothing.
    assert!(
        place_configured(&n.svc, &n.key, &n.chain, &n.leaders)
            .await
            .is_empty()
    );
    n.adapter.shutdown().await;
}

#[tokio::test]
async fn a_leader_that_is_refused_does_not_stop_the_others() {
    let mut n = node(&["good"]);
    // A binary that is not on the allowlist is refused at admission.
    n.leaders
        .insert(0, leader_body(Path::new("/bin/sh"), "bad"));
    let placed = place_configured(&n.svc, &n.key, &n.chain, &n.leaders).await;
    assert_eq!(placed.len(), 2, "{placed:?}");
    let (bad, good) = (&placed[0], &placed[1]);
    assert!(
        bad.0 == "bad" && bad.1.as_ref().is_err_and(|e| e.contains("allowlist")),
        "{placed:?}"
    );
    assert_eq!(good, &("good".to_string(), Ok(())), "{placed:?}");
    assert_eq!(n.svc.lifecycle_of("leader-bad").await, None);
    tokio::time::sleep(Duration::from_millis(10)).await;
    n.adapter.shutdown().await;
}
