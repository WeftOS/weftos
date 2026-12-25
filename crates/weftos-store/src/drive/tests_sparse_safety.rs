//! Regressions for data loss around sparse drives, the shared pool.

use super::*;
use crate::backend::{AdminBackend, ObjectBackend};
use crate::mem::MemBackend;

const B: &str = "b-safety";

struct Rig {
    tmp: tempfile::TempDir,
    be: MemBackend,
    opts: Options,
}

fn rig(files: &[(&str, &[u8])]) -> Rig {
    let tmp = tempfile::tempdir().unwrap();
    let be = MemBackend::new();
    be.create_bucket(B, &[]).unwrap();
    for (k, v) in files {
        be.put(B, k, v, false).unwrap();
    }
    let opts = Options {
        shared_cas: Some(tmp.path().join("pool")),
        ..Options::default()
    };
    Rig { tmp, be, opts }
}

impl Rig {
    fn wt(&self) -> std::path::PathBuf {
        self.tmp.path().join("wt")
    }
    fn set(&self, key: &str, v: &[u8]) {
        self.be.put(B, key, v, false).unwrap();
    }
    fn remote(&self, key: &str) -> Vec<u8> {
        self.be.get(B, key).unwrap()
    }
    fn sparse(&self, sel: &[&str]) -> SparseReport {
        let sel: Vec<String> = sel.iter().map(|s| (*s).to_owned()).collect();
        materialise_sparse(&self.be, B, "p/", &self.wt(), &sel, &self.opts).unwrap()
    }
    fn read(&self, rel: &str) -> Vec<u8> {
        std::fs::read(self.wt().join(rel)).unwrap()
    }
    fn write(&self, rel: &str, v: &[u8]) {
        let p = self.wt().join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, v).unwrap();
    }
    fn down(&self) -> DownReport {
        sync_down_with(&self.be, &self.wt(), &self.opts).unwrap()
    }
    fn up(&self) -> UpReport {
        sync_up_with(&self.be, &self.wt(), &self.opts).unwrap()
    }
    fn index(&self) -> Index {
        Index::load(&self.wt()).unwrap().unwrap()
    }
}

fn paths(p: &[&str]) -> Vec<String> {
    p.iter().map(|s| (*s).to_owned()).collect()
}

#[test]
fn a_second_sparse_pass_places_the_new_bytes() {
    let r = rig(&[("p/a.txt", b"one")]);
    r.sparse(&["**"]);
    r.set("p/a.txt", b"two, longer");
    r.sparse(&["**"]);
    assert_eq!(r.read("a.txt"), b"two, longer");
    assert!(r.up().put.is_empty());
}

#[test]
fn sparse_and_hydrate_never_overwrite_a_local_file() {
    let r = rig(&[("p/a.txt", b"one"), ("p/cold/b.txt", b"remote-b")]);
    r.sparse(&["a.txt"]);
    r.write("a.txt", b"my unpushed edit");
    r.set("p/a.txt", b"their change!");
    let rep = r.sparse(&["a.txt"]);
    assert_eq!(rep.conflicts, ["a.txt"]);
    assert_eq!(r.read("a.txt"), b"my unpushed edit");

    r.write("cold/b.txt", b"my file");
    let h = hydrate(&r.be, &r.wt(), &paths(&["cold/b.txt"]), false, &r.opts).unwrap();
    assert!(h.hydrated.is_empty());
    assert_eq!(h.skipped.len(), 1);
    assert_eq!(r.read("cold/b.txt"), b"my file");
}

#[test]
fn a_file_over_a_virtual_path_is_a_conflict_not_an_overwrite() {
    let r = rig(&[
        ("p/hot.txt", b"h"),
        ("p/cold/x.txt", b"remote-x"),
        ("p/cold/y.txt", b"remote-y"),
    ]);
    r.write("cold/y.txt", b"untracked before the first sparse pass");
    let rep = r.sparse(&["hot.txt"]);
    assert_eq!(rep.conflicts, ["cold/y.txt"]);

    // Written afterwards, over bytes this drive never held: pushing must not replace them.
    r.write("cold/x.txt", b"blind write");
    let up = r.up();
    assert_eq!(up.conflicts, ["cold/x.txt"]);
    assert_eq!(r.remote("p/cold/x.txt"), b"remote-x");
    assert_eq!(r.remote("p/cold/y.txt"), b"remote-y");
}

