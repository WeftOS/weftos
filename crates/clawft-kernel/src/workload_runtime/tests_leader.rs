//! The `leader` adapter against a stub leader process (see `leader_stub`): fixed
//! argv, per-principal homes and sockets, the startup wait, health, graceful and
//! forced stop, and the refusals. Everything runs real processes; none of it
//! needs a Tapestry build.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use super::host_contract::HostContract;
use super::leader::{LEADER_ARGS, LeaderRuntime};
use super::leader_config::LeaderConfig;
use super::leader_stub::{
    STUB_ENV, alive, config, gone, read_num, require_python, until, workload, write_stub,
};
use super::types::{
    InstanceHandle, InstanceState, RunMode, RuntimeError, WorkloadConfig, WorkloadRuntime,
};

const GRACE: Duration = Duration::from_secs(5);
const STARTUP: Duration = Duration::from_secs(10);

struct Rig {
    tmp: tempfile::TempDir,
    stub: PathBuf,
    rt: LeaderRuntime,
}

fn rig_with(vars: &[(&str, &str)]) -> Rig {
    let tmp = tempfile::tempdir().unwrap();
    let stub = write_stub(tmp.path());
    let cfg = config(tmp.path().join("leaders"), &stub, vars);
    Rig {
        stub,
        rt: LeaderRuntime::new(cfg),
        tmp,
    }
}

fn rig() -> Rig {
    rig_with(&[])
}

fn cfg() -> WorkloadConfig {
    WorkloadConfig {
        mode: RunMode::Listener,
        args: Vec::new(),
        host: HostContract::new("127.0.0.1:15006".parse().unwrap()),
        node_id: "node-a".into(),
    }
}

impl Rig {
    fn home(&self, principal: &str) -> PathBuf {
        self.tmp
            .path()
            .join("leaders")
            .join(format!("leader-{principal}"))
            .join("home")
    }

    async fn load(&self, principal: &str, grace: Duration, startup: Duration) -> InstanceHandle {
        let w = workload(&self.stub, principal, grace, startup);
        self.rt.load(&w, &cfg()).await.unwrap()
    }

    async fn up(&self, principal: &str) -> InstanceHandle {
        let h = self.load(principal, GRACE, STARTUP).await;
        self.rt.start(&h).await.unwrap();
        h
    }
}

