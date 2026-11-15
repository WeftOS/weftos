//! Bucket-free tests for the drive core: capture/seal, recovery and the pure refresh apply step.
//! Correctness only; nothing here depends on timing.
use super::*;
#[cfg(unix)]
use std::os::unix::fs::{symlink, PermissionsExt};

fn scratch() -> PathBuf {
    std::env::var_os("SEEDDRIVE_TEST_DIR").map(PathBuf::from).unwrap_or_else(|| std::env::temp_dir().join("seeddrive-d1tests"))
}

struct Env {
    root: PathBuf,
    state: PathBuf,
}

fn env(name: &str) -> Env {
    let base = scratch().join(format!("drive-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let (root, state) = (base.join("root"), base.join("state"));
    std::fs::create_dir_all(&root).unwrap();
    Env { root, state }
}

fn open(e: &Env) -> Drive {
    Drive::open(&e.root, &e.state, "t", true).unwrap()
}

fn w(e: &Env, rel: &str, data: &[u8]) {
    let p = e.root.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, data).unwrap();
}

fn hh(d: &[u8]) -> String {
    shake_bytes(&[d])
}

fn set(paths: &[&str]) -> BTreeSet<String> {
    paths.iter().map(|s| s.to_string()).collect()
}

fn layers(e: &Env) -> Vec<LayerW> {
    let mut v: Vec<LayerW> = std::fs::read_dir(e.state.join("layers")).unwrap().flatten().filter_map(|f| serde_json::from_slice(&std::fs::read(f.path()).unwrap()).ok()).collect();
    v.sort_by(|a, b| a.name.cmp(&b.name));
    v
}

fn layer(e: &Env, name: &str) -> LayerW {
    layers(e).into_iter().find(|l| l.name == name).unwrap()
}

/// A drive with a few baseline files, already baseline-sealed (as `up --offline` does).
fn baseline(name: &str) -> (Env, Drive, String) {
    let e = env(name);
    w(&e, "a.txt", b"alpha\n");
    w(&e, "d/b.txt", b"bravo\n");
    w(&e, "d/c.txt", b"charlie\n");
    w(&e, "d2/x.txt", b"sibling\n");
    let mut d = open(&e);
    let l = d.capture(&BTreeSet::new(), true).unwrap().expect("baseline layer");
    (e, d, l)
}

fn ops_of(l: &LayerW) -> BTreeSet<(String, bool)> {
    l.ops.iter().map(|o| (o.path().to_string(), matches!(o, OpW::Put { .. }))).collect()
}

fn tree_of_idx(d: &Drive) -> Tree {
    d.ix.idx.iter().map(|(p, e)| (p.clone(), e.ent.clone())).collect()
}

// ---- capture / seal ----

#[test]
fn baseline_seals_everything_once_with_no_parent_layer() {
    let (e, d, l) = baseline("baseline");
    assert_eq!(layers(&e).len(), 1);
    assert_eq!(d.ix.layer, l);
    assert_eq!(layer(&e, &l).parents, vec![String::new()]);
    assert_eq!(d.ix.idx.len(), 4);
    assert_eq!(d.wal.path().metadata().unwrap().len(), 0, "ring is reset after the seal");
}

#[test]
fn no_changes_seals_nothing_even_after_a_touch() {
    let (e, mut d, _l0) = baseline("nochange");
    assert!(d.capture(&BTreeSet::new(), true).unwrap().is_none());
    assert!(d.capture(&set(&["a.txt", "d"]), false).unwrap().is_none());
    // touched, content identical: still no layer (hash equal), and the index learns the new mtime
    let f = std::fs::OpenOptions::new().write(true).open(e.root.join("a.txt")).unwrap();
    f.set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(5)).unwrap();
    drop(f);
    assert!(d.capture(&set(&["a.txt"]), false).unwrap().is_none());
    assert!(d.capture(&BTreeSet::new(), true).unwrap().is_none());
    assert_eq!(layers(&e).len(), 1);
    assert!(d.ix.pending.len() >= 4, "baseline paths are pending until a head covers them");
}

#[test]
fn parent_chain_is_the_previous_layer() {
    let (e, mut d, l0) = baseline("chain");
    w(&e, "a.txt", b"alpha v2\n");
    let l1 = d.capture(&set(&["a.txt"]), false).unwrap().unwrap();
    w(&e, "a.txt", b"alpha version three\n");
    let l2 = d.capture(&set(&["a.txt"]), false).unwrap().unwrap();
    assert_eq!(layer(&e, &l1).parents, vec![l0]);
    assert_eq!(layer(&e, &l2).parents, vec![l1]);
    assert_eq!(d.ix.layer, l2);
    // the layer verifies against the drive's key: name matches content
    let l = layer(&e, &l2);
    assert_eq!(layer_name(&l.parents, &l.meta, &l.ops), l.name);
}

#[test]
fn deleted_file_is_an_rm_and_unknown_missing_path_is_ignored() {
    let (e, mut d, _l0) = baseline("rm");
    std::fs::remove_file(e.root.join("d/b.txt")).unwrap();
    // the second path was never known and does not exist: no op, no panic
    let l = d.capture(&set(&["d/b.txt", "never/was.txt"]), false).unwrap().unwrap();
    assert_eq!(ops_of(&layer(&e, &l)), [("d/b.txt".to_string(), false)].into());
    assert!(!d.ix.idx.contains_key("d/b.txt"));
    assert!(d.ix.idx.contains_key("d/c.txt"));
    // nothing known, nothing there: no layer
    assert!(d.capture(&set(&["never/was.txt"]), false).unwrap().is_none());
}

#[test]
fn snapshot_of_a_missing_file_is_none() {
    let (_e, mut d, _l0) = baseline("snapmissing");
    assert!(d.snapshot("gone.txt").unwrap().is_none());
}

#[test]
fn file_deleted_after_the_scan_before_the_snapshot_becomes_rm() {
    // the scan sees a changed file, then it disappears while the snapshot clone is taken
    let (e, mut d, _l0) = baseline("vanish");
    w(&e, "a.txt", b"alpha edited\n");
    let victim = e.root.join("a.txt");
    d.snap_hook = Some(Box::new(move |_| {
        let _ = std::fs::remove_file(&victim);
    }));
    let l = d.capture(&set(&["a.txt"]), false).unwrap().unwrap();
    assert_eq!(ops_of(&layer(&e, &l)), [("a.txt".to_string(), false)].into());
    assert!(!d.ix.idx.contains_key("a.txt"));
    assert_eq!(std::fs::read_dir(e.state.join("snap")).unwrap().count(), 0, "no snapshot left behind");
}

#[test]
fn file_edited_between_clone_and_recheck_is_retried_and_hashes_the_new_content() {
    let (e, mut d, _l0) = baseline("retry");
    w(&e, "a.txt", b"first edit\n");
    let p = e.root.join("a.txt");
    d.snap_hook = Some(Box::new(move |attempt| {
        if attempt == 0 {
            std::fs::write(&p, b"second edit, a different length\n").unwrap();
        }
    }));
    let l = d.capture(&set(&["a.txt"]), false).unwrap().unwrap();
    let want = hh(b"second edit, a different length\n");
    match &layer(&e, &l).ops[0] {
        OpW::Put { path, ent } => {
            assert_eq!(path, "a.txt");
            assert_eq!(ent.hash, want, "the sealed hash is of the content that is on disk now");
        }
        o => panic!("unexpected op {o:?}"),
    }
    assert_eq!(d.ix.idx["a.txt"].ent.hash, want);
    assert_eq!(std::fs::read_dir(e.state.join("snap")).unwrap().count(), 0);
}

#[test]
fn file_that_never_settles_fails_the_capture_and_changes_nothing() {
    let (e, mut d, l0) = baseline("unsettled");
    let before_idx = d.ix.idx.clone();
    w(&e, "a.txt", b"x\n");
    let p = e.root.join("a.txt");
    let n = std::cell::Cell::new(0usize);
    d.snap_hook = Some(Box::new(move |_| {
        n.set(n.get() + 1);
        std::fs::write(&p, "y".repeat(n.get() + 10)).unwrap();
    }));
    let r = d.capture(&set(&["a.txt"]), false);
    assert!(r.is_err());
    assert_eq!(layers(&e).len(), 1, "no layer sealed");
    assert_eq!(d.ix.layer, l0);
    assert_eq!(d.ix.idx.len(), before_idx.len());
    assert!(d.ix.idx["d/b.txt"] == before_idx["d/b.txt"]);
    assert_eq!(std::fs::read_dir(e.state.join("snap")).unwrap().count(), 0, "no snapshot left behind");
    // once it settles, the next capture seals it
    d.snap_hook = None;
    assert!(d.capture(&set(&["a.txt"]), false).unwrap().is_some());
}

