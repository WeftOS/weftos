//! The `leader` adapter adopting, refusing and stopping a real orphan process.
//!
//! An "orphan" here is the stub leader started by the test the way the previous
//! daemon would have (own process group, the adapter's environment and argv) and
//! left running, with the adapter under test starting fresh. Adoption reads
//! `/proc`, so these tests skip where there is none.

use std::os::unix::fs::MetadataExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use super::host_contract::HostContract;
use super::leader::{LEADER_ARGS, LeaderRuntime};
use super::leader_adopt::read_proc;
use super::leader_config::LeaderConfig;
use super::leader_stub::{
    STUB_ENV, alive, gone, lookup, read_num, require_python, until, workload, write_stub,
};
use super::types::{
    InstanceHandle, InstanceState, RunMode, RuntimeError, WorkloadConfig, WorkloadRuntime,
};

const GRACE: Duration = Duration::from_secs(5);
const STARTUP: Duration = Duration::from_secs(10);

macro_rules! require_proc {
    () => {
        if !std::path::Path::new("/proc/self/stat").exists() {
            eprintln!("skipped: adoption reads /proc, which this platform lacks");
            return;
        }
    };
}

// ---- the adapter with a real orphan -------------------------------------------

/// The real path of `python3` on `PATH`: the stub runs in it, so it is the
/// executable the kernel reports for the orphan.
fn python3() -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|d| d.join("python3"))
        .find_map(|p| std::fs::canonicalize(p).ok())
}

struct Rig {
    tmp: tempfile::TempDir,
    python: PathBuf,
    stub: PathBuf,
}

impl Rig {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let stub = write_stub(tmp.path());
        Self {
            python: python3().expect("python3"),
            stub,
            tmp,
        }
    }

    fn root(&self) -> PathBuf {
        self.tmp.path().join("leaders")
    }

    /// An adapter allowed to run `python3`, which is what an orphan's executable is.
    fn runtime(&self) -> LeaderRuntime {
        LeaderRuntime::new(self.config(&self.python))
    }

    fn config(&self, allowed: &Path) -> LeaderConfig {
        LeaderConfig::new(self.root(), [allowed.to_path_buf()])
            .with_env_lookup(lookup(&[]))
            .with_env_allow(STUB_ENV.map(String::from))
    }

    fn dir(&self, principal: &str) -> PathBuf {
        self.root().join(format!("leader-{principal}"))
    }

    async fn load(&self, rt: &LeaderRuntime, binary: &Path, principal: &str) -> InstanceHandle {
        let w = workload(binary, principal, GRACE, STARTUP);
        let cfg = load_cfg();
        rt.load(&w, &cfg).await.unwrap()
    }

    /// Start the stub the way a previous daemon would have, and wait until it
    /// listens. Call after `load`, which creates the directories.
    async fn orphan(&self, principal: &str, how: impl FnOnce(&mut Command)) -> Orphan {
        let dir = self.dir(principal);
        let home = std::fs::canonicalize(dir.join("home")).unwrap();
        let mut cmd = Command::new(&self.python);
        cmd.arg(&self.stub)
            .args(LEADER_ARGS)
            .env_clear()
            .env("TAPESTRY_HOME", &home)
            .env("TAPESTRY_LEADER_SOCKET", dir.join("leader.sock"))
            .env("TAPESTRY_PRINCIPAL", principal)
            .current_dir(&dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0);
        how(&mut cmd);
        let child = cmd.spawn().unwrap();
        assert!(until(Duration::from_secs(15), || home.join("listening").exists()).await);
        Orphan { child, home }
    }
}

struct Orphan {
    child: Child,
    home: PathBuf,
}

impl Orphan {
    fn pid(&self) -> i32 {
        i32::try_from(self.child.id()).unwrap()
    }

    fn journal(&self) -> bool {
        self.home.join("session-journal.txt").exists()
    }

    /// Collect the exited orphan (the test is its parent), so it is not left a zombie.
    fn reap(&mut self) {
        let _ = self.child.wait();
    }
}

