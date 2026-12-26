//! A folder of a drive with something mounted on it is held: no operation sends, deletes, places,
//! moves or evicts anything under it, no walk goes into it, and the run says so.
//!
//! The mount is a fake ([`fake`]): the folder's own files are set aside, others put in its place,
//! and the device lookup answers another number for it.

use std::path::{Path, PathBuf};

use super::mounts::fake;
use super::tests_rig::{B, Rig, rd, wr};
use super::*;
use crate::backend::ObjectBackend;

mod after;
mod midrun;
mod release;

const SEED: &[(&str, &str)] = &[
    ("keep.txt", "k"),
    ("m/a.txt", "a"),
    ("m/b.txt", "b"),
    ("m/deep/c.txt", "c"),
];

/// What is on the mounted file system.
const THEIRS: &[(&str, &str)] = &[
    ("a.txt", "remote a, longer"),
    ("r.txt", "only remote"),
    ("sub/s.txt", "s"),
];

fn opts() -> Options {
    Options::default()
}

struct Mounted {
    at: PathBuf,
    under: tempfile::TempDir,
}

/// Mount over `d/rel`: what was there is covered, `files` show instead.
fn mount(d: &Path, rel: &str, files: &[(&str, &str)]) -> Mounted {
    let (at, under) = (d.join(rel), tempfile::tempdir().unwrap());
    if at.exists() {
        std::fs::rename(&at, under.path().join("was")).unwrap();
    }
    std::fs::create_dir_all(&at).unwrap();
    for (name, data) in files {
        wr(&at, name, data);
    }
    fake::mount(&at);
    Mounted { at, under }
}

impl Mounted {
    /// Unmount; the covered folder comes back.
    fn restore(self) {
        fake::unmount(&self.at);
        std::fs::remove_dir_all(&self.at).unwrap();
        std::fs::rename(self.under.path().join("was"), &self.at).unwrap();
    }

    /// Unmount, leaving an empty mount-point folder.
    fn leave_empty(self) {
        fake::unmount(&self.at);
        std::fs::remove_dir_all(&self.at).unwrap();
        std::fs::create_dir(&self.at).unwrap();
    }

    fn untouched(&self) {
        let want: Vec<(String, String)> = THEIRS
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        assert_eq!(contents(&self.at), want, "the mounted files changed");
    }
}

/// The files under `at` and what they hold.
fn contents(at: &Path) -> Vec<(String, String)> {
    let mut seen = Vec::new();
    let mut stack = vec![at.to_owned()];
    while let Some(dir) = stack.pop() {
        for e in std::fs::read_dir(dir).unwrap() {
            let e = e.unwrap();
            if e.file_type().unwrap().is_dir() {
                stack.push(e.path());
            } else {
                let rel = e
                    .path()
                    .strip_prefix(at)
                    .unwrap()
                    .to_str()
                    .unwrap()
                    .to_owned();
                seen.push((rel, std::fs::read_to_string(e.path()).unwrap()));
            }
        }
    }
    seen.sort();
    seen
}

/// The store's data keys and their bytes, delete markers included.
fn store(r: &Rig) -> Vec<(String, String)> {
    let mut all: Vec<(String, String)> =
        r.b.inner
            .list(B, "p/")
            .unwrap()
            .into_iter()
            .map(|m| {
                (
                    m.key.clone(),
                    String::from_utf8(r.b.inner.get(B, &m.key).unwrap()).unwrap(),
                )
            })
            .collect();
    all.sort();
    all
}

fn index_under(d: &Path, rel: &str) -> Vec<(String, Entry)> {
    let below = format!("{rel}/");
    Index::load(d)
        .unwrap()
        .unwrap()
        .entries
        .into_iter()
        .filter(|(k, _)| k.starts_with(&below))
        .collect()
}

/// The paths a run reported as mount points.
fn points(skipped: &[Skipped]) -> Vec<&str> {
    skipped
        .iter()
        .filter(|s| s.why == SkipWhy::MountPoint)
        .map(|s| s.path.as_str())
        .collect()
}