#[test]
fn rename_is_rm_plus_put_in_one_layer_without_new_blob_bytes() {
    let (e, mut d, _l0) = baseline("rename");
    std::fs::rename(e.root.join("a.txt"), e.root.join("renamed.txt")).unwrap();
    let appended = d.wal.appended;
    let l = d.capture(&set(&["a.txt", "renamed.txt"]), false).unwrap().unwrap();
    assert_eq!(ops_of(&layer(&e, &l)), [("a.txt".to_string(), false), ("renamed.txt".to_string(), true)].into());
    assert_eq!(d.wal.appended, appended, "the blob is already in the cache, nothing re-logged");
    assert!(!d.ix.idx.contains_key("a.txt"));
    assert_eq!(d.ix.idx["renamed.txt"].ent.hash, hh(b"alpha\n"));
}

#[test]
fn directory_rename_and_directory_removal() {
    let (e, mut d, _l0) = baseline("dirs");
    std::fs::rename(e.root.join("d"), e.root.join("moved")).unwrap();
    let l = d.capture(&set(&["d", "moved"]), false).unwrap().unwrap();
    assert_eq!(
        ops_of(&layer(&e, &l)),
        [("d/b.txt".to_string(), false), ("d/c.txt".to_string(), false), ("moved/b.txt".to_string(), true), ("moved/c.txt".to_string(), true)].into()
    );
    // removal: only the removed directory's files go; the sibling "d2" is not a prefix match for "d"
    std::fs::remove_dir_all(e.root.join("moved")).unwrap();
    let l2 = d.capture(&set(&["moved"]), false).unwrap().unwrap();
    assert_eq!(ops_of(&layer(&e, &l2)), [("moved/b.txt".to_string(), false), ("moved/c.txt".to_string(), false)].into());
    assert!(d.ix.idx.contains_key("d2/x.txt") && d.ix.idx.contains_key("a.txt"));
    // removing "d2" via its sibling-prefixed name must not touch anything else
    std::fs::remove_dir_all(e.root.join("d2")).unwrap();
    let l3 = d.capture(&set(&["d2"]), false).unwrap().unwrap();
    assert_eq!(ops_of(&layer(&e, &l3)), [("d2/x.txt".to_string(), false)].into());
}

#[test]
fn sibling_with_common_prefix_is_not_swept_by_a_directory_event() {
    let (e, mut d, _l0) = baseline("prefix");
    w(&e, "d/b.txt", b"bravo changed\n");
    // an event for "d" must not pull "d2/..." in as a candidate (and d2 is unchanged anyway)
    let l = d.capture(&set(&["d"]), false).unwrap().unwrap();
    assert_eq!(ops_of(&layer(&e, &l)), [("d/b.txt".to_string(), true)].into());
}

#[cfg(unix)]
#[test]
fn symlinks_are_captured_by_target_and_unchanged_ones_seal_nothing() {
    let (e, mut d, _l0) = baseline("symlink");
    let appended = d.wal.appended;
    symlink("a.txt", e.root.join("ln")).unwrap();
    symlink("does/not/exist", e.root.join("dangling")).unwrap();
    let l = d.capture(&set(&["ln", "dangling"]), false).unwrap().unwrap();
    for o in &layer(&e, &l).ops {
        match o {
            OpW::Put { path, ent } => {
                assert!(ent.link.is_some() && ent.hash.is_empty() && ent.mode == 0o777, "{path}: {ent:?}");
            }
            o => panic!("{o:?}"),
        }
    }
    assert_eq!(d.ix.idx["ln"].ent.link.as_deref(), Some("a.txt"));
    assert_eq!(d.wal.appended, appended, "symlinks never touch the ring");
    assert!(d.capture(&BTreeSet::new(), true).unwrap().is_none());
    // retarget: a Put with the new target
    std::fs::remove_file(e.root.join("ln")).unwrap();
    symlink("d/b.txt", e.root.join("ln")).unwrap();
    let l2 = d.capture(&set(&["ln"]), false).unwrap().unwrap();
    match &layer(&e, &l2).ops[0] {
        OpW::Put { ent, .. } => assert_eq!(ent.link.as_deref(), Some("d/b.txt")),
        o => panic!("{o:?}"),
    }
    // symlink replaced by a regular file with the target's name: a real Put with a hash
    std::fs::remove_file(e.root.join("ln")).unwrap();
    w(&e, "ln", b"now a file\n");
    let l3 = d.capture(&set(&["ln"]), false).unwrap().unwrap();
    match &layer(&e, &l3).ops[0] {
        OpW::Put { ent, .. } => assert!(ent.link.is_none() && ent.hash == hh(b"now a file\n")),
        o => panic!("{o:?}"),
    }
}

#[test]
fn empty_file_is_captured_and_survives_replay() {
    let (e, mut d, _l0) = baseline("emptyfile");
    w(&e, "empty", b"");
    let l = d.capture(&set(&["empty"]), false).unwrap().unwrap();
    match &layer(&e, &l).ops[0] {
        OpW::Put { ent, .. } => assert_eq!((ent.size, ent.hash.as_str()), (0, hh(b"").as_str())),
        o => panic!("{o:?}"),
    }
    assert!(cas_path(&d.cache, &hh(b"")).exists());
    assert!(d.capture(&BTreeSet::new(), true).unwrap().is_none());
    // growing from empty and shrinking to empty both seal
    w(&e, "empty", b"not empty\n");
    assert!(d.capture(&set(&["empty"]), false).unwrap().is_some());
    w(&e, "empty", b"");
    assert!(d.capture(&set(&["empty"]), false).unwrap().is_some());
}

#[test]
fn ignored_paths_are_never_captured() {
    let (e, mut d, _l0) = baseline("ignored");
    for p in [".git/config", ".git/objects/ab/cd", ".weft/state", "node_modules/x/index.js", "src/target/debug/out", ".next/cache", "pkg/.mesh/m"] {
        w(&e, p, b"ignored content\n");
    }
    // a name that merely contains an ignored word is not ignored
    w(&e, "target.txt", b"kept\n");
    assert!(d.capture(&BTreeSet::new(), true).unwrap().is_some());
    let idx: Vec<&String> = d.ix.idx.keys().collect();
    assert!(idx.iter().all(|k| !ignored(k)), "{idx:?}");
    assert!(d.ix.idx.contains_key("target.txt"));
    // dirty events on ignored paths are filtered, and deleting one is not an Rm
    assert!(d.capture(&set(&[".git/config", "node_modules/x/index.js"]), false).unwrap().is_none());
    std::fs::remove_dir_all(e.root.join("node_modules")).unwrap();
    assert!(d.capture(&BTreeSet::new(), true).unwrap().is_none());
    // a whole ignored directory named in the dirty set
    assert!(d.capture(&set(&[".git"]), false).unwrap().is_none());
}

#[test]
fn ring_small_max_boundary_small_below_big_at_and_above() {
    let (e, mut d, _l0) = baseline("boundary");
    let m = RING_SMALL_MAX as usize;
    for (name, n, ring) in [("below", m - 1, 1u64), ("exact", m, 0), ("above", m + 1, 0)] {
        let data = vec![name.as_bytes()[0]; n];
        w(&e, name, &data);
        let before = d.wal.appended;
        assert!(d.capture(&set(&[name]), false).unwrap().is_some());
        assert_eq!(d.wal.appended - before, ring, "{name}: ring appends");
        assert!(cas_path(&d.cache, &hh(&data)).exists(), "{name}: blob in the cache either way");
        assert_eq!(std::fs::read(cas_path(&d.cache, &hh(&data))).unwrap(), data);
        assert_eq!(d.wal.path().metadata().unwrap().len(), 0);
    }
    assert!(d.capture(&BTreeSet::new(), true).unwrap().is_none());
}

