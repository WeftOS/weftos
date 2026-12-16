//! A real SIGKILL after acknowledged `chain.append` calls loses nothing
//! (owner card a93f7abe). Spawns a test-owned weaver with its own HOME and
//! runtime dir, appends N events, kills it with SIGKILL the moment the last
//! reply is in (no checkpoint, no clean shutdown), starts it again on the same
//! directories and checks that every acknowledged event is there, with the
//! hash the daemon gave when it acknowledged it, and that the chain verifies.
//!
//! Never touches the real `~/.weftos` / `~/.clawft` and only signals the child
//! it spawned.
#![cfg(unix)]
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

const BOOT_WAIT: Duration = Duration::from_secs(300);
const N: usize = 40;

/// Short root: a Unix socket path is limited to ~104 bytes on macOS.
fn dir() -> tempfile::TempDir {
    let root = PathBuf::from(std::env::var_os("HOME").expect("HOME")).join(".cache/wrs-e2e");
    std::fs::create_dir_all(&root).unwrap();
    tempfile::Builder::new().prefix("d").tempdir_in(root).unwrap()
}

struct Kill(Option<Child>);
impl Drop for Kill {
    fn drop(&mut self) {
        if let Some(c) = self.0.as_mut() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

fn start(root: &Path, log: &str) -> Kill {
    let out = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(root.join(log))
        .unwrap();
    let child = Command::new(env!("CARGO_BIN_EXE_weaver"))
        .args(["kernel", "start", "--foreground"])
        .env("HOME", root.join("h"))
        .env("WEFTOS_RUNTIME_DIR", root.join("rt"))
        .env_remove("WEAVER_PROFILE")
        .current_dir(root)
        .stdin(Stdio::null())
        .stdout(out.try_clone().unwrap())
        .stderr(out)
        .spawn()
        .unwrap();
    let sock = root.join("rt/kernel.sock");
    let t = Instant::now();
    while t.elapsed() < BOOT_WAIT {
        if UnixStream::connect(&sock).is_ok() {
            return Kill(Some(child));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let mut k = Kill(Some(child));
    let _ = k.0.as_mut().unwrap().kill();
    panic!("daemon did not come up: {}", std::fs::read_to_string(root.join(log)).unwrap_or_default());
}

fn rpc(root: &Path, method: &str, params: Value) -> Value {
    let mut s = UnixStream::connect(root.join("rt/kernel.sock")).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(30))).unwrap();
    let req = json!({ "id": "t", "proto": 1, "method": method, "params": params, "auth": "admin" });
    s.write_all(format!("{req}\n").as_bytes()).unwrap();
    let mut line = String::new();
    BufReader::new(s).read_line(&mut line).unwrap();
    serde_json::from_str(line.trim()).unwrap()
}

#[test]
fn acknowledged_appends_survive_sigkill() {
    run(|c| {
        c.kill().unwrap();
        c.wait().unwrap();
    });
}

/// A second SIGTERM while the first is still shutting the daemon down (the
/// parent-liveness watcher of a nested child does this) hard-exits it before
/// its checkpoint; acknowledged events must still be there.
#[test]
fn acknowledged_appends_survive_a_second_sigterm_during_shutdown() {
    run(|c| {
        let pid = c.id().to_string();
        for _ in 0..2 {
            Command::new("kill").args(["-TERM", &pid]).status().unwrap();
            std::thread::sleep(Duration::from_millis(20));
        }
        let t = Instant::now();
        while c.try_wait().unwrap().is_none() {
            assert!(t.elapsed() < Duration::from_secs(60), "daemon did not exit");
            std::thread::sleep(Duration::from_millis(50));
        }
    });
}

fn run(stop: impl FnOnce(&mut Child)) {
    let root = dir();
    std::fs::create_dir_all(root.path().join("h")).unwrap();
    let r = root.path();

    let mut first = start(r, "first.log");
    let mut acked: Vec<(u64, String)> = Vec::new();
    let mut lat = Vec::new();
    for i in 0..N {
        let t = Instant::now();
        let v = rpc(
            r,
            "chain.append",
            json!({ "source": "e2e", "record": { "kind": "durable.e2e", "entries": [format!("e{i}")],
                "hash_before": "00", "hash_after": "11", "ts": "2026-11-11T00:00:00+00:00" } }),
        );
        lat.push(t.elapsed().as_micros() as u64);
        assert_eq!(v["ok"], true, "append {i}: {v}");
        acked.push((v["result"]["sequence"].as_u64().unwrap(), v["result"]["hash"].as_str().unwrap().to_owned()));
    }
    lat.sort();
    println!("ACK latency over {N} sequential appends: p50 {} us, max {} us", lat[N / 2], lat[N - 1]);

    // Stop it at once, with no clean shutdown checkpoint.
    let mut child = first.0.take().unwrap();
    stop(&mut child);

    let _second = start(r, "second.log");
    let mut missing = Vec::new();
    for (seq, hash) in &acked {
        let v = rpc(r, "chain.get", json!({ "sequence": seq, "signatures": false }));
        if v["ok"] != true || v["result"]["hash"].as_str() != Some(hash.as_str()) {
            missing.push(*seq);
        }
    }
    assert!(
        missing.is_empty(),
        "{} of {N} acknowledged events are gone after the stop: {missing:?}",
        missing.len()
    );
    let verify = rpc(r, "chain.verify", json!({}));
    assert_eq!(verify["ok"], true, "{verify}");
    assert_eq!(verify["result"]["valid"], true, "{verify}");
    let status = rpc(r, "chain.status", json!({}));
    assert!(status["result"]["event_count"].as_u64().unwrap() > acked.last().unwrap().0, "{status}");
}
