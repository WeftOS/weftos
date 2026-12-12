//! A Tapestry leader placed through the host service (engine-shape option B):
//! the package-less `tapestry-leader` order, governance under the owner permit,
//! and supervision by the host's health heartbeat with the existing restart
//! budget. The leader is the stub of `workload_runtime::leader_stub`, a real
//! process on a real Unix socket. Time is the test's: `supervise(now_ms)`.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use ed25519_dalek::SigningKey;
use serde_json::{Value, json};

use super::host_service::{CtlConfig, PlaceBody, WorkloadHostService};
use super::lifecycle::{LifecycleState, RestartPolicy};
use super::msg::{CTL_VERSION, CtlRequest, Refusal, RefusalCode, method};
use super::test_support::{anchors, exchange};
use crate::chain::ChainManager;
use crate::node_registry::node_id_from_pubkey;
use crate::workload_governance::{
    NetworkPolicy, NodeTrustTier, WorkloadGate, WorkloadPermitRule, leader_owner_permit,
};
use crate::workload_runtime::leader_stub::{
    alive, config, gone, read_num, require_python, until, write_stub,
};
use crate::workload_runtime::{LeaderRuntime, RunMode, WorkloadHost};

const T0: u64 = 1_000_000;
/// One poll interval of the kind (5 s) and a bit.
const POLL: u64 = 5_100;

struct Rig {
    svc: WorkloadHostService,
    id: String,
    chain: Arc<ChainManager>,
    tmp: tempfile::TempDir,
    stub: PathBuf,
}

fn rig(owners: &[&str], vars: &[(&str, &str)], policy: RestartPolicy) -> Rig {
    rig_with(owners, vars, policy, Vec::new())
}

/// [`rig`] plus `extra` permit rules on the gate (the operator's `workload-permits.json`).
fn rig_with(
    owners: &[&str],
    vars: &[(&str, &str)],
    policy: RestartPolicy,
    extra: Vec<WorkloadPermitRule>,
) -> Rig {
    let tmp = tempfile::tempdir().unwrap();
    let stub = write_stub(tmp.path());
    let key = SigningKey::from_bytes(&[9; 32]);
    let id = node_id_from_pubkey(&key.verifying_key().to_bytes());
    let chain = Arc::new(ChainManager::new(0, 1000));
    let mut owner_list: Vec<String> = owners.iter().map(|s| (*s).to_string()).collect();
    owner_list.push(id.clone());
    let mut gate = WorkloadGate::exempt(0.95, false, "test")
        .with_permit(leader_owner_permit(owner_list))
        .unwrap();
    for rule in extra {
        gate = gate.with_permit(rule).unwrap();
    }
    let gate = Arc::new(gate.with_chain(chain.clone()));
    let runtime = LeaderRuntime::new(config(tmp.path().join("leaders"), &stub, vars));
    let host = Arc::new(
        WorkloadHost::new(
            Arc::new(runtime),
            gate.clone(),
            id.clone(),
            NodeTrustTier::Pinned,
        )
        .with_chain(chain.clone()),
    );
    let svc = WorkloadHostService::new(key, exchange(&id, &chain), anchors(), gate)
        .with_route("leader", host)
        .with_restart_policy(policy)
        .with_chain(chain.clone());
    Rig {
        svc,
        id,
        chain,
        tmp,
        stub,
    }
}

/// Two restarts in ten minutes, a short backoff so the test's poll spacing clears it.
fn budget() -> RestartPolicy {
    RestartPolicy {
        max_restarts: 2,
        window_ms: 600_000,
        backoff_base_ms: 1_000,
        backoff_max_ms: 2_000,
    }
}

impl Rig {
    fn body(&self, principal: &str) -> Value {
        json!({"binary": self.stub, "principal": principal, "grace_secs": 2, "startup_secs": 10,
               "env_passthrough": ["STUB_TERM_DELAY", "STUB_IGNORE_TERM", "STUB_NO_LISTEN", "STUB_EXIT_AT_START"]})
    }