#[cfg(unix)]
#[test]
fn mode_change_alone_seals_and_exec_bits_normalise() {
    let (e, mut d, _l0) = baseline("mode");
    std::fs::set_permissions(e.root.join("a.txt"), std::fs::Permissions::from_mode(0o700)).unwrap();
    let l = d.capture(&set(&["a.txt"]), false).unwrap().unwrap();
    match &layer(&e, &l).ops[0] {
        OpW::Put { ent, .. } => assert_eq!(ent.mode, 0o755),
        o => panic!("{o:?}"),
    }
    std::fs::set_permissions(e.root.join("a.txt"), std::fs::Permissions::from_mode(0o750)).unwrap();
    assert!(d.capture(&set(&["a.txt"]), false).unwrap().is_none(), "0o750 and 0o700 both normalise to 0o755");
}

// ---- recovery ----

#[test]
fn crash_after_layer_saved_before_index_adopts_the_layer_exactly_once() {
    let (e, mut d, l0) = baseline("adopt");
    let stale_index = std::fs::read(e.state.join("index.json")).unwrap();
    w(&e, "a.txt", b"alpha after baseline\n");
    let l1 = d.capture(&set(&["a.txt"]), false).unwrap().unwrap();
    drop(d);
    // the crash: the layer file is on disk, the index.json still says l0
    std::fs::write(e.state.join("index.json"), &stale_index).unwrap();
    let mut d = open(&e);
    assert_eq!(d.ix.layer, l0);
    let r = d.recover(None).unwrap();
    assert_eq!(r["layers_adopted"], json!([l1.clone()]));
    assert_eq!(r["rescan_sealed"], Value::Null, "the file on disk already matches the adopted layer");
    assert_eq!(d.ix.layer, l1);
    assert_eq!(layers(&e).len(), 2);
    assert_eq!(d.ix.idx["a.txt"].ent.hash, hh(b"alpha after baseline\n"));
    // again, and from a freshly opened drive: nothing more to adopt, still no duplicate
    let r2 = d.recover(None).unwrap();
    assert_eq!(r2["layers_adopted"], json!([]));
    let mut d2 = open(&e);
    let r3 = d2.recover(None).unwrap();
    assert_eq!(r3["layers_adopted"], json!([]));
    assert_eq!(layers(&e).len(), 2);
    assert_eq!(d2.ix.idx.len(), 4, "no double index entry");
    let chk = d2.check(&[("a.txt".to_string(), hh(b"alpha after baseline\n"))].into()).unwrap();
    assert_eq!(chk["ok"], json!(1));
    assert_eq!(chk["duplicate_layers"], json!(0));
}

#[test]
fn crash_before_index_with_a_further_edit_chains_the_rescan_layer_on_the_adopted_one() {
    let (e, mut d, _l0) = baseline("adopt2");
    let stale_index = std::fs::read(e.state.join("index.json")).unwrap();
    w(&e, "a.txt", b"edit one\n");
    let l1 = d.capture(&set(&["a.txt"]), false).unwrap().unwrap();
    drop(d);
    std::fs::write(e.state.join("index.json"), &stale_index).unwrap();
    w(&e, "d/b.txt", b"edited while the daemon was down\n");
    let mut d = open(&e);
    let r = d.recover(None).unwrap();
    assert_eq!(r["layers_adopted"], json!([l1.clone()]));
    let l2 = r["rescan_sealed"].as_str().expect("rescan seals the offline edit").to_string();
    assert_eq!(layer(&e, &l2).parents, vec![l1]);
    assert_eq!(ops_of(&layer(&e, &l2)), [("d/b.txt".to_string(), true)].into());
}

#[test]
fn recover_restores_ring_blobs_once_and_resets_the_ring() {
    let (e, mut d, _l0) = baseline("ringreplay");
    let blobs: Vec<Vec<u8>> = vec![b"ring one".to_vec(), b"ring two, longer".to_vec()];
    for b in &blobs {
        d.wal.append(&hh(b), b).unwrap();
    }
    d.wal.commit().unwrap();
    drop(d);
    let mut d = open(&e);
    let r = d.recover(None).unwrap();
    assert_eq!((r["ring_records"].as_u64(), r["blobs_restored"].as_u64()), (Some(2), Some(2)));
    for b in &blobs {
        assert_eq!(std::fs::read(cas_path(&d.cache, &hh(b))).unwrap(), *b);
    }
    assert_eq!(d.wal.path().metadata().unwrap().len(), 0);
    let r2 = d.recover(None).unwrap();
    assert_eq!((r2["ring_records"].as_u64(), r2["blobs_restored"].as_u64()), (Some(0), Some(0)));
    assert_eq!(walk_count(&d.cache.join("cas")), 6, "4 baseline blobs plus 2 ring blobs, no duplicates");
}

fn walk_count(dir: &Path) -> usize {
    let mut n = 0;
    let mut st = vec![dir.to_path_buf()];
    while let Some(d) = st.pop() {
        for f in std::fs::read_dir(&d).into_iter().flatten().flatten() {
            if f.path().is_dir() {
                st.push(f.path());
            } else {
                n += 1;
            }
        }
    }
    n
}

#[test]
fn recover_refuses_a_ring_record_whose_data_does_not_match_its_hash() {
    let (e, d, _l0) = baseline("ringbad");
    let good = b"a good blob".to_vec();
    let bad_hash = hh(b"what the record claims to be");
    let path = d.wal.path().to_path_buf();
    drop(d);
    // good record, then a record with the wrong data for its hash, then another good one (lost behind the bad one)
    let mut raw = vec![];
    for (hash, data) in [(hh(&good), good.clone()), (bad_hash.clone(), b"but these are other bytes".to_vec()), (hh(b"tail"), b"tail".to_vec())] {
        raw.extend_from_slice(&0x5744_4c31u32.to_le_bytes());
        raw.extend_from_slice(hash.as_bytes());
        raw.extend_from_slice(&(data.len() as u32).to_le_bytes());
        raw.extend_from_slice(&data);
        while raw.len() % 8 != 0 {
            raw.push(0);
        }
    }
    std::fs::write(&path, raw).unwrap();
    let mut d = open(&e);
    let r = d.recover(None).unwrap();
    assert_eq!(r["blobs_restored"].as_u64(), Some(1));
    assert!(cas_path(&d.cache, &hh(&good)).exists());
    assert!(!cas_path(&d.cache, &bad_hash).exists(), "a record that fails its hash is never stored");
    assert!(!cas_path(&d.cache, &hh(b"but these are other bytes")).exists());
}

#[test]
fn recover_with_torn_ring_tail_and_a_crashed_capture_leaves_a_consistent_tree() {
    let (e, mut d, _l0) = baseline("torn");
    let data = b"survives\n".to_vec();
    d.wal.append(&hh(&data), &data).unwrap();
    d.wal.append(&hh(b"second record that gets torn"), b"second record that gets torn").unwrap();
    d.wal.commit().unwrap();
    let p = d.wal.path().to_path_buf();
    drop(d);
    let len = std::fs::metadata(&p).unwrap().len();
    std::fs::OpenOptions::new().write(true).open(&p).unwrap().set_len(len - 11).unwrap();
    let mut d = open(&e);
    let r = d.recover(None).unwrap();
    assert_eq!(r["ring_records"].as_u64(), Some(1));
    assert!(cas_path(&d.cache, &hh(&data)).exists());
    assert_eq!(d.wal.path().metadata().unwrap().len(), 0);
}

#[test]
fn baseline_capture_resets_a_ring_with_a_torn_tail_so_new_records_replay() {
    // crash before the very first layer: restart takes the "no layer yet" path and never runs recover(). A torn tail
    // left in the ring must not swallow the records the next capture appends.
    let e = env("staletorn");
    w(&e, "f.txt", b"first file\n");
    w(&e, "z.txt", b"z\n");
    let ring = e.state.join("wal").join("ring.log");
    std::fs::create_dir_all(ring.parent().unwrap()).unwrap();
    let mut torn = 0x5744_4c31u32.to_le_bytes().to_vec();
    torn.extend_from_slice(hh(b"x").as_bytes());
    torn.extend_from_slice(&1000u32.to_le_bytes());
    torn.extend_from_slice(b"short");
    std::fs::write(&ring, torn).unwrap();
    let mut d = open(&e);
    assert!(d.ix.layer.is_empty());
    // f.txt (first snapshot call) settles and is logged; z.txt never settles, so the capture fails with f.txt's record in the ring
    let zp = e.root.join("z.txt");
    let n = std::cell::Cell::new(0usize);
    d.snap_hook = Some(Box::new(move |_| {
        n.set(n.get() + 1);
        if n.get() >= 2 {
            std::fs::write(&zp, "q".repeat(n.get() + 10)).unwrap();
        }
    }));
    assert!(d.capture(&BTreeSet::new(), true).is_err());
    let recs = Wal::replay(d.wal.path()).unwrap();
    assert_eq!(recs.len(), 1, "the record appended after the stale torn tail is replayable");
    assert_eq!(recs[0].1, b"first file\n");
}

