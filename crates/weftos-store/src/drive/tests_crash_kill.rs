//! Real SIGKILL crash tests for the drive.
//!
//! The test re-executes its own binary as a child (`kill_child_entry`) that runs a drive operation
//! against a shared file-system store, plants the debris an interrupted write leaves, announces
//! `PARKED` at a chosen point and sleeps. The parent SIGKILLs it there (`Child::kill`), then checks
//! recovery: no torn file, an index that still loads and still describes the tree before the batch,
//! a restart that finishes the work without uploading twice, and stale temp files reclaimed once
//! `stale_tmp_age` has passed on an injected clock.
//!
//! This is the only drive test that spawns a process, so it lives in its own file: the in-process
//! form is `tests_crash.rs` and needs no gate approval. Unix only (the kill is SIGKILL).

use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::time::{Duration, SystemTime};

use super::tests_crash::one_at_a_time;
use super::tests_hardening::*;
use super::*;
use crate::backend::{AdminBackend, ObjectBackend, ObjectMeta};

/// Wraps a backend and parks the whole process after the Nth data write (`Kill::Writes`) or the
/// Nth `get` (`Kill::Gets`). Tombstone writes are not counted.
#[derive(Clone, Copy)]
enum Kill {
    Writes(usize),
    Gets(usize),
}

struct Park<'a, B: ObjectBackend + ?Sized> {
    inner: &'a B,
    at: Kill,
    dest: PathBuf,
    n: AtomicUsize,
}

impl<B: ObjectBackend + ?Sized> Park<'_, B> {
    fn tick(&self, is_write: bool, key: &str) {
        let hit = match self.at {
            Kill::Writes(n) if is_write && !key.contains(TOMBSTONE_DIR) => self.n.fetch_add(1, Ordering::SeqCst) + 1 == n,
            Kill::Gets(n) if !is_write => self.n.fetch_add(1, Ordering::SeqCst) + 1 == n,
            _ => false,
        };
        if hit {
            plant_debris(&self.dest);
            println!("\nPARKED");
            let _ = std::io::stdout().flush();
            loop {
                std::thread::sleep(Duration::from_secs(3600));
            }
        }
    }
}

/// What a writer killed between creating a temp and renaming it leaves behind.
fn plant_debris(dest: &Path) {
    wr(dest, ".drive.tmp.01KILLED", "partial placement");
    wr(dest, "sub/.drive.tmp.01KILLED", "partial placement");
    wr(dest, ".drive/cas/ab/.drive.tmp.01KILLED", "partial blob");
}

const DEBRIS: [&str; 3] = [".drive.tmp.01KILLED", "sub/.drive.tmp.01KILLED", ".drive/cas/ab/.drive.tmp.01KILLED"];

impl<B: ObjectBackend + ?Sized> ObjectBackend for Park<'_, B> {
    fn put(&self, b: &str, k: &str, d: &[u8], n: bool) -> std::result::Result<ObjectMeta, BackendError> {
        let r = self.inner.put(b, k, d, n)?;
        self.tick(true, k);
        Ok(r)
    }
    fn put_if_match(&self, b: &str, k: &str, d: &[u8], e: &str) -> std::result::Result<ObjectMeta, BackendError> {
        let r = self.inner.put_if_match(b, k, d, e)?;
        self.tick(true, k);
        Ok(r)
    }
    fn delete_if_match(&self, b: &str, k: &str, e: &str) -> std::result::Result<(), BackendError> {
        self.inner.delete_if_match(b, k, e)?;
        self.tick(true, k);
        Ok(())
    }
    fn get(&self, b: &str, k: &str) -> std::result::Result<Vec<u8>, BackendError> {
        let r = self.inner.get(b, k)?;
        self.tick(false, k);
        Ok(r)
    }
    fn head(&self, b: &str, k: &str) -> std::result::Result<ObjectMeta, BackendError> {
        self.inner.head(b, k)
    }
    fn delete(&self, b: &str, k: &str) -> std::result::Result<(), BackendError> {
        self.inner.delete(b, k)?;
        self.tick(true, k);
        Ok(())
    }
    fn copy(&self, sb: &str, sk: &str, db: &str, dk: &str) -> std::result::Result<ObjectMeta, BackendError> {
        self.inner.copy(sb, sk, db, dk)
    }
    fn list(&self, b: &str, p: &str) -> std::result::Result<Vec<ObjectMeta>, BackendError> {
        self.inner.list(b, p)
    }
}

