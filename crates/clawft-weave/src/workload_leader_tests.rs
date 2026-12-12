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

use super::{FILE, budget_for, load, permits, place_configured, shutdown_budget, stop_all};
use crate::shutdown_guard::{KERNEL_RESERVE, SHUTDOWN_BUDGET, Shutdown};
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

/// A leader like [`LEADER`] whose graceful stop is slow: on SIGTERM it takes five
/// seconds to write its session-journal entry, then exits.
const SLOW_LEADER: &str = r#"#!/usr/bin/env python3
import os, signal, socket, sys, time
home = os.environ["TAPESTRY_HOME"]
s = socket.socket(socket.AF_UNIX)
s.bind(os.environ["TAPESTRY_LEADER_SOCKET"])
s.listen(8)
def on_term(*_):
    time.sleep(5)
    with open(os.path.join(home, "session-journal.txt"), "w") as f:
        f.write("written")
    os._exit(143)
signal.signal(signal.SIGTERM, on_term)
held = []
while True:
    c, _ = s.accept()
    held.append(c)
"#;

/// The fake leader is a Python script run through `#!/usr/bin/env python3`: a
/// machine without it cannot run the tests that start one, and they skip.
fn python3_available() -> bool {
    std::env::var_os("PATH").is_some_and(|paths| {
        std::env::split_paths(&paths).any(|d| {
            std::fs::metadata(d.join("python3"))
                .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        })
    })
}

macro_rules! require_python {
    () => {
        if !python3_available() {
            eprintln!("skipped: python3 is not on PATH, and the fake leader is a Python script");
            return;
        }
    };
}

fn write_binary(dir: &Path, script: &str) -> PathBuf {
    let p = dir.join("fake-tapestry");
    std::fs::write(&p, script).unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    p
}

fn write_file(dir: &Path, v: &Value) {
    let p = dir.join(FILE);
    std::fs::write(&p, v.to_string()).unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600)).unwrap();
}

fn leader_body(bin: &Path, principal: &str) -> Value {
    leader_body_with(bin, principal, 5)
}

fn leader_body_with(bin: &Path, principal: &str, grace_secs: u64) -> Value {
    json!({"binary": bin, "principal": principal, "grace_secs": grace_secs, "startup_secs": 15})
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
    let bin = write_binary(tmp.path(), LEADER);
    let bad = [
        json!({"allowed_binaries": []}),
        json!({"allowed_binaries": ["relative/tapestry"]}),
        json!({"allowed_binaries": [bin], "surprise": 1}),
        json!({"allowed_binaries": [bin], "leaders": [leader_body(&bin, "Not Valid")]}),
        json!({"allowed_binaries": [bin], "leaders": [leader_body(&bin, "a"), leader_body(&bin, "a")]}),
        json!({"allowed_binaries": [bin], "leaders": [{"binary": bin, "principal": "a", "args": ["x"]}]}),
        // run_as: the daemon does not hand a leader's directories to another user
        json!({"allowed_binaries": [bin], "run_as": {"uid": 501, "gid": 20}}),
        // env_allow names a leader may never be given
        json!({"allowed_binaries": [bin], "env_allow": ["PATH"]}),
        json!({"allowed_binaries": [bin], "env_allow": ["TAPESTRY_HOME"]}),
        json!({"allowed_binaries": [bin], "env_allow": ["LD_PRELOAD"]}),
        json!({"allowed_binaries": [bin], "env_allow": ["lower"]}),
        // homes: absolute, and not one inside another
        json!({"allowed_binaries": [bin], "leaders": [{"binary": bin, "principal": "a", "home": "rel/h"}]}),
        json!({"allowed_binaries": [bin], "leaders": [{"binary": bin, "principal": "a", "home": "/d/../e"}]}),
        json!({"allowed_binaries": [bin], "leaders": [{"binary": bin, "principal": "a", "home": 5}]}),
        json!({"allowed_binaries": [bin], "leaders": [
            {"binary": bin, "principal": "a", "home": "/data/h"},
            {"binary": bin, "principal": "b", "home": "/data/h/sub"}]}),
        json!({"allowed_binaries": [bin], "leaders": [
            {"binary": bin, "principal": "a", "home": "/data/h"},
            {"binary": bin, "principal": "b", "home": "/data/h"}]}),
    ];
    for v in bad {
        write_file(tmp.path(), &v);
        assert!(load(tmp.path()).is_err(), "{v}");
    }
}