impl Drop for Orphan {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn load_cfg() -> WorkloadConfig {
    WorkloadConfig {
        mode: RunMode::Listener,
        args: Vec::new(),
        host: HostContract::new("127.0.0.1:15006".parse().unwrap()),
        node_id: "node-a".into(),
    }
}

fn why(e: &RuntimeError) -> String {
    format!("{e}")
}

#[tokio::test]
async fn a_verified_orphan_is_adopted_not_started_beside() {
    require_python!();
    require_proc!();
    let r = Rig::new();
    let rt = r.runtime();
    let h = r.load(&rt, &r.python, "bot-a").await;
    let mut o = r.orphan("bot-a", |_| {}).await;
    rt.start(&h).await.unwrap();
    let st = rt.status(&h).await;
    assert_eq!(st.state, InstanceState::Running, "{st:?}");
    let detail = st.detail.unwrap();
    assert!(
        detail.contains(&format!("pid {} (adopted)", o.pid())),
        "{detail}"
    );
    // No second leader: the one that wrote its pid is the orphan.
    assert_eq!(read_num(&o.home, "pid.txt"), o.pid());
    assert!(alive(&o.home, o.pid()));
    // Starting an adopted leader again is the usual "already running".
    assert!(why(&rt.start(&h).await.unwrap_err()).contains("already running"));
    rt.stop(&h, GRACE).await.unwrap();
    o.reap();
}

#[tokio::test]
async fn stopping_an_adopted_leader_is_graceful_and_final() {
    require_python!();
    require_proc!();
    let r = Rig::new();
    let rt = r.runtime();
    let h = r.load(&rt, &r.python, "bot-a").await;
    let mut o = r.orphan("bot-a", |_| {}).await;
    rt.start(&h).await.unwrap();
    let ev = rt.stop(&h, GRACE).await.unwrap();
    assert_eq!(ev.instance_id, "leader-bot-a");
    o.reap();
    assert!(gone(&o.home, o.pid()).await);
    assert!(
        o.journal(),
        "SIGTERM let the leader write its journal entry"
    );
    let st = rt.status(&h).await;
    assert_eq!(st.state, InstanceState::Exited, "{st:?}");
    // Stopping what is stopped changes nothing.
    rt.stop(&h, GRACE).await.unwrap();
}

#[tokio::test]
async fn an_adopted_leader_that_ignores_sigterm_is_killed_after_the_grace() {
    require_python!();
    require_proc!();
    let r = Rig::new();
    let rt = r.runtime();
    let w = workload(&r.python, "bot-a", Duration::from_secs(1), STARTUP);
    let cfg = load_cfg();
    let h = rt.load(&w, &cfg).await.unwrap();
    let mut o = r
        .orphan("bot-a", |c| {
            c.env("STUB_IGNORE_TERM", "1");
        })
        .await;
    rt.start(&h).await.unwrap();
    rt.stop(&h, Duration::ZERO).await.unwrap();
    o.reap();
    assert!(gone(&o.home, o.pid()).await, "SIGKILL ended it");
    assert!(!o.journal(), "it never took the graceful path");
}

#[tokio::test]
async fn the_daemons_exit_stops_an_adopted_leader_gracefully() {
    require_python!();
    require_proc!();
    let r = Rig::new();
    let rt = r.runtime();
    let h = r.load(&rt, &r.python, "bot-a").await;
    let mut o = r.orphan("bot-a", |_| {}).await;
    rt.start(&h).await.unwrap();
    rt.shutdown().await;
    o.reap();
    assert!(gone(&o.home, o.pid()).await);
    assert!(o.journal());
    assert!(why(&rt.start(&h).await.unwrap_err()).contains("shut down"));
}

#[tokio::test]
async fn an_adopted_leader_that_dies_is_reported_exited() {
    require_python!();
    require_proc!();
    let r = Rig::new();
    let rt = r.runtime();
    let h = r.load(&rt, &r.python, "bot-a").await;
    let mut o = r.orphan("bot-a", |_| {}).await;
    rt.start(&h).await.unwrap();
    o.child.kill().unwrap();
    o.reap();
    let st = rt.status(&h).await;
    assert_eq!(st.state, InstanceState::Exited, "{st:?}");
    // The host's restart can unload it: nothing is held any more.
    rt.unload(h).await.unwrap();
}

/// Run a refusal case: the orphan is built by `how`, the start must fail with
/// `needle` in its reason and say it was not adopted, and the orphan must be
/// untouched (still alive, no journal entry, so never signalled).
async fn refused(
    rt: &LeaderRuntime,
    r: &Rig,
    binary: &Path,
    how: impl FnOnce(&mut Command),
    needle: &str,
) {
    let h = r.load(rt, binary, "bot-a").await;
    let o = r.orphan("bot-a", how).await;
    let e = rt.start(&h).await.unwrap_err();
    let msg = why(&e);
    assert!(
        msg.contains("already answers") && msg.contains("not adopted") && msg.contains(needle),
        "{msg}"
    );
    assert!(msg.contains("nothing was started"), "{msg}");
    assert_eq!(rt.status(&h).await.state, InstanceState::Loaded);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        alive(&o.home, o.pid()),
        "the refused process was left running"
    );
    assert!(!o.journal(), "and was never sent SIGTERM");
}