#[test]
fn refresh_intent_is_kept_when_there_is_no_bucket_to_redo_against() {
    let (e, mut d, _l0) = baseline("intent");
    std::fs::write(e.state.join("refresh.intent"), "some-head").unwrap();
    let r = d.recover(None).unwrap();
    assert_eq!(r["refresh_redone"], Value::Null);
    assert!(e.state.join("refresh.intent").exists(), "an unfinished refresh is not forgotten when offline");
}

// ---- refresh apply (pure step) ----

struct Up {
    e: Env,
    d: Drive,
    old: Tree,
}

/// Baseline: a.txt, b.txt, c.txt, e-neighbour "ab", dir/f, plus an ignored node_modules file on disk only.
fn refresh_env(name: &str) -> Up {
    let e = env(name);
    for (p, c) in [("a.txt", "A0\n"), ("b.txt", "B0\n"), ("c.txt", "C0\n"), ("dir/f.txt", "F0\n")] {
        w(&e, p, c.as_bytes());
    }
    w(&e, "node_modules/m/i.js", b"ignored local\n");
    let mut d = open(&e);
    d.capture(&BTreeSet::new(), true).unwrap();
    // a head has covered the baseline: nothing pending, as after a join
    d.ix.pending.clear();
    let old = tree_of_idx(&d);
    Up { e, d, old }
}

fn ent_for(content: &[u8]) -> Ent {
    Ent { mode: 0o644, size: content.len() as u64, hash: hh(content), link: None }
}

/// Put a blob in the cache and the file on disk, as the join would for a non-skipped path.
fn join_place(u: &Up, rel: &str, content: &[u8]) -> Ent {
    weftos_seed_store::s3::cas_write(&cas_path(&u.d.cache, &hh(content)), content).unwrap();
    w(&u.e, rel, content);
    ent_for(content)
}

fn cache_blob(u: &Up, content: &[u8]) {
    weftos_seed_store::s3::cas_write(&cas_path(&u.d.cache, &hh(content)), content).unwrap();
}

#[test]
fn refresh_unchanged_local_path_is_replaced_and_indexed_so_the_next_scan_is_quiet() {
    let mut u = refresh_env("rf-replace");
    let mut new = u.old.clone();
    new.insert("a.txt".into(), join_place(&u, "a.txt", b"A1 upstream\n"));
    let (placed, diverged) = u.d.apply_head_diff(&u.old.clone(), &new, &BTreeSet::new()).unwrap();
    assert_eq!((placed, diverged.len()), (1, 0));
    assert_eq!(u.d.ix.idx["a.txt"].ent, new["a.txt"]);
    assert_eq!(u.d.ix.idx["b.txt"].ent, u.old["b.txt"]);
    u.d.ix.layer = "head1".into();
    assert!(u.d.capture(&BTreeSet::new(), true).unwrap().is_none(), "an upstream-placed file is not a local edit");
}

#[test]
fn refresh_locally_changed_pending_path_is_skipped_and_marked_diverged() {
    let mut u = refresh_env("rf-diverge");
    // local edit of b.txt, sealed: now pending
    w(&u.e, "b.txt", b"B local edit\n");
    u.d.capture(&set(&["b.txt"]), false).unwrap().unwrap();
    assert!(u.d.ix.pending.contains("b.txt"));
    let pending = u.d.ix.pending.clone();
    // upstream changed b.txt too (the join skipped it: disk still has the local edit)
    let mut new = u.old.clone();
    cache_blob(&u, b"B upstream\n");
    new.insert("b.txt".into(), ent_for(b"B upstream\n"));
    let (_, diverged) = u.d.apply_head_diff(&u.old.clone(), &new, &pending).unwrap();
    assert_eq!(diverged, vec!["b.txt".to_string()]);
    assert_eq!(std::fs::read(u.e.root.join("b.txt")).unwrap(), b"B local edit\n", "the local file is untouched");
    assert_eq!(u.d.ix.idx["b.txt"].ent, new["b.txt"], "the index holds the new head's version as the base");
    assert_eq!(u.d.ix.idx["b.txt"].mtime_ns, -1, "forces a re-look");
    // re-seal on the new head: the local edit becomes a Put against it
    u.d.ix.layer = "head1".into();
    let l = u.d.capture(&diverged.iter().cloned().collect(), false).unwrap().unwrap();
    assert_eq!(layer(&u.e, &l).parents, vec!["head1".to_string()]);
    assert_eq!(ops_of(&layer(&u.e, &l)), [("b.txt".to_string(), true)].into());
}

#[test]
fn refresh_diverged_path_that_matches_upstream_reseals_nothing() {
    let mut u = refresh_env("rf-converge");
    w(&u.e, "b.txt", b"B same edit\n");
    u.d.capture(&set(&["b.txt"]), false).unwrap().unwrap();
    let pending = u.d.ix.pending.clone();
    let mut new = u.old.clone();
    cache_blob(&u, b"B same edit\n");
    new.insert("b.txt".into(), ent_for(b"B same edit\n"));
    let (_, diverged) = u.d.apply_head_diff(&u.old.clone(), &new, &pending).unwrap();
    assert_eq!(diverged, vec!["b.txt".to_string()]);
    u.d.ix.layer = "head1".into();
    assert!(u.d.capture(&diverged.iter().cloned().collect(), false).unwrap().is_none());
}

#[test]
fn refresh_path_deleted_upstream_unchanged_locally_leaves_the_index() {
    let mut u = refresh_env("rf-delete");
    std::fs::remove_file(u.e.root.join("c.txt")).unwrap(); // what the join does for a non-skipped Rm
    let mut new = u.old.clone();
    new.remove("c.txt");
    let (placed, diverged) = u.d.apply_head_diff(&u.old.clone(), &new, &BTreeSet::new()).unwrap();
    assert_eq!((placed, diverged.len()), (0, 0));
    assert!(!u.d.ix.idx.contains_key("c.txt"));
    u.d.ix.layer = "head1".into();
    assert!(u.d.capture(&BTreeSet::new(), true).unwrap().is_none(), "the delete is not re-sealed as a local change");
}

#[test]
fn refresh_path_deleted_upstream_but_edited_locally_is_diverged_and_resealed_as_a_put() {
    let mut u = refresh_env("rf-delete-edit");
    w(&u.e, "c.txt", b"C local edit\n");
    u.d.capture(&set(&["c.txt"]), false).unwrap().unwrap();
    let pending = u.d.ix.pending.clone();
    let mut new = u.old.clone();
    new.remove("c.txt");
    let (_, diverged) = u.d.apply_head_diff(&u.old.clone(), &new, &pending).unwrap();
    assert_eq!(diverged, vec!["c.txt".to_string()]);
    assert!(!u.d.ix.idx.contains_key("c.txt"), "upstream no longer has it");
    assert!(u.e.root.join("c.txt").exists(), "the local file is kept");
    u.d.ix.layer = "head1".into();
    let l = u.d.capture(&diverged.iter().cloned().collect(), false).unwrap().unwrap();
    assert_eq!(ops_of(&layer(&u.e, &l)), [("c.txt".to_string(), true)].into());
}