    fn order(&self, principal: &str) -> PlaceBody {
        PlaceBody {
            name: principal.into(),
            manifest_hash: String::new(),
            variant: "leader".into(),
            config: CtlConfig {
                mode: RunMode::Listener,
                args: Vec::new(),
                csi_port: 1,
            },
            start: true,
            project_id: None,
            computer: None,
            leader: Some(self.body(principal)),
        }
    }

    fn home(&self, principal: &str) -> PathBuf {
        self.tmp
            .path()
            .join("leaders")
            .join(format!("leader-{principal}"))
            .join("home")
    }

    async fn place(&self, principal: &str) -> String {
        let out = self
            .svc
            .place(&req(method::PLACE, &self.id, &self.order(principal)), None)
            .await
            .unwrap();
        out["instance_id"]
            .as_str()
            .unwrap_or_else(|| panic!("{out}"))
            .to_string()
    }

    /// The leader dies by itself, with `code`; it stays dead until the next start.
    async fn crash(&self, principal: &str, code: i32) {
        let home = self.home(principal);
        std::fs::write(home.join("crash"), code.to_string()).unwrap();
        assert!(
            until(Duration::from_secs(5), || home.join("crashed").exists()).await,
            "the stub did not crash"
        );
        // The supervisor's restart starts a fresh process: it must not find the crash flag.
        std::fs::remove_file(home.join("crash")).unwrap();
        std::fs::remove_file(home.join("crashed")).unwrap();
    }

    async fn state(&self, iid: &str) -> LifecycleState {
        self.svc.lifecycle_of(iid).await.expect("instance")
    }
}

fn req(m: &str, requester: &str, body: &impl serde::Serialize) -> CtlRequest {
    CtlRequest {
        version: CTL_VERSION,
        method: m.into(),
        requester: requester.into(),
        target: "n".into(),
        nonce: "0".repeat(32),
        issued_at_ms: 0,
        expires_at_ms: u64::MAX,
        decision_id: Some("0".repeat(64)),
        body: serde_json::to_value(body).unwrap(),
    }
}

fn steps_text(steps: &[super::host_supervise::Supervised]) -> String {
    steps
        .iter()
        .map(|s| format!("{:?}->{:?}: {}", s.from, s.to, s.reason))
        .collect::<Vec<_>>()
        .join("; ")
}

#[tokio::test]
async fn an_owner_places_a_leader_without_a_package_and_it_serves() {
    require_python!();
    let r = rig(&[], &[], budget());
    let iid = r.place("bot-a").await;
    assert_eq!(iid, "leader-bot-a");
    assert_eq!(r.state(&iid).await, LifecycleState::Running);
    let home = r.home("bot-a");
    assert!(home.join("listening").exists());
    // A healthy leader changes nothing at a poll.
    assert!(r.svc.supervise(T0).await.is_empty());
    assert!(r.svc.supervise(T0 + POLL).await.is_empty());
    let st = r
        .svc
        .instance_op(&req(method::STATUS, &r.id, &json!({"instance_id": iid})))
        .await
        .unwrap();
    assert_eq!(st["status"]["state"], "running", "{st}");
    r.svc
        .instance_op(&req(method::STOP, &r.id, &json!({"instance_id": iid})))
        .await
        .unwrap();
}