fn read(p: &Path) -> String {
    std::fs::read_to_string(p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
}

#[tokio::test]
async fn a_leader_starts_with_the_fixed_argv_its_own_home_and_a_cleared_environment() {
    require_python!();
    let r = rig_with(&[("STUB_TERM_DELAY", "0")]);
    let h = r.up("bot-a").await;
    let home = r.home("bot-a");
    assert_eq!(read(&home.join("argv.txt")), LEADER_ARGS.join(" "));
    assert!(!read(&home.join("argv.txt")).contains("relay-on-demand"));
    let env = read(&home.join("env.txt"));
    let names: Vec<&str> = env.lines().collect();
    for want in [
        "TAPESTRY_HOME",
        "TAPESTRY_LEADER_SOCKET",
        "TAPESTRY_PRINCIPAL",
        "PATH",
        "STUB_TERM_DELAY",
    ] {
        assert!(names.contains(&want), "{want} missing from {names:?}");
    }
    // Nothing else of the daemon's environment: not HOME, not the cargo test variables.
    assert!(
        !names.contains(&"HOME") && !names.iter().any(|n| n.starts_with("CARGO")),
        "{names:?}"
    );
    assert!(
        !names.contains(&"TAPESTRY_LEADER_NO_SPAWN"),
        "that switch is for clients, not the leader"
    );
    let st = r.rt.status(&h).await;
    assert_eq!(st.state, InstanceState::Running, "{st:?}");
    assert!(st.detail.unwrap().contains("leader.sock"));
    r.rt.stop(&h, GRACE).await.unwrap();
}

#[tokio::test]
async fn clients_are_given_the_socket_and_the_no_spawn_switch() {
    require_python!();
    let r = rig();
    let h = r.up("bot-a").await;
    let home = r.home("bot-a");
    let sock = home.parent().unwrap().join("leader.sock");
    assert!(sock.exists(), "the socket lives in the instance directory");
    assert_eq!(
        r.rt.client_env(&h).await.unwrap(),
        [
            (
                "TAPESTRY_LEADER_SOCKET".to_string(),
                sock.to_string_lossy().into_owned()
            ),
            ("TAPESTRY_LEADER_NO_SPAWN".to_string(), "1".to_string()),
        ]
    );
    let file = read(&home.parent().unwrap().join("client.env"));
    assert!(
        file.contains("TAPESTRY_LEADER_NO_SPAWN=1\n")
            && file.contains(&format!("TAPESTRY_LEADER_SOCKET={}\n", sock.display())),
        "{file}"
    );
    r.rt.stop(&h, GRACE).await.unwrap();
}

#[tokio::test]
async fn two_principals_get_separate_homes_and_sockets() {
    require_python!();
    let r = rig();
    let (a, b) = (r.up("bot-a").await, r.up("bot-b").await);
    let (ha, hb) = (r.home("bot-a"), r.home("bot-b"));
    assert_ne!(ha, hb);
    assert_eq!(
        read(&ha.join("env.txt"))
            .lines()
            .filter(|l| *l == "TAPESTRY_PRINCIPAL")
            .count(),
        1
    );
    assert_ne!(read_num(&ha, "pid.txt"), read_num(&hb, "pid.txt"));
    // Each socket answers and each leader keeps its own files.
    assert!(
        ha.parent().unwrap().join("leader.sock").exists()
            && hb.parent().unwrap().join("leader.sock").exists()
    );
    assert_eq!(r.rt.status(&a).await.state, InstanceState::Running);
    assert_eq!(r.rt.status(&b).await.state, InstanceState::Running);
    // Stopping one leaves the other serving, and each writes only its own journal entry.
    r.rt.stop(&a, GRACE).await.unwrap();
    assert_eq!(read(&ha.join("session-journal.txt")), "bot-a");
    assert!(!hb.join("session-journal.txt").exists());
    assert_eq!(r.rt.status(&b).await.state, InstanceState::Running);
    r.rt.stop(&b, GRACE).await.unwrap();
    assert_eq!(read(&hb.join("session-journal.txt")), "bot-b");
}

#[tokio::test]
async fn a_second_instance_of_one_principal_and_overlapping_homes_are_refused() {
    let r = rig();
    let _a = r.load("bot-a", GRACE, STARTUP).await;
    let again =
        r.rt.load(&workload(&r.stub, "bot-a", GRACE, STARTUP), &cfg())
            .await
            .unwrap_err();
    assert!(matches!(again, RuntimeError::InvalidState(_)), "{again:?}");
    // Operator homes outside the leaders directory: one may not be, or sit in,
    // another's.
    let ext = r.tmp.path().join("ext");
    for (a, b) in [
        (ext.join("h"), ext.join("h")),
        (ext.join("h"), ext.join("h").join("sub")),
        (ext.join("h").join("sub"), ext.join("h")),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let stub = write_stub(tmp.path());
        let rt = LeaderRuntime::new(
            config(tmp.path().join("leaders"), &stub, &[])
                .with_home("bot-a", a.clone())
                .with_home("bot-b", b.clone()),
        );
        rt.load(&workload(&stub, "bot-a", GRACE, STARTUP), &cfg())
            .await
            .unwrap();
        let e = rt
            .load(&workload(&stub, "bot-b", GRACE, STARTUP), &cfg())
            .await
            .unwrap_err();
        assert!(
            matches!(e, RuntimeError::AdmissionRefused(ref m) if m.contains("overlaps")),
            "{a:?} / {b:?}: {e:?}"
        );
    }
}

#[tokio::test]
async fn a_missing_or_unrunnable_binary_is_refused_with_its_path() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("a-directory");
    std::fs::create_dir(&dir).unwrap();
    let plain = tmp.path().join("not-executable");
    std::fs::write(&plain, "#!/bin/sh\n").unwrap();
    // All three are on the allowlist, so only the file checks can refuse them.
    let rt = LeaderRuntime::new(
        LeaderConfig::new(tmp.path().join("leaders"), [dir.clone(), plain.clone()])
            .with_env_allow(STUB_ENV.map(String::from)),
    );
    for (bin, want) in [
        (tmp.path().join("absent"), "absent"),
        (dir, "not a regular file"),
        (plain, "not executable"),
    ] {
        let w = workload(&bin, "bot-a", GRACE, STARTUP);
        for e in [
            rt.admit(&w).await.unwrap_err(),
            rt.load(&w, &cfg()).await.unwrap_err(),
        ] {
            assert!(
                matches!(&e, RuntimeError::AdmissionRefused(m) if m.contains(want)),
                "{bin:?}: {e:?}"
            );
        }
    }
}

