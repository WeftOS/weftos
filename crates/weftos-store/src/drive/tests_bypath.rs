//! A push of named paths: only those are read and sent, and what cannot be named falls back to a
//! scan.

use std::time::{Duration, Instant};

use super::tests_rig::{B, Rig, data_lists, wr};
use super::*;
use crate::backend::ObjectBackend;

fn push_named(r: &Rig, d: &std::path::Path, names: &[&str]) -> UpReport {
    sync_up_paths(
        &r.b,
        d,
        &Dirty::paths(names.iter().copied()),
        &Options::default(),
    )
    .unwrap()
}

fn stored(r: &Rig) -> Vec<String> {
    let mut keys: Vec<String> =
        r.b.inner
            .list(B, "p/")
            .unwrap()
            .into_iter()
            .filter(|m| !m.key.starts_with("p/.drive"))
            .map(|m| m.key.trim_start_matches("p/").to_owned())
            .collect();
    keys.sort();
    keys
}

#[test]
fn only_the_named_paths_are_read_and_sent() {
    let r = Rig::new(&[("a.txt", "1"), ("b.txt", "1"), ("c/d.txt", "1")]);
    let a = r.drive("a");
    for f in ["a.txt", "b.txt", "c/d.txt"] {
        wr(&a, f, "changed");
    }
    r.b.take();
    let up = push_named(&r, &a, &["b.txt"]);
    assert_eq!(up.put, ["b.txt"]);
    let calls = r.b.take();
    assert!(
        calls
            .iter()
            .all(|c| c.1 == "p/b.txt" || c.1.starts_with("p/.drive-tombstones/")),
        "{calls:?}"
    );
    assert_eq!(data_lists(&calls), 0);
    // The others are still to be sent.
    assert_eq!(sync_up(&r.b, &a).unwrap().put, ["a.txt", "c/d.txt"]);
}

#[test]
fn named_deletes_renames_and_folders_are_sent() {
    let r = Rig::new(&[
        ("gone.txt", "g"),
        ("old.txt", "o"),
        ("dir/x.txt", "x"),
        ("dir/deep/y.txt", "y"),
        ("keep.txt", "k"),
    ]);
    let a = r.drive("a");
    std::fs::remove_file(a.join("gone.txt")).unwrap();
    std::fs::rename(a.join("old.txt"), a.join("new.txt")).unwrap();
    std::fs::rename(a.join("dir"), a.join("moved")).unwrap();
    wr(&a, "fresh/one.txt", "1");

    let up = push_named(
        &r,
        &a,
        &["gone.txt", "old.txt", "new.txt", "dir", "moved", "fresh"],
    );
    assert_eq!(
        up.put,
        [
            "fresh/one.txt",
            "moved/deep/y.txt",
            "moved/x.txt",
            "new.txt"
        ]
    );
    assert_eq!(
        up.deleted,
        ["dir/deep/y.txt", "dir/x.txt", "gone.txt", "old.txt"]
    );
    assert_eq!(
        stored(&r),
        [
            "fresh/one.txt",
            "keep.txt",
            "moved/deep/y.txt",
            "moved/x.txt",
            "new.txt"
        ]
    );
    let after = sync_up(&r.b, &a).unwrap();
    assert!(
        after.put.is_empty() && after.deleted.is_empty(),
        "{after:?}"
    );

    // A folder that became a file.
    std::fs::remove_dir_all(a.join("moved")).unwrap();
    wr(&a, "moved", "a file now");
    let up = push_named(&r, &a, &["moved"]);
    assert_eq!((up.put.len(), up.deleted.len()), (1, 2), "{up:?}");
}

#[test]
fn a_rename_by_case_is_sent_whichever_name_is_given() {
    for named in ["Readme.md", "readme.md"] {
        let r = Rig::new(&[("readme.md", "hello")]);
        let a = r.drive("a");
        std::fs::rename(a.join("readme.md"), a.join("Readme.md")).unwrap();
        let up = push_named(&r, &a, &[named]);
        assert_eq!(stored(&r), ["Readme.md"], "named {named}: {up:?}");
        assert_eq!(
            Index::load(&a)
                .unwrap()
                .unwrap()
                .entries
                .keys()
                .collect::<Vec<_>>(),
            ["Readme.md"]
        );
    }
}

#[test]
fn what_cannot_be_named_falls_back_to_a_whole_scan() {
    for dirty in [Dirty::Tree, Dirty::paths([""]), Dirty::paths([IGNORE_FILE])] {
        let r = Rig::new(&[("a.txt", "1")]);
        let a = r.drive("a");
        wr(&a, "b.txt", "2");
        wr(&a, "c/d.txt", "3");
        let up = sync_up_paths(&r.b, &a, &dirty, &Options::default()).unwrap();
        assert_eq!(up.put, ["b.txt", "c/d.txt"], "{dirty:?}");
    }
    let mut merged = Dirty::paths(["a"]);
    merged.merge(Dirty::Tree);
    merged.merge(Dirty::paths(["b"]));
    assert_eq!(merged, Dirty::Tree);
}

