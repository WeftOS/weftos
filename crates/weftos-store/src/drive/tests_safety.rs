//! Runs that must not delete or overwrite what a user still has.

use std::path::Path;
use std::sync::atomic::Ordering;

use super::doubt::STOP;
use super::seen::BEFORE_LAST_LOOK;
use super::tests_rig::{B, Rig, rd, wr};
use super::*;
use crate::backend::ObjectBackend;

fn stored(rig: &Rig, rel: &str) -> Option<String> {
    let bytes = rig.b.inner.get(B, &format!("p/{rel}")).ok()?;
    Some(String::from_utf8(bytes).unwrap())
}

/// Rename in one drive, then take the rename through another and back.
fn respelled(old: &str, new: &str) {
    let rig = Rig::new(&[(old, "keep me")]);
    let (a, b) = (rig.drive("a"), rig.drive("b"));
    std::fs::rename(a.join(old), a.join(new)).unwrap();
    rig.push(&a);
    rig.pull(&b);
    assert_eq!(rd(&b, new), "keep me", "{old:?} -> {new:?} after the pull");
    rig.push(&b);
    assert_eq!(stored(&rig, new).as_deref(), Some("keep me"), "{old:?} -> {new:?} in the store");
    rig.pull(&a);
    assert_eq!(rd(&a, new), "keep me", "{old:?} -> {new:?} back at the start");
}

#[test]
fn a_name_respelled_in_unicode_form_keeps_its_file() {
    respelled("caf\u{e9}.txt", "cafe\u{301}.txt");
}

#[test]
fn a_name_respelled_in_case_keeps_its_file() {
    respelled("Notes.txt", "notes.txt");
}

#[test]
fn a_delete_whose_answer_was_lost_is_not_repeated() {
    let rig = Rig::new(&[("f", "same bytes")]);
    let a = rig.drive("a");
    std::fs::remove_file(a.join("f")).unwrap();
    rig.b.lose_delete_answer.store(true, Ordering::SeqCst);
    assert!(sync_up(&rig.b, &a).is_err());
    rig.b.lose_delete_answer.store(false, Ordering::SeqCst);
    wr(&a, "f", "same bytes");
    rig.pull(&a);
    assert_eq!(rd(&a, "f"), "same bytes");
    rig.push(&a);
    assert_eq!(stored(&rig, "f").as_deref(), Some("same bytes"));
}

/// Another drive deletes `f`; this one pulls that and is stopped before it saves its index.
fn stopped_pull(rig: &Rig) -> (std::path::PathBuf, std::path::PathBuf) {
    let (a, b) = (rig.drive("a"), rig.drive("b"));
    std::fs::remove_file(a.join("f")).unwrap();
    rig.push(&a);
    STOP.set(true);
    let stopped = sync_down(&rig.b, &b);
    STOP.set(false);
    assert!(stopped.is_err());
    assert!(!b.join("f").exists());
    (a, b)
}

#[test]
fn a_stopped_pull_is_not_sent_back_as_a_delete() {
    let rig = Rig::new(&[("f", "same bytes")]);
    let (a, b) = stopped_pull(&rig);
    wr(&a, "f", "same bytes");
    rig.push(&a);
    rig.push(&b);
    assert_eq!(stored(&rig, "f").as_deref(), Some("same bytes"));
}

#[test]
fn a_file_put_back_after_a_stopped_pull_is_kept() {
    let rig = Rig::new(&[("f", "same bytes")]);
    let (_, b) = stopped_pull(&rig);
    wr(&b, "f", "same bytes");
    rig.pull(&b);
    assert_eq!(rd(&b, "f"), "same bytes");
}

/// Pull into `dir` while the user writes `f` between the run's first look at it and its last.
fn pull_while_writing(rig: &Rig, dir: &Path) {
    let mut wrote = false;
    BEFORE_LAST_LOOK.set(Some(Box::new(move |path: &Path| {
        if !wrote && path.ends_with("f") {
            wrote = true;
            std::fs::write(path, "written meanwhile").unwrap();
        }
    })));
    let pulled = sync_down(&rig.b, dir);
    BEFORE_LAST_LOOK.set(None);
    drop(pulled);
}

#[test]
fn a_write_while_a_pull_replaces_the_file_is_kept() {
    let rig = Rig::new(&[("f", "first")]);
    let (a, b) = (rig.drive("a"), rig.drive("b"));
    wr(&a, "f", "from the other drive");
    rig.push(&a);
    pull_while_writing(&rig, &b);
    assert_eq!(rd(&b, "f"), "written meanwhile");
    rig.pull(&b);
    assert_eq!(rd(&b, "f"), "written meanwhile");
    assert_eq!(stored(&rig, "f").as_deref(), Some("from the other drive"));
}

#[test]
fn a_write_while_a_pull_removes_the_file_is_kept() {
    let rig = Rig::new(&[("f", "first")]);
    let (a, b) = (rig.drive("a"), rig.drive("b"));
    std::fs::remove_file(a.join("f")).unwrap();
    rig.push(&a);
    pull_while_writing(&rig, &b);
    assert_eq!(rd(&b, "f"), "written meanwhile");
    rig.pull(&b);
    assert_eq!(rd(&b, "f"), "written meanwhile");
}

const NFC: &str = "caf\u{e9}.txt";
const NFD: &str = "cafe\u{301}.txt";

#[test]
fn two_store_names_for_one_file_are_not_deleted() {
    let rig = Rig::new(&[(NFC, "both"), (NFD, "both")]);
    let a = rig.drive("a");
    rig.push(&a);
    assert_eq!(stored(&rig, NFC).as_deref(), Some("both"));
    assert_eq!(stored(&rig, NFD).as_deref(), Some("both"));
}

/// The other spelling arrives after the conflict was recorded on this one.
#[test]
fn taking_a_remote_delete_keeps_a_file_that_has_another_name() {
    let rig = Rig::new(&[(NFC, "first")]);
    let a = rig.drive("a");
    wr(&a, NFC, "edited here");
    rig.b.inner.delete(B, &format!("p/{NFC}")).unwrap();
    rig.pull(&a);
    rig.b.seed(&format!("p/{NFD}"), "edited here");
    rig.pull(&a);
    resolve(&a, NFC, Keep::Remote).unwrap();
    assert_eq!(rd(&a, NFD), "edited here");
}