#[test]
fn a_remote_change_or_delete_keeps_a_file_written_over_a_virtual_path() {
    let r = rig(&[
        ("p/hot.txt", b"h"),
        ("p/cold/x.txt", b"v1"),
        ("p/cold/z.txt", b"z1"),
    ]);
    r.sparse(&["hot.txt"]);
    r.write("cold/x.txt", b"local x");
    r.write("cold/z.txt", b"local z");
    r.set("p/cold/x.txt", b"v2 from a peer");
    r.be.delete(B, "p/cold/z.txt").unwrap();
    let down = r.down();
    assert_eq!(down.conflicts.len(), 2, "{down:?}");
    r.up();
    assert_eq!(r.remote("p/cold/x.txt"), b"v2 from a peer");
    assert!(
        r.be.head(B, "p/cold/z.txt").is_err(),
        "a remote delete is not undone"
    );
    assert_eq!(r.read("cold/x.txt"), b"local x");
}

#[test]
fn a_sparse_index_is_schema_2_and_a_full_one_stays_schema_1() {
    let r = rig(&[("p/a.txt", b"a"), ("p/cold/b.txt", b"b")]);
    r.sparse(&["a.txt"]);
    assert_eq!(
        r.index().schema,
        2,
        "an older binary must refuse a sparse drive"
    );
    let full = r.tmp.path().join("full");
    materialise(&r.be, B, "p/", &full).unwrap();
    assert_eq!(Index::load(&full).unwrap().unwrap().schema, 1);
}

#[test]
fn eviction_refuses_unpushed_deletes_and_never_deletes_remotely() {
    let r = rig(&[("p/a.txt", b"aaaa"), ("p/b.txt", b"bbbb")]);
    r.sparse(&["**"]);
    std::fs::remove_file(r.wt().join("a.txt")).unwrap();
    let ev = evict(&r.wt(), &paths(&["a.txt", "b.txt"]), &r.opts).unwrap();
    assert_eq!(ev.evicted, ["b.txt"]);
    assert_eq!(ev.refused.len(), 1);
    assert_eq!(
        r.up().deleted,
        ["a.txt"],
        "the pending delete is still pending"
    );
    assert_eq!(r.remote("p/b.txt"), b"bbbb");

    // An eviction stopped before its unlink: Virtual entry, same bytes still on disk.
    r.write("b.txt", b"bbbb");
    assert!(r.up().put.is_empty());
}

#[cfg(unix)]
#[test]
fn eviction_refuses_a_mode_change_and_a_symlinked_parent() {
    use std::os::unix::fs::PermissionsExt;
    let r = rig(&[("p/run.sh", b"#!/bin/sh"), ("p/dir/f.txt", b"same bytes")]);
    r.sparse(&["**"]);
    std::fs::set_permissions(
        r.wt().join("run.sh"),
        std::fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    let sibling = r.tmp.path().join("sibling");
    std::fs::create_dir_all(&sibling).unwrap();
    std::fs::write(sibling.join("f.txt"), b"same bytes").unwrap();
    std::fs::remove_dir_all(r.wt().join("dir")).unwrap();
    std::os::unix::fs::symlink(&sibling, r.wt().join("dir")).unwrap();
    let ev = evict(&r.wt(), &paths(&["run.sh", "dir/f.txt"]), &r.opts).unwrap();
    assert!(ev.evicted.is_empty(), "{ev:?}");
    assert!(sibling.join("f.txt").is_file());
}

#[test]
fn a_damaged_pool_blob_is_refetched_not_served() {
    let r = rig(&[("p/a.txt", b"the real bytes")]);
    r.sparse(&["**"]);
    let hash = r.index().entries["a.txt"].hash.clone();
    let blob = r.tmp.path().join("pool").join(&hash[..2]).join(&hash);
    std::fs::write(&blob, b"the re").unwrap();
    let second = r.tmp.path().join("wt2");
    materialise_with(&r.be, B, "p/", &second, &r.opts).unwrap();
    assert_eq!(
        std::fs::read(second.join("a.txt")).unwrap(),
        b"the real bytes"
    );
    assert_eq!(std::fs::read(blob).unwrap(), b"the real bytes");
}

#[test]
fn a_pin_survives_a_remote_update() {
    let r = rig(&[("p/a.txt", b"one"), ("p/cold.txt", b"c")]);
    r.sparse(&["a.txt"]);
    hydrate(&r.be, &r.wt(), &paths(&["a.txt"]), true, &r.opts).unwrap();
    r.set("p/a.txt", b"two, longer");
    r.down();
    assert_eq!(r.index().entries["a.txt"].placement, Placement::Pinned);
}