#[tokio::test]
async fn a_crash_is_restarted_within_the_budget_and_the_leader_serves_again() {
    require_python!();
    let r = rig(&[], &[], budget());
    let iid = r.place("bot-a").await;
    let first = read_num(&r.home("bot-a"), "pid.txt");
    r.crash("bot-a", 9).await;
    // miss_limit is 2: the first poll counts, the second acts.
    assert!(
        r.svc.supervise(T0 + POLL).await.is_empty(),
        "one miss is not enough"
    );
    let steps = r.svc.supervise(T0 + 2 * POLL).await;
    assert!(
        steps
            .iter()
            .any(|s| s.to == LifecycleState::Unhealthy && s.reason.contains("exited with code 9")),
        "{}",
        steps_text(&steps)
    );
    assert!(
        steps
            .iter()
            .any(|s| s.to == LifecycleState::Restarting && s.reason.starts_with("restart 1/2")),
        "{}",
        steps_text(&steps)
    );
    assert!(
        steps
            .iter()
            .any(|s| s.to == LifecycleState::Running && s.reason.contains("restarted")),
        "{}",
        steps_text(&steps)
    );
    assert_eq!(r.state(&iid).await, LifecycleState::Running);
    let second = read_num(&r.home("bot-a"), "pid.txt");
    assert_ne!(first, second, "a new process");
    let home = r.home("bot-a");
    assert!(alive(&home, second) && gone(&home, first).await);
    // And it is healthy: the next polls are quiet.
    assert!(r.svc.supervise(T0 + 3 * POLL).await.is_empty());
    r.svc
        .instance_op(&req(method::STOP, &r.id, &json!({"instance_id": iid})))
        .await
        .unwrap();
}

#[tokio::test]
async fn a_crash_loop_exhausts_the_budget_and_is_held_failed() {
    require_python!();
    let r = rig(&[], &[], budget());
    let iid = r.place("bot-a").await;
    let mut now = T0;
    let mut failed_at = None;
    for round in 1..=3 {
        r.crash("bot-a", 1).await;
        let mut steps = Vec::new();
        for _ in 0..4 {
            now += 2 * POLL;
            steps.extend(r.svc.supervise(now).await);
            if r.state(&iid).await != LifecycleState::Unhealthy && !steps.is_empty() {
                break;
            }
        }
        if r.state(&iid).await == LifecycleState::Failed {
            assert!(
                steps.iter().any(|s| s.to == LifecycleState::Failed
                    && s.reason.contains("restart budget spent (2 in 600000 ms)")),
                "{}",
                steps_text(&steps)
            );
            failed_at = Some(round);
            break;
        }
        assert_eq!(
            r.state(&iid).await,
            LifecycleState::Running,
            "round {round}: {}",
            steps_text(&steps)
        );
    }
    assert_eq!(failed_at, Some(3), "two restarts, then held");
    // Held for the operator: nothing restarts it, and no process runs.
    let pid = read_num(&r.home("bot-a"), "pid.txt");
    assert!(gone(&r.home("bot-a"), pid).await);
    for k in 1..=3 {
        assert!(r.svc.supervise(now + k * 10 * POLL).await.is_empty());
    }
    assert_eq!(r.state(&iid).await, LifecycleState::Failed);
    let last = read_num(&r.home("bot-a"), "pid.txt");
    assert!(gone(&r.home("bot-a"), last).await);
}

#[tokio::test]
async fn a_leader_whose_socket_stops_answering_is_restarted() {
    require_python!();
    let r = rig(&[], &[], budget());
    let iid = r.place("bot-a").await;
    let first = read_num(&r.home("bot-a"), "pid.txt");
    std::fs::remove_file(r.home("bot-a").parent().unwrap().join("leader.sock")).unwrap();
    assert!(r.svc.supervise(T0 + POLL).await.is_empty());
    let steps = r.svc.supervise(T0 + 2 * POLL).await;
    assert!(
        steps
            .iter()
            .any(|s| s.to == LifecycleState::Unhealthy && s.reason.contains("degraded")),
        "{}",
        steps_text(&steps)
    );
    assert!(
        steps
            .iter()
            .any(|s| s.to == LifecycleState::Running && s.reason.contains("restarted")),
        "{}",
        steps_text(&steps)
    );
    assert_ne!(read_num(&r.home("bot-a"), "pid.txt"), first);
    assert!(
        gone(&r.home("bot-a"), first).await,
        "the hung leader was killed"
    );
    assert_eq!(r.state(&iid).await, LifecycleState::Running);
    r.svc
        .instance_op(&req(method::STOP, &r.id, &json!({"instance_id": iid})))
        .await
        .unwrap();
}

