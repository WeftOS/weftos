//! The `leader` adapter's refusals from the 2026-12-11 review: a socket something
//! else holds, `run_as`, homes, forwarded variables, a binary others can replace,
//! planted symlinks, and the adapter after a shutdown. Most need no running leader;
//! the ones that start the stub skip when `python3` is absent.

use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::host_contract::HostContract;
use super::leader::LeaderRuntime;
use super::leader_config::LeaderConfig;
use super::leader_stub::{STUB_ENV, config, read_num, require_python, workload, write_stub};
use super::types::{
    InstanceHandle, InstanceState, RunMode, RuntimeError, WorkloadConfig, WorkloadRuntime,
};

const GRACE: Duration = Duration::from_secs(5);
const STARTUP: Duration = Duration::from_secs(10);

struct Rig {
    tmp: tempfile::TempDir,
    stub: PathBuf,
}

impl Rig {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let stub = write_stub(tmp.path());
        Self { tmp, stub }
    }

    fn root(&self) -> PathBuf {
        self.tmp.path().join("leaders")
    }

    fn rt(&self) -> LeaderRuntime {
        LeaderRuntime::new(config(self.root(), &self.stub, &[]))
    }

    fn dir(&self, principal: &str) -> PathBuf {
        self.root().join(format!("leader-{principal}"))
    }

    async fn load(&self, rt: &LeaderRuntime, principal: &str) -> InstanceHandle {
        let w = workload(&self.stub, principal, GRACE, STARTUP);
        rt.load(&w, &cfg()).await.unwrap()
    }
}

fn cfg() -> WorkloadConfig {
    WorkloadConfig {
        mode: RunMode::Listener,
        args: Vec::new(),
        host: HostContract::new("127.0.0.1:15006".parse().unwrap()),
        node_id: "node-a".into(),
    }
}

fn refusal(e: &RuntimeError) -> &str {
    match e {
        RuntimeError::AdmissionRefused(m)
        | RuntimeError::Backend(m)
        | RuntimeError::InvalidState(m) => m,
        other => panic!("not a refusal: {other:?}"),
    }
}

fn mode(p: &Path, m: u32) {
    std::fs::set_permissions(p, std::fs::Permissions::from_mode(m)).unwrap();
}

#[tokio::test]
async fn a_start_refuses_when_something_already_answers_on_the_socket() {
    let r = Rig::new();
    let rt = r.rt();
    let h = r.load(&rt, "bot-a").await;
    // A leader that outlived its daemon: it still listens on the socket path.
    let orphan = UnixListener::bind(r.dir("bot-a").join("leader.sock")).unwrap();
    let e = rt.start(&h).await.unwrap_err();
    let why = refusal(&e);
    assert!(
        why.contains("already answers") && why.contains("leader.sock"),
        "{why}"
    );
    assert!(why.contains("nothing was started"), "{why}");
    // Nothing of ours was started and the listener was left alone.
    assert_eq!(rt.status(&h).await.state, InstanceState::Loaded);
    assert!(std::os::unix::net::UnixStream::connect(r.dir("bot-a").join("leader.sock")).is_ok());
    drop(orphan);
}

#[tokio::test]
async fn a_start_refuses_a_socket_path_that_is_not_a_socket() {
    let r = Rig::new();
    let rt = r.rt();
    let h = r.load(&rt, "bot-a").await;
    std::fs::write(r.dir("bot-a").join("leader.sock"), "not a socket").unwrap();
    let e = rt.start(&h).await.unwrap_err();
    assert!(refusal(&e).contains("not a socket"), "{e:?}");
}

#[tokio::test]
async fn a_dead_leaders_socket_file_is_removed_and_the_new_leader_serves() {
    require_python!();
    let r = Rig::new();
    let rt = r.rt();
    let h = r.load(&rt, "bot-a").await;
    let sock = r.dir("bot-a").join("leader.sock");
    // What a SIGKILLed leader leaves: the file, with nobody listening.
    drop(UnixListener::bind(&sock).unwrap());
    assert!(sock.exists());
    rt.start(&h).await.unwrap();
    let st = rt.status(&h).await;
    assert_eq!(st.state, InstanceState::Running, "{st:?}");
    // The listener is the leader we started, not a leftover.
    assert!(read_num(&r.dir("bot-a").join("home"), "pid.txt") > 0);
    rt.stop(&h, GRACE).await.unwrap();
}

