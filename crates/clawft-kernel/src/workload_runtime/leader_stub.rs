//! A stand-in for `tapestry agent leader`, for tests: a Python script that opens
//! the Unix socket named by `TAPESTRY_LEADER_SOCKET`, holds every connection it
//! accepts, records what it was started with under `TAPESTRY_HOME`, and on SIGTERM
//! writes a `session-journal.txt` (after `STUB_TERM_DELAY` seconds) and exits 143.
//!
//! Knobs are daemon environment names forwarded through `env_passthrough`:
//! `STUB_TERM_DELAY` (seconds), `STUB_IGNORE_TERM=1` (ignores SIGTERM),
//! `STUB_NO_LISTEN=1` (never opens the socket), `STUB_EXIT_AT_START=<code>`.
//! A file named `crash` in the home, holding an exit code, makes the leader exit
//! with it, after writing `crashed` (a zombie still answers `kill -0` until the
//! adapter reaps it, so tests wait for this file, not for the pid to vanish).

use std::collections::HashMap;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use super::leader_config::{EnvLookup, LeaderConfig};
use super::types::{LeaderPayload, VerifiedWorkload, WorkloadSource};

const SCRIPT: &str = r#"#!/usr/bin/env python3
import os, signal, socket, sys, threading, time
home = os.environ["TAPESTRY_HOME"]
sock = os.environ["TAPESTRY_LEADER_SOCKET"]
principal = os.environ["TAPESTRY_PRINCIPAL"]
def w(name, text):
    with open(os.path.join(home, name), "w") as f:
        f.write(text)
w("argv.txt", " ".join(sys.argv[1:]))
w("env.txt", "\n".join(sorted(os.environ)))
w("pid.txt", str(os.getpid()))
w("pgid.txt", str(os.getpgrp()))
code = os.environ.get("STUB_EXIT_AT_START")
if code:
    sys.exit(int(code))
delay = float(os.environ.get("STUB_TERM_DELAY", "0"))
ignore = os.environ.get("STUB_IGNORE_TERM") == "1"
def on_term(signum, frame):
    if ignore:
        return
    time.sleep(delay)
    w("session-journal.txt", principal)
    os._exit(143)
signal.signal(signal.SIGTERM, on_term)
def beat():
    tmp = os.path.join(home, "beat.tmp")
    while True:
        with open(tmp, "w") as f:
            f.write("%d %f" % (os.getpid(), time.time()))
        os.replace(tmp, os.path.join(home, "beat"))
        time.sleep(0.05)
threading.Thread(target=beat, daemon=True).start()
def watch():
    path = os.path.join(home, "crash")
    while True:
        if os.path.exists(path):
            code = int(open(path).read().strip() or "1")
            w("crashed", str(code))
            os._exit(code)
        time.sleep(0.02)
threading.Thread(target=watch, daemon=True).start()
if os.environ.get("STUB_NO_LISTEN") == "1":
    while True:
        time.sleep(1)
if os.path.exists(sock):
    os.unlink(sock)
s = socket.socket(socket.AF_UNIX)
s.bind(sock)
s.listen(8)
w("listening", "1")
held = []
while True:
    c, _ = s.accept()
    held.append(c)
"#;

/// Write the stub into `dir` and return its path.
pub fn write_stub(dir: &Path) -> PathBuf {
    let p = dir.join("tapestry-stub");
    std::fs::write(&p, SCRIPT).unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    p
}

/// Whether `python3` is on `PATH`. The stub is a Python script run through
/// `#!/usr/bin/env python3`: a machine without it cannot run these tests, and
/// they skip (see [`require_python`]) rather than fail.
pub fn python3_available() -> bool {
    std::env::var_os("PATH").is_some_and(|paths| {
        std::env::split_paths(&paths).any(|d| {
            std::fs::metadata(d.join("python3"))
                .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        })
    })
}