#[tokio::test]
async fn a_process_with_another_principal_is_refused_and_left_alone() {
    require_python!();
    require_proc!();
    let r = Rig::new();
    let rt = r.runtime();
    refused(
        &rt,
        &r,
        &r.python,
        |c| {
            c.env("TAPESTRY_PRINCIPAL", "someone-else");
        },
        "TAPESTRY_PRINCIPAL",
    )
    .await;
}

#[tokio::test]
async fn a_process_that_is_not_the_configured_allowlisted_binary_is_refused() {
    require_python!();
    require_proc!();
    let r = Rig::new();
    // The instance runs the stub script and only that is allowed; the orphan
    // executes python3, which is on no allowlist.
    let rt = LeaderRuntime::new(r.config(&r.stub));
    refused(&rt, &r, &r.stub, |_| {}, "allowlisted binary").await;
}

#[tokio::test]
async fn a_process_in_somebody_elses_process_group_is_refused_and_the_group_not_signalled() {
    require_python!();
    require_proc!();
    let r = Rig::new();
    let rt = r.runtime();
    // Joined to the test's own group: a group signal would reach the test run.
    let mine = read_proc(i32::try_from(std::process::id()).unwrap())
        .unwrap()
        .pgid;
    refused(
        &rt,
        &r,
        &r.python,
        |c| {
            c.process_group(mine);
        },
        "process group",
    )
    .await;
}

#[tokio::test]
async fn a_client_spawned_relay_leader_is_refused() {
    require_python!();
    require_proc!();
    let r = Rig::new();
    let rt = r.runtime();
    refused(
        &rt,
        &r,
        &r.python,
        |c| {
            c.arg("--relay-on-demand");
        },
        "command line",
    )
    .await;
}

#[tokio::test]
async fn a_process_owned_by_another_user_than_the_daemons_is_refused() {
    require_python!();
    require_proc!();
    let r = Rig::new();
    let me = std::fs::metadata("/proc/self").unwrap().uid();
    if me == 0 {
        eprintln!("skipped: running as root, so no other uid can be expected");
        return;
    }
    // The daemon is said to be root, so the orphan (ours) is the wrong user. The
    // binary must still pass the ownership check, which root's own files do.
    let rt = LeaderRuntime::new(r.config(&r.python).with_daemon_uid(0));
    let w = workload(&r.python, "bot-a", GRACE, STARTUP);
    let cfg = load_cfg();
    if let Err(e) = rt.load(&w, &cfg).await {
        eprintln!("skipped: python3 is not root-owned here ({e})");
        return;
    }
    let h = InstanceHandle {
        runtime: "leader".into(),
        instance_id: "leader-bot-a".into(),
        workload_id: "bot-a".into(),
        store_installed: false,
    };
    let o = r.orphan("bot-a", |_| {}).await;
    let msg = why(&rt.start(&h).await.unwrap_err());
    assert!(
        msg.contains("not adopted") && msg.contains("expected uid 0"),
        "{msg}"
    );
    assert!(alive(&o.home, o.pid()));
    assert!(!o.journal());
}
