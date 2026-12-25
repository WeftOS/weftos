//! What `resolve` leaves in the index: it must not claim content the drive does not hold, nor
//! drop a pin.

use super::tests_rig::{B, Rig, rd, wr};
use super::*;
use crate::backend::ObjectBackend;

const OPTS: fn() -> Options = Options::default;

fn entry(d: &std::path::Path, rel: &str) -> Entry {
    Index::load(d).unwrap().unwrap().entries[rel].clone()
}

fn get(r: &Rig, rel: &str) -> Option<String> {
    r.b.inner
        .get(B, &format!("p/{rel}"))
        .ok()
        .map(|d| String::from_utf8(d).unwrap())
}

/// Evicted `f.txt` written over, changed in the store too, pushed into conflict. `f2.txt` holds
/// the same old bytes, so they stay cached.
fn conflict_on_an_evicted_file() -> (Rig, std::path::PathBuf) {
    let r = Rig::new(&[("f.txt", "old bytes"), ("f2.txt", "old bytes")]);
    let a = r.drive("a");
    assert_eq!(
        evict(&a, &["f.txt".into()], &OPTS()).unwrap().evicted,
        ["f.txt"]
    );
    wr(&a, "f.txt", "new local");
    r.b.seed("p/f.txt", "theirs now");
    assert_eq!(sync_up(&r.b, &a).unwrap().conflicts, ["f.txt"]);
    (r, a)
}

#[test]
fn keeping_local_with_no_file_never_places_the_old_bytes_as_the_new_version() {
    let (r, a) = conflict_on_an_evicted_file();
    std::fs::remove_file(a.join("f.txt")).unwrap();
    resolve(&a, "f.txt", Keep::Local).unwrap();

    // Another file with the store's bytes, so with the same etag.
    r.b.seed("p/g.txt", "theirs now");
    sync_down(&r.b, &a).unwrap();
    assert_eq!(rd(&a, "g.txt"), "theirs now");
    hydrate(&r.b, &a, &["f.txt".into()], false, &OPTS()).unwrap();
    assert_eq!(rd(&a, "f.txt"), "theirs now");
    let up = sync_up(&r.b, &a).unwrap();
    assert!(up.put.is_empty(), "{up:?}");
}

#[test]
fn keeping_local_with_a_folder_at_an_evicted_file_keeps_the_stores_file() {
    let (r, a) = conflict_on_an_evicted_file();
    std::fs::remove_file(a.join("f.txt")).unwrap();
    wr(&a, "f.txt/y", "below");
    resolve(&a, "f.txt", Keep::Local).unwrap();
    let up = sync_up(&r.b, &a).unwrap();
    assert!(up.put.is_empty() && up.deleted.is_empty(), "{up:?}");
    assert_eq!(get(&r, "f.txt").as_deref(), Some("theirs now"));
}

#[test]
fn keeping_local_keeps_a_pin() {
    let r = Rig::new(&[("f.txt", "v1")]);
    let a = r.drive("a");
    hydrate(&r.b, &a, &["f.txt".into()], true, &OPTS()).unwrap();
    assert_eq!(entry(&a, "f.txt").placement, Placement::Pinned);
    r.b.seed("p/f.txt", "theirs, and longer");
    wr(&a, "f.txt", "mine");
    assert_eq!(sync_up(&r.b, &a).unwrap().conflicts, ["f.txt"]);
    resolve(&a, "f.txt", Keep::Local).unwrap();
    assert_eq!(entry(&a, "f.txt").placement, Placement::Pinned);
    assert_eq!(sync_up(&r.b, &a).unwrap().put, ["f.txt"]);
    let ev = evict(&a, &["f.txt".into()], &OPTS()).unwrap();
    assert!(ev.evicted.is_empty(), "{ev:?}");
    assert_eq!(rd(&a, "f.txt"), "mine");
}

/// Resolves to the local side, pulls twice, and expects the next push to send the one file.
fn kept_local_survives_a_pull(r: &Rig, d: &std::path::Path, rel: &str) {
    resolve(d, rel, Keep::Local).unwrap();
    for _ in 0..2 {
        let down = r.pull(d);
        assert!(
            down.conflicts.is_empty() && down.open_conflicts == 0,
            "{down:?}"
        );
    }
    let up = r.push(d);
    assert_eq!((up.put.len(), up.conflicts.len()), (1, 0), "{up:?}");
}

#[test]
fn keeping_local_on_a_virtual_conflict_uploads_it() {
    let r = Rig::new(&[("keep/in.txt", "in"), ("other/out.txt", "theirs")]);
    let a = r.t.path().join("a");
    materialise_sparse(&r.b, B, "p/", &a, &["keep/".into()], &Options::default()).unwrap();
    wr(&a, "other/out.txt", "mine");
    assert_eq!(r.push(&a).conflicts, ["other/out.txt"]);
    resolve(&a, "other/out.txt", Keep::Local).unwrap();

    let up = r.push(&a);
    assert_eq!((up.put.len(), up.conflicts.len()), (1, 0), "{up:?}");
    assert_eq!(get(&r, "other/out.txt").as_deref(), Some("mine"));
}

#[test]
fn keeping_local_holds_through_a_pull_on_a_full_drive() {
    let r = Rig::new(&[("f.txt", "v1")]);
    let a = r.drive("a");
    r.b.seed("p/f.txt", "theirs, and longer");
    wr(&a, "f.txt", "mine");
    assert_eq!(r.push(&a).conflicts, ["f.txt"]);
    kept_local_survives_a_pull(&r, &a, "f.txt");
    assert_eq!(get(&r, "f.txt").as_deref(), Some("mine"));
}

#[test]
fn keeping_local_holds_through_a_pull_when_both_made_the_file() {
    let r = Rig::new(&[("seed.txt", "s")]);
    let a = r.drive("a");
    r.b.seed("p/new.txt", "theirs, and longer");
    wr(&a, "new.txt", "mine");
    assert_eq!(r.push(&a).conflicts, ["new.txt"]);
    kept_local_survives_a_pull(&r, &a, "new.txt");
    assert_eq!(get(&r, "new.txt").as_deref(), Some("mine"));
}

#[test]
fn keeping_local_holds_through_a_pull_on_a_sparse_drive() {
    let r = Rig::new(&[("keep/in.txt", "in"), ("other/out.txt", "theirs")]);
    let a = r.t.path().join("a");
    materialise_sparse(&r.b, B, "p/", &a, &["keep/".into()], &Options::default()).unwrap();
    r.b.seed("p/other/out.txt", "theirs, and longer");
    wr(&a, "other/out.txt", "mine");
    assert_eq!(r.push(&a).conflicts, ["other/out.txt"]);
    kept_local_survives_a_pull(&r, &a, "other/out.txt");
    assert_eq!(get(&r, "other/out.txt").as_deref(), Some("mine"));
}

#[test]
fn keeping_local_sends_the_file_even_if_it_went_back_to_the_synced_bytes() {
    let r = Rig::new(&[("f.txt", "v1")]);
    let a = r.drive("a");
    r.b.seed("p/f.txt", "theirs, and longer");
    wr(&a, "f.txt", "mine");
    assert_eq!(r.push(&a).conflicts, ["f.txt"]);
    wr(&a, "f.txt", "v1");
    kept_local_survives_a_pull(&r, &a, "f.txt");
    assert_eq!(get(&r, "f.txt").as_deref(), Some("v1"));
}