#[test]
fn refresh_never_touches_ignored_paths() {
    let mut u = refresh_env("rf-ignored");
    let before = std::fs::read(u.e.root.join("node_modules/m/i.js")).unwrap();
    let mut new = u.old.clone();
    // an upstream tree that (wrongly or not) carries ignored paths, changed, added and removed
    new.insert("node_modules/m/i.js".into(), ent_for(b"upstream ignored\n"));
    new.insert("target/out".into(), ent_for(b"built\n"));
    cache_blob(&u, b"upstream ignored\n");
    cache_blob(&u, b"built\n");
    let mut old = u.old.clone();
    old.insert("node_modules/m/gone.js".into(), ent_for(b"x"));
    let (placed, diverged) = u.d.apply_head_diff(&old, &new, &BTreeSet::new()).unwrap();
    assert_eq!((placed, diverged.len()), (0, 0));
    assert_eq!(std::fs::read(u.e.root.join("node_modules/m/i.js")).unwrap(), before);
    assert!(!u.e.root.join("target/out").exists());
    assert!(u.d.ix.idx.keys().all(|k| !git_ignored(k)));
    // an ignored path in the pending set is also not "diverged"
    let (_, dv) = u.d.apply_head_diff(&old, &new, &set(&["node_modules/m/i.js"])).unwrap();
    assert!(dv.is_empty());
}

#[test]
fn refresh_prefix_neighbour_of_a_pending_path_is_placed_by_the_apply_step() {
    // the join skips by string prefix: pending "a.txt" also made it skip "a.txt.bak". The apply step must place that one.
    let mut u = refresh_env("rf-prefix");
    w(&u.e, "a.txt", b"A local\n");
    u.d.capture(&set(&["a.txt"]), false).unwrap().unwrap();
    let pending = u.d.ix.pending.clone();
    let mut new = u.old.clone();
    cache_blob(&u, b"neighbour\n");
    new.insert("a.txt.bak".into(), ent_for(b"neighbour\n"));
    assert!(!u.e.root.join("a.txt.bak").exists(), "the join skipped it");
    let (placed, diverged) = u.d.apply_head_diff(&u.old.clone(), &new, &pending).unwrap();
    assert_eq!((placed, diverged.len()), (1, 0));
    assert_eq!(std::fs::read(u.e.root.join("a.txt.bak")).unwrap(), b"neighbour\n");
    assert_eq!(u.d.ix.idx["a.txt.bak"].ent, new["a.txt.bak"]);
    assert_eq!(std::fs::read(u.e.root.join("a.txt")).unwrap(), b"A local\n");
    // and its removal upstream is applied too
    let new2 = u.old.clone();
    let (_, dv) = u.d.apply_head_diff(&new, &new2, &pending).unwrap();
    assert!(dv.is_empty());
    assert!(!u.e.root.join("a.txt.bak").exists());
    assert!(!u.d.ix.idx.contains_key("a.txt.bak"));
}

#[test]
fn refresh_apply_is_idempotent_so_a_redo_after_a_crash_is_safe() {
    let mut u = refresh_env("rf-redo");
    w(&u.e, "b.txt", b"B local\n");
    u.d.capture(&set(&["b.txt"]), false).unwrap().unwrap();
    let pending = u.d.ix.pending.clone();
    let mut new = u.old.clone();
    new.insert("a.txt".into(), join_place(&u, "a.txt", b"A1\n"));
    cache_blob(&u, b"B up\n");
    new.insert("b.txt".into(), ent_for(b"B up\n"));
    new.insert("dir/new.txt".into(), join_place(&u, "dir/new.txt", b"new\n"));
    new.remove("c.txt");
    std::fs::remove_file(u.e.root.join("c.txt")).unwrap();
    let r1 = u.d.apply_head_diff(&u.old.clone(), &new, &pending).unwrap();
    let idx1: Vec<(String, Ent)> = u.d.ix.idx.iter().map(|(k, v)| (k.clone(), v.ent.clone())).collect();
    let r2 = u.d.apply_head_diff(&u.old.clone(), &new, &pending).unwrap();
    let idx2: Vec<(String, Ent)> = u.d.ix.idx.iter().map(|(k, v)| (k.clone(), v.ent.clone())).collect();
    assert_eq!(r1, r2);
    assert_eq!(idx1, idx2);
}

// ---- refresh redo (the interrupted join's files are not local edits) ----

fn put_tree(u: &Up, id: &str, t: &Tree) {
    let dir = u.d.cache.join("trees");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(format!("{id}.json")), serde_json::to_vec(t).unwrap()).unwrap();
}

/// refresh_env with the old head recorded as base "head0" and a new head "head1" = old + the given changes.
fn redo_env(name: &str, changes: &[(&str, Option<&[u8]>)]) -> (Up, Tree) {
    let mut u = refresh_env(name);
    u.d.ix.base = "head0".into();
    put_tree(&u, "head0", &u.old);
    let mut new = u.old.clone();
    for (p, c) in changes {
        match c {
            Some(c) => {
                cache_blob(&u, c);
                new.insert(p.to_string(), ent_for(c));
            }
            None => {
                new.remove(*p);
            }
        }
    }
    put_tree(&u, "head1", &new);
    (u, new)
}

fn heads(h: &[&str]) -> Vec<String> {
    h.iter().map(|s| s.to_string()).collect()
}

#[test]
fn redo_does_not_seal_files_the_interrupted_join_placed() {
    // was: partial_join_before_a_crash_looks_like_local_edits_to_the_pre_refresh_capture (the hazard, now fixed)
    let (mut u, new) = redo_env("rf-redo-placed", &[("a.txt", Some(b"A1 upstream\n")), ("dir/new.txt", Some(b"new\n"))]);
    join_place(&u, "a.txt", b"A1 upstream\n");
    join_place(&u, "dir/new.txt", b"new\n");
    let before = layers(&u.e).len();
    let (sealed, fp) = u.d.seal_before_refresh(&u.old.clone(), &heads(&["head1"]), &[]).unwrap();
    assert!(sealed.is_none(), "upstream content must not become a local layer");
    assert_eq!(layers(&u.e).len(), before);
    assert_eq!(fp, set(&["a.txt", "dir/new.txt"]));
    assert!(u.d.ix.pending.is_empty());
    u.d.settle_footprint(&fp, &new, &BTreeSet::new()).unwrap();
    assert_eq!(u.d.ix.idx["a.txt"].ent, new["a.txt"]);
    assert_eq!(u.d.ix.idx["dir/new.txt"].ent, new["dir/new.txt"]);
    u.d.ix.layer = "head1".into();
    assert!(u.d.capture(&BTreeSet::new(), true).unwrap().is_none(), "and the next scan is quiet");
}

#[test]
fn redo_without_the_fix_would_have_sealed_it_control() {
    // the plain pre-refresh capture still sees a placed file as a change: the exclusion is what protects it
    let (mut u, _) = redo_env("rf-redo-control", &[("a.txt", Some(b"A1 upstream\n"))]);
    join_place(&u, "a.txt", b"A1 upstream\n");
    assert!(u.d.capture(&BTreeSet::new(), true).unwrap().is_some());
}

#[test]
fn redo_keeps_a_user_edit_made_after_the_crash_to_a_path_the_join_would_change() {
    let (mut u, _) = redo_env("rf-redo-edit", &[("a.txt", Some(b"A1 upstream\n")), ("b.txt", Some(b"B1 upstream\n"))]);
    join_place(&u, "b.txt", b"B1 upstream\n"); // b placed by the join
    w(&u.e, "a.txt", b"A user edit after the crash\n"); // a: neither A0 nor A1
    let (sealed, fp) = u.d.seal_before_refresh(&u.old.clone(), &heads(&["head1"]), &[]).unwrap();
    let l = layer(&u.e, &sealed.expect("the user edit is sealed"));
    assert_eq!(ops_of(&l), [("a.txt".to_string(), true)].into(), "only the edit, not the placed b.txt");
    assert_eq!(l.parents.len(), 1, "sealed on the old chain, not on upstream");
    assert_eq!(fp, set(&["b.txt"]));
    assert!(u.d.ix.pending.contains("a.txt"), "so the redo's join skips it");
    assert_eq!(std::fs::read(u.e.root.join("a.txt")).unwrap(), b"A user edit after the crash\n");
}

#[test]
fn redo_edit_to_a_path_the_join_has_not_reached_yet_is_an_ordinary_local_edit() {
    let (mut u, _) = redo_env("rf-redo-unreached", &[("a.txt", Some(b"A1 upstream\n"))]);
    // disk still holds A0 = the old index content: nothing happened to it, nothing to protect
    let (sealed, fp) = u.d.seal_before_refresh(&u.old.clone(), &heads(&["head1"]), &[]).unwrap();
    assert!(sealed.is_none() && fp.is_empty());
    w(&u.e, "a.txt", b"A edited\n");
    let (sealed, fp) = u.d.seal_before_refresh(&u.old.clone(), &heads(&["head1"]), &[]).unwrap();
    assert!(sealed.is_some() && fp.is_empty());
}