#[test]
fn the_operators_home_and_env_allow_reach_the_adapter_and_not_the_placed_body() {
    let tmp = tempfile::tempdir().unwrap();
    let bin = write_binary(tmp.path(), LEADER);
    write_file(
        tmp.path(),
        &json!({
            "allowed_binaries": [bin],
            "env_allow": ["ANTHROPIC_API_KEY"],
            "leaders": [
                {"binary": bin, "principal": "a", "home": "/data/h-a",
                 "env_passthrough": ["ANTHROPIC_API_KEY"]},
                {"binary": bin, "principal": "b"},
            ],
        }),
    );
    let setup = load(tmp.path()).unwrap().expect("the file exists");
    // The bodies a placement carries have no `home`: it would be refused there.
    for body in &setup.leaders {
        assert!(body.get("home").is_none(), "{body}");
        clawft_kernel::workload_kind::LeaderBody::parse(body).unwrap();
    }
    assert_eq!(setup.leaders.len(), 2);
}

#[test]
fn a_group_writable_file_is_refused() {
    let tmp = tempfile::tempdir().unwrap();
    let bin = write_binary(tmp.path(), LEADER);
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
    max_grace: Duration,
    _tmp: tempfile::TempDir,
}

/// The daemon's own host, built the way `workload_place_rpc::build` builds it.
fn node(principals: &[&str]) -> Node {
    node_with(LEADER, principals, 5)
}

/// A node whose leaders run `script` and are given `grace_secs`.
fn node_with(script: &str, principals: &[&str], grace_secs: u64) -> Node {
    let tmp = tempfile::tempdir().unwrap();
    let bin = write_binary(tmp.path(), script);
    let list: Vec<Value> = principals
        .iter()
        .map(|p| leader_body_with(&bin, p, grace_secs))
        .collect();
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
    .unwrap()
    .with_journal(&tmp.path().join("workload-journal.json"));
    Node {
        svc: Arc::new(svc),
        chain,
        key,
        leaders: setup.leaders,
        max_grace: setup.max_grace,
        adapter: setup.adapter,
        _tmp: tmp,
    }
}