/// The child half. Without `DRIVE_KILL_CHILD` it does nothing, so a normal run passes it.
/// Spec: `<store root>|<drive dir>|up:<N>` or `down:<N>`.
#[test]
fn kill_child_entry() {
    let Ok(spec) = std::env::var("DRIVE_KILL_CHILD") else { return };
    let mut it = spec.splitn(3, '|');
    let (root, dest, mode) = (it.next().unwrap(), PathBuf::from(it.next().unwrap()), it.next().unwrap());
    let be = crate::fs::FsBackend::open(Path::new(root)).unwrap();
    let (kind, n) = mode.split_once(':').unwrap();
    let n: usize = n.parse().unwrap();
    let at = if kind == "up" { Kill::Writes(n) } else { Kill::Gets(n) };
    let park = Park { inner: &be, at, dest: dest.clone(), n: AtomicUsize::new(0) };
    if kind == "up" {
        let cfg = WatchConfig { quiet: Duration::from_millis(100), poll: Duration::from_millis(20), ..Default::default() };
        watch_once(&dest, &cfg, Duration::from_secs(30)).unwrap().expect("a batch");
        sync_up_with(&park, &dest, &one_at_a_time()).unwrap();
    } else {
        sync_down_with(&park, &dest, &one_at_a_time()).unwrap();
    }
    println!("\nCOMPLETED");
}

/// Start the child, wait for it to park, SIGKILL it.
fn run_and_kill(root: &Path, dest: &Path, mode: &str) {
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "drive::tests_crash_kill::kill_child_entry", "--nocapture", "--test-threads=1"])
        .env("DRIVE_KILL_CHILD", format!("{}|{}|{mode}", root.display(), dest.display()))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let out = child.stdout.take().unwrap();
    let mut err = child.stderr.take().unwrap();
    let errs = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = std::io::Read::read_to_string(&mut err, &mut s);
        s
    });
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for l in std::io::BufReader::new(out).lines().map_while(std::result::Result::ok) {
            let _ = tx.send(l);
        }
    });
    loop {
        match rx.recv_timeout(Duration::from_secs(90)) {
            Ok(l) if l.trim().ends_with("PARKED") => break,
            Ok(l) if l.trim().ends_with("COMPLETED") => panic!("the child finished before the kill point"),
            Ok(_) => {}
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                panic!("the child never reached its kill point; its stderr:\n{}", errs.join().unwrap_or_default());
            }
        }
    }
    child.kill().unwrap(); // SIGKILL
    let st = child.wait().unwrap();
    assert!(!st.success(), "killed, not exited: {st:?}");
}

fn store() -> (tempfile::TempDir, PathBuf, crate::fs::FsBackend) {
    let t = tempfile::tempdir().unwrap();
    let root = t.path().join("store");
    let be = crate::fs::FsBackend::open(&root).unwrap();
    be.create_bucket(BK, &[]).unwrap();
    (t, root, be)
}

fn opts_at(t0: SystemTime, secs: u64) -> Options {
    Options { now: Some(t0 + Duration::from_secs(secs)), ..Default::default() }
}

/// No file in the drive (outside `.drive/` and temps) may hold anything but one of `allowed`.
fn assert_no_torn_files(d: &Path, allowed: &[(&str, &[&str])]) {
    for (rel, ok) in allowed {
        if let Ok(s) = std::fs::read_to_string(d.join(rel)) {
            assert!(ok.contains(&s.as_str()), "{rel} is torn: {s:?}");
        }
    }
}