#[test]
fn redo_treats_a_missing_or_torn_file_at_a_changed_path_as_the_joins_work_in_flight() {
    let (mut u, new) = redo_env("rf-redo-inflight", &[("a.txt", Some(b"A1 upstream and longer\n")), ("b.txt", Some(b"B1 upstream\n"))]);
    std::fs::remove_file(u.e.root.join("a.txt")).unwrap(); // join removed it, crashed before the copy
    w(&u.e, "b.txt", b"B1 up"); // copy cut short: a prefix of the new blob
    let (sealed, fp) = u.d.seal_before_refresh(&u.old.clone(), &heads(&["head1"]), &[]).unwrap();
    assert!(sealed.is_none(), "neither a delete nor a truncation is a local edit");
    assert_eq!(fp, set(&["a.txt", "b.txt"]));
    u.d.settle_footprint(&fp, &new, &BTreeSet::new()).unwrap();
    assert_eq!(std::fs::read(u.e.root.join("a.txt")).unwrap(), b"A1 upstream and longer\n");
    assert_eq!(std::fs::read(u.e.root.join("b.txt")).unwrap(), b"B1 upstream\n");
}

#[test]
fn redo_a_torn_looking_file_that_is_not_a_prefix_of_the_new_blob_is_a_local_edit() {
    let (mut u, _) = redo_env("rf-redo-notprefix", &[("b.txt", Some(b"B1 upstream\n"))]);
    w(&u.e, "b.txt", b"B1 other"); // shorter than the new blob but not its prefix
    let (sealed, fp) = u.d.seal_before_refresh(&u.old.clone(), &heads(&["head1"]), &[]).unwrap();
    assert!(sealed.is_some() && fp.is_empty());
}

#[test]
fn redo_upstream_delete_already_applied_is_not_sealed_as_a_local_delete() {
    let (mut u, new) = redo_env("rf-redo-rm", &[("c.txt", None)]);
    std::fs::remove_file(u.e.root.join("c.txt")).unwrap();
    let (sealed, fp) = u.d.seal_before_refresh(&u.old.clone(), &heads(&["head1"]), &[]).unwrap();
    assert!(sealed.is_none());
    assert_eq!(fp, set(&["c.txt"]));
    u.d.settle_footprint(&fp, &new, &BTreeSet::new()).unwrap();
    assert!(!u.d.ix.idx.contains_key("c.txt"));
}

#[test]
fn redo_a_file_recreated_after_an_upstream_delete_with_new_content_is_a_local_edit() {
    let (mut u, _) = redo_env("rf-redo-rm-edit", &[("c.txt", None)]);
    w(&u.e, "c.txt", b"C reborn\n");
    let (sealed, fp) = u.d.seal_before_refresh(&u.old.clone(), &heads(&["head1"]), &[]).unwrap();
    assert!(sealed.is_some() && fp.is_empty());
}

#[test]
fn redo_when_the_bucket_head_moved_on_settles_to_the_final_head() {
    // attempt 1 targeted head1 and placed a.txt; the bucket then moved to head2, which puts a.txt back to its old content
    let (mut u, _) = redo_env("rf-redo-moved", &[("a.txt", Some(b"A1 upstream\n"))]);
    join_place(&u, "a.txt", b"A1 upstream\n");
    let head2 = u.old.clone();
    put_tree(&u, "head2", &head2);
    let (sealed, fp) = u.d.seal_before_refresh(&u.old.clone(), &heads(&["head1", "head2"]), &[]).unwrap();
    assert!(sealed.is_none());
    u.d.settle_footprint(&fp, &head2, &BTreeSet::new()).unwrap();
    assert_eq!(std::fs::read(u.e.root.join("a.txt")).unwrap(), b"A0\n", "the file is restored to what head2 says");
    assert_eq!(u.d.ix.idx["a.txt"].ent, head2["a.txt"]);
}

#[test]
fn redo_pending_paths_are_never_in_the_footprint() {
    let (mut u, _) = redo_env("rf-redo-pending", &[("b.txt", Some(b"B1 upstream\n"))]);
    w(&u.e, "b.txt", b"B local sealed\n");
    u.d.capture(&set(&["b.txt"]), false).unwrap().unwrap();
    let (_, fp) = u.d.seal_before_refresh(&u.old.clone(), &heads(&["head1"]), &[]).unwrap();
    assert!(fp.is_empty());
    assert_eq!(std::fs::read(u.e.root.join("b.txt")).unwrap(), b"B local sealed\n");
}

#[test]
fn redo_settle_is_idempotent() {
    let (mut u, new) = redo_env("rf-redo-idem", &[("a.txt", Some(b"A1 upstream\n")), ("c.txt", None)]);
    join_place(&u, "a.txt", b"A1 upstream\n");
    std::fs::remove_file(u.e.root.join("c.txt")).unwrap();
    let (_, fp) = u.d.seal_before_refresh(&u.old.clone(), &heads(&["head1"]), &[]).unwrap();
    u.d.settle_footprint(&fp, &new, &BTreeSet::new()).unwrap();
    let i1: Vec<(String, Ent)> = u.d.ix.idx.iter().map(|(k, v)| (k.clone(), v.ent.clone())).collect();
    // the crash happens again and the redo runs from the top
    let (s2, fp2) = u.d.seal_before_refresh(&u.old.clone(), &heads(&["head1"]), &[]).unwrap();
    assert!(s2.is_none());
    u.d.settle_footprint(&fp2, &new, &BTreeSet::new()).unwrap();
    let i2: Vec<(String, Ent)> = u.d.ix.idx.iter().map(|(k, v)| (k.clone(), v.ent.clone())).collect();
    assert_eq!(i1, i2);
    assert_eq!(fp, fp2);
}

#[test]
fn redo_intent_is_dropped_when_the_index_already_moved_on_and_legacy_intents_still_read() {
    let (mut u, _) = redo_env("rf-redo-intent", &[]);
    let ip = u.e.state.join("refresh.intent");
    // completed refresh whose intent file was not removed (crash between save_index and the unlink)
    std::fs::write(&ip, serde_json::to_vec(&RefreshIntent { heads: heads(&["head1"]), old_base: "older".into(), old_layer: "x".into(), pending: vec![], ..Default::default() }).unwrap()).unwrap();
    assert!(u.d.load_redo().is_none());
    assert!(!ip.exists());
    // legacy format: the bare head id
    std::fs::write(&ip, "head1").unwrap();
    let r = u.d.load_redo().expect("legacy intent");
    assert_eq!((r.heads, r.old_base), (heads(&["head1"]), "head0".to_string()));
    // a current intent round-trips
    std::fs::write(&ip, serde_json::to_vec(&RefreshIntent { heads: heads(&["head1", "head2"]), old_base: "head0".into(), old_layer: "L".into(), pending: vec!["p".into()], ..Default::default() }).unwrap()).unwrap();
    let r = u.d.load_redo().unwrap();
    assert_eq!((r.heads.len(), r.pending), (2, vec!["p".to_string()]));
}

#[test]
fn torn_tree_cache_files_from_a_killed_join_are_scrubbed_and_good_ones_kept() {
    let (u, _) = redo_env("rf-scrub", &[]);
    let dir = u.d.cache.join("trees");
    std::fs::write(dir.join("zero.json"), b"").unwrap();
    std::fs::write(dir.join("half.json"), b"{\"a.txt\":{\"mode\":4").unwrap();
    assert_eq!(u.d.scrub_tree_cache(), 2);
    assert!(!dir.join("zero.json").exists() && !dir.join("half.json").exists());
    assert!(dir.join("head0.json").exists() && dir.join("head1.json").exists());
    assert_eq!(u.d.scrub_tree_cache(), 0);
}

