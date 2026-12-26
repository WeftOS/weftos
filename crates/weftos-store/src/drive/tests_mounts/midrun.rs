//! A mount that comes or goes while a run is under way. Each test acts between two looks, and says
//! so if the run never got there.

use std::sync::{Arc, Mutex};

use super::*;

type Cell = Arc<Mutex<Option<Mounted>>>;

/// Mount `files` over `d/rel` right after the `nth` look at `d/trigger`.
fn mount_after(
    d: &Path,
    (trigger, nth): (&str, usize),
    rel: &'static str,
    files: &'static [(&'static str, &'static str)],
) -> Cell {
    let cell: Cell = Arc::default();
    let (kept, d) = (cell.clone(), d.to_owned());
    fake::on_look(&d.join(trigger), nth, move || {
        *kept.lock().unwrap() = Some(mount(&d, rel, files));
    });
    cell
}

/// What the mount of `cell` holds; it must have happened.
fn mounted(cell: &Cell) -> Vec<(String, String)> {
    let held = cell.lock().unwrap();
    contents(&held.as_ref().expect("the run never got to the look").at)
}

fn owned(files: &[(&str, &str)]) -> Vec<(String, String)> {
    files
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect()
}

fn one_at_a_time() -> Options {
    Options {
        jobs: 1,
        ..Default::default()
    }
}

#[test]
fn a_mount_appearing_between_two_remote_deletes_loses_no_file_in_it() {
    const SAME: &[(&str, &str)] = &[("a.txt", "a"), ("b.txt", "b")];
    let r = Rig::new(SEED);
    let (a, d) = (r.drive("a"), r.drive("d"));
    std::fs::remove_file(a.join("m/a.txt")).unwrap();
    std::fs::remove_file(a.join("m/b.txt")).unwrap();
    r.push(&a);
    let index = index_under(&d, "m");

    let cell = mount_after(&d, ("m/a.txt", 1), "m", SAME);
    let down = sync_down(&r.b, &d).unwrap();
    assert_eq!(mounted(&cell), owned(SAME));
    assert!(down.removed.is_empty(), "{down:?}");
    assert_eq!(index_under(&d, "m"), index);
    assert_eq!(points(&down.skipped), ["m/"]);
}

/// Both spellings are in the index, as an interrupted rename by case leaves them.
#[cfg(target_os = "macos")]
#[test]
fn a_mount_appearing_before_a_rename_by_case_is_not_renamed_in() {
    let r = Rig::new(&[("m/readme.txt", "r")]);
    let d = r.drive("d");
    let mut ix = Index::load(&d).unwrap().unwrap();
    let e = ix.entries["m/readme.txt"].clone();
    ix.entries.insert("m/Readme.txt".into(), e);
    ix.save(&d).unwrap();

    let cell = mount_after(&d, ("m/Readme.txt", 1), "m", &[("Readme.txt", "far")]);
    sync_down(&r.b, &d).unwrap();
    assert_eq!(mounted(&cell), owned(&[("Readme.txt", "far")]));
}

#[test]
fn a_mount_appearing_during_an_evict_keeps_its_file() {
    const SAME: &[(&str, &str)] = &[("a.txt", "a")];
    let r = Rig::new(SEED);
    let d = r.drive("d");
    let cell = mount_after(&d, ("m/a.txt", 3), "m", SAME);
    let ev = evict(&d, &["m/a.txt".into()], &opts()).unwrap();
    assert_eq!(mounted(&cell), owned(SAME));
    assert!(ev.evicted.is_empty(), "{ev:?}");
}

#[test]
fn a_mount_appearing_before_the_upload_sends_none_of_it() {
    const FAR: &[(&str, &str)] = &[("new.txt", "theirs, from the mount")];
    let r = Rig::new(SEED);
    let d = r.drive("d");
    wr(&d, "m/new.txt", "mine");
    let before = store(&r);
    let cell = mount_after(&d, ("m/new.txt", 2), "m", FAR);
    let up = sync_up_with(&r.b, &d, &one_at_a_time()).unwrap();
    assert_eq!(mounted(&cell), owned(FAR));
    assert!(up.put.is_empty(), "{up:?}");
    assert_eq!(store(&r), before);
}

#[test]
fn a_mount_appearing_before_the_delete_deletes_nothing() {
    let r = Rig::new(SEED);
    let d = r.drive("d");
    std::fs::remove_file(d.join("m/a.txt")).unwrap();
    let before = store(&r);
    let cell = mount_after(&d, ("m", 3), "m", &[("far", "f")]);
    let up = sync_up_with(&r.b, &d, &one_at_a_time()).unwrap();
    assert_eq!(mounted(&cell), owned(&[("far", "f")]));
    assert!(up.deleted.is_empty(), "{up:?}");
    assert_eq!(store(&r), before);
}

#[test]
fn a_mount_appearing_while_a_file_is_fetched_gets_no_conflict_copy() {
    const FAR: &[(&str, &str)] = &[("a.txt", "theirs on the mount")];
    let r = Rig::new(SEED);
    let (a, d) = (r.drive("a"), r.drive("d"));
    wr(&a, "m/a.txt", "a, changed elsewhere");
    r.push(&a);
    let cell = mount_after(&d, ("m", 3), "m", FAR);
    let down = sync_down(&r.b, &d).unwrap();
    assert_eq!(mounted(&cell), owned(FAR));
    assert!(
        down.conflicts.is_empty() && down.updated.is_empty(),
        "{down:?}"
    );
}

#[test]
fn a_folder_unmounted_during_the_scan_stays_held_for_the_run() {
    let r = Rig::new(SEED);
    let d = r.drive("d");
    let (before, index) = (store(&r), index_under(&d, "m"));
    let m = mount(&d, "m", THEIRS);
    fake::on_look(&d.join("m"), 1, move || m.leave_empty());
    let up = sync_up(&r.b, &d).unwrap();
    assert!(
        std::fs::read_dir(d.join("m")).unwrap().next().is_none(),
        "never unmounted"
    );
    assert!(up.deleted.is_empty(), "{up:?}");
    assert_eq!(points(&up.skipped), ["m/"]);
    assert_eq!(store(&r), before);
    assert_eq!(index_under(&d, "m"), index);
}
