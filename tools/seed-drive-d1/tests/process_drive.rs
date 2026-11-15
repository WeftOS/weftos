//! The real `seed-drive-d1` binary as a process, on every platform: join from a loopback store, watch, seal after quiet, be
//! killed hard (SIGKILL / TerminateProcess), restart and recover. This is what exercises the native file watcher
//! (FSEvents, inotify, ReadDirectoryChangesW) and the process-level flags; the unit tests cover the logic.
#[path = "../src/test_bucket.rs"]
mod test_bucket;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};
use weftos_seed_store::common::shake_bytes;

fn bin() -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_seed-drive-d1"));
    c.env("SEEDDRIVE_VERIFY", "off").env_remove("SEEDDRIVE_WIN_SYMLINK_COPY").env_remove("SEEDDRIVE_KILL");
    c
}

fn scratch(name: &str) -> PathBuf {
    let base = std::env::var_os("SEEDDRIVE_TEST_DIR").map(PathBuf::from).unwrap_or_else(|| std::env::temp_dir().join("seeddrive-d1tests"));
    let d = base.join(format!("proc-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn log_of(state: &Path) -> String {
    std::fs::read_to_string(state.join("log.jsonl")).unwrap_or_default()
}

/// Wait until the drive's log holds `needle` at least `n` times.
fn wait_log(state: &Path, needle: &str, n: usize) {
    let t = Instant::now();
    while log_of(state).matches(needle).count() < n {
        assert!(t.elapsed() < Duration::from_secs(60), "timed out waiting for {n} x {needle} in:\n{}", log_of(state));
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn up_offline(root: &Path, state: &Path, quiet_ms: u64) -> Child {
    bin().args(["up", "--offline", "--root"]).arg(root).arg("--state").arg(state).args(["--quiet-ms", &quiet_ms.to_string()]).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap()
}

fn hard_kill(mut c: Child) {
    c.kill().unwrap();
    let _ = c.wait();
}

fn check(root: &Path, state: &Path, expect: &BTreeMap<&str, &[u8]>, dir: &Path) -> bool {
    let e: BTreeMap<String, String> = expect.iter().map(|(p, d)| (p.to_string(), shake_bytes(&[d]))).collect();
    let f = dir.join("expect.json");
    std::fs::write(&f, serde_json::to_vec(&e).unwrap()).unwrap();
    bin().args(["check", "--root"]).arg(root).arg("--state").arg(state).arg("--expect").arg(&f).output().unwrap().status.success()
}

fn w(root: &Path, rel: &str, data: &[u8]) {
    let p = root.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, data).unwrap();
}

#[test]
fn watch_seal_hard_kill_restart_and_recover() {
    let d = scratch("kill");
    let (root, state) = (d.join("root"), d.join("state"));
    w(&root, "a.txt", b"alpha\n");
    w(&root, "dir/b.txt", b"bravo\n");
    // run 1: baseline, then an edit the watcher must see and seal
    let c = up_offline(&root, &state, 300);
    wait_log(&state, "\"ev\":\"watching\"", 1);
    w(&root, "a.txt", b"alpha v2\n");
    w(&root, "dir/deep/new.txt", b"made while watching\n");
    let want: BTreeMap<&str, &[u8]> = BTreeMap::from([("a.txt", &b"alpha v2\n"[..]), ("dir/b.txt", b"bravo\n"), ("dir/deep/new.txt", b"made while watching\n")]);
    // the watcher saw both writes and sealed them (polled: event delivery and the quiet window are not instant)
    let t = Instant::now();
    while !check(&root, &state, &want, &d) {
        assert!(t.elapsed() < Duration::from_secs(60), "the watcher never sealed the edits:\n{}", log_of(&state));
        std::thread::sleep(Duration::from_millis(200));
    }
    hard_kill(c);
    assert!(check(&root, &state, &want, &d), "after a hard kill every sealed file is on disk, indexed, cached and in a layer");
    // run 2: an edit, killed before the quiet window ends (unsealed), then recovered by the next start
    let c = up_offline(&root, &state, 20_000);
    wait_log(&state, "\"ev\":\"watching\"", 2);
    w(&root, "a.txt", b"alpha v3, never sealed by run 2\n");
    std::thread::sleep(Duration::from_millis(400));
    hard_kill(c);
    let c = up_offline(&root, &state, 300);
    wait_log(&state, "\"ev\":\"recovered\"", 2); // run 2's start logged one too
    hard_kill(c);
    let want: BTreeMap<&str, &[u8]> = BTreeMap::from([("a.txt", &b"alpha v3, never sealed by run 2\n"[..]), ("dir/b.txt", b"bravo\n"), ("dir/deep/new.txt", b"made while watching\n")]);
    assert!(check(&root, &state, &want, &d), "the edit the killed run never sealed is found and sealed by recovery");
}

fn join_only(d: &Path, b: &test_bucket::Bucket, extra: &[&str], envs: &[(&str, &str)]) -> std::process::Output {
    let urls = b.urls_file(&d.join("urls"), &[1]);
    let mut c = bin();
    c.args(["up", "--join-only", "--bucket", "loopback", "--auth"]).arg(format!("urls:{}", urls.display())).arg("--root").arg(d.join("root")).arg("--state").arg(d.join("state")).args(extra);
    for (k, v) in envs {
        c.env(k, v);
    }
    c.output().unwrap()
}

#[test]
fn join_from_a_loopback_store_then_status() {
    let d = scratch("join");
    let b = test_bucket::start();
    b.publish(1, &[("README.md", b"hello\n", 0o644), ("src/lib.rs", b"fn main() {}\n", 0o644), ("bin/run.sh", b"#!/bin/sh\n", 0o755)], &[]);
    let o = join_only(&d, &b, &[], &[]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert_eq!(std::fs::read(d.join("root/src/lib.rs")).unwrap(), b"fn main() {}\n");
    let s = bin().args(["status", "--root"]).arg(d.join("root")).arg("--state").arg(d.join("state")).output().unwrap();
    let v: serde_json::Value = serde_json::from_slice(&s.stdout).unwrap();
    assert_eq!(v["indexed"], 3);
    assert_eq!(v["pending_paths"], 0);
}

#[test]
fn symlink_entries_by_flag_and_by_default() {
    let d = scratch("links");
    let b = test_bucket::start();
    b.publish(1, &[("a.txt", b"target\n", 0o644)], &[("l.txt", "a.txt")]);
    let plain = join_only(&d, &b, &[], &[]);
    if cfg!(windows) {
        assert!(!plain.status.success(), "no opt-in: a clear error");
        let e = String::from_utf8_lossy(&plain.stderr).to_string();
        assert!(e.contains("symlink entry") && e.contains("SEEDDRIVE_WIN_SYMLINK_COPY"), "{e}");
        let _ = std::fs::remove_dir_all(d.join("root"));
        let _ = std::fs::remove_dir_all(d.join("state"));
        for (extra, envs) in [(vec!["--win-symlink-copy"], vec![]), (vec![], vec![("SEEDDRIVE_WIN_SYMLINK_COPY", "1")])] {
            let _ = std::fs::remove_dir_all(d.join("root"));
            let _ = std::fs::remove_dir_all(d.join("state"));
            let o = join_only(&d, &b, &extra, &envs);
            assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
            let md = std::fs::symlink_metadata(d.join("root/l.txt")).unwrap();
            assert!(md.is_file() && !md.file_type().is_symlink());
            assert_eq!(std::fs::read(d.join("root/l.txt")).unwrap(), b"target\n");
        }
    } else {
        assert!(plain.status.success(), "{}", String::from_utf8_lossy(&plain.stderr));
        assert_eq!(std::fs::read_link(d.join("root/l.txt")).unwrap().to_string_lossy(), "a.txt", "unix makes real symlinks; the flag is not needed");
    }
}

/// A tree path past the classic 259-character limit on any realistic root: four 100-character directories plus the file.
fn long_rel() -> String {
    let dirs: Vec<String> = ["a", "b", "c", "d"].iter().map(|c| c.repeat(100)).collect();
    format!("{}/leaf.txt", dirs.join("/"))
}

#[cfg(windows)]
fn files_under(dir: &Path) -> usize {
    std::fs::read_dir(dir).map(|rd| rd.flatten().map(|e| if e.file_type().map(|t| t.is_dir()).unwrap_or(false) { files_under(&e.path()) } else { 1 }).sum()).unwrap_or(0)
}

/// Windows without the opt-in keeps the 259-character rule: a clear error that names the env var, and nothing is materialised.
#[cfg(windows)]
#[test]
fn long_path_without_the_opt_in_is_refused_with_the_env_var_named() {
    let d = scratch("longno");
    let b = test_bucket::start();
    let long = long_rel();
    b.publish(1, &[("README.md", b"hi\n", 0o644), (long.as_str(), b"deep\n", 0o644)], &[]);
    let o = join_only(&d, &b, &[], &[("SEEDDRIVE_WIN_LONG_PATHS", "0")]);
    assert!(!o.status.success());
    let e = String::from_utf8_lossy(&o.stderr).to_string();
    assert!(e.contains("259-character") && e.contains("SEEDDRIVE_WIN_LONG_PATHS=1"), "{e}");
    assert_eq!(files_under(&d.join("root")), 0, "nothing is written before the refusal");
}

/// A component past the NTFS limit stays refused even with the opt-in (the real limit applies, not none).
#[cfg(windows)]
#[test]
fn long_path_opt_in_still_refuses_an_overlong_component() {
    let d = scratch("longcomp");
    let b = test_bucket::start();
    let bad = format!("x/{}.txt", "c".repeat(260));
    b.publish(1, &[(bad.as_str(), b"nope\n", 0o644)], &[]);
    let o = join_only(&d, &b, &[], &[("SEEDDRIVE_WIN_LONG_PATHS", "1")]);
    assert!(!o.status.success());
    let e = String::from_utf8_lossy(&o.stderr).to_string();
    assert!(e.contains("NTFS limit of 255"), "{e}");
    assert_eq!(files_under(&d.join("root")), 0);
}

/// With the opt-in a path past 259 characters joins (on Windows: through std's automatic \\?\ handling), the content is right, a
/// 255-character component is accepted, the index and `check` see it, and the whole long tree can be deleted again.
#[test]
fn long_path_opt_in_joins_reads_back_and_cleans_up() {
    let d = scratch("longyes");
    let b = test_bucket::start();
    let long = long_rel();
    let wide = format!("w/{}", "k".repeat(255));
    b.publish(1, &[("README.md", b"hi\n", 0o644), (long.as_str(), b"deep content\n", 0o644), (wide.as_str(), b"wide component\n", 0o644)], &[]);
    let o = join_only(&d, &b, &[], &[("SEEDDRIVE_WIN_LONG_PATHS", "1")]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let root = d.join("root");
    let on_disk = root.join(&long);
    assert!(on_disk.to_string_lossy().len() > 259, "the test path must really be long: {}", on_disk.to_string_lossy().len());
    assert_eq!(std::fs::read(&on_disk).unwrap(), b"deep content\n");
    assert_eq!(std::fs::read(root.join(&wide)).unwrap(), b"wide component\n");
    let s = bin().args(["status", "--root"]).arg(&root).arg("--state").arg(d.join("state")).output().unwrap();
    let v: serde_json::Value = serde_json::from_slice(&s.stdout).unwrap();
    assert_eq!(v["indexed"], 3);
    let want: BTreeMap<&str, &[u8]> = BTreeMap::from([("README.md", &b"hi\n"[..]), (long.as_str(), b"deep content\n"), (wide.as_str(), b"wide component\n")]);
    assert!(check(&root, &d.join("state"), &want, &d), "check finds every file, the long ones included");
    // cleanup: a long-path tree can be removed (std deletes through the \\?\ form on Windows)
    std::fs::remove_dir_all(&root).unwrap_or_else(|e| panic!("could not remove the long-path tree: {e}"));
    assert!(!root.exists());
    std::fs::remove_dir_all(d.join("state")).unwrap();
}

fn up_from_loopback(d: &Path, b: &test_bucket::Bucket, quiet_ms: u64, envs: &[(&str, &str)]) -> Child {
    let urls = b.urls_file(&d.join("urls"), &[1]);
    let mut c = bin();
    c.args(["up", "--bucket", "loopback", "--auth"]).arg(format!("urls:{}", urls.display())).arg("--root").arg(d.join("root")).arg("--state").arg(d.join("state")).args(["--quiet-ms", &quiet_ms.to_string()]);
    for (k, v) in envs {
        c.env(k, v);
    }
    c.stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap()
}

fn wait_check(root: &Path, state: &Path, want: &BTreeMap<&str, &[u8]>, d: &Path, what: &str) {
    let t = Instant::now();
    while !check(root, state, want, d) {
        assert!(t.elapsed() < Duration::from_secs(90), "{what}:\n{}", log_of(state));
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// Watch + seal on long paths: `up` (no --join-only) joins a loopback store whose tree holds a 400+ character path and a
/// 255-character component, the watcher sees an edit and a new file at those paths, the drive seals after the quiet window,
/// and after a hard kill a restart on the same state still sees the edits. The drive only ever reads the loopback store (it
/// seals to a local layer; publishing is the seed controller's job), so a second root that joins the store afterwards gets
/// the published base content, not the first root's local edits.
#[test]
fn long_path_watch_seal_and_rejoin() {
    let d = scratch("longwatch");
    let b = test_bucket::start();
    let long = long_rel();
    let wide = format!("w/{}", "k".repeat(255));
    let fresh = format!("{}/fresh-{}.txt", long.rsplit_once('/').unwrap().0, "n".repeat(200));
    b.publish(1, &[("README.md", b"hi\n", 0o644), (long.as_str(), b"deep v1\n", 0o644), (wide.as_str(), b"wide v1\n", 0o644)], &[]);
    let (root, state) = (d.join("root"), d.join("state"));
    let envs = [("SEEDDRIVE_WIN_LONG_PATHS", "1")];
    let c = up_from_loopback(&d, &b, 300, &envs);
    wait_log(&state, "\"ev\":\"watching\"", 1);
    assert_eq!(std::fs::read(root.join(&long)).unwrap(), b"deep v1\n");
    // edit at the long path, edit at the 255-character component, add a new file in the long directory
    std::fs::write(root.join(&long), b"deep v2 edited while watching\n").unwrap();
    std::fs::write(root.join(&wide), b"wide v2\n").unwrap();
    std::fs::write(root.join(&fresh), b"fresh at a long path\n").unwrap();
    let want: BTreeMap<&str, &[u8]> = BTreeMap::from([
        ("README.md", &b"hi\n"[..]),
        (long.as_str(), b"deep v2 edited while watching\n"),
        (wide.as_str(), b"wide v2\n"),
        (fresh.as_str(), b"fresh at a long path\n"),
    ]);
    wait_check(&root, &state, &want, &d, "the watcher never sealed the long-path edits");
    assert!(log_of(&state).contains("\"ev\":\"sealed\""), "a seal was logged:\n{}", log_of(&state));
    hard_kill(c);
    assert!(check(&root, &state, &want, &d), "after a hard kill the sealed long-path edits are indexed");
    // rejoin: the same state restarts (recovery path), still sees the edits, then a second root joins the same store
    let c = up_from_loopback(&d, &b, 300, &envs);
    wait_log(&state, "\"ev\":\"watching\"", 2);
    assert!(check(&root, &state, &want, &d), "restart on the same state sees the edits at the long paths");
    hard_kill(c);
    let d2 = scratch("longwatch2");
    let o = join_only(&d2, &b, &[], &envs);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert_eq!(std::fs::read(d2.join("root").join(&long)).unwrap(), b"deep v1\n", "a second root gets the published head");
    assert_eq!(std::fs::read(d2.join("root").join(&wide)).unwrap(), b"wide v1\n");
    let _ = std::fs::remove_dir_all(&d);
    let _ = std::fs::remove_dir_all(&d2);
}

/// The devtools kill point (`SEEDDRIVE_KILL=3`: the layer is saved, the index is not): `kill -9` on unix, `abort()` on Windows.
/// Run with `--features devtools`; without the feature the kill points never fire.
#[cfg(feature = "devtools")]
#[test]
fn devtools_kill_point_then_restart_loses_nothing() {
    let d = scratch("killpoint");
    let (root, state) = (d.join("root"), d.join("state"));
    w(&root, "a.txt", b"alpha\n");
    w(&root, "dir/b.txt", b"bravo\n");
    let mut died = bin();
    died.args(["up", "--offline", "--root"]).arg(&root).arg("--state").arg(&state).env("SEEDDRIVE_KILL", "3").stdout(Stdio::null()).stderr(Stdio::null());
    let st = died.status().unwrap();
    assert!(!st.success(), "the drive dies at kill point 3");
    assert!(log_of(&state).contains("\"ev\":\"kill\""), "{}", log_of(&state));
    let c = up_offline(&root, &state, 300);
    wait_log(&state, "\"ev\":\"watching\"", 1);
    hard_kill(c);
    let want: BTreeMap<&str, &[u8]> = BTreeMap::from([("a.txt", &b"alpha\n"[..]), ("dir/b.txt", b"bravo\n")]);
    assert!(check(&root, &state, &want, &d));
}