/// After a kill and the restart, the stale-temp rules: fresh debris survives a real-clock open,
/// survives a clock 9 minutes on, and is reclaimed by a clock 11 minutes on. `in_flight` counts the
/// temps the killed run itself left: a download cut off part way has one.
fn assert_debris_reclaimed_by_age(be: &crate::fs::FsBackend, a: &Path, in_flight: usize) {
    for rel in DEBRIS {
        assert!(a.join(rel).exists(), "{rel}: the kill left it");
    }
    let t0 = SystemTime::now();
    assert_eq!(sync_down(be, a).unwrap().stale_tmp_removed, 0, "fresh debris is kept");
    assert_eq!(sync_down_with(be, a, &opts_at(t0, 9 * 60)).unwrap().stale_tmp_removed, 0, "9 min < the 10 min age");
    assert_eq!(sync_down_with(be, a, &opts_at(t0, 11 * 60)).unwrap().stale_tmp_removed, 3 + in_flight, "11 min > the 10 min age");
    for rel in DEBRIS {
        assert!(!a.join(rel).exists(), "{rel} should be reclaimed");
    }
}

/// `sync_up` killed after its Nth data write. Batch in path order: modify f0, modify f1, delete f2,
/// delete f3, create n0, create n1. 3 stops after f2's delete (before its tombstone), 5 after the
/// create of n0 (before the index is saved).
fn kill_sync_up(n: usize, pre: &str) {
    let (_t, root, be) = store();
    let r = Rig::new(&be, BK, pre);
    for i in 0..4 {
        r.seed(&format!("f{i}.txt"), &format!("orig f{i}"));
    }
    let a = r.join("a");
    let (e0, e1) = (r.etag("f0.txt"), r.etag("f1.txt"));
    wr(&a, "f0.txt", "f0 edited");
    wr(&a, "f1.txt", "f1 edited");
    std::fs::remove_file(a.join("f2.txt")).unwrap();
    std::fs::remove_file(a.join("f3.txt")).unwrap();
    wr(&a, "n0.txt", "new 0");
    wr(&a, "n1.txt", "new 1");

    run_and_kill(&root, &a, &format!("up:{n}"));

    // What the kill left: the writes before it landed whole, the rest did not, the index is the
    // pre-batch one and still parses.
    assert_eq!((r.text("f0.txt").as_deref(), r.text("f1.txt").as_deref()), (Some("f0 edited"), Some("f1 edited")));
    assert!(r.text("f2.txt").is_none() && r.text("n1.txt").is_none());
    assert_eq!(r.text("n0.txt").is_some(), n == 5);
    assert_eq!(r.tomb("f2.txt").is_some(), n == 5, "with 3 writes the kill came before f2's tombstone");
    let ix = Index::load(&a).unwrap().expect("index.json survives a SIGKILL, never half-written");
    assert!(ix.entries["f0.txt"].etag == e0 && ix.entries["f1.txt"].etag == e1 && ix.entries.contains_key("f2.txt"));
    assert_no_torn_files(&a, &[("f0.txt", &["f0 edited"]), ("f1.txt", &["f1 edited"]), ("n0.txt", &["new 0"]), ("n1.txt", &["new 1"])]);
    let landed = (r.etag("f0.txt"), r.etag("f1.txt"));

    // Restart: the scan finds the whole batch (debris is not a change) and finishes it.
    let ch = quiet_batch(&a);
    let paths: Vec<_> = ch.iter().map(|c| c.path.as_str()).collect();
    assert_eq!(paths, ["f0.txt", "f1.txt", "f2.txt", "f3.txt", "n0.txt", "n1.txt"], "temp debris is not a change");
    let up = sync_up(&be, &a).unwrap();
    assert!(up.conflicts.is_empty() && up.skipped.is_empty(), "{up:?}");
    assert_eq!((r.etag("f0.txt"), r.etag("f1.txt")), landed, "what landed before the kill is not uploaded again");
    assert_eq!((r.text("n0.txt").as_deref(), r.text("n1.txt").as_deref()), (Some("new 0"), Some("new 1")));
    assert!(r.text("f2.txt").is_none() && r.text("f3.txt").is_none());
    // f2's delete landed before the kill; its tombstone is lost to the crash window (known: the
    // deleter's name is not recorded) unless the kill came after it.
    assert!(r.tomb("f3.txt").is_some(), "f3's deletion is tombstoned by the restart");
    assert_eq!(r.tomb("f2.txt").is_some(), n == 5, "f2's tombstone is lost only when the kill came before it");

    // Index consistent with the store and with the tree: nothing pending.
    let ix = Index::load(&a).unwrap().unwrap();
    assert!(ix.entries.keys().all(|k| r.text(k).is_some()), "every index entry exists in the store");
    for (k, e) in &ix.entries {
        assert_eq!(e.etag, r.etag(k), "{k}: index etag matches the store");
    }
    assert!(!ix.entries.contains_key("f2.txt") && !ix.entries.contains_key("f3.txt"));
    assert!(ix.conflicts.is_empty() && scan(&a, &ix, &Default::default()).unwrap().changes.is_empty());
    assert!(be.list(BK, &format!("{pre}/")).unwrap().iter().all(|m| !m.key.contains(TMP_PREFIX)), "debris is never uploaded");
    // A second device sees one consistent state.
    let b = r.join("b");
    assert_eq!((rd(&b, "f0.txt"), rd(&b, "n1.txt")), ("f0 edited".to_owned(), "new 1".to_owned()));
    assert!(!b.join("f2.txt").exists() && !b.join("f3.txt").exists());

    assert_debris_reclaimed_by_age(&be, &a, 0);
}