#[tokio::test]
async fn an_operator_stop_is_graceful_and_final() {
    require_python!();
    let r = rig(&[], &[("STUB_TERM_DELAY", "0.5")], budget());
    let iid = r.place("bot-a").await;
    let pid = read_num(&r.home("bot-a"), "pid.txt");
    // The request asks for 100 ms; the leader's own grace (2 s) governs.
    let out = r
        .svc
        .instance_op(&req(
            method::STOP,
            &r.id,
            &json!({"instance_id": iid, "grace_ms": 100}),
        ))
        .await
        .unwrap();
    assert_eq!(out["stopped"], iid);
    assert_eq!(
        std::fs::read_to_string(r.home("bot-a").join("session-journal.txt")).unwrap(),
        "bot-a"
    );
    assert!(gone(&r.home("bot-a"), pid).await);
    assert_eq!(r.state(&iid).await, LifecycleState::Stopped);
    // A stopped leader is never restarted by the supervisor.
    for k in 1..=3 {
        assert!(r.svc.supervise(T0 + k * 2 * POLL).await.is_empty());
    }
    assert_eq!(r.state(&iid).await, LifecycleState::Stopped);
    // The operator can start it again, and unload it once stopped.
    r.svc
        .instance_op(&req(method::START, &r.id, &json!({"instance_id": iid})))
        .await
        .unwrap();
    assert_eq!(r.state(&iid).await, LifecycleState::Running);
    r.svc
        .instance_op(&req(method::STOP, &r.id, &json!({"instance_id": iid})))
        .await
        .unwrap();
    r.svc
        .instance_op(&req(method::UNLOAD, &r.id, &json!({"instance_id": iid})))
        .await
        .unwrap();
}

#[tokio::test]
async fn two_principals_run_side_by_side_with_their_own_homes() {
    require_python!();
    let r = rig(&[], &[], budget());
    let (a, b) = (r.place("bot-a").await, r.place("bot-b").await);
    assert_ne!(a, b);
    assert_ne!(r.home("bot-a"), r.home("bot-b"));
    assert_ne!(
        read_num(&r.home("bot-a"), "pid.txt"),
        read_num(&r.home("bot-b"), "pid.txt")
    );
    // One crashes and is restarted; the other is not touched.
    let b_pid = read_num(&r.home("bot-b"), "pid.txt");
    r.crash("bot-a", 2).await;
    assert!(r.svc.supervise(T0 + POLL).await.is_empty());
    let steps = r.svc.supervise(T0 + 2 * POLL).await;
    assert!(
        steps.iter().all(|s| s.workload == "bot-a"),
        "{}",
        steps_text(&steps)
    );
    assert_eq!(read_num(&r.home("bot-b"), "pid.txt"), b_pid);
    assert!(alive(&r.home("bot-b"), b_pid));
    for iid in [a, b] {
        r.svc
            .instance_op(&req(method::STOP, &r.id, &json!({"instance_id": iid})))
            .await
            .unwrap();
    }
}

fn refused(r: Result<Value, Refusal>, code: RefusalCode) -> String {
    let e = r.expect_err("must be refused");
    assert_eq!(e.code, code, "{e:?}");
    e.reason
}

