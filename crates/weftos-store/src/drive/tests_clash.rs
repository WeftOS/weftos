//! A path that was a file and is now a folder, or the other way round. The store must never hold
//! both `x` and `x/y`, and the path scan must judge it as the whole scan does.

use std::path::Path;

use super::tests_rig::{B, Rig, rd, wr};
use super::*;
use crate::backend::{AdminBackend, ObjectBackend};

const OPTS: fn() -> Options = Options::default;

fn stored<S: ObjectBackend>(b: &S, key: &str) -> Option<String> {
    b.get(B, &format!("p/{key}"))
        .ok()
        .map(|d| String::from_utf8(d).unwrap())
}

fn file_to_folder(d: &Path) {
    std::fs::remove_file(d.join("x")).unwrap();
    wr(d, "x/y", "below");
}

fn assert_replaced(r: &Rig, up: &UpReport) {
    assert_eq!(
        (up.deleted.as_slice(), up.put.as_slice()),
        (["x".to_owned()].as_slice(), ["x/y".to_owned()].as_slice()),
        "{up:?}"
    );
    assert_eq!(
        (stored(&r.b.inner, "x"), stored(&r.b.inner, "x/y")),
        (None, Some("below".into()))
    );
}

#[test]
fn a_file_replaced_by_a_folder_is_deleted_by_a_whole_sync_up() {
    let r = Rig::new(&[("x", "a file")]);
    let a = r.drive("a");
    file_to_folder(&a);
    assert_replaced(&r, &sync_up(&r.b, &a).unwrap());
}

#[test]
fn a_file_replaced_by_a_folder_is_deleted_when_the_folder_is_named() {
    let r = Rig::new(&[("x", "a file")]);
    let (a, c) = (r.drive("a"), r.drive("c"));
    file_to_folder(&a);
    let up = sync_up_paths(&r.b, &a, &Dirty::paths(["x"]), &OPTS()).unwrap();
    assert_replaced(&r, &up);
    r.pull(&c);
    assert_eq!(rd(&c, "x/y"), "below");
}

#[test]
fn a_file_and_a_folder_take_each_others_place_on_the_file_system_store() {
    let root = tempfile::tempdir().unwrap();
    let be = crate::fs::FsBackend::open(&root.path().join("store")).unwrap();
    be.create_bucket(B, &[]).unwrap();
    be.put(B, "p/x", b"a file", false).unwrap();
    let (a, c) = (root.path().join("a"), root.path().join("c"));
    materialise(&be, B, "p/", &a).unwrap();
    materialise(&be, B, "p/", &c).unwrap();

    // Twice over: delete markers of one shape are in the way of the other's.
    for round in 0..2 {
        file_to_folder(&a);
        let up = sync_up(&be, &a).unwrap_or_else(|e| panic!("round {round}: {e}"));
        assert_eq!((up.deleted.len(), up.put.len()), (1, 1), "{up:?}");
        assert_eq!(stored(&be, "x/y").as_deref(), Some("below"));
        let down = sync_down(&be, &c).unwrap();
        assert_eq!(rd(&c, "x/y"), "below", "{down:?}");

        std::fs::remove_dir_all(a.join("x")).unwrap();
        wr(&a, "x", "a file");
        let up = sync_up(&be, &a).unwrap_or_else(|e| panic!("round {round} back: {e}"));
        assert_eq!((up.deleted.len(), up.put.len()), (1, 1), "{up:?}");
        assert_eq!(stored(&be, "x").as_deref(), Some("a file"));
        let down = sync_down(&be, &c).unwrap();
        assert_eq!(rd(&c, "x"), "a file", "{down:?}");
    }
}

#[test]
fn a_file_under_an_ignored_folder_name_is_kept_by_both_scans() {
    for named in [None, Some("x/y"), Some("x")] {
        let r = Rig::new(&[("x", "a file")]);
        let a = r.drive("a");
        wr(&a, ".weftignore", "x/\n");
        r.push(&a);
        file_to_folder(&a);
        let dirty = named.map_or(Dirty::Tree, |n| Dirty::paths([n]));
        let up = sync_up_paths(&r.b, &a, &dirty, &OPTS()).unwrap();
        assert!(
            up.deleted.is_empty() && up.put.is_empty(),
            "{named:?}: {up:?}"
        );
        assert_eq!(stored(&r.b.inner, "x").as_deref(), Some("a file"));
    }
}

fn assert_held(up: &UpReport, path: &str, file: &str) {
    assert!(up.put.is_empty() && up.deleted.is_empty(), "{up:?}");
    let held = up.skipped.iter().find(|s| s.path == path);
    assert!(
        held.is_some_and(|s| s.detail.contains(&format!("a file named {file:?}"))),
        "{up:?}"
    );
}

#[test]
fn a_folder_where_an_evicted_file_was_is_held_and_reported() {
    let r = Rig::new(&[("x", "a file")]);
    let a = r.drive("a");
    assert_eq!(evict(&a, &["x".into()], &OPTS()).unwrap().evicted, ["x"]);
    wr(&a, "x/y", "below");
    assert_held(&sync_up(&r.b, &a).unwrap(), "x/y", "x");
    for dirty in [Dirty::Tree, Dirty::paths(["x/y"]), Dirty::paths(["x"])] {
        let up = sync_up_paths(&r.b, &a, &dirty, &OPTS()).unwrap();
        assert_held(&up, "x/y", "x");
    }
    assert_eq!(
        (stored(&r.b.inner, "x"), stored(&r.b.inner, "x/y")),
        (Some("a file".into()), None)
    );
    // Moved aside, the file is as it was and the folder's contents go up.
    std::fs::rename(a.join("x"), a.join("z")).unwrap();
    let up = sync_up(&r.b, &a).unwrap();
    assert_eq!((up.put, up.deleted.len()), (vec!["z/y".to_owned()], 0));
}