#[tokio::test]
async fn run_as_is_refused_until_the_adapter_hands_its_directories_over() {
    let r = Rig::new();
    let rt = LeaderRuntime::new(config(r.root(), &r.stub, &[]).with_run_as(65534, 65534));
    let w = workload(&r.stub, "bot-a", GRACE, STARTUP);
    for e in [
        rt.admit(&w).await.unwrap_err(),
        rt.load(&w, &cfg()).await.unwrap_err(),
    ] {
        assert!(refusal(&e).contains("run_as"), "{e:?}");
    }
    assert!(!r.dir("bot-a").exists(), "nothing was created");
}

#[tokio::test]
async fn a_principal_cannot_take_over_an_unloaded_principals_home() {
    let r = Rig::new();
    let x_home = r.dir("bot-x").join("home");
    let rt = LeaderRuntime::new(config(r.root(), &r.stub, &[]).with_home("bot-y", x_home.clone()));
    let x = r.load(&rt, "bot-x").await;
    std::fs::write(x_home.join("session-journal.txt"), "x's sessions").unwrap();
    rt.unload(x).await.unwrap();
    assert!(
        x_home.join("session-journal.txt").exists(),
        "unload keeps the home"
    );
    let e = rt
        .load(&workload(&r.stub, "bot-y", GRACE, STARTUP), &cfg())
        .await
        .unwrap_err();
    assert!(refusal(&e).contains("lies under"), "{e:?}");
}

#[tokio::test]
async fn a_home_may_not_be_the_runtime_dir_or_above_it_or_inside_the_leaders_dir() {
    let r = Rig::new();
    let runtime = r.tmp.path().to_path_buf();
    let above = runtime.parent().unwrap().to_path_buf();
    for (bad, want) in [
        (runtime.clone(), "runtime directory"),
        (above, "runtime directory"),
        (r.root(), "lies under"),
        (r.dir("bot-z").join("home"), "lies under"),
        (r.dir("bot-a"), "lies under"),
    ] {
        let rt = LeaderRuntime::new(config(r.root(), &r.stub, &[]).with_home("bot-a", bad.clone()));
        let e = rt
            .load(&workload(&r.stub, "bot-a", GRACE, STARTUP), &cfg())
            .await
            .unwrap_err();
        assert!(refusal(&e).contains(want), "{bad:?}: {e:?}");
    }
}

#[tokio::test]
async fn an_operator_home_outside_the_runtime_dir_is_used_and_is_private() {
    let r = Rig::new();
    let home = r.tmp.path().join("external").join("a-home");
    let rt = LeaderRuntime::new(config(r.root(), &r.stub, &[]).with_home("bot-a", home.clone()));
    r.load(&rt, "bot-a").await;
    assert!(home.is_dir());
    let m = std::fs::metadata(&home).unwrap();
    assert_eq!(
        m.permissions().mode() & 0o077,
        0,
        "private: {:o}",
        m.permissions().mode()
    );
}

#[tokio::test]
async fn a_body_may_forward_only_variables_the_operator_allowed() {
    let r = Rig::new();
    let rt = LeaderRuntime::new(
        LeaderConfig::new(r.root(), [r.stub.clone()]).with_env_allow(["PATH".to_string()]),
    );
    let w = workload(&r.stub, "bot-a", GRACE, STARTUP);
    for e in [
        rt.admit(&w).await.unwrap_err(),
        rt.load(&w, &cfg()).await.unwrap_err(),
    ] {
        let why = refusal(&e);
        assert!(
            why.contains("STUB_TERM_DELAY") && why.contains("env_allow"),
            "{why}"
        );
    }
    // Nothing allowed: even PATH is refused.
    let rt = LeaderRuntime::new(LeaderConfig::new(r.root(), [r.stub.clone()]));
    assert!(refusal(&rt.admit(&w).await.unwrap_err()).contains("PATH"));
    // Everything the body names is allowed: admitted.
    LeaderRuntime::new(
        LeaderConfig::new(r.root(), [r.stub.clone()]).with_env_allow(STUB_ENV.map(String::from)),
    )
    .admit(&w)
    .await
    .unwrap();
}

