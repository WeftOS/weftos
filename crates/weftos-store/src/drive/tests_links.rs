//! Symbolic links are carried as links, and nothing follows them.

use std::path::Path;

use super::*;
use crate::backend::{AdminBackend, ObjectAttrs, ObjectBackend};
use crate::mem::MemBackend;

const B: &str = "b-links";

fn store() -> MemBackend {
    let b = MemBackend::new();
    b.create_bucket(B, &[]).unwrap();
    b
}

fn drive_at(b: &MemBackend, dir: &Path) {
    materialise(b, B, "", dir).unwrap();
}

fn link(dir: &Path, at: &str, target: &str) {
    let path = dir.join(at);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(target, path).unwrap();
}

fn reads_link(dir: &Path, at: &str) -> String {
    std::fs::read_link(dir.join(at)).unwrap().to_str().unwrap().to_owned()
}

#[test]
fn links_arrive_as_links_whatever_they_point_at() {
    let b = store();
    let (a, z) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    drive_at(&b, a.path());
    std::fs::create_dir_all(a.path().join("pkg/lib")).unwrap();
    std::fs::write(a.path().join("pkg/lib/cli.js"), b"run()").unwrap();
    // A file, a folder, nothing, and somewhere outside the drive.
    link(a.path(), "bin/cli", "../pkg/lib/cli.js");
    link(a.path(), "node_modules/pkg", "../pkg");
    link(a.path(), "broken", "no/such/file");
    link(a.path(), "outside", "/etc/hosts");

    let up = sync_up(&b, a.path()).unwrap();
    assert_eq!(up.put, ["bin/cli", "broken", "node_modules/pkg", "outside", "pkg/lib/cli.js"]);
    assert!(up.skipped.is_empty(), "{:?}", up.skipped);
    assert_eq!(b.get(B, "bin/cli").unwrap(), b"../pkg/lib/cli.js", "the object is the target, not what it points at");
    assert!(b.attrs(B, "bin/cli").unwrap().symlink);

    materialise(&b, B, "", z.path()).unwrap();
    assert_eq!(reads_link(z.path(), "bin/cli"), "../pkg/lib/cli.js");
    assert_eq!(reads_link(z.path(), "node_modules/pkg"), "../pkg");
    assert_eq!(reads_link(z.path(), "broken"), "no/such/file");
    assert_eq!(reads_link(z.path(), "outside"), "/etc/hosts");
    assert_eq!(std::fs::read(z.path().join("node_modules/pkg/lib/cli.js")).unwrap(), b"run()");

    // Both sides are settled.
    assert!(sync_up(&b, a.path()).unwrap().put.is_empty());
    let again = sync_down(&b, z.path()).unwrap();
    assert!(again.created.is_empty() && again.updated.is_empty() && again.conflicts.is_empty(), "{again:?}");
    assert!(sync_up(&b, z.path()).unwrap().put.is_empty());
}

#[test]
fn a_changed_link_a_retyped_path_and_a_removed_link_follow() {
    let b = store();
    let (a, z) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    drive_at(&b, a.path());
    std::fs::write(a.path().join("one"), b"1").unwrap();
    std::fs::write(a.path().join("two"), b"2").unwrap();
    link(a.path(), "current", "one");
    // A file holding exactly the text a link would hold.
    std::fs::write(a.path().join("kind"), b"one").unwrap();
    sync_up(&b, a.path()).unwrap();
    materialise(&b, B, "", z.path()).unwrap();

    std::fs::remove_file(a.path().join("current")).unwrap();
    link(a.path(), "current", "two");
    std::fs::remove_file(a.path().join("kind")).unwrap();
    link(a.path(), "kind", "one");
    let up = sync_up(&b, a.path()).unwrap();
    assert_eq!(up.put, ["current", "kind"]);
    let down = sync_down(&b, z.path()).unwrap();
    assert!(down.conflicts.is_empty() && down.skipped.is_empty(), "{down:?}");
    assert_eq!(reads_link(z.path(), "current"), "two");
    assert_eq!(reads_link(z.path(), "kind"), "one");
    assert_eq!(std::fs::read(z.path().join("one")).unwrap(), b"1", "replacing a link never writes through it");

    std::fs::remove_file(a.path().join("current")).unwrap();
    assert_eq!(sync_up(&b, a.path()).unwrap().deleted, ["current"]);
    sync_down(&b, z.path()).unwrap();
    assert!(std::fs::symlink_metadata(z.path().join("current")).is_err());
    assert_eq!(std::fs::read(z.path().join("two")).unwrap(), b"2");
}