#[test]
fn a_push_sends_and_deletes_nothing_under_a_mount_and_says_so() {
    let r = Rig::new(SEED);
    let d = r.drive("d");
    let (before, index) = (store(&r), index_under(&d, "m"));
    let m = mount(&d, "m", THEIRS);
    wr(&d, "new.txt", "n");

    let up = sync_up(&r.b, &d).unwrap();
    assert_eq!(up.put, ["new.txt"]);
    assert!(up.deleted.is_empty() && up.conflicts.is_empty(), "{up:?}");
    assert_eq!(points(&up.skipped), ["m/"]);
    assert!(
        !SkipWhy::MountPoint.excluded_by_design(),
        "the run must count as incomplete"
    );
    assert_eq!(store(&r).len(), before.len() + 1);
    assert_eq!(index_under(&d, "m"), index);
    assert_eq!(
        fake::looked_below(&m.at),
        Vec::<PathBuf>::new(),
        "the walk went into the mount"
    );
    m.untouched();
}

#[test]
fn a_push_of_named_paths_stops_at_the_mount() {
    let r = Rig::new(SEED);
    let d = r.drive("d");
    let (before, index) = (store(&r), index_under(&d, "m"));
    let m = mount(&d, "m", THEIRS);
    for named in [
        "m",
        "m/a.txt",
        "m/r.txt",
        "m/b.txt",
        "m/deep/c.txt",
        "m/sub",
    ] {
        let up = sync_up_paths(&r.b, &d, &Dirty::paths([named]), &opts()).unwrap();
        assert!(
            up.put.is_empty() && up.deleted.is_empty(),
            "{named}: {up:?}"
        );
        assert_eq!(points(&up.skipped), ["m/"], "{named}");
    }
    assert_eq!(store(&r), before);
    assert_eq!(index_under(&d, "m"), index);
    assert_eq!(fake::looked_below(&m.at), Vec::<PathBuf>::new());
    m.untouched();
}

#[test]
fn a_push_of_named_paths_sends_nothing_under_a_mount() {
    let r = Rig::new(SEED);
    let d = r.drive("d");
    let before = store(&r);
    let m = mount(&d, "m", THEIRS);
    let up = sync_up_paths(&r.b, &d, &Dirty::paths(["m/a.txt", "m/b.txt"]), &opts()).unwrap();
    assert!(up.put.is_empty() && up.deleted.is_empty(), "{up:?}");
    assert_eq!(store(&r), before);
    m.untouched();
}

#[test]
fn a_mount_appearing_after_the_scan_stops_the_deletes() {
    let r = Rig::new(SEED);
    let d = r.drive("d");
    for f in ["m/a.txt", "m/b.txt", "m/deep/c.txt"] {
        std::fs::remove_file(d.join(f)).unwrap();
    }
    let before = store(&r);
    let at = d.join("m");
    let (up, _) = sync_up::run_planned(&r.b, &d, &opts(), &Dirty::Tree, &mut |_, changes| {
        assert_eq!(changes.len(), 3);
        fake::mount(&at);
        Ok(())
    })
    .unwrap();
    let up = up.unwrap();
    assert!(up.deleted.is_empty(), "{up:?}");
    assert_eq!(points(&up.skipped), ["m/"]);
    assert_eq!(store(&r), before);
}

/// Another drive changes, deletes and adds under `m`, and pushes.
fn change_under_m(r: &Rig, a: &Path) {
    wr(a, "m/a.txt", "a, changed elsewhere");
    std::fs::remove_file(a.join("m/b.txt")).unwrap();
    wr(a, "m/new.txt", "made elsewhere");
    wr(a, "keep.txt", "k2");
    r.push(a);
}

fn assert_caught_up(d: &Path) {
    assert_eq!(rd(d, "m/a.txt"), "a, changed elsewhere");
    assert!(!d.join("m/b.txt").exists());
    assert_eq!(rd(d, "m/new.txt"), "made elsewhere");
}