/// Return early, with a note, from a test that needs the stub when `python3` is
/// absent.
macro_rules! require_python {
    () => {
        if !$crate::workload_runtime::leader_stub::python3_available() {
            eprintln!("skipped: python3 is not on PATH, and the stub leader is a Python script");
            return;
        }
    };
}
pub(crate) use require_python;

/// The environment names the stub is given: its `PATH` (the shebang needs one)
/// and the `STUB_*` knobs.
pub const STUB_ENV: [&str; 5] = [
    "PATH",
    "STUB_TERM_DELAY",
    "STUB_IGNORE_TERM",
    "STUB_NO_LISTEN",
    "STUB_EXIT_AT_START",
];

/// An adapter config that runs `stub` under `root`, with the variables in `vars`
/// as the daemon's environment and [`STUB_ENV`] as what the operator allows.
pub fn config(root: PathBuf, stub: &Path, vars: &[(&str, &str)]) -> LeaderConfig {
    LeaderConfig::new(root, [stub.to_path_buf()])
        .with_env_lookup(lookup(vars))
        .with_env_allow(STUB_ENV.map(String::from))
}

/// A forwarded-environment lookup over a fixed table plus the test's own `PATH`
/// (the stub's `env` shebang needs one).
pub fn lookup(vars: &[(&str, &str)]) -> EnvLookup {
    let mut m: HashMap<String, String> = vars
        .iter()
        .map(|(k, v)| ((*k).into(), (*v).into()))
        .collect();
    if let Ok(p) = std::env::var("PATH") {
        m.entry("PATH".into()).or_insert(p);
    }
    Arc::new(move |n| m.get(n).cloned())
}

/// A leader workload for `principal` running `binary`, forwarding `PATH` and the
/// `STUB_*` knobs.
pub fn workload(
    binary: &Path,
    principal: &str,
    grace: Duration,
    startup: Duration,
) -> VerifiedWorkload {
    VerifiedWorkload {
        kind: crate::workload_kind::KIND_TAPESTRY_LEADER.into(),
        id: principal.into(),
        version: "1".into(),
        source: WorkloadSource::Leader(Box::new(LeaderPayload {
            binary: binary.to_path_buf(),
            principal: principal.into(),
            env_passthrough: STUB_ENV.map(String::from).to_vec(),
            grace,
            startup_wait: startup,
        })),
    }
}

/// How old a heartbeat may be and still count as alive. Generous: a loaded CI host
/// can starve a Python thread that sleeps 50 ms for a good while (one run saw a live
/// bystander look dead at 0.5 s).
const FRESH_SECS: f64 = 1.5;

/// Whether the stub with `pid` is running: its `beat` file, rewritten every 50 ms,
/// names that pid and is fresh. (Probing the pid directly needs a libc call, and a
/// zombie answers it until it is reaped.)
pub fn alive(home: &Path, pid: i32) -> bool {
    let Ok(text) = std::fs::read_to_string(home.join("beat")) else {
        return false;
    };
    let mut parts = text.split_whitespace();
    let (Some(p), Some(t)) = (parts.next(), parts.next()) else {
        return false;
    };
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64());
    p.parse::<i32>().is_ok_and(|p| p == pid) && t.parse::<f64>().is_ok_and(|t| now - t < FRESH_SECS)
}

/// Wait (a few seconds at most) for the stub with `pid` to stop beating.
pub async fn gone(home: &Path, pid: i32) -> bool {
    until(Duration::from_secs(5), || !alive(home, pid)).await
}

/// Read a number the stub wrote under `home`.
pub fn read_num(home: &Path, name: &str) -> i32 {
    std::fs::read_to_string(home.join(name))
        .unwrap()
        .trim()
        .parse()
        .unwrap()
}

/// Wait until `cond` holds, up to `max`.
pub async fn until(max: Duration, mut cond: impl FnMut() -> bool) -> bool {
    let end = std::time::Instant::now() + max;
    while std::time::Instant::now() < end {
        if cond() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    cond()
}