#[test]
fn a_path_that_leaves_the_drive_is_not_followed() {
    let r = Rig::new(&[("a.txt", "1")]);
    let a = r.drive("a");
    wr(r.t.path(), "secret", "outside");
    let up = push_named(&r, &a, &["../secret", "/etc/hosts", ".drive/index.json"]);
    assert!(up.put.is_empty() && up.deleted.is_empty(), "{up:?}");
    assert_eq!(up.skipped.len(), 2, "{up:?}");
}

#[test]
fn a_watcher_told_of_events_looks_only_at_what_was_named_or_is_pending() {
    let r = Rig::new(&[("a.txt", "1"), ("b.txt", "1")]);
    let a = r.drive("a");
    let cfg = WatchConfig {
        quiet: Duration::from_secs(1),
        ..Default::default()
    };
    let mut w = Watcher::new(&a, cfg).unwrap();
    w.expect_events();
    let t = Instant::now();
    let at = |s| t + Duration::from_secs(s);
    assert_eq!(w.poll(at(0)).unwrap(), None);

    wr(&a, "a.txt", "changed");
    wr(&a, "b.txt", "changed");
    w.note(Dirty::paths(["a.txt"]));
    assert_eq!(w.poll(at(1)).unwrap(), None);
    let batch = w.poll(at(3)).unwrap().unwrap();
    assert_eq!(
        batch.iter().map(|c| c.path.as_str()).collect::<Vec<_>>(),
        ["a.txt"]
    );

    // Lost events: the whole tree.
    w.note(Dirty::Tree);
    assert_eq!(w.poll(at(4)).unwrap(), None);
    assert_eq!(w.poll(at(6)).unwrap().unwrap().len(), 2);
}

#[cfg(feature = "drive-notify")]
#[test]
fn an_event_names_paths_and_one_that_cannot_is_the_tree() {
    use notify::event::{AccessKind, CreateKind, Flag};
    use notify::{Event, EventKind};

    use super::watch::named;

    let root = std::path::Path::new("/drive");
    let create = |p: &str| Event::new(EventKind::Create(CreateKind::File)).add_path(p.into());
    assert_eq!(
        named(root, Ok(create("/drive/a/b.txt"))),
        Dirty::paths(["a/b.txt"])
    );
    assert_eq!(
        named(root, Ok(create("/drive/.drive/index.json"))),
        Dirty::default()
    );
    assert_eq!(
        named(
            root,
            Ok(Event::new(EventKind::Access(AccessKind::Read)).add_path("/drive/a".into()))
        ),
        Dirty::default()
    );
    // A merged event that names a folder rescans it; one that names nothing rescans the tree.
    let lost = |e: Event| e.set_flag(Flag::Rescan);
    assert_eq!(
        named(root, Ok(lost(create("/drive/a")))),
        Dirty::paths(["a"])
    );
    assert_eq!(
        named(root, Ok(lost(Event::new(EventKind::Other)))),
        Dirty::Tree
    );
    assert_eq!(named(root, Ok(lost(create("/drive")))), Dirty::Tree);
    assert_eq!(named(root, Ok(Event::new(EventKind::Any))), Dirty::Tree);
    assert_eq!(named(root, Ok(create("/elsewhere/a"))), Dirty::Tree);
    assert_eq!(
        named(root, Err(notify::Error::generic("overflow"))),
        Dirty::Tree
    );
}

#[test]
fn a_file_that_became_a_folder_is_deleted_when_only_the_child_is_named() {
    let r = Rig::new(&[("x", "a file")]);
    let a = r.drive("a");
    std::fs::remove_file(a.join("x")).unwrap();
    wr(&a, "x/y", "below");
    let up = push_named(&r, &a, &["x/y"]);
    assert_eq!((up.deleted, up.put), (vec!["x".into()], vec!["x/y".into()]));
    assert_eq!(stored(&r), ["x/y"]);
}

#[test]
fn a_file_above_a_named_path_that_is_still_a_file_is_left_alone() {
    let r = Rig::new(&[("x", "a file")]);
    let a = r.drive("a");
    let up = push_named(&r, &a, &["x/y"]);
    assert!(up.deleted.is_empty() && up.put.is_empty(), "{up:?}");
    assert_eq!(stored(&r), ["x"]);
}

#[test]
fn a_named_path_may_start_with_dot_slash_and_end_with_a_slash() {
    let r = Rig::new(&[("seed.txt", "s")]);
    let a = r.drive("a");
    wr(&a, "b.txt", "1");
    wr(&a, "c/d.txt", "1");
    let up = push_named(&r, &a, &["./b.txt", "./c/"]);
    assert_eq!(up.put, ["b.txt", "c/d.txt"], "{up:?}");
}

#[test]
fn a_reserved_folder_in_other_case_is_not_sent() {
    let r = Rig::new(&[("seed.txt", "s")]);
    let a = r.drive("a");
    wr(&a, ".Drive-Tombstones/y", "1");
    wr(&a, "ok.txt", "1");
    assert_eq!(r.push(&a).put, ["ok.txt"]);
}