#[test]
fn refresh_reseal_over_a_remote_edit_when_the_own_layer_was_not_refreshed_onto_first_documents_the_revert() {
    // Documents (does not fix; unrelated to the redo change): b.txt is pending (own layer sealed, maybe even published in
    // the new head). A later remote edit to b.txt is in the same new head. The apply step cannot tell "head = own layer +
    // later remote edit" from "head = concurrent remote edit", so it keeps the local file and re-seals it: the remote edit is reverted.
    let mut u = refresh_env("rf-own-then-remote");
    w(&u.e, "b.txt", b"B local\n");
    u.d.capture(&set(&["b.txt"]), false).unwrap().unwrap();
    let pending = u.d.ix.pending.clone();
    let mut new = u.old.clone();
    cache_blob(&u, b"B remote edit after our layer\n");
    new.insert("b.txt".into(), ent_for(b"B remote edit after our layer\n"));
    let (_, diverged) = u.d.apply_head_diff(&u.old.clone(), &new, &pending).unwrap();
    u.d.ix.layer = "head1".into();
    let l = u.d.capture(&diverged.iter().cloned().collect(), false).unwrap();
    assert!(l.is_some(), "the local content is re-sealed over the remote edit (a fix needs the head's lineage to show our layer)");
}

#[test]
fn redo_drops_cached_target_trees_but_keeps_the_base_tree() {
    let (u, _) = redo_env("rf-droptrees", &[("a.txt", Some(b"A1\n"))]);
    u.d.drop_target_trees(&heads(&["head1"]), "head0");
    assert!(!u.d.cache.join("trees/head1.json").exists());
    assert!(u.d.cache.join("trees/head0.json").exists());
    u.d.drop_target_trees(&heads(&["head0"]), "head0");
    assert!(u.d.cache.join("trees/head0.json").exists(), "the base is never dropped");
}

// ---- D1-1 head lineage: LocalWins (A) against RecordConflicts (B) ----

/// b.txt pending (own layer sealed "B local"), then the new head carries `head_b` for b.txt. Returns the diverged re-seal
/// result and leaves `conflicts_found` set by the apply step.
fn lineage_run(u: &mut Up, head_b: Option<&[u8]>) -> (Vec<String>, Option<String>) {
    w(&u.e, "b.txt", b"B local\n");
    u.d.capture(&set(&["b.txt"]), false).unwrap().unwrap();
    let pending = u.d.ix.pending.clone();
    let mut new = u.old.clone();
    match head_b {
        Some(c) => {
            cache_blob(u, c);
            new.insert("b.txt".into(), ent_for(c));
        }
        None => {
            new.remove("b.txt");
        }
    }
    let (_, diverged) = u.d.apply_head_diff(&u.old.clone(), &new, &pending).unwrap();
    u.d.ix.layer = "head1".into();
    let l = u.d.capture(&diverged.iter().cloned().collect(), false).unwrap();
    (diverged, l)
}

#[test]
fn lineage_a_own_layer_then_remote_edit_is_reverted_with_no_record() {
    let mut u = refresh_env("lin-a");
    u.d.policy.lineage = LineagePolicy::LocalWins;
    let (_, l) = lineage_run(&mut u, Some(b"B remote edit after our layer\n"));
    let l = layer(&u.e, &l.expect("re-sealed over the head"));
    let put = l.ops.iter().find_map(|o| if let OpW::Put { ent, .. } = o { Some(ent.hash.clone()) } else { None }).unwrap();
    assert_eq!(put, hh(b"B local\n"), "the head's remote edit is replaced by the local content");
    assert!(u.d.conflicts_found.is_empty(), "and nothing records that it happened");
}

#[test]
fn lineage_b_own_layer_then_remote_edit_is_recorded_and_the_local_edit_is_kept() {
    let mut u = refresh_env("lin-b");
    assert_eq!(DEFAULT_POLICY.lineage, LineagePolicy::RecordConflicts, "the recommended lineage policy is the default");
    u.d.policy.lineage = LineagePolicy::RecordConflicts;
    let (div, l) = lineage_run(&mut u, Some(b"B remote edit after our layer\n"));
    assert_eq!(div, vec!["b.txt".to_string()]);
    assert_eq!(u.d.conflicts_found, vec![Conflict { path: "b.txt".into(), old: Some(hh(b"B0\n")), own: Some(hh(b"B local\n")), head: Some(hh(b"B remote edit after our layer\n")), own_known: true, head_ref: u.d.ix.base.clone() }]);
    assert!(l.is_some(), "the local edit is still sealed (never lost)");
    assert_eq!(std::fs::read(u.e.root.join("b.txt")).unwrap(), b"B local\n");
    assert!(cas_path(&u.d.cache, &hh(b"B remote edit after our layer\n")).exists(), "the remote blob stays in the cache");
    u.d.persist_conflicts("head1").unwrap();
    let line = std::fs::read_to_string(u.e.state.join("conflicts.jsonl")).unwrap();
    let c: Conflict = serde_json::from_str(line.trim()).unwrap();
    assert_eq!((c.path.as_str(), c.head_ref.as_str(), c.head), ("b.txt", "head1", Some(hh(b"B remote edit after our layer\n"))));
}

#[test]
fn lineage_b_head_that_holds_only_our_own_layer_is_not_a_conflict() {
    let mut u = refresh_env("lin-b-own");
    u.d.policy.lineage = LineagePolicy::RecordConflicts;
    let (div, l) = lineage_run(&mut u, Some(b"B local\n"));
    assert_eq!(div, vec!["b.txt".to_string()]);
    assert!(u.d.conflicts_found.is_empty());
    assert!(l.is_none(), "nothing to re-seal either");
}

#[test]
fn lineage_b_concurrent_remote_edit_is_recorded_too() {
    let mut u = refresh_env("lin-b-conc");
    u.d.policy.lineage = LineagePolicy::RecordConflicts;
    let (_, l) = lineage_run(&mut u, Some(b"B upstream\n"));
    assert_eq!(u.d.conflicts_found.len(), 1);
    assert!(l.is_some());
}

#[test]
fn lineage_b_remote_delete_over_a_local_edit_is_recorded_and_the_edit_is_resealed() {
    let mut u = refresh_env("lin-b-rm");
    u.d.policy.lineage = LineagePolicy::RecordConflicts;
    let (_, l) = lineage_run(&mut u, None);
    assert_eq!(u.d.conflicts_found.len(), 1);
    assert_eq!((u.d.conflicts_found[0].head.clone(), u.d.conflicts_found[0].own.clone()), (None, Some(hh(b"B local\n"))));
    assert!(l.is_some());
}

#[test]
fn lineage_b_both_sides_deleted_is_not_a_conflict() {
    let mut u = refresh_env("lin-b-rm-rm");
    u.d.policy.lineage = LineagePolicy::RecordConflicts;
    std::fs::remove_file(u.e.root.join("c.txt")).unwrap();
    u.d.capture(&set(&["c.txt"]), false).unwrap().unwrap();
    let pending = u.d.ix.pending.clone();
    let mut new = u.old.clone();
    new.remove("c.txt");
    u.d.apply_head_diff(&u.old.clone(), &new, &pending).unwrap();
    assert!(u.d.conflicts_found.is_empty());
}

#[test]
fn lineage_b_a_pending_path_with_no_sealed_record_is_recorded_as_unknown() {
    let mut u = refresh_env("lin-b-unknown");
    u.d.policy.lineage = LineagePolicy::RecordConflicts;
    u.d.ix.sealed.clear();
    let pending = set(&["b.txt"]); // e.g. carried over from an old intent: the drive never saw its own seal
    let mut new = u.old.clone();
    cache_blob(&u, b"B up\n");
    new.insert("b.txt".into(), ent_for(b"B up\n"));
    u.d.apply_head_diff(&u.old.clone(), &new, &pending).unwrap();
    assert_eq!(u.d.conflicts_found.len(), 1);
    assert!(!u.d.conflicts_found[0].own_known);
}

#[test]
fn sealed_record_follows_the_latest_seal_survives_a_reload_and_an_old_index_still_loads() {
    let mut u = refresh_env("lin-sealed");
    w(&u.e, "b.txt", b"B one\n");
    u.d.capture(&set(&["b.txt"]), false).unwrap().unwrap();
    w(&u.e, "b.txt", b"B two\n");
    u.d.capture(&set(&["b.txt"]), false).unwrap().unwrap();
    std::fs::remove_file(u.e.root.join("c.txt")).unwrap();
    u.d.capture(&set(&["c.txt"]), false).unwrap().unwrap();
    let d2 = open(&u.e);
    assert_eq!(d2.ix.sealed["b.txt"].as_ref().map(|e| e.hash.clone()), Some(hh(b"B two\n")));
    assert_eq!(d2.ix.sealed["c.txt"], None);
    let mut v: Value = serde_json::from_slice(&std::fs::read(u.e.state.join("index.json")).unwrap()).unwrap();
    v.as_object_mut().unwrap().remove("sealed");
    std::fs::write(u.e.state.join("index.json"), serde_json::to_vec(&v).unwrap()).unwrap();
    assert!(open(&u.e).ix.sealed.is_empty(), "an index from before D1-1 loads with no record");
}

