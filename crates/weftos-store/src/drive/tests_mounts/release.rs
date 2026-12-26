//! When a remembered mount point is let go, and what a look at the drive costs.

use super::*;

/// A mount point left bare by an unmount, with its files gone.
fn bare(r: &Rig, d: &Path) {
    let m = mount(d, "m", THEIRS);
    sync_up(&r.b, d).unwrap();
    m.leave_empty();
}

#[test]
fn a_file_written_into_the_bare_folder_releases_nothing_until_all_are_back() {
    let r = Rig::new(SEED);
    let d = r.drive("d");
    let before = store(&r);
    bare(&r, &d);

    let held = |what: &str| {
        let up = sync_up(&r.b, &d).unwrap();
        assert!(up.deleted.is_empty() && up.put.is_empty(), "{what}: {up:?}");
        assert_eq!(points(&up.skipped), ["m/"], "{what}");
    };
    wr(&d, "m/a.txt", "a");
    held("one of three");
    wr(&d, "m/b.txt", "not what was synced");
    wr(&d, "m/deep/c.txt", "c");
    held("all there, one changed");
    assert_eq!(store(&r), before);

    wr(&d, "m/b.txt", "b");
    let up = sync_up(&r.b, &d).unwrap();
    assert!(points(&up.skipped).is_empty(), "{up:?}");
    assert!(up.put.is_empty() && up.deleted.is_empty(), "{up:?}");
}

#[test]
fn files_changed_after_an_unmount_go_up_after_the_folder_is_moved_out_and_back() {
    let r = Rig::new(SEED);
    let d = r.drive("d");
    bare(&r, &d);
    wr(&d, "m/a.txt", "edited after");
    wr(&d, "m/b.txt", "b");
    let up = sync_up(&r.b, &d).unwrap();
    assert!(up.deleted.is_empty() && up.put.is_empty(), "{up:?}");

    let aside = r.t.path().join("aside");
    std::fs::rename(d.join("m"), &aside).unwrap();
    let up = sync_up(&r.b, &d).unwrap();
    assert_eq!(up.deleted, ["m/a.txt", "m/b.txt", "m/deep/c.txt"]);
    std::fs::rename(&aside, d.join("m")).unwrap();
    let up = sync_up(&r.b, &d).unwrap();
    assert_eq!(up.put, ["m/a.txt", "m/b.txt"]);
    assert!(up.conflicts.is_empty(), "{up:?}");
    let other = r.drive("other");
    assert_eq!(rd(&other, "m/a.txt"), "edited after");
    assert!(!other.join("m/deep/c.txt").exists());
}

#[test]
fn renaming_the_parent_of_a_mount_deletes_nothing_that_was_under_it() {
    let r = Rig::new(&[("a/m/x.txt", "x"), ("a/m/y.txt", "y"), ("a/keep.txt", "k")]);
    let d = r.drive("d");
    let mut m = mount(&d, "a/m", THEIRS);
    sync_up(&r.b, &d).unwrap();
    fake::unmount(&m.at);
    std::fs::rename(d.join("a"), d.join("b")).unwrap();
    m.at = d.join("b/m");
    fake::mount(&m.at);

    let up = sync_up_paths(&r.b, &d, &Dirty::paths(["a"]), &opts()).unwrap();
    assert_eq!(up.deleted, ["a/keep.txt"], "by path: {up:?}");
    let down = sync_down(&r.b, &d).unwrap();
    assert!(down.created.is_empty(), "{down:?}");
    // The new point is come across too: the pull looks into each folder for leftovers.
    assert_eq!(points(&down.skipped), ["a/m/", "b/m/"]);
    for run in ["first", "once the new point is remembered"] {
        let up = sync_up(&r.b, &d).unwrap();
        assert!(up.deleted.is_empty(), "{run}: {up:?}");
        assert_eq!(points(&up.skipped), ["a/m/", "b/m/"], "{run}");
    }
    m.untouched();

    // Unmounted, the files show under their new name: now it is a plain rename.
    m.restore();
    let up = sync_up(&r.b, &d).unwrap();
    assert_eq!(up.deleted, ["a/m/x.txt", "a/m/y.txt"]);
    assert_eq!(up.put, ["b/m/x.txt", "b/m/y.txt"]);
}

#[test]
fn another_mount_over_a_synced_folder_does_not_stop_a_removal() {
    let r = Rig::new(&[("m/a.txt", "a"), ("n/b.txt", "b")]);
    let d = r.drive("d");
    let other = mount(&d, "n", &[("far", "f")]);
    let m = mount(&d, "m", &[("far", "f")]);
    sync_up(&r.b, &d).unwrap();
    m.leave_empty();
    std::fs::remove_dir(d.join("m")).unwrap();
    let up = sync_up(&r.b, &d).unwrap();
    assert_eq!(up.deleted, ["m/a.txt"]);
    assert_eq!(points(&up.skipped), ["n/"]);
    drop(other);
}

#[test]
fn a_look_over_unchanged_files_looks_at_folders_only() {
    let r = Rig::new(SEED);
    let d = r.drive("d");
    fake::watch(&d);
    sync_down(&r.b, &d).unwrap();
    let after_pull = fake::looks(&d).len();
    evict_lru_to_budget(&d, u64::MAX, &opts()).unwrap();
    let looks = fake::looks(&d);
    let files: Vec<&PathBuf> = looks.iter().filter(|p| !p.is_dir()).collect();
    assert_eq!(files, Vec::<&PathBuf>::new());
    // Two folders: once each in the sweep and in the plan, and once each in the eviction.
    assert!(after_pull <= 4, "{looks:?}");
    assert!(looks.len() - after_pull <= 2, "{looks:?}");
}

#[test]
fn pruning_stops_below_a_held_folder() {
    let t = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(t.path().join("a/m/deep")).unwrap();
    super::super::cas::prune_empty_parents_unless(t.path(), "a/m/deep/c.txt", |dir| dir == "a/m");
    assert!(t.path().join("a/m").is_dir() && !t.path().join("a/m/deep").exists());
    super::super::cas::prune_empty_parents(t.path(), "a/m/c.txt");
    assert!(!t.path().join("a").exists() && t.path().is_dir());
}