#[tokio::test]
async fn a_binary_off_the_allowlist_is_refused_even_when_it_would_run() {
    let r = rig();
    let other = r.tmp.path().join("other-leader");
    std::fs::copy(&r.stub, &other).unwrap();
    let w = workload(&other, "bot-a", GRACE, STARTUP);
    for e in [
        r.rt.admit(&w).await.unwrap_err(),
        r.rt.load(&w, &cfg()).await.unwrap_err(),
    ] {
        assert!(
            matches!(&e, RuntimeError::AdmissionRefused(m) if m.contains("allowlist")),
            "{e:?}"
        );
    }
    // A symlink to the listed binary resolves to it and is accepted.
    let link = r.tmp.path().join("link-to-leader");
    std::os::unix::fs::symlink(&r.stub, &link).unwrap();
    let ok = workload(&link, "bot-b", GRACE, STARTUP);
    r.rt.admit(&ok).await.unwrap();
}

#[tokio::test]
async fn a_socket_path_too_long_for_the_os_is_refused() {
    let tmp = tempfile::tempdir().unwrap();
    let stub = write_stub(tmp.path());
    let deep = tmp.path().join("d".repeat(100));
    let rt = LeaderRuntime::new(config(deep, &stub, &[]));
    let e = rt
        .load(&workload(&stub, "bot-a", GRACE, STARTUP), &cfg())
        .await
        .unwrap_err();
    assert!(
        matches!(&e, RuntimeError::AdmissionRefused(m) if m.contains("socket path")),
        "{e:?}"
    );
}

#[tokio::test]
async fn another_kinds_workload_is_refused() {
    let r = rig();
    let w = super::types::VerifiedWorkload {
        kind: "computer".into(),
        id: "x".into(),
        version: "1".into(),
        source: super::types::WorkloadSource::StorePin {
            registry: "r".into(),
            sha256: None,
        },
    };
    assert!(matches!(
        r.rt.admit(&w).await,
        Err(RuntimeError::AdmissionRefused(_))
    ));
}

#[tokio::test]
async fn a_leader_that_never_answers_fails_the_start_and_is_killed() {
    require_python!();
    // The startup wait also has to cover the stub's own start-up, which takes
    // seconds on a loaded machine. A stub stopped before it wrote its pid and
    // beat proves nothing about the kill, so that attempt is repeated with a
    // longer wait. Every attempt must still fail the start in bounded time.
    for wait in [600, 3_000, 15_000, 60_000].map(Duration::from_millis) {
        let r = rig_with(&[("STUB_NO_LISTEN", "1")]);
        let h = r.load("bot-a", GRACE, wait).await;
        let t = Instant::now();
        let e = r.rt.start(&h).await.unwrap_err();
        assert!(
            matches!(&e, RuntimeError::Backend(m) if m.contains("did not answer")),
            "{e:?}"
        );
        assert!(
            t.elapsed() < wait + Duration::from_millis(7_400),
            "the wait is bounded: {:?}",
            t.elapsed()
        );
        assert_eq!(r.rt.status(&h).await.state, InstanceState::Exited);
        // The beat starts after the pid is written.
        if !r.home("bot-a").join("beat").exists() {
            continue;
        }
        let pid = read_num(&r.home("bot-a"), "pid.txt");
        assert!(
            gone(&r.home("bot-a"), pid).await,
            "the failed start left its process behind"
        );
        return;
    }
    panic!("the stub leader never started, even with the longest startup wait");
}