#[test]
fn a_file_where_a_folder_of_evicted_files_was_is_held_and_reported() {
    let r = Rig::new(&[("d/f", "in d")]);
    let a = r.drive("a");
    assert_eq!(
        evict(&a, &["d/f".into()], &OPTS()).unwrap().evicted,
        ["d/f"]
    );
    if a.join("d").exists() {
        std::fs::remove_dir(a.join("d")).unwrap();
    }
    wr(&a, "d", "a file");
    for dirty in [Dirty::Tree, Dirty::paths(["d"])] {
        let up = sync_up_paths(&r.b, &a, &dirty, &OPTS()).unwrap();
        assert!(up.put.is_empty() && up.deleted.is_empty(), "{up:?}");
        assert!(
            up.skipped
                .iter()
                .any(|s| s.path == "d" && s.detail.contains("\"d/f\"")),
            "{up:?}"
        );
    }
    assert_eq!(
        (stored(&r.b.inner, "d"), stored(&r.b.inner, "d/f")),
        (None, Some("in d".into()))
    );
}

/// Hydrated `x`, changed in the store, replaced here by the folder `x/y`.
fn folder_over_a_changed_file() -> (Rig, std::path::PathBuf) {
    let r = Rig::new(&[("x", "a file")]);
    let a = r.drive("a");
    r.b.seed("p/x", "theirs");
    file_to_folder(&a);
    let up = sync_up(&r.b, &a).unwrap();
    assert_eq!(up.conflicts, ["x"], "{up:?}");
    // The run that finds the conflict sends nothing beside it, and nor does any later one.
    assert_held(&up, "x/y", "x");
    for dirty in [Dirty::Tree, Dirty::paths(["x/y"]), Dirty::paths(["x"])] {
        let up = sync_up_paths(&r.b, &a, &dirty, &OPTS()).unwrap();
        assert_held(&up, "x/y", "x");
    }
    assert_eq!(
        (stored(&r.b.inner, "x"), stored(&r.b.inner, "x/y")),
        (Some("theirs".into()), None)
    );
    (r, a)
}

#[test]
fn a_folder_over_a_conflicted_file_goes_up_once_the_local_side_is_kept() {
    let (r, a) = folder_over_a_changed_file();
    resolve(&a, "x", Keep::Local).unwrap();
    r.pull(&a);
    let up = sync_up_paths(&r.b, &a, &Dirty::Tree, &OPTS()).unwrap();
    assert_replaced(&r, &up);
}

#[test]
fn a_folder_over_a_conflicted_file_is_moved_aside_when_the_store_side_is_kept() {
    let (r, a) = folder_over_a_changed_file();
    resolve(&a, "x", Keep::Remote).unwrap();
    assert_eq!(
        (rd(&a, "x"), rd(&a, "x.local/y")),
        ("theirs".into(), "below".into())
    );
    let up = sync_up(&r.b, &a).unwrap();
    assert_eq!(
        (up.put, up.deleted.len(), up.conflicts.len()),
        (vec!["x.local/y".to_owned()], 0, 0)
    );
    assert_eq!(stored(&r.b.inner, "x").as_deref(), Some("theirs"));
}

/// Hydrated `d/f`, changed in the store, its folder replaced here by the file `d`.
fn file_over_a_changed_folder() -> (Rig, std::path::PathBuf) {
    let r = Rig::new(&[("d/f", "in d")]);
    let a = r.drive("a");
    r.b.seed("p/d/f", "theirs");
    std::fs::remove_dir_all(a.join("d")).unwrap();
    wr(&a, "d", "a file");
    for _ in 0..2 {
        let up = sync_up(&r.b, &a).unwrap();
        assert!(up.put.is_empty() && up.deleted.is_empty(), "{up:?}");
        assert!(
            up.skipped
                .iter()
                .any(|s| s.path == "d" && s.detail.contains("a file named \"d/f\"")),
            "{up:?}"
        );
    }
    assert_eq!(stored(&r.b.inner, "d"), None);
    (r, a)
}

#[test]
fn a_file_over_a_conflicted_folder_goes_up_once_the_local_side_is_kept() {
    let (r, a) = file_over_a_changed_folder();
    resolve(&a, "d/f", Keep::Local).unwrap();
    let up = sync_up(&r.b, &a).unwrap();
    assert_eq!(
        (up.put, up.deleted),
        (vec!["d".to_owned()], vec!["d/f".to_owned()])
    );
}

#[test]
fn a_file_over_a_conflicted_folder_is_moved_aside_when_the_store_side_is_kept() {
    let (r, a) = file_over_a_changed_folder();
    resolve(&a, "d/f", Keep::Remote).unwrap();
    assert_eq!(
        (rd(&a, "d/f"), rd(&a, "d.local")),
        ("theirs".into(), "a file".into())
    );
    let up = sync_up(&r.b, &a).unwrap();
    assert_eq!((up.put, up.deleted.len()), (vec!["d.local".to_owned()], 0));
}

#[test]
fn keeping_the_stores_delete_leaves_a_folder_made_there_since() {
    let r = Rig::new(&[("x", "a file")]);
    let a = r.drive("a");
    r.b.inner.delete(B, "p/x").unwrap();
    wr(&a, "x", "changed here");
    assert_eq!(sync_up(&r.b, &a).unwrap().conflicts, ["x"]);
    file_to_folder(&a);
    resolve(&a, "x", Keep::Remote).unwrap();
    assert_eq!(rd(&a, "x/y"), "below");
    assert_eq!(sync_up(&r.b, &a).unwrap().put, ["x/y"]);
}
