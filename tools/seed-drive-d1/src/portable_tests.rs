//! Tests that run on every platform, Windows included: a drive joined from a loopback store (`urls:` auth), edited, sealed,
//! recovered and refreshed; the write-ahead log's offsets; atomic placement over an existing file; the Windows symlink copy
//! fallback on and off; and the Windows path refusals. Nothing here depends on timing or on a unix-only call.
use super::*;
use crate::test_bucket::{self, Bucket};

fn scratch() -> PathBuf {
    std::env::var_os("SEEDDRIVE_TEST_DIR").map(PathBuf::from).unwrap_or_else(|| std::env::temp_dir().join("seeddrive-d1tests"))
}

fn dir(name: &str) -> PathBuf {
    let d = scratch().join(format!("portable-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn hh(d: &[u8]) -> String {
    shake_bytes(&[d])
}

fn set(paths: &[&str]) -> BTreeSet<String> {
    paths.iter().map(|s| s.to_string()).collect()
}

fn w(root: &Path, rel: &str, data: &[u8]) {
    let p = root.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(&p, data).unwrap(); // in place: the join must not share an inode with the blob
}

fn gcs(b: &Bucket, d: &Path, ids: &[u8]) -> Gcs {
    Gcs::new("loopback", &format!("urls:{}", b.urls_file(d, ids).display())).unwrap()
}

fn layers(state: &Path) -> Vec<LayerW> {
    let mut v: Vec<LayerW> = std::fs::read_dir(state.join("layers")).unwrap().flatten().filter_map(|f| serde_json::from_slice(&std::fs::read(f.path()).unwrap()).ok()).collect();
    v.sort_by(|a, b| a.name.cmp(&b.name));
    v
}

fn ops(l: &LayerW) -> BTreeSet<(String, bool)> {
    l.ops.iter().map(|o| (o.path().to_string(), matches!(o, OpW::Put { .. }))).collect()
}

const FILES: &[(&str, &[u8], u32)] = &[("README.md", b"hello\n", 0o644), ("src/lib.rs", b"fn main() {}\n", 0o644), ("src/copy.rs", b"fn main() {}\n", 0o644), ("bin/run.sh", b"#!/bin/sh\necho hi\n", 0o755), ("old.txt", b"old\n", 0o644)];

/// A drive cold-joined from a one-head loopback store into `<dir>/root`.
fn joined(name: &str, files: &[(&str, &[u8], u32)], links: &[(&str, &str)], link_copy: bool) -> (PathBuf, Drive, Bucket, Gcs) {
    let d = dir(name);
    let b = test_bucket::start();
    b.publish(1, files, links);
    let g = gcs(&b, &d, &[1, 2]);
    let mut dr = Drive::open(&d.join("root"), &d.join("state"), "t", true).unwrap();
    dr.lab_verify = true; // the lab escape, per drive: the environment is shared with the verify_policy tests
    dr.link_copy = link_copy;
    dr.cold_join(&g).unwrap();
    (d, dr, b, g)
}

#[test]
fn join_edit_seal_reopen_and_a_quiet_scan() {
    let (d, mut dr, _b, _g) = joined("seal", FILES, &[], false);
    let root = d.join("root");
    assert_eq!(std::fs::read(root.join("src/lib.rs")).unwrap(), b"fn main() {}\n");
    assert_eq!(dr.ix.idx.len(), FILES.len());
    assert!(dr.ix.idx.keys().all(|k| !k.contains('\\')), "manifest paths stay '/' separated: {:?}", dr.ix.idx.keys());
    // the exec bit: kept by the join on unix, not representable on Windows; either way the bucket's 0o755 is what is indexed
    assert_eq!(dr.ix.idx["bin/run.sh"].ent.mode, 0o755);
    assert!(dr.capture(&BTreeSet::new(), true).unwrap().is_none(), "a freshly joined tree scans quiet (no phantom mode change on Windows)");
    // edit, add under a new directory (found by the directory path a watcher reports), delete
    w(&root, "src/lib.rs", b"fn main() { println!(); }\n");
    w(&root, "new/deep/file.txt", b"fresh\n");
    w(&root, "bin/run.sh", b"#!/bin/sh\necho changed\n");
    std::fs::remove_file(root.join("README.md")).unwrap();
    let name = dr.capture(&set(&["src/lib.rs", "new", "bin/run.sh", "README.md"]), false).unwrap().expect("a layer is sealed");
    let l = layers(&d.join("state")).into_iter().find(|l| l.name == name).unwrap();
    assert_eq!(ops(&l), [("src/lib.rs", true), ("new/deep/file.txt", true), ("bin/run.sh", true), ("README.md", false)].map(|(p, b)| (p.to_string(), b)).into());
    let run = l.ops.iter().find_map(|o| match o { OpW::Put { path, ent } if path == "bin/run.sh" => Some(ent.clone()), _ => None }).unwrap();
    assert_eq!(run.mode, 0o755, "an edited executable keeps its recorded mode");
    assert_eq!(std::fs::metadata(dr.wal.path()).unwrap().len(), 0, "the write-ahead log is reset once the layer is saved");
    let again = dr.capture(&BTreeSet::new(), true).unwrap();
    assert!(again.is_none(), "a second scan finds nothing new, found {:?}", again.map(|n| ops(&layers(&d.join("state")).into_iter().find(|l| l.name == n).unwrap())));
    // a second process sees the same index
    let again = Drive::open(&root, &d.join("state"), "t", true).unwrap();
    assert_eq!(again.ix.layer, name);
    assert_eq!(again.ix.idx.len(), dr.ix.idx.len());
    assert!(again.ix.pending.contains("new/deep/file.txt") && again.ix.pending.contains("README.md"));
}

/// Regression (ADR-131, owner 2026-11-15): on Linux the join used to hard-link non-executable files to their content-store blob, so
/// an in-place edit (truncate-write, append) of one file also changed the blob and every other file sharing it. Two files with the
/// same content share one blob; editing one in place must leave the other and the blob alone, and the drive must seal exactly the edit.
#[test]
fn an_in_place_edit_changes_neither_the_blob_nor_a_file_sharing_it() {
    let (d, mut dr, _b, _g) = joined("inplace", FILES, &[], false);
    let root = d.join("root");
    let shared = b"fn main() {}\n";
    let blob = cas_path(&dr.cache, &hh(shared));
    assert_eq!(std::fs::read(&blob).unwrap(), shared);
    // truncate + write, as an editor that rewrites the file would
    w(&root, "src/lib.rs", b"fn main() { println!(); }\n");
    assert_eq!(std::fs::read(root.join("src/copy.rs")).unwrap(), shared, "the other file sharing the blob is unchanged");
    assert_eq!(std::fs::read(&blob).unwrap(), shared, "the content-store blob is unchanged");
    let name = dr.capture(&set(&["src/lib.rs"]), false).unwrap().expect("the edit is sealed");
    let l = layers(&d.join("state")).into_iter().find(|l| l.name == name).unwrap();
    assert_eq!(ops(&l), [("src/lib.rs".to_string(), true)].into(), "only the edited file is in the layer");
    // append to the other file
    {
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new().append(true).open(root.join("src/copy.rs")).unwrap();
        f.write_all(b"// more\n").unwrap();
    }
    assert_eq!(std::fs::read(&blob).unwrap(), shared, "an append does not reach the blob either");
    assert_eq!(std::fs::read(root.join("src/lib.rs")).unwrap(), b"fn main() { println!(); }\n", "nor the file edited earlier");
    let name = dr.capture(&set(&["src/copy.rs"]), false).unwrap().expect("the append is sealed");
    let l = layers(&d.join("state")).into_iter().find(|l| l.name == name).unwrap();
    assert_eq!(ops(&l), [("src/copy.rs".to_string(), true)].into());
    // the placed files own their inodes (unix): no file of the tree is a link to the blob
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        for p in ["README.md", "src/lib.rs", "src/copy.rs", "bin/run.sh", "old.txt"] {
            assert_eq!(std::fs::metadata(root.join(p)).unwrap().nlink(), 1, "{p} is not hard-linked");
        }
    }
    assert!(dr.capture(&BTreeSet::new(), true).unwrap().is_none(), "and a scan afterwards is quiet");
}

#[test]
fn recover_after_a_crash_between_the_ring_and_the_layer() {
    let (d, mut dr, _b, g) = joined("recover", FILES, &[], false);
    let root = d.join("root");
    // the crash: the edit is committed in the ring, no layer and no cache blob exist yet
    let edit = b"fn main() { /* crashed */ }\n";
    w(&root, "src/lib.rs", edit);
    dr.wal.append(&hh(edit), edit).unwrap();
    dr.wal.commit().unwrap();
    drop(dr);
    let mut again = Drive::open(&root, &d.join("state"), "t", true).unwrap();
    let v = again.recover(Some(&g)).unwrap();
    assert_eq!(v["ring_records"], 1);
    assert!(cas_path(&again.cache, &hh(edit)).exists(), "the blob came back out of the ring");
    assert!(again.capture(&BTreeSet::new(), true).unwrap().is_none(), "recovery sealed the edit; nothing is left to find");
    let sealed = layers(&d.join("state"));
    assert!(sealed.iter().any(|l| ops(l).contains(&("src/lib.rs".to_string(), true))), "a layer carries the recovered edit");
}

#[test]
fn refresh_places_a_new_head_and_keeps_local_work() {
    let (d, mut dr, b, g) = joined("refresh", FILES, &[], false);
    let root = d.join("root");
    w(&root, "notes.txt", b"mine\n");
    dr.capture(&set(&["notes.txt"]), false).unwrap().expect("local layer");
    // upstream: lib.rs changed, old.txt removed, a new nested file
    let new_files: Vec<(&str, &[u8], u32)> = vec![("README.md", b"hello\n", 0o644), ("src/lib.rs", b"fn main() { upstream(); }\n", 0o644), ("src/copy.rs", b"fn main() {}\n", 0o644), ("bin/run.sh", b"#!/bin/sh\necho hi\n", 0o755), ("up/new.txt", b"n\n", 0o644)];
    b.publish(2, &new_files, &[]);
    let j = dr.refresh(&g, false).unwrap().expect("a new head is applied");
    assert_eq!(j["to"], test_bucket::id_of(2));
    assert_eq!(std::fs::read(root.join("src/lib.rs")).unwrap(), b"fn main() { upstream(); }\n");
    assert_eq!(std::fs::read(root.join("up/new.txt")).unwrap(), b"n\n");
    assert!(!root.join("old.txt").exists());
    assert_eq!(std::fs::read(root.join("notes.txt")).unwrap(), b"mine\n", "local work stays");
    assert!(!root.join(".weft/stage").exists(), "the staging dir is gone");
    assert!(dr.capture(&BTreeSet::new(), true).unwrap().is_none(), "no phantom changes after the refresh");
    assert_eq!(dr.ix.base, test_bucket::id_of(2));
}

#[test]
fn wal_reset_restarts_at_zero_and_a_reopen_appends_at_the_end() {
    let d = dir("wal");
    let p = d.join("w/ring.log");
    let mut w1 = Wal::open(&p, true).unwrap();
    w1.append(&hh(b"one"), b"one").unwrap();
    w1.commit().unwrap();
    drop(w1);
    let mut w2 = Wal::open(&p, true).unwrap(); // reopened: appends after "one", does not overwrite it
    w2.append(&hh(b"two"), b"two").unwrap();
    w2.commit().unwrap();
    let r = Wal::replay(&p).unwrap();
    assert_eq!(r.iter().map(|x| x.1.clone()).collect::<Vec<_>>(), vec![b"one".to_vec(), b"two".to_vec()]);
    w2.reset().unwrap();
    assert_eq!(std::fs::metadata(&p).unwrap().len(), 0);
    w2.append(&hh(b"three"), b"three").unwrap();
    w2.commit().unwrap();
    assert_eq!(Wal::replay(&p).unwrap().into_iter().map(|x| x.1).collect::<Vec<_>>(), vec![b"three".to_vec()], "no hole of zeros before the first record after a reset");
}

#[test]
fn place_atomic_replaces_an_existing_file_and_leaves_no_temp() {
    let (d, mut dr, _b, _g) = joined("place", FILES, &[], false);
    let root = d.join("root");
    let content = vec![b'x'; 300_000];
    weftos_seed_store::s3::cas_write(&cas_path(&dr.cache, &hh(&content)), &content).unwrap();
    let ent = Ent { mode: 0o755, size: content.len() as u64, hash: hh(&content), link: None };
    let dst = root.join("src/lib.rs");
    dr.place_atomic(&ent, &dst).unwrap();
    assert_eq!(std::fs::read(&dst).unwrap(), content);
    assert_eq!(std::fs::read_dir(dr.tmp_dir()).unwrap().count(), 0, "the temp name is renamed away");
    // a second placement over the file just placed (Windows: rename over an existing file)
    let ent2 = Ent { mode: 0o644, size: 5, hash: hh(b"small"), link: None };
    weftos_seed_store::s3::cas_write(&cas_path(&dr.cache, &hh(b"small")), b"small").unwrap();
    dr.place_atomic(&ent2, &dst).unwrap();
    assert_eq!(std::fs::read(&dst).unwrap(), b"small");
}

// ---- symlink entries: the opt-in copy fallback and the default ----

const LINKS: &[(&str, &str)] = &[("alias.txt", "src/lib.rs"), ("src/ref.rs", "../README.md")];

#[test]
fn symlink_copy_fallback_materialises_copies_and_scans_quiet() {
    let (d, mut dr, _b, _g) = joined("linkcopy", FILES, LINKS, true);
    let root = d.join("root");
    for (p, target) in [("alias.txt", "src/lib.rs"), ("src/ref.rs", "README.md")] {
        let md = std::fs::symlink_metadata(root.join(p)).unwrap();
        assert!(md.is_file() && !md.file_type().is_symlink(), "{p} is a regular file");
        assert_eq!(std::fs::read(root.join(p)).unwrap(), std::fs::read(root.join(target)).unwrap(), "{p} holds its target's content");
        assert!(dr.ix.idx[p].ent.link.is_some(), "{p} stays a link entry in the index");
        assert!(dr.ix.link_copies.contains_key(p));
    }
    assert!(dr.capture(&BTreeSet::new(), true).unwrap().is_none(), "the copies are not edits");
    // a touched copy (same bytes, new mtime) is still the link
    std::thread::sleep(std::time::Duration::from_millis(30));
    w(&root, "alias.txt", b"fn main() {}\n");
    assert!(dr.capture(&set(&["alias.txt"]), false).unwrap().is_none());
    assert!(dr.ix.idx["alias.txt"].ent.link.is_some());
    // an edited copy is not sealed as a file (that would turn the link into a file in the store)
    w(&root, "alias.txt", b"edited copy\n");
    assert!(dr.capture(&set(&["alias.txt"]), false).unwrap().is_none());
    assert!(dr.ix.idx["alias.txt"].ent.link.is_some());
    assert!(layers(&d.join("state")).is_empty(), "nothing was sealed");
    // editing the target seals the target only
    w(&root, "src/lib.rs", b"fn main() { 1 }\n");
    let l = dr.capture(&set(&["src/lib.rs", "alias.txt"]), false).unwrap().unwrap();
    assert_eq!(ops(&layers(&d.join("state")).into_iter().find(|x| x.name == l).unwrap()), [("src/lib.rs".to_string(), true)].into());
    // removing a copy removes the link
    std::fs::remove_file(root.join("src/ref.rs")).unwrap();
    let l = dr.capture(&set(&["src/ref.rs"]), false).unwrap().unwrap();
    assert_eq!(ops(&layers(&d.join("state")).into_iter().find(|x| x.name == l).unwrap()), [("src/ref.rs".to_string(), false)].into());
    assert!(!dr.ix.link_copies.contains_key("src/ref.rs"));
}

#[test]
fn symlink_copy_fallback_places_link_entries_on_a_refresh_and_survives_a_reopen() {
    let (d, mut dr, b, g) = joined("linkrefresh", FILES, LINKS, true);
    let root = d.join("root");
    let new_files: Vec<(&str, &[u8], u32)> = vec![("README.md", b"hello v2\n", 0o644), ("src/lib.rs", b"fn main() {}\n", 0o644), ("src/copy.rs", b"fn main() {}\n", 0o644), ("bin/run.sh", b"#!/bin/sh\necho hi\n", 0o755), ("old.txt", b"old\n", 0o644)];
    b.publish(2, &new_files, LINKS);
    dr.refresh(&g, false).unwrap().expect("refreshed");
    // the README the link points at changed upstream: the link's copy follows it
    assert_eq!(std::fs::read(root.join("src/ref.rs")).unwrap(), b"hello v2\n");
    assert_eq!(dr.ix.link_copies["src/ref.rs"], hh(b"hello v2\n"));
    let mut again = Drive::open(&root, &d.join("state"), "t", true).unwrap();
    again.link_copy = true;
    again.lab_verify = true;
    assert!(again.capture(&BTreeSet::new(), true).unwrap().is_none(), "the recorded copies survive a restart");
}

#[test]
fn symlink_entries_without_the_opt_in_are_a_clear_error_on_windows() {
    let d = dir("linkoff");
    let b = test_bucket::start();
    b.publish(1, FILES, LINKS);
    let g = gcs(&b, &d, &[1]);
    let mut dr = Drive::open(&d.join("root"), &d.join("state"), "t", true).unwrap();
    dr.link_copy = false;
    dr.lab_verify = true;
    let r = dr.cold_join(&g);
    if cfg!(windows) {
        let e = r.expect_err("a symlink entry must be refused without the opt-in").to_string();
        assert!(e.contains("symlink entry") && e.contains("SEEDDRIVE_WIN_SYMLINK_COPY"), "{e}");
    } else {
        r.unwrap();
        assert_eq!(std::fs::read_link(d.join("root/alias.txt")).unwrap().to_string_lossy(), "src/lib.rs");
    }
}

#[test]
fn symlink_copy_fallback_refuses_a_link_it_cannot_copy_by_name() {
    let d = dir("linkbad");
    let b = test_bucket::start();
    b.publish(1, FILES, &[("dangling", "no/such/file")]);
    let g = gcs(&b, &d, &[1]);
    let mut dr = Drive::open(&d.join("root"), &d.join("state"), "t", true).unwrap();
    dr.link_copy = true;
    dr.lab_verify = true;
    let e = dr.cold_join(&g).expect_err("an unresolvable link").to_string();
    assert!(e.contains("dangling") && e.contains("copy fallback"), "{e}");
}

#[cfg(windows)]
#[test]
fn windows_unplaceable_paths_are_refused_before_anything_is_written() {
    let d = dir("winpath");
    let b = test_bucket::start();
    b.publish(1, &[("ok.txt", b"1", 0o644), ("src/aux.rs", b"2", 0o644), ("Readme.md", b"3", 0o644), ("readme.md", b"4", 0o644), ("a:b.txt", b"5", 0o644), ("trail.", b"6", 0o644)], &[]);
    let g = gcs(&b, &d, &[1]);
    let mut dr = Drive::open(&d.join("root"), &d.join("state"), "t", true).unwrap();
    dr.lab_verify = true;
    let e = dr.cold_join(&g).expect_err("unplaceable names").to_string();
    for bad in ["src/aux.rs", "readme.md", "a:b.txt", "trail."] {
        assert!(e.contains(bad), "{bad} not named in: {e}");
    }
    assert!(!d.join("root/ok.txt").exists(), "nothing is written when any path is refused");
}