#[test]
fn a_link_changed_on_both_sides_is_a_conflict_and_either_side_can_be_kept() {
    let b = store();
    let (a, z) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    drive_at(&b, a.path());
    link(a.path(), "current", "one");
    sync_up(&b, a.path()).unwrap();
    materialise(&b, B, "", z.path()).unwrap();
    for (dir, target) in [(a.path(), "two"), (z.path(), "three")] {
        std::fs::remove_file(dir.join("current")).unwrap();
        link(dir, "current", target);
    }
    sync_up(&b, a.path()).unwrap();
    assert_eq!(sync_down(&b, z.path()).unwrap().conflicts, ["current"]);
    assert_eq!(reads_link(z.path(), "current"), "three");
    resolve(z.path(), "current", Keep::Remote).unwrap();
    assert_eq!(reads_link(z.path(), "current"), "two");
    let after = sync_up(&b, z.path()).unwrap();
    assert!(after.put.is_empty() && after.conflicts.is_empty(), "{after:?}");
    assert_eq!(std::fs::read_dir(z.path()).unwrap().count(), 2, "only .drive and the link are left");
}

#[test]
fn nothing_is_written_through_a_link_from_the_store() {
    let b = store();
    let (z, outside) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let target = outside.path().to_str().unwrap();
    let attrs = ObjectAttrs { executable: false, symlink: true };
    b.put_attrs(B, "door", target.as_bytes(), true, attrs).unwrap();
    b.put(B, "door/planted", b"x", true).unwrap();

    let down = materialise(&b, B, "", z.path()).unwrap();
    assert_eq!(std::fs::read_dir(outside.path()).unwrap().count(), 0, "{down:?}");
    assert_eq!(down.skipped.len(), 1, "one of the two cannot be placed, and is reported: {:?}", down.skipped);
}

#[test]
fn a_scoped_view_never_makes_a_link() {
    let b = store();
    let z = tempfile::tempdir().unwrap();
    b.put_attrs(B, "door", b"/etc", true, ObjectAttrs { executable: false, symlink: true }).unwrap();
    let opts = Options { filter: Filter::Guarded, ..Options::default() };
    let down = materialise_with(&b, B, "", z.path(), &opts).unwrap();
    assert!(std::fs::symlink_metadata(z.path().join("door")).is_err());
    assert_eq!(down.skipped.len(), 1);
    assert_eq!(down.skipped[0].why, SkipWhy::Symlink);
}

#[test]
fn a_link_that_replaced_a_synced_folder_deletes_nothing() {
    let b = store();
    let a = tempfile::tempdir().unwrap();
    drive_at(&b, a.path());
    std::fs::create_dir(a.path().join("data")).unwrap();
    std::fs::write(a.path().join("data/one"), b"1").unwrap();
    sync_up(&b, a.path()).unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    std::fs::rename(a.path().join("data/one"), elsewhere.path().join("one")).unwrap();
    std::fs::remove_dir(a.path().join("data")).unwrap();
    link(a.path(), "data", elsewhere.path().to_str().unwrap());

    let up = sync_up(&b, a.path()).unwrap();
    assert!(up.put.is_empty() && up.deleted.is_empty(), "{up:?}");
    assert_eq!(b.get(B, "data/one").unwrap(), b"1");
    assert!(up.skipped.iter().any(|k| k.path == "data" && k.why == SkipWhy::Io), "{:?}", up.skipped);
}
