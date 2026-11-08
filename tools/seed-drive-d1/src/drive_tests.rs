//! Bucket-free tests for the drive core: capture/seal, recovery and the pure refresh apply step.
//! Correctness only; nothing here depends on timing.
use super::*;
use std::os::unix::fs::symlink;

const SCRATCH: &str = "/private/tmp/claude-501/-Volumes-ai-models-weftos-worktrees-adr131-d1/b2e8bed5-f642-4628-b82e-2213013d0253/scratchpad/d1tests";

struct Env {
    root: PathBuf,
    state: PathBuf,
}

fn env(name: &str) -> Env {
    let base = PathBuf::from(SCRATCH).join(format!("drive-{name}-{}", std::process::id()));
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
    weftos_mesh_mock::s3::cas_write(&cas_path(&u.d.cache, &hh(content)), content).unwrap();
    w(&u.e, rel, content);
    ent_for(content)
}

fn cache_blob(u: &Up, content: &[u8]) {
    weftos_mesh_mock::s3::cas_write(&cas_path(&u.d.cache, &hh(content)), content).unwrap();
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

#[test]
fn partial_join_before_a_crash_looks_like_local_edits_to_the_pre_refresh_capture() {
    // Documents (does not fix) a redo hazard: refresh() seals local edits first. If the previous attempt crashed after the
    // join placed new-head files but before the index was saved, the redo's capture(full) sees those placed files as
    // local edits and seals them as a layer on the old head.
    let mut u = refresh_env("rf-partial");
    join_place(&u, "a.txt", b"A1 placed by the interrupted join\n");
    let sealed = u.d.capture(&BTreeSet::new(), true).unwrap();
    assert!(sealed.is_some(), "the placed file is sealed as if the user had written it");
}