#[tokio::test]
async fn a_daemon_secret_the_operator_did_not_allow_never_reaches_the_leader() {
    require_python!();
    let r = Rig::new();
    let rt = LeaderRuntime::new(config(
        r.root(),
        &r.stub,
        &[("DAEMON_SECRET", "hunter2"), ("STUB_TERM_DELAY", "0")],
    ));
    let h = r.load(&rt, "bot-a").await;
    rt.start(&h).await.unwrap();
    let env = std::fs::read_to_string(r.dir("bot-a").join("home").join("env.txt")).unwrap();
    assert!(!env.contains("DAEMON_SECRET"), "{env}");
    assert!(env.lines().any(|n| n == "STUB_TERM_DELAY"), "{env}");
    rt.stop(&h, GRACE).await.unwrap();
}

#[tokio::test]
async fn a_binary_another_user_could_replace_is_refused() {
    let r = Rig::new();
    let rt = r.rt();
    let w = workload(&r.stub, "bot-a", GRACE, STARTUP);
    rt.admit(&w).await.unwrap();
    // The file itself is writable by everyone.
    mode(&r.stub, 0o777);
    for e in [
        rt.admit(&w).await.unwrap_err(),
        rt.load(&w, &cfg()).await.unwrap_err(),
    ] {
        assert!(refusal(&e).contains("writable"), "{e:?}");
    }
    // The file is fine; the directory it sits in is group-writable.
    mode(&r.stub, 0o755);
    mode(r.tmp.path(), 0o775);
    let e = rt.admit(&w).await.unwrap_err();
    assert!(refusal(&e).contains("writable"), "{e:?}");
    mode(r.tmp.path(), 0o700);
    rt.admit(&w).await.unwrap();
}

#[tokio::test]
async fn a_planted_symlink_in_place_of_an_instance_dir_is_refused() {
    let r = Rig::new();
    let rt = r.rt();
    std::fs::create_dir_all(r.root()).unwrap();
    let elsewhere = r.tmp.path().join("elsewhere");
    std::fs::create_dir(&elsewhere).unwrap();
    std::os::unix::fs::symlink(&elsewhere, r.dir("bot-a")).unwrap();
    let e = rt
        .load(&workload(&r.stub, "bot-a", GRACE, STARTUP), &cfg())
        .await
        .unwrap_err();
    assert!(refusal(&e).contains("not a directory"), "{e:?}");
    assert_eq!(
        std::fs::read_dir(&elsewhere).unwrap().count(),
        0,
        "nothing written through it"
    );
}

#[tokio::test]
async fn a_planted_client_env_symlink_is_not_followed() {
    let r = Rig::new();
    let rt = r.rt();
    let victim = r.tmp.path().join("victim");
    std::fs::write(&victim, "keep").unwrap();
    std::fs::create_dir_all(r.dir("bot-a")).unwrap();
    std::os::unix::fs::symlink(&victim, r.dir("bot-a").join("client.env")).unwrap();
    r.load(&rt, "bot-a").await;
    assert_eq!(std::fs::read_to_string(&victim).unwrap(), "keep");
    let written = std::fs::read_to_string(r.dir("bot-a").join("client.env")).unwrap();
    assert!(written.contains("TAPESTRY_LEADER_NO_SPAWN=1"), "{written}");
}

#[tokio::test]
async fn after_a_shutdown_nothing_loads_or_starts() {
    let r = Rig::new();
    let rt = r.rt();
    let h = r.load(&rt, "bot-a").await;
    rt.shutdown().await;
    // The host's health restart must not bring a leader back while the daemon exits.
    let e = rt.start(&h).await.unwrap_err();
    assert!(refusal(&e).contains("shut down"), "{e:?}");
    let e = rt
        .load(&workload(&r.stub, "bot-b", GRACE, STARTUP), &cfg())
        .await
        .unwrap_err();
    assert!(refusal(&e).contains("shut down"), "{e:?}");
}
