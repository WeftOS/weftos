//! What a sync leaves out: only what `.weftignore` lists, and never by deleting anything.

use super::tests_hardening::{Rig, rd, sorted, wr};
use super::*;
use crate::backend::{AdminBackend, ObjectBackend};
use crate::mem::MemBackend;

const BK: &str = "b-ignore";

fn be() -> MemBackend {
    let b = MemBackend::new();
    b.create_bucket(BK, &[]).unwrap();
    b
}

/// Every name a drive once left out on its own.
const ONCE_HELD: [&str; 9] =
    [".env", "cfg/prod.tfvars", "id_ed25519", "deploy.key", ".git/config", ".claude/settings.json", ".envrc", ".DS_Store", "node_modules/a/index.js"];

#[test]
fn without_an_ignore_file_every_file_goes_up_and_comes_down() {
    let b = be();
    let rig = Rig::new(&b, BK, "p");
    let a = rig.join("a");
    for rel in ONCE_HELD {
        wr(&a, rel, "x");
    }
    wr(&a, "notes.txt", "-----BEGIN OPENSSH PRIVATE KEY-----\nabc\n");
    let up = sync_up(&b, &a).unwrap();
    assert!(up.skipped.is_empty(), "{:?}", up.skipped);
    assert_eq!(up.put.len(), ONCE_HELD.len() + 1);
    let z = rig.join("z");
    for rel in ONCE_HELD {
        assert_eq!(rd(&z, rel), "x", "{rel}");
    }
}

#[test]
fn an_ignored_path_is_not_sent_and_is_reported_as_the_owners_choice() {
    let b = be();
    let rig = Rig::new(&b, BK, "p");
    let a = rig.join("a");
    wr(&a, IGNORE_FILE, "node_modules/\n*.env\n!example.env\n");
    for rel in ["node_modules/x/y.js", "node_modules/z.js", "prod.env", "example.env", "main.rs"] {
        wr(&a, rel, "x");
    }
    let up = sync_up(&b, &a).unwrap();
    assert_eq!(sorted(up.put.clone()), [IGNORE_FILE, "example.env", "main.rs"]);
    let left: Vec<_> = up.skipped.iter().map(|k| (k.path.as_str(), k.why)).collect();
    assert_eq!(left, [("node_modules/", SkipWhy::Ignored), ("prod.env", SkipWhy::Ignored)], "a folder is one entry");
    assert!(up.skipped.iter().all(|k| k.why.excluded_by_design()));
}

#[test]
fn ignoring_a_synced_file_deletes_it_nowhere_and_stops_carrying_its_changes() {
    let b = be();
    let rig = Rig::new(&b, BK, "p");
    let a = rig.join("a");
    wr(&a, "cache/c.bin", "one");
    wr(&a, "keep.txt", "k");
    wr(&a, "gone.txt", "g");
    sync_up(&b, &a).unwrap();
    let z = rig.join("z");
    wr(&a, IGNORE_FILE, "cache/\ngone.txt\n");
    wr(&z, IGNORE_FILE, "cache/\ngone.txt\n");

    wr(&a, "cache/c.bin", "two, longer");
    std::fs::remove_file(a.join("gone.txt")).unwrap();
    let up = sync_up(&b, &a).unwrap();
    assert!(up.deleted.is_empty(), "{:?}", up.deleted);
    assert_eq!(rig.text("cache/c.bin").as_deref(), Some("one"));
    assert_eq!(rig.text("gone.txt").as_deref(), Some("g"));

    // Deleted in the store: an ignoring device keeps its own copy.
    b.delete(BK, &rig.key("cache/c.bin")).unwrap();
    let down = sync_down(&b, &z).unwrap();
    assert!(down.removed.is_empty(), "{:?}", down.removed);
    assert_eq!(rd(&z, "cache/c.bin"), "one");
}

#[test]
fn an_ignored_key_is_not_written_into_the_tree() {
    let b = be();
    let rig = Rig::new(&b, BK, "p");
    let d = rig.join("d");
    wr(&d, IGNORE_FILE, ".git/\n");
    rig.seed(".git/hooks/post-checkout", "#!/bin/sh");
    rig.seed("a.txt", "a");
    let down = sync_down(&b, &d).unwrap();
    assert!(d.join("a.txt").is_file() && !d.join(".git").exists());
    assert_eq!(down.skipped.iter().map(|k| k.why).collect::<Vec<_>>(), [SkipWhy::Ignored]);
}

#[test]
fn an_ignore_file_that_cannot_be_read_stops_the_run() {
    let b = be();
    let rig = Rig::new(&b, BK, "p");
    let d = rig.join("d");
    wr(&d, "secret.env", "x");
    std::fs::write(d.join(IGNORE_FILE), [0xff, 0xfe]).unwrap();
    assert!(sync_up(&b, &d).is_err());
    assert_eq!(rig.text("secret.env"), None);
}