#[tokio::test]
async fn bad_principals_paths_and_shapes_are_refused_before_anything_runs() {
    let r = rig(&[], &[], budget());
    let ok = r.order("bot-a");
    let with = |f: &dyn Fn(&mut PlaceBody)| {
        let mut o = ok.clone();
        f(&mut o);
        o
    };
    let cases: Vec<(PlaceBody, &str)> = vec![
        (
            with(&|o| o.leader.as_mut().unwrap()["principal"] = json!("Bad Principal")),
            "principal",
        ),
        (
            with(&|o| o.leader.as_mut().unwrap()["principal"] = json!("../x")),
            "principal",
        ),
        (
            with(&|o| o.leader.as_mut().unwrap()["binary"] = json!("tapestry")),
            "absolute",
        ),
        (
            with(&|o| o.leader.as_mut().unwrap()["binary"] = json!("/opt/../bin/sh")),
            "..",
        ),
        (
            with(&|o| o.leader.as_mut().unwrap()["home"] = json!("/x/y")),
            "tapestry-leader body",
        ),
        (
            with(&|o| {
                o.leader.as_mut().unwrap()["home"] = json!("/rt/leaders/leader-other/home");
            }),
            "tapestry-leader body",
        ),
        (
            with(&|o| o.leader.as_mut().unwrap()["args"] = json!(["--relay-on-demand"])),
            "tapestry-leader body",
        ),
        (
            with(&|o| o.leader.as_mut().unwrap()["env_passthrough"] = json!(["TAPESTRY_HOME"])),
            "supervisor",
        ),
        (
            with(&|o| {
                o.leader.as_mut().unwrap()["env_passthrough"] = json!(["TAPESTRY_RELAY_ON_DEMAND"])
            }),
            "supervisor",
        ),
        (
            with(&|o| o.leader.as_mut().unwrap()["env_passthrough"] = json!(["PATH"])),
            "loads",
        ),
        (
            with(&|o| {
                o.leader.as_mut().unwrap()["env_passthrough"] = json!(["DYLD_INSERT_LIBRARIES"])
            }),
            "loads",
        ),
        (
            with(&|o| o.leader.as_mut().unwrap()["grace_secs"] = json!(31)),
            "grace_secs",
        ),
        (with(&|o| o.name = "other".into()), "principal id"),
        (
            with(&|o| o.config.args = vec!["--relay-on-demand".into()]),
            "no arguments",
        ),
        (with(&|o| o.config.mode = RunMode::Once), "listener"),
        (
            with(&|o| o.variant = "aarch64-native".into()),
            "no native adapter",
        ),
        (with(&|o| o.manifest_hash = "a".repeat(64)), "package-less"),
        (with(&|o| o.computer = Some(json!({}))), "package-less"),
    ];
    for (order, want) in cases {
        let e = r
            .svc
            .place(&req(method::PLACE, &r.id, &order), None)
            .await
            .expect_err("refused");
        assert!(e.reason.contains(want), "{order:?}: {e:?} lacks {want:?}");
    }
    assert!(r.svc.instances.lock().await.is_empty());
    assert!(
        !r.tmp.path().join("leaders").exists(),
        "a refused order creates nothing on disk"
    );
}

#[tokio::test]
async fn a_missing_binary_is_refused_naming_the_path() {
    let r = rig(&[], &[], budget());
    let mut o = r.order("bot-a");
    o.leader.as_mut().unwrap()["binary"] = json!("/definitely/not/here/tapestry");
    let why = refused(
        r.svc.place(&req(method::PLACE, &r.id, &o), None).await,
        RefusalCode::Admission,
    );
    assert!(why.contains("/definitely/not/here/tapestry"), "{why}");
    assert!(r.svc.instances.lock().await.is_empty());
}

#[tokio::test]
async fn a_variable_the_operator_did_not_allow_is_refused_by_the_adapter() {
    let r = rig(&[], &[("AWS_SECRET_ACCESS_KEY", "s3cr3t")], budget());
    let mut o = r.order("bot-a");
    o.leader.as_mut().unwrap()["env_passthrough"] = json!(["AWS_SECRET_ACCESS_KEY"]);
    let why = refused(
        r.svc.place(&req(method::PLACE, &r.id, &o), None).await,
        RefusalCode::Admission,
    );
    assert!(
        why.contains("AWS_SECRET_ACCESS_KEY") && why.contains("env_allow"),
        "{why}"
    );
    assert!(r.svc.instances.lock().await.is_empty());
}

#[tokio::test]
async fn a_leader_that_never_answers_is_refused_and_leaves_no_instance() {
    require_python!();
    let r = rig(&[], &[("STUB_NO_LISTEN", "1")], budget());
    let mut o = r.order("bot-a");
    o.leader.as_mut().unwrap()["startup_secs"] = json!(1);
    let e = r
        .svc
        .place(&req(method::PLACE, &r.id, &o), None)
        .await
        .expect_err("refused");
    assert!(e.reason.contains("did not answer"), "{e:?}");
    assert!(r.svc.instances.lock().await.is_empty(), "rolled back");
}