#[tokio::test]
async fn the_operators_leaders_are_placed_running_and_answering() {
    require_python!();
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
    require_python!();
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

#[tokio::test]
async fn the_daemons_exit_step_stops_a_leader_gracefully_and_refuses_restarts() {
    require_python!();
    let n = node(&["mathew"]);
    let placed = place_configured(&n.svc, &n.key, &n.chain, &n.leaders).await;
    assert_eq!(placed, vec![("mathew".to_string(), Ok(()))]);
    assert_eq!(
        n.svc.lifecycle_of("leader-mathew").await,
        Some(LifecycleState::Running)
    );
    // The step the daemon runs before its kernel step, inside a shutdown budget.
    let shutdown = Shutdown::unguarded(Duration::from_secs(30));
    stop_all(&n.adapter, &shutdown).await;
    // It was stopped (the adapter reports the process gone), and it cannot be
    // started again by the host's health restart while the daemon exits.
    let handle = clawft_kernel::workload_runtime::InstanceHandle {
        runtime: "leader".into(),
        instance_id: "leader-mathew".into(),
        workload_id: "mathew".into(),
        store_installed: false,
    };
    use clawft_kernel::workload_runtime::WorkloadRuntime;
    let st = n.adapter.status(&handle).await;
    assert_eq!(
        st.state,
        clawft_kernel::workload_runtime::InstanceState::Exited,
        "{st:?}"
    );
    let e = n.adapter.start(&handle).await.unwrap_err();
    assert!(e.to_string().contains("shut down"), "{e}");
}

#[tokio::test]
async fn a_restored_leader_whose_body_differs_from_the_file_is_reported_not_ignored() {
    require_python!();
    let n = node(&["mathew"]);
    assert_eq!(
        place_configured(&n.svc, &n.key, &n.chain, &n.leaders).await,
        vec![("mathew".to_string(), Ok(()))]
    );
    // The same body: nothing to say.
    assert!(
        place_configured(&n.svc, &n.key, &n.chain, &n.leaders)
            .await
            .is_empty()
    );
    // An edited file: the restored leader keeps the old body, and the operator is told.
    let mut edited = n.leaders.clone();
    edited[0]["grace_secs"] = json!(6);
    let report = place_configured(&n.svc, &n.key, &n.chain, &edited).await;
    assert_eq!(report.len(), 1, "{report:?}");
    let (principal, outcome) = &report[0];
    assert_eq!(principal, "mathew");
    assert!(
        outcome
            .as_ref()
            .is_err_and(|e| e.contains("differs from") && e.contains("unloaded")),
        "{report:?}"
    );
    n.adapter.shutdown().await;
}

#[test]
fn bodies_are_compared_as_leaders_not_as_text() {
    use super::same_body;
    let a = json!({"binary": "/b/t", "principal": "a", "grace_secs": 20});
    let reordered = json!({"grace_secs": 20, "principal": "a", "binary": "/b/t"});
    let defaulted = json!({"binary": "/b/t", "principal": "a"});
    assert!(same_body(&a, &reordered) && same_body(&a, &defaulted));
    assert!(!same_body(
        &a,
        &json!({"binary": "/b/t", "principal": "a", "grace_secs": 21})
    ));
    assert!(!same_body(&json!("junk"), &a));
}

#[test]
fn the_shutdown_budget_grows_with_the_longest_grace_and_is_otherwise_unchanged() {
    let secs = Duration::from_secs;
    // No leaders configured: exactly the daemon's own budget.
    assert_eq!(budget_for(SHUTDOWN_BUDGET, Duration::ZERO), SHUTDOWN_BUDGET);
    // The longest grace plus the kernel's reserve, when that is more.
    assert_eq!(budget_for(SHUTDOWN_BUDGET, secs(20)), secs(20) + KERNEL_RESERVE);
    assert_eq!(budget_for(SHUTDOWN_BUDGET, secs(30)), secs(33));
    // Never lowered below the base.
    assert_eq!(budget_for(SHUTDOWN_BUDGET, secs(1)), SHUTDOWN_BUDGET);
}

#[test]
fn loading_a_leader_file_raises_the_daemons_shutdown_budget() {
    let tmp = tempfile::tempdir().unwrap();
    let bin = write_binary(tmp.path(), LEADER);
    write_file(
        tmp.path(),
        &json!({"allowed_binaries": [bin], "leaders": [
            leader_body_with(&bin, "a", 11), leader_body_with(&bin, "b", 17)
        ]}),
    );
    let setup = load(tmp.path()).unwrap().expect("the file exists");
    assert_eq!(setup.max_grace, Duration::from_secs(17));
    // The process-wide figure only ever grows, so other tests cannot lower it.
    assert!(
        shutdown_budget(SHUTDOWN_BUDGET) >= Duration::from_secs(17) + KERNEL_RESERVE,
        "{:?}",
        shutdown_budget(SHUTDOWN_BUDGET)
    );
}

#[tokio::test]
async fn a_leader_whose_journal_write_outlasts_the_old_window_still_writes_it() {
    require_python!();
    // Writing the entry takes 5 s: more than the 4 s the leaders step had left in
    // the old 7 s budget, less than the 6 s grace.
    let n = node_with(SLOW_LEADER, &["mathew"], 6);
    assert_eq!(
        place_configured(&n.svc, &n.key, &n.chain, &n.leaders).await,
        vec![("mathew".to_string(), Ok(()))]
    );
    let entry = n
        ._tmp
        .path()
        .join("leaders/leader-mathew/home/session-journal.txt");
    let budget = budget_for(SHUTDOWN_BUDGET, n.max_grace);
    assert_eq!(budget, Duration::from_secs(9));
    let shutdown = Shutdown::unguarded(budget);
    stop_all(&n.adapter, &shutdown).await;
    assert_eq!(
        std::fs::read_to_string(&entry).as_deref().ok(),
        Some("written"),
        "the leader was killed before it wrote its journal entry"
    );
}