// ---- D1-2 redo: Heuristic (A) against Strict (B) ----

#[test]
fn redo_a_user_truncation_to_a_prefix_of_the_new_blob_is_lost_under_the_heuristic() {
    for (name, cut) in [("rf-trunc-a", &b"B1 up"[..]), ("rf-trunc-a0", &b""[..])] {
        let (mut u, new) = redo_env(name, &[("b.txt", Some(b"B1 upstream\n"))]);
        w(&u.e, "b.txt", cut); // the user truncates after the crash
        let (sealed, fp) = u.d.seal_before_refresh(&u.old.clone(), &heads(&["head1"]), &[]).unwrap();
        assert!(sealed.is_none(), "taken as an interrupted copy, not sealed");
        assert_eq!(fp, set(&["b.txt"]));
        u.d.settle_footprint(&fp, &new, &BTreeSet::new()).unwrap();
        assert_eq!(std::fs::read(u.e.root.join("b.txt")).unwrap(), b"B1 upstream\n", "the truncation is overwritten");
    }
}

#[test]
fn redo_a_user_truncation_to_a_prefix_of_the_new_blob_is_kept_under_strict() {
    for (name, cut) in [("rf-trunc-b", &b"B1 up"[..]), ("rf-trunc-b0", &b""[..])] {
        let (mut u, _) = redo_env(name, &[("b.txt", Some(b"B1 upstream\n"))]);
        w(&u.e, "b.txt", cut);
        let (sealed, fp) = u.d.seal_before_refresh_with(&u.old.clone(), &heads(&["head1"]), &[], true).unwrap();
        let l = layer(&u.e, &sealed.expect("sealed as a local edit"));
        assert_eq!(ops_of(&l), [("b.txt".to_string(), true)].into());
        assert!(fp.is_empty() && u.d.ix.pending.contains("b.txt"), "so the redo's join skips it");
        assert_eq!(std::fs::read(u.e.root.join("b.txt")).unwrap(), cut);
    }
}

#[test]
fn redo_a_user_delete_after_the_crash_is_replaced_under_the_heuristic() {
    let (mut u, new) = redo_env("rf-del-a", &[("b.txt", Some(b"B1 upstream\n"))]);
    std::fs::remove_file(u.e.root.join("b.txt")).unwrap(); // the user deletes b.txt after the crash
    let (sealed, fp) = u.d.seal_before_refresh(&u.old.clone(), &heads(&["head1"]), &[]).unwrap();
    assert!(sealed.is_none() && fp == set(&["b.txt"]));
    u.d.settle_footprint(&fp, &new, &BTreeSet::new()).unwrap();
    assert!(u.e.root.join("b.txt").exists(), "re-placed: the delete is lost");
}

#[test]
fn redo_a_user_delete_after_the_crash_is_kept_under_strict() {
    let (mut u, _) = redo_env("rf-del-b", &[("b.txt", Some(b"B1 upstream\n"))]);
    std::fs::remove_file(u.e.root.join("b.txt")).unwrap();
    let (sealed, fp) = u.d.seal_before_refresh_with(&u.old.clone(), &heads(&["head1"]), &[], true).unwrap();
    let l = layer(&u.e, &sealed.expect("the delete is sealed"));
    assert_eq!(ops_of(&l), [("b.txt".to_string(), false)].into());
    assert!(fp.is_empty() && !u.e.root.join("b.txt").exists());
}

#[test]
fn redo_strict_still_treats_a_complete_placed_file_and_an_applied_upstream_delete_as_the_joins_work() {
    let (mut u, new) = redo_env("rf-strict-ok", &[("a.txt", Some(b"A1 upstream\n")), ("c.txt", None), ("dir/new.txt", Some(b"new\n"))]);
    join_place(&u, "a.txt", b"A1 upstream\n");
    std::fs::remove_file(u.e.root.join("c.txt")).unwrap();
    // dir/new.txt was never placed: with atomic placement that means untouched, which is simply absent and not an edit
    let (sealed, fp) = u.d.seal_before_refresh_with(&u.old.clone(), &heads(&["head1"]), &[], true).unwrap();
    assert!(sealed.is_none(), "neither is sealed as a local change");
    assert_eq!(fp, set(&["a.txt", "c.txt"]));
    u.d.settle_footprint(&fp, &new, &BTreeSet::new()).unwrap();
    assert!(!u.d.ix.idx.contains_key("c.txt") && u.d.ix.idx["a.txt"].ent == new["a.txt"]);
}

#[test]
fn redo_strict_without_the_atomic_marker_falls_back_to_the_heuristic() {
    // an intent written by policy A: the mock's non-atomic placement may have torn the file, so the marker decides
    let (mut u, _) = redo_env("rf-strict-nomark", &[("b.txt", Some(b"B1 upstream\n"))]);
    w(&u.e, "b.txt", b"B1 up");
    let (sealed, fp) = u.d.seal_before_refresh_with(&u.old.clone(), &heads(&["head1"]), &[], false).unwrap();
    assert!(sealed.is_none() && fp == set(&["b.txt"]));
    let i: RefreshIntent = serde_json::from_str(r#"{"heads":["h"],"old_base":"b","old_layer":"l","pending":[]}"#).unwrap();
    assert!(!i.atomic, "an intent from before D1-2 reads as not atomic");
}

#[cfg(unix)]
#[test]
fn place_atomic_leaves_no_torn_destination_no_stray_file_and_a_quiet_scan() {
    let mut u = refresh_env("place-atomic");
    let content = vec![b'x'; 300_000];
    cache_blob(&u, &content);
    let mut ent = ent_for(&content);
    ent.mode = 0o755;
    let dst = u.e.root.join("a.txt");
    let before = std::fs::read(&dst).unwrap();
    assert_eq!(before, b"A0\n");
    u.d.place_atomic(&ent, &dst).unwrap();
    assert_eq!(std::fs::read(&dst).unwrap(), content);
    assert_eq!(std::fs::metadata(&dst).unwrap().permissions().mode() & 0o777, 0o755);
    assert_eq!(std::fs::read_dir(u.d.tmp_dir()).unwrap().count(), 0, "the temp name is renamed away");
    // a temp left by a crash sits under .weft and is never captured
    std::fs::write(u.d.tmp_dir().join("9-9"), b"half").unwrap();
    let mut lk = ent_for(b"");
    lk.link = Some("a.txt".into());
    u.d.place_atomic(&lk, &u.e.root.join("ln")).unwrap();
    assert_eq!(std::fs::read_link(u.e.root.join("ln")).unwrap().to_string_lossy(), "a.txt");
    let sealed = u.d.capture(&BTreeSet::new(), true).unwrap().map(|n| ops_of(&layer(&u.e, &n)));
    assert_eq!(sealed, Some([("a.txt".to_string(), true), ("ln".to_string(), true)].into()), "only the placed entries, no temp file");
}

#[test]
fn place_diff_atomic_places_puts_removes_rms_and_leaves_pending_alone() {
    let mut u = refresh_env("place-diff");
    let mut new = u.old.clone();
    for (p, c) in [("a.txt", &b"A1\n"[..]), ("dir/n.txt", &b"N\n"[..]), ("b.txt", &b"B1\n"[..])] {
        cache_blob(&u, c);
        new.insert(p.into(), ent_for(c));
    }
    new.remove("c.txt");
    w(&u.e, "b.txt", b"B local\n");
    let n = u.d.place_diff_atomic(&u.old.clone(), &new, &set(&["b.txt"])).unwrap();
    assert_eq!(n, 2);
    assert_eq!(std::fs::read(u.e.root.join("a.txt")).unwrap(), b"A1\n");
    assert_eq!(std::fs::read(u.e.root.join("dir/n.txt")).unwrap(), b"N\n");
    assert!(!u.e.root.join("c.txt").exists());
    assert_eq!(std::fs::read(u.e.root.join("b.txt")).unwrap(), b"B local\n");
    assert!(u.e.root.join("node_modules/m/i.js").exists());
}