#[test]
fn a_refresh_leaves_a_mount_alone_and_catches_up_after() {
    let r = Rig::new(SEED);
    let (a, d) = (r.drive("a"), r.drive("d"));
    let index = index_under(&d, "m");
    let m = mount(&d, "m", THEIRS);
    change_under_m(&r, &a);

    let down = sync_down(&r.b, &d).unwrap();
    assert_eq!(down.updated, ["keep.txt"]);
    assert!(
        down.created.is_empty() && down.removed.is_empty() && down.conflicts.is_empty(),
        "{down:?}"
    );
    assert_eq!(points(&down.skipped), ["m/"]);
    assert_eq!(index_under(&d, "m"), index);
    assert_eq!(fake::looked_below(&m.at), Vec::<PathBuf>::new());
    m.untouched();

    m.restore();
    sync_down(&r.b, &d).unwrap();
    assert_caught_up(&d);
}

#[test]
fn a_pull_leaves_a_mount_alone_and_loses_nothing() {
    let r = Rig::new(SEED);
    let (a, d) = (r.drive("a"), r.drive("d"));
    let index = index_under(&d, "m");
    let m = mount(&d, "m", THEIRS);
    change_under_m(&r, &a);

    let down = r.pull(&d);
    assert_eq!(down.updated, ["keep.txt"]);
    assert!(
        down.created.is_empty() && down.removed.is_empty() && down.conflicts.is_empty(),
        "{down:?}"
    );
    assert_eq!(points(&down.skipped), ["m/"]);
    // Still said when nothing new arrives.
    let down = r.pull(&d);
    assert_eq!(points(&down.skipped), ["m/"]);
    assert_eq!(index_under(&d, "m"), index);
    assert_eq!(fake::looked_below(&m.at), Vec::<PathBuf>::new());
    m.untouched();

    m.restore();
    let down = r.pull(&d);
    assert_eq!(points(&down.skipped), Vec::<&str>::new());
    assert_caught_up(&d);
}

#[test]
fn a_first_fill_places_nothing_on_a_mount() {
    let r = Rig::new(SEED);
    let d = r.t.path().join("d");
    std::fs::create_dir_all(&d).unwrap();
    let m = mount(&d, "m", THEIRS);
    let rep = materialise(&r.b, B, "p/", &d).unwrap();
    assert_eq!(rep.created, ["keep.txt"]);
    assert_eq!(points(&rep.skipped), ["m/"]);
    assert!(index_under(&d, "m").is_empty());
    m.untouched();
    let up = sync_up(&r.b, &d).unwrap();
    assert!(up.put.is_empty() && up.deleted.is_empty(), "{up:?}");

    m.leave_empty();
    let down = r.pull(&d);
    assert_eq!(
        points(&down.skipped),
        Vec::<&str>::new(),
        "nothing synced there to guard"
    );
    assert_eq!(rd(&d, "m/a.txt"), "a");
}

#[test]
fn a_sparse_refill_keeps_the_entries_under_a_mount() {
    let r = Rig::new(SEED);
    let d = r.t.path().join("d");
    materialise_sparse(&r.b, B, "p/", &d, &["keep.txt".into()], &opts()).unwrap();
    let index = index_under(&d, "m");
    assert_eq!(index.len(), 3);
    let m = mount(&d, "m", THEIRS);
    let rep = materialise_sparse(
        &r.b,
        B,
        "p/",
        &d,
        &["keep.txt".into(), "m/".into()],
        &opts(),
    )
    .unwrap();
    assert!(
        rep.hydrated.is_empty() && rep.virtualised.is_empty(),
        "{rep:?}"
    );
    assert_eq!(points(&rep.skipped), ["m/"]);
    assert_eq!(index_under(&d, "m"), index);
    m.untouched();
}

