//! After an unmount, and the runs that only look: the bare folder, a dead mount, the watcher,
//! the stale temp sweep.

use super::*;

#[test]
fn an_empty_folder_left_by_an_unmount_deletes_nothing() {
    let r = Rig::new(SEED);
    let d = r.drive("d");
    let (before, index) = (store(&r), index_under(&d, "m"));
    let m = mount(&d, "m", THEIRS);
    sync_up(&r.b, &d).unwrap();
    let under = m.under.path().join("was");
    let kept = tempfile::tempdir().unwrap();
    std::fs::rename(&under, kept.path().join("was")).unwrap();
    m.leave_empty();

    for _ in 0..2 {
        let up = sync_up(&r.b, &d).unwrap();
        assert!(up.deleted.is_empty() && up.put.is_empty(), "{up:?}");
        assert_eq!(points(&up.skipped), ["m/"]);
    }
    let up = sync_up_paths(&r.b, &d, &Dirty::paths(["m/a.txt"]), &opts()).unwrap();
    assert!(up.deleted.is_empty(), "{up:?}");
    let down = sync_down(&r.b, &d).unwrap();
    assert!(down.created.is_empty(), "{down:?}");
    assert_eq!(points(&down.skipped), ["m/"]);
    wr(&d, "m/stray.txt", "written into the bare folder");
    assert!(sync_up(&r.b, &d).unwrap().put.is_empty());
    assert_eq!(store(&r), before);
    assert_eq!(index_under(&d, "m"), index);

    // The files are put back: the folder is an ordinary one again.
    std::fs::remove_dir_all(d.join("m")).unwrap();
    std::fs::rename(kept.path().join("was"), d.join("m")).unwrap();
    let up = sync_up(&r.b, &d).unwrap();
    assert!(
        up.deleted.is_empty() && points(&up.skipped).is_empty(),
        "{up:?}"
    );
    std::fs::remove_file(d.join("m/a.txt")).unwrap();
    std::fs::remove_file(d.join("m/b.txt")).unwrap();
    std::fs::remove_file(d.join("m/deep/c.txt")).unwrap();
    assert_eq!(
        sync_up(&r.b, &d).unwrap().deleted.len(),
        3,
        "an emptied ordinary folder deletes"
    );
}

#[test]
fn removing_the_bare_folder_deletes_what_was_under_it() {
    let r = Rig::new(SEED);
    let d = r.drive("d");
    let m = mount(&d, "m", THEIRS);
    sync_up(&r.b, &d).unwrap();
    m.leave_empty();
    assert!(sync_up(&r.b, &d).unwrap().deleted.is_empty());
    std::fs::remove_dir(d.join("m")).unwrap();
    assert_eq!(
        sync_up(&r.b, &d).unwrap().deleted,
        ["m/a.txt", "m/b.txt", "m/deep/c.txt"]
    );
}

#[test]
fn a_dead_mount_is_held_not_read_as_deleted() {
    let r = Rig::new(SEED);
    let d = r.drive("d");
    let before = store(&r);
    fake::dead(&d.join("m"));
    let up = sync_up(&r.b, &d).unwrap();
    assert!(up.deleted.is_empty(), "{up:?}");
    assert_eq!(points(&up.skipped), ["m"]);
    let up = sync_up_paths(&r.b, &d, &Dirty::paths(["m/a.txt"]), &opts()).unwrap();
    assert!(up.deleted.is_empty(), "{up:?}");
    assert_eq!(store(&r), before);
}

#[test]
fn a_mounted_drive_root_and_state_folder_sync_as_usual() {
    let r = Rig::new(SEED);
    let d = r.drive("d");
    fake::mount(&d);
    wr(&d, "m/a.txt", "edited");
    assert_eq!(sync_up(&r.b, &d).unwrap().put, ["m/a.txt"]);
    fake::unmount(&d);
    fake::mount(&d.join(DRIVE_DIR));
    wr(&d, "m/a.txt", "edited again");
    let up = sync_up(&r.b, &d).unwrap();
    assert_eq!(up.put, ["m/a.txt"]);
    assert!(points(&up.skipped).is_empty(), "{up:?}");
}

#[test]
fn the_watcher_reports_no_change_under_a_mount() {
    let r = Rig::new(SEED);
    let d = r.drive("d");
    let m = mount(&d, "m", THEIRS);
    wr(&d, "new.txt", "n");
    let cfg = WatchConfig {
        quiet: std::time::Duration::ZERO,
        ..Default::default()
    };
    let mut w = Watcher::new(&d, cfg).unwrap();
    let got = w.poll(std::time::Instant::now()).unwrap().unwrap();
    let paths: Vec<&str> = got.iter().map(|c| c.path.as_str()).collect();
    assert_eq!(paths, ["new.txt"]);
    assert_eq!(fake::looked_below(&m.at), Vec::<PathBuf>::new());
}

#[test]
fn a_stale_temp_sweep_does_not_go_into_a_mount() {
    let r = Rig::new(SEED);
    let d = r.drive("d");
    let tmp = format!("{TMP_PREFIX}theirs");
    let files: &[(&str, &str)] = &[(tmp.as_str(), "someone else's")];
    let m = mount(&d, "m", files);
    wr(&d, &tmp, "ours, left by a dead run");
    let later = Options {
        now: Some(std::time::SystemTime::now() + DEFAULT_STALE_TMP_AGE * 2),
        ..opts()
    };
    let down = sync_down_with(&r.b, &d, &later).unwrap();
    assert_eq!(down.stale_tmp_removed, 1);
    assert!(m.at.join(&tmp).exists());
}

#[test]
fn a_look_that_saves_nothing_holds_a_bare_mount_point_too() {
    let r = Rig::new(SEED);
    let d = r.drive("d");
    conflicted(&r, &d, "m/a.txt");
    let m = mount(&d, "m", THEIRS);
    sync_up(&r.b, &d).unwrap();
    m.leave_empty();

    let index = Index::load(&d).unwrap().unwrap();
    let s = scan(&d, &index, &crate::share::Limits::unlimited()).unwrap();
    assert!(s.changes.is_empty(), "{s:?}");
    assert_eq!(points(&s.skipped), ["m/"]);
    let cfg = WatchConfig {
        quiet: std::time::Duration::ZERO,
        ..Default::default()
    };
    let mut w = Watcher::new(&d, cfg).unwrap();
    assert_eq!(w.poll(std::time::Instant::now()).unwrap(), None);
    let err = resolve(&d, "m/a.txt", Keep::Remote)
        .unwrap_err()
        .to_string();
    assert!(err.contains("mount point"), "{err}");
    let rep = materialise_sparse(&r.b, B, "p/", &d, &["m/".into()], &opts()).unwrap();
    assert!(rep.hydrated.is_empty(), "{rep:?}");
    assert!(!d.join("m/b.txt").exists());
}