#[tokio::test]
async fn a_leader_that_exits_while_starting_fails_the_start_with_its_exit_code() {
    require_python!();
    let r = rig_with(&[("STUB_EXIT_AT_START", "3")]);
    let h = r.load("bot-a", GRACE, STARTUP).await;
    let t = Instant::now();
    let e = r.rt.start(&h).await.unwrap_err();
    assert!(
        matches!(&e, RuntimeError::Backend(m) if m.contains("exited during startup") && m.contains("exit code 3")),
        "{e:?}"
    );
    assert!(
        t.elapsed() < Duration::from_secs(5),
        "no need to wait out the startup window"
    );
    let st = r.rt.status(&h).await;
    assert_eq!((st.state, st.exit_code), (InstanceState::Exited, Some(3)));
}

#[tokio::test]
async fn a_crash_is_reported_and_a_start_brings_it_back() {
    require_python!();
    let r = rig();
    let h = r.up("bot-a").await;
    let home = r.home("bot-a");
    let first = read_num(&home, "pid.txt");
    std::fs::write(home.join("crash"), "7").unwrap();
    assert!(until(Duration::from_secs(5), || home.join("crashed").exists()).await);
    // The adapter reaps its own exits when it is asked.
    let mut st = r.rt.status(&h).await;
    for _ in 0..50 {
        if st.state == InstanceState::Exited {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
        st = r.rt.status(&h).await;
    }
    assert_eq!(
        (st.state, st.exit_code),
        (InstanceState::Exited, Some(7)),
        "{st:?}"
    );
    // The host restarts it the way it starts anything: stop (a no-op now), start.
    std::fs::remove_file(home.join("crash")).unwrap();
    r.rt.stop(&h, Duration::from_millis(100)).await.unwrap();
    r.rt.start(&h).await.unwrap();
    assert_ne!(read_num(&home, "pid.txt"), first);
    assert_eq!(r.rt.status(&h).await.state, InstanceState::Running);
    r.rt.stop(&h, GRACE).await.unwrap();
}

#[tokio::test]
async fn a_socket_that_stops_answering_is_degraded_while_the_process_lives() {
    require_python!();
    let r = rig();
    let h = r.up("bot-a").await;
    let sock = r.home("bot-a").parent().unwrap().join("leader.sock");
    std::fs::remove_file(&sock).unwrap();
    let st = r.rt.status(&h).await;
    assert_eq!(st.state, InstanceState::Degraded, "{st:?}");
    assert!(st.detail.unwrap().contains("not answering"));
    r.rt.stop(&h, GRACE).await.unwrap();
}

#[tokio::test]
async fn a_graceful_stop_lets_the_leader_write_its_journal_entry() {
    require_python!();
    let r = rig_with(&[("STUB_TERM_DELAY", "0.5")]);
    let h = r.up("bot-a").await;
    let home = r.home("bot-a");
    let pid = read_num(&home, "pid.txt");
    let t = Instant::now();
    let ev = r.rt.stop(&h, GRACE).await.unwrap();
    assert!(
        t.elapsed() >= Duration::from_millis(450),
        "waited for the leader: {:?}",
        t.elapsed()
    );
    assert_eq!(ev.exit_code, Some(143));
    assert_eq!(read(&home.join("session-journal.txt")), "bot-a");
    assert!(gone(&home, pid).await);
    assert_eq!(r.rt.status(&h).await.state, InstanceState::Exited);
}

#[tokio::test]
async fn the_caller_cannot_shorten_the_specs_grace() {
    require_python!();
    // The host's restart path passes two seconds; here a hundred milliseconds.
    let r = rig_with(&[("STUB_TERM_DELAY", "0.6")]);
    let h = r.up("bot-a").await;
    let ev = r.rt.stop(&h, Duration::from_millis(100)).await.unwrap();
    assert_eq!(
        ev.exit_code,
        Some(143),
        "the leader was given its own grace, not the caller's"
    );
    assert!(r.home("bot-a").join("session-journal.txt").exists());
}

#[tokio::test]
async fn a_leader_that_ignores_sigterm_is_killed_after_the_grace_and_only_its_group() {
    require_python!();
    let r = rig_with(&[("STUB_IGNORE_TERM", "1")]);
    let h = r.load("bot-a", Duration::from_secs(1), STARTUP).await;
    r.rt.start(&h).await.unwrap();
    let home = r.home("bot-a");
    let pid = read_num(&home, "pid.txt");
    assert_eq!(
        read_num(&home, "pgid.txt"),
        pid,
        "the leader leads its own process group"
    );
    // A second leader (its own group) must survive the stop.
    let other = r.load("bot-b", GRACE, STARTUP).await;
    r.rt.start(&other).await.unwrap();
    let other_pid = read_num(&r.home("bot-b"), "pid.txt");
    let t = Instant::now();
    let ev = r.rt.stop(&h, Duration::from_millis(10)).await.unwrap();
    let took = t.elapsed();
    assert!(
        took >= Duration::from_millis(900) && took < Duration::from_secs(5),
        "{took:?}"
    );
    assert_eq!(ev.signal, Some(9), "SIGKILL after the grace: {ev:?}");
    assert!(!home.join("session-journal.txt").exists());
    assert!(gone(&home, pid).await);
    assert!(
        alive(&r.home("bot-b"), other_pid),
        "an unrelated process was signalled"
    );
    assert_eq!(r.rt.status(&other).await.state, InstanceState::Running);
    r.rt.stop(&other, GRACE).await.unwrap();
}

#[tokio::test]
async fn unload_needs_a_stopped_leader_and_keeps_its_sessions() {
    require_python!();
    let r = rig();
    let h = r.up("bot-a").await;
    assert!(matches!(
        r.rt.unload(h.clone()).await,
        Err(RuntimeError::InvalidState(_))
    ));
    r.rt.stop(&h, GRACE).await.unwrap();
    r.rt.unload(h.clone()).await.unwrap();
    assert!(
        r.home("bot-a").join("session-journal.txt").exists(),
        "sessions stay on disk"
    );
    assert_eq!(r.rt.status(&h).await.state, InstanceState::Unknown);
    // The principal can be loaded again, onto the same home.
    let _again = r.load("bot-a", GRACE, STARTUP).await;
}

#[tokio::test]
async fn stopping_one_that_never_started_is_not_an_error_and_a_double_start_is() {
    require_python!();
    let r = rig();
    let h = r.load("bot-a", GRACE, STARTUP).await;
    assert_eq!(r.rt.status(&h).await.state, InstanceState::Loaded);
    r.rt.stop(&h, GRACE).await.unwrap();
    r.rt.start(&h).await.unwrap();
    assert!(matches!(
        r.rt.start(&h).await,
        Err(RuntimeError::InvalidState(_))
    ));
    r.rt.stop(&h, GRACE).await.unwrap();
}

#[tokio::test]
async fn shutdown_stops_every_leader_gracefully() {
    require_python!();
    let r = rig_with(&[("STUB_TERM_DELAY", "0.2")]);
    let (a, b) = (r.up("bot-a").await, r.up("bot-b").await);
    r.rt.shutdown().await;
    for (p, h) in [("bot-a", a), ("bot-b", b)] {
        assert_eq!(read(&r.home(p).join("session-journal.txt")), p);
        assert_eq!(r.rt.status(&h).await.state, InstanceState::Exited);
    }
}