#[test]
fn hydrate_and_evict_refuse_under_a_mount() {
    let r = Rig::new(SEED);
    let d = r.drive("d");
    evict(&d, &["m/b.txt".into()], &opts()).unwrap();
    let index = index_under(&d, "m");
    // The mounted file holds the very bytes that were synced: evicting it would look clean.
    let same: &[(&str, &str)] = &[("a.txt", "a")];
    let m = mount(&d, "m", same);

    let ev = evict(&d, &["m/a.txt".into()], &opts()).unwrap();
    assert!(ev.evicted.is_empty(), "{ev:?}");
    assert_eq!(points(&ev.refused), ["m/"]);
    let ev = evict_lru_to_budget(&d, 0, &opts()).unwrap();
    assert_eq!(ev.evicted, ["keep.txt"]);
    let hy = hydrate(
        &r.b,
        &d,
        &["m/b.txt".into(), "m/a.txt".into()],
        true,
        &opts(),
    )
    .unwrap();
    assert!(hy.hydrated.is_empty() && hy.already_hydrated == 0, "{hy:?}");
    assert_eq!(points(&hy.skipped), ["m/"]);
    assert_eq!(index_under(&d, "m"), index);
    assert_eq!(rd(&d, "m/a.txt"), "a");
    assert!(!m.at.join("b.txt").exists());
}

/// A conflict open on `rel`: changed here and in the store.
fn conflicted(r: &Rig, d: &Path, rel: &str) {
    wr(d, rel, "mine");
    r.b.seed(&format!("p/{rel}"), "theirs, and longer");
    assert_eq!(sync_up(&r.b, d).unwrap().conflicts, [rel]);
}

#[test]
fn resolve_refuses_under_a_mount() {
    let r = Rig::new(SEED);
    let d = r.drive("d");
    conflicted(&r, &d, "m/a.txt");
    let held = Index::load(&d).unwrap().unwrap();
    let copy = held.conflicts["m/a.txt"].remote_copy.clone().unwrap();
    let m = mount(&d, "m", &[("a.txt", "remote")]);
    wr(&d, &copy, "a file of that name over there");
    for keep in [Keep::Local, Keep::Remote] {
        let err = resolve(&d, "m/a.txt", keep).unwrap_err().to_string();
        assert!(err.contains("mount point"), "{err}");
    }
    assert_eq!(rd(&d, "m/a.txt"), "remote");
    assert!(d.join(&copy).exists());
    let now = Index::load(&d).unwrap().unwrap();
    assert_eq!((now.entries, now.conflicts), (held.entries, held.conflicts));
    drop(m);
}

#[test]
fn resolve_does_not_move_a_folder_with_a_mount_inside() {
    let r = Rig::new(&[("x", "v1")]);
    let d = r.drive("d");
    conflicted(&r, &d, "x");
    std::fs::remove_file(d.join("x")).unwrap();
    wr(&d, "x/note", "n");
    let m = mount(&d, "x/remote", &[("f", "far")]);
    let err = resolve(&d, "x", Keep::Remote).unwrap_err().to_string();
    assert!(err.contains("mount point"), "{err}");
    assert_eq!(rd(&d, "x/remote/f"), "far");
    assert!(!d.join("x.local").exists());
    drop(m);
}

#[test]
fn the_ignore_file_leaves_a_mount_alone_quietly() {
    let r = Rig::new(SEED);
    let (a, d) = (r.drive("a"), r.drive("d"));
    let index = index_under(&d, "m");
    wr(&d, IGNORE_FILE, "m/\n");
    let m = mount(&d, "m", THEIRS);
    let up = sync_up(&r.b, &d).unwrap();
    assert_eq!(up.put, [IGNORE_FILE]);
    assert!(
        up.deleted.is_empty() && points(&up.skipped).is_empty(),
        "{up:?}"
    );
    let up = sync_up_paths(&r.b, &d, &Dirty::paths(["m/a.txt"]), &opts()).unwrap();
    assert!(
        up.put.is_empty() && up.deleted.is_empty() && points(&up.skipped).is_empty(),
        "{up:?}"
    );
    change_under_m(&r, &a);
    let down = sync_down(&r.b, &d).unwrap();
    assert!(points(&down.skipped).is_empty(), "{down:?}");
    assert_eq!(index_under(&d, "m"), index);
    assert_eq!(fake::looked_below(&m.at), Vec::<PathBuf>::new());
    m.untouched();
}