#[tokio::test]
async fn another_principal_is_refused_by_governance() {
    require_python!();
    let r = rig(&[], &[], budget());
    let why = refused(
        r.svc
            .place(&req(method::PLACE, "stranger", &r.order("bot-a")), None)
            .await,
        RefusalCode::Governance,
    );
    assert!(!why.is_empty());
    assert!(r.svc.instances.lock().await.is_empty());
    // A listed owner is admitted.
    let r = rig(&["laptop"], &[], budget());
    r.svc
        .place(&req(method::PLACE, "laptop", &r.order("bot-a")), None)
        .await
        .unwrap();
    r.svc
        .instance_op(&req(
            method::STOP,
            &r.id,
            &json!({"instance_id": "leader-bot-a"}),
        ))
        .await
        .unwrap();
}

#[tokio::test]
async fn a_node_with_no_leader_adapter_refuses_the_order() {
    let r = rig(&[], &[], budget());
    // The same service with no `leader` route.
    let key = SigningKey::from_bytes(&[9; 32]);
    let gate = Arc::new(WorkloadGate::exempt(0.95, false, "test"));
    let svc = WorkloadHostService::new(key, exchange(&r.id, &r.chain), anchors(), gate);
    let why = refused(
        svc.place(&req(method::PLACE, &r.id, &r.order("bot-a")), None)
            .await,
        RefusalCode::Admission,
    );
    assert!(why.contains("no leader adapter"), "{why}");
}

/// A permit written for something else: every kind, every `workload.*` action, no
/// principals, so it matches any requester.
fn broad_permit() -> WorkloadPermitRule {
    let mut rule = WorkloadPermitRule::new("BROAD", ["workload.*"], ["*"]);
    rule.max_network = NetworkPolicy::Egress;
    rule.max_resource_cost = 1.0;
    rule.min_package_trust = crate::workload_governance::PackageTrust::OperatorAttested;
    rule.min_node_tier = NodeTrustTier::Discovered;
    rule
}

#[tokio::test]
async fn a_broad_permit_does_not_admit_a_leader_for_a_stranger() {
    // The node's own gate would admit "stranger" through the broad permit; the
    // leader path asks for a permit that names the kind and the requester.
    let r = rig_with(&[], &[], budget(), vec![broad_permit()]);
    let why = refused(
        r.svc
            .place(&req(method::PLACE, "stranger", &r.order("bot-a")), None)
            .await,
        RefusalCode::Governance,
    );
    assert!(
        why.contains("no permit rule names tapestry-leader"),
        "{why}"
    );
    assert!(r.svc.instances.lock().await.is_empty());
}

#[tokio::test]
async fn a_permit_naming_the_kind_and_the_controller_admits_it() {
    require_python!();
    let mut named = broad_permit();
    named.id = "REMOTE-LEADER".into();
    named.kinds = vec!["tapestry-leader".into()];
    named.principals = vec!["laptop".into()];
    let r = rig_with(&[], &[], budget(), vec![named]);
    let place = |who: &str| {
        let r = &r;
        let order = r.order("bot-a");
        let who = who.to_string();
        async move { r.svc.place(&req(method::PLACE, &who, &order), None).await }
    };
    // A controller the permit does not name is refused before the gate is asked.
    let why = refused(place("stranger").await, RefusalCode::Governance);
    assert!(why.contains("no permit rule names"), "{why}");
    assert!(r.svc.instances.lock().await.is_empty());
    // The one it names is admitted.
    place("laptop").await.unwrap();
    r.svc
        .instance_op(&req(
            method::STOP,
            &r.id,
            &json!({"instance_id": "leader-bot-a"}),
        ))
        .await
        .unwrap();
}