#[test]
fn sigkill_sync_up_before_a_tombstone_recovers() {
    kill_sync_up(3, "ks1");
}

#[test]
fn sigkill_sync_up_after_a_create_landed_recovers() {
    kill_sync_up(5, "ks2");
}

/// `sync_down` killed after its 2nd fetch, with four remote changes pending.
#[test]
fn sigkill_sync_down_midway_recovers() {
    let (_t, root, be) = store();
    let r = Rig::new(&be, BK, "kd");
    for i in 0..4 {
        r.seed(&format!("f{i}.txt"), &format!("orig f{i}"));
    }
    let a = r.join("a");
    let before = Index::load(&a).unwrap().unwrap();
    for i in 0..4 {
        r.seed(&format!("f{i}.txt"), &format!("remote f{i}"));
    }

    run_and_kill(&root, &a, "down:2");

    let ix = Index::load(&a).unwrap().expect("index.json survives a SIGKILL");
    assert_eq!(ix.entries, before.entries, "the unsaved index is the pre-pull one");
    let allowed: Vec<(String, [String; 2])> = (0..4).map(|i| (format!("f{i}.txt"), [format!("orig f{i}"), format!("remote f{i}")])).collect();
    for (rel, ok) in &allowed {
        let s = rd(&a, rel);
        assert!(ok.contains(&s), "{rel} is torn: {s:?}");
    }

    // Restart: a plain pull finishes the job with no conflict and no lost file.
    let dn = sync_down(&be, &a).unwrap();
    assert!(dn.conflicts.is_empty(), "{dn:?}");
    for i in 0..4 {
        assert_eq!(rd(&a, &format!("f{i}.txt")), format!("remote f{i}"));
    }
    let ix = Index::load(&a).unwrap().unwrap();
    for (k, e) in &ix.entries {
        assert_eq!(e.etag, r.etag(k), "{k}: index etag matches the store");
    }
    assert!(ix.conflicts.is_empty() && scan(&a, &ix, &Default::default()).unwrap().changes.is_empty());
    // sync_down already ran once above, so the debris was seen then (fresh, kept): check it now.
    assert_debris_reclaimed_by_age(&be, &a, 1);
}
