//! The project-only view form (owner call F-1, 2026-12-12): the sandbox is given the project tree and
//! nothing else. Strict validation, the manifest shape, and the escapes a hostile store listing or a
//! hostile session could try. The base-plus-project form is pinned unchanged at the end.

use super::tests::{B, Probe, docs, files, probe, rd, rw, spec, tmp, wr};
use super::*;
use crate::drive::{Keep, SkipWhy};

/// The root image and a sibling project, next to the project the view is given.
fn store_with_root_image() -> Probe {
    let s = probe();
    for (k, v) in [
        ("image/usr/bin/sh", "ELF"),
        ("image/etc/passwd", "root:x:0:0"),
        ("proj-other/x.txt", "a sibling whose name starts like the project"),
        ("projx/y.txt", "another sibling"),
    ] {
        s.seed(k, v);
    }
    s
}

fn project_only(prefix: &str, start: WorkStart) -> ViewSpec {
    ViewSpec { form: ViewForm::ProjectOnly, ..spec(vec![], Some(WorkSpec { prefix: prefix.into(), start })) }
}

fn top(root: &std::path::Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(root).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    v.sort();
    v
}

#[test]
fn a_project_only_view_holds_the_project_tree_and_no_root_image() {
    let s = store_with_root_image();
    let (_d, t) = tmp();
    let root = t.join("v");
    let (v, rep) = ScopedView::open(&s, &project_only("proj/", WorkStart::Clone), &root).unwrap();
    assert_eq!(top(&root), [".state", "view.json", "work"], "no base/ directory at all");
    assert_eq!(files(&root.join("work")), ["a.txt", "d.txt", "dir/", "dir/b.txt"]);
    assert!(rep.skipped.iter().all(|(_, k)| k.why != SkipWhy::BadPath), "{:?}", rep.skipped);
    // Nothing of the root image or the sibling projects is anywhere under the root, state included.
    let all = files(&root);
    assert!(all.iter().all(|p| !p.contains("image") && !p.contains("proj-other") && !p.contains("projx") && !p.contains("passwd")), "{all:?}");
    assert!(all.iter().all(|p| !p.starts_with("docs") && !p.starts_with("other")), "{all:?}");

    let m = v.manifest();
    assert_eq!((m.schema, m.form, m.base.as_ref()), (PROJECT_ONLY_SCHEMA, ViewForm::ProjectOnly, None));
    assert_eq!(m.binds, [Bind::Rw { src: root.join("work"), dest: "/work".into() }], "one bind, and none at /");
    assert!(m.base_includes.is_empty() && m.mount_points.is_empty());
    assert_eq!(m.work_prefix.as_deref(), Some("proj/"));
    let raw: serde_json::Value = serde_json::from_slice(&std::fs::read(root.join("view.json")).unwrap()).unwrap();
    assert!(raw.get("base").is_none(), "a schema-1 launcher must not find a base: {raw}");
    assert_eq!((raw["schema"].as_u64(), raw["form"].as_str()), (Some(2), Some("project_only")));
}

#[test]
fn a_project_prefix_without_its_slash_does_not_reach_a_sibling_project() {
    let s = store_with_root_image();
    let (_d, t) = tmp();
    let (_v, _) = ScopedView::open(&s, &project_only("proj", WorkStart::Clone), &t.join("v")).unwrap();
    assert_eq!(files(&t.join("v/work")), ["a.txt", "d.txt", "dir/", "dir/b.txt"]);
}

#[test]
fn project_only_is_strict_and_refuses_before_anything_is_created() {
    let s = store_with_root_image();
    let (_d, t) = tmp();
    let work = |p: &str| Some(WorkSpec { prefix: p.into(), start: WorkStart::Clone });
    let po = |base: Vec<Include>, w: Option<WorkSpec>| ViewSpec { form: ViewForm::ProjectOnly, ..spec(base, w) };
    let cases: Vec<(&str, ViewSpec)> = vec![
        ("no project view", po(vec![], None)),
        ("base only", po(vec![docs()], None)),
        ("base plus project", po(vec![docs()], work("proj/"))),
        ("an empty prefix", po(vec![], work(""))),
        ("a slash-only prefix", po(vec![], work("//"))),
        ("an absolute prefix", po(vec![], work("/proj/"))),
        ("dot-dot", po(vec![], work("../image/"))),
        ("dot-dot inside", po(vec![], work("proj/../image/"))),
        ("dot segment", po(vec![], work("proj/./x/"))),
        ("an empty segment", po(vec![], work("proj//x/"))),
        ("a backslash", po(vec![], work("proj\\x"))),
        ("the daemon's area", po(vec![], work(".wt/tree/"))),
        ("drive state", po(vec![], work(".drive/leases/"))),
        ("a mount point", ViewSpec { mount_points: vec!["tmp".into()], ..po(vec![], work("proj/")) }),
    ];
    for (i, (what, sp)) in cases.iter().enumerate() {
        let root = t.join(format!("v{i}"));
        assert!(matches!(ScopedView::open(&s, sp, &root), Err(ViewError::Spec(_))), "{what}");
        assert!(!root.exists(), "{what}");
    }
    assert!(s.data_puts().is_empty() && s.inner.head(B, &lease_key(B, "proj/")).is_err(), "no lease was taken by a refused open");
}

#[test]
fn the_form_is_read_from_a_spec_document_and_defaults_to_the_old_one() {
    let po: ViewSpec = serde_json::from_str(r#"{"bucket":"b","work":{"prefix":"projects/a/"},"form":"project_only"}"#).unwrap();
    assert!(po.project_only() && po.validate().is_ok());
    let old: ViewSpec = serde_json::from_str(r#"{"bucket":"b","base":[{"prefix":"image"}],"work":{"prefix":"projects/a/"}}"#).unwrap();
    assert!(!old.project_only() && old.validate().is_ok());
    assert!(serde_json::from_str::<ViewSpec>(r#"{"bucket":"b","form":"whole_bucket"}"#).is_err(), "an unknown form is not guessed");
    // A spec that never named a form serialises without one, so its hash and the open views' hashes are unchanged.
    assert!(serde_json::to_value(&old).unwrap().get("form").is_none());
}

#[test]
fn a_hostile_listing_cannot_put_anything_outside_the_project_tree() {
    let mut s = store_with_root_image();
    s.ghosts = vec![
        "proj/../image/etc/passwd".into(),
        "proj/x/../../image/usr/bin/sh".into(),
        "proj/./dot.txt".into(),
        "proj//empty.txt".into(),
        "proj/a\\b.txt".into(),
    ];
    let (_d, t) = tmp();
    let root = t.join("v");
    let (_v, rep) = ScopedView::open(&s, &project_only("proj/", WorkStart::Clone), &root).unwrap();
    assert_eq!(rep.skipped.iter().filter(|(_, k)| k.why == SkipWhy::BadPath).count(), 5, "{:?}", rep.skipped);
    assert_eq!(top(&t), ["v"], "nothing beside the root");
    assert_eq!(top(&root), [".state", "view.json", "work"]);
    assert_eq!(files(&root.join("work")), ["a.txt", "d.txt", "dir/", "dir/b.txt"]);
}

#[test]
fn symlinks_a_session_plants_in_the_project_tree_never_leave_it() {
    let s = store_with_root_image();
    let (_d, t) = tmp();
    let root = t.join("v");
    let outside = t.join("outside");
    wr(&outside.join("secret.txt"), "host secret");
    let (mut v, _) = ScopedView::open(&s, &project_only("proj/", WorkStart::Clone), &root).unwrap();
    let work = root.join("work");
    // A file link to the host and a link to the view's own state: skipped, never uploaded.
    std::os::unix::fs::symlink(outside.join("secret.txt"), work.join("leak.txt")).unwrap();
    std::os::unix::fs::symlink(root.join(".state"), work.join("state")).unwrap();
    s.clear();
    let p = v.publish(&s).unwrap();
    for name in ["leak.txt", "state"] {
        assert!(p.skipped.iter().any(|k| k.path == name && k.why == SkipWhy::Symlink), "{name}: {:?}", p.skipped);
    }
    // A directory of the project swapped for a link to the host: publish and refresh each refuse or
    // skip it (today they refuse, a bad key); neither reads or writes through the link.
    std::fs::remove_dir_all(work.join("dir")).unwrap();
    std::os::unix::fs::symlink(&outside, work.join("dir")).unwrap();
    let _refused_or_skipped = v.publish(&s);
    let puts = s.data_puts();
    assert!(puts.iter().all(|k| k.starts_with("proj/")), "{puts:?}");
    assert!(s.text("proj/leak.txt").is_none() && s.text("proj/dir/secret.txt").is_none() && s.text("proj/state").is_none());
    assert!(!puts.iter().any(|k| k.contains("secret") || k.contains("leak")), "{puts:?}");
    assert_eq!(rd(&outside.join("secret.txt")), "host secret");
    s.seed("proj/dir/b.txt", "beta v2");
    let _refused_or_skipped = v.refresh(&s);
    assert_eq!(files(&outside), ["secret.txt"], "nothing written through the directory link");
}

#[test]
fn a_project_only_view_publishes_only_under_the_project_prefix_and_closes_clean() {
    let s = store_with_root_image();
    let (_d, t) = tmp();
    let root = t.join("v");
    let (mut v, _) = ScopedView::open(&s, &project_only("proj/", WorkStart::Clone), &root).unwrap();
    wr(&root.join("work/new/c.txt"), "gamma");
    std::fs::write(root.join("work/a.txt"), "alpha 2").unwrap();
    s.clear();
    v.publish(&s).unwrap();
    assert_eq!(s.data_puts(), ["proj/a.txt", "proj/new/c.txt"]);
    assert_eq!((s.text("proj/a.txt").as_deref(), s.text("image/etc/passwd").as_deref()), (Some("alpha 2"), Some("root:x:0:0")));
    s.seed("proj/d.txt", "delta 2");
    let r = v.refresh(&s).unwrap();
    assert!(r.base.is_empty() && r.work_updated.contains(&"d.txt".to_owned()), "{r:?}");
    assert_eq!(rd(&root.join("work/d.txt")), "delta 2");
    let again = ScopedView::load(&root).unwrap();
    assert_eq!(again.manifest().schema, PROJECT_ONLY_SCHEMA);
    let c = again.close(&s, CloseMode::Discard).unwrap();
    let mut removed: Vec<_> = c.removed.iter().map(|p| p.strip_prefix(&root).unwrap().display().to_string()).collect();
    removed.sort();
    assert_eq!((removed, c.root_removed, c.lease_released), (vec![".state".to_owned(), "view.json".into(), "work".into()], true, Some(true)));
}

#[test]
fn an_overlay_project_only_view_binds_the_overlay_at_work_and_nothing_at_root() {
    let s = store_with_root_image();
    let (_d, t) = tmp();
    let root = t.join("v");
    let (v, _) = ScopedView::open(&s, &project_only("proj/", WorkStart::Empty), &root).unwrap();
    assert_eq!(top(&root), [".state", "lower", "view.json", "work"]);
    let want = Bind::Overlay { lower: root.join("lower"), upper: root.join("work"), workdir: root.join(".state/ovl-work"), dest: "/work".into() };
    assert_eq!(v.manifest().binds, [want]);
    assert!(files(&root.join("lower")).iter().all(|p| !p.contains("image")));
}

#[test]
fn a_project_only_manifest_cannot_be_reloaded_as_the_old_schema_or_the_old_form() {
    let s = store_with_root_image();
    let (_d, t) = tmp();
    let root = t.join("v");
    ScopedView::open(&s, &project_only("proj/", WorkStart::Clone), &root).unwrap();
    let path = root.join("view.json");
    let good = std::fs::read_to_string(&path).unwrap();
    for (from, to) in [("\"schema\": 2", "\"schema\": 1"), ("\"form\": \"project_only\"", "\"form\": \"base_plus_work\"")] {
        assert!(good.contains(from), "{good}");
        std::fs::write(&path, good.replace(from, to)).unwrap();
        assert!(matches!(ScopedView::load(&root), Err(ViewError::NotAView(_))), "{to}");
    }
    std::fs::write(&path, good).unwrap();
    assert!(ScopedView::load(&root).is_ok());
}

#[test]
fn the_base_plus_project_form_is_unchanged() {
    let s = store_with_root_image();
    let (_d, t) = tmp();
    let root = t.join("v");
    let (v, _) = ScopedView::open(&s, &rw(WorkStart::Clone), &root).unwrap();
    let m = v.manifest();
    assert_eq!((m.schema, m.form, m.base.as_ref()), (VIEW_SCHEMA, ViewForm::BasePlusWork, Some(&root.join("base"))));
    assert_eq!(m.binds[0], Bind::Ro { src: root.join("base"), dest: "/".into() });
    let raw: serde_json::Value = serde_json::from_slice(&std::fs::read(root.join("view.json")).unwrap()).unwrap();
    assert!(raw.get("form").is_none() && raw["base"].is_string(), "{raw}");
    assert_eq!(top(&root), [".state", "base", "view.json", "work"]);
}

// ---- the read-only project-only view (owner decision 2026-12-14) ---------------------------------------

fn project_read(prefix: &str) -> ViewSpec {
    ViewSpec { form: ViewForm::ProjectOnly, ..spec(vec![Include { prefix: prefix.into(), at: String::new() }], None) }
}

fn mode_of(p: &std::path::Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(p).unwrap().permissions().mode() & 0o777
}

#[test]
fn a_read_only_project_view_is_the_project_tree_bound_read_only_with_no_root_and_no_lease() {
    let s = store_with_root_image();
    let (_d, t) = tmp();
    let root = t.join("v");
    let (v, rep) = ScopedView::open(&s, &project_read("proj/"), &root).unwrap();
    assert_eq!(top(&root), [".state", "view.json", "work"], "no base/ directory, and the tree is the one under work/");
    assert_eq!(files(&root.join("work")), ["a.txt", "d.txt", "dir/", "dir/b.txt"]);
    assert!(rep.skipped.iter().all(|(_, k)| k.why != SkipWhy::BadPath), "{:?}", rep.skipped);
    let all = files(&root);
    assert!(all.iter().all(|p| !p.contains("image") && !p.contains("proj-other") && !p.contains("projx") && !p.contains("passwd")), "{all:?}");

    let m = v.manifest();
    assert_eq!((m.schema, m.form, m.access, m.base.as_ref()), (PROJECT_ONLY_SCHEMA, ViewForm::ProjectOnly, Some(ViewAccess::Read), None));
    assert_eq!(m.binds, [Bind::Ro { src: root.join("work"), dest: "/work".into() }], "one read-only bind, and none at /");
    assert!(m.work.is_none() && m.work_start.is_none() && m.lease.is_none() && m.mount_points.is_empty());
    assert_eq!(m.base_includes, [Include { prefix: "proj/".into(), at: String::new() }], "the project prefix the tree was made from");
    let raw: serde_json::Value = serde_json::from_slice(&std::fs::read(root.join("view.json")).unwrap()).unwrap();
    assert!(raw.get("base").is_none(), "{raw}");
    assert_eq!((raw["schema"].as_u64(), raw["form"].as_str(), raw["access"].as_str()), (Some(2), Some("project_only"), Some("read")), "{raw}");

    // No writer was admitted: no lease object, and a second reader opens beside the first.
    assert!(v.lease().is_none() && s.inner.head(B, &lease_key(B, "proj/")).is_err());
    ScopedView::open(&s, &project_read("proj/"), &t.join("v2")).unwrap();
    assert!(s.data_puts().is_empty(), "opening a read-only view writes nothing to the store");
}

#[test]
fn a_write_through_a_read_only_project_view_is_refused_everywhere_it_is_served() {
    let s = store_with_root_image();
    let (_d, t) = tmp();
    let root = t.join("v");
    let (mut v, _) = ScopedView::open(&s, &project_read("proj/"), &root).unwrap();
    let work = root.join("work");
    // The tree on disk is read-only: directories 0555, files 0444.
    assert_eq!((mode_of(&work), mode_of(&work.join("dir")), mode_of(&work.join("a.txt"))), (0o555, 0o555, 0o444));
    assert!(std::fs::write(work.join("a.txt"), "x").is_err(), "an in-place edit");
    assert!(std::fs::write(work.join("new.txt"), "x").is_err(), "a new file");
    assert!(std::fs::write(work.join("dir/new.txt"), "x").is_err(), "a new file in a subdirectory");
    assert!(std::fs::remove_file(work.join("a.txt")).is_err(), "a delete");
    assert_eq!(rd(&work.join("a.txt")), "alpha");
    // The daemon side refuses to publish, renew or resolve, and nothing reaches the store.
    s.clear();
    assert!(matches!(v.publish(&s), Err(ViewError::ReadOnly)));
    assert!(matches!(v.renew(&s), Err(ViewError::ReadOnly)));
    assert!(matches!(v.resolve("a.txt", Keep::Local), Err(ViewError::ReadOnly)));
    assert!(s.puts.lock().unwrap().is_empty());
    assert_eq!(s.text("proj/a.txt").as_deref(), Some("alpha"));
    assert!(v.status().unwrap().pending.is_empty() && v.status().unwrap().read_only);
}

#[test]
fn an_owner_side_edit_of_a_read_only_project_tree_is_detected_and_repaired() {
    use std::os::unix::fs::PermissionsExt;
    let s = store_with_root_image();
    let (_d, t) = tmp();
    let root = t.join("v");
    let (mut v, _) = ScopedView::open(&s, &project_read("proj/"), &root).unwrap();
    let f = root.join("work/a.txt");
    // The view's owner (not the sandbox) can chmod; that is the advisory part, which status reports.
    std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o644)).unwrap();
    std::fs::write(&f, "tampered").unwrap();
    assert!(!v.status().unwrap().tampered.is_empty(), "the edit is reported");
    let r = v.refresh(&s).unwrap();
    assert!(!r.repaired.is_empty(), "{r:?}");
    assert_eq!(rd(&f), "alpha");
    assert_eq!(mode_of(&f), 0o444, "refresh locks the tree again");
    assert!(v.status().unwrap().tampered.is_empty());
}

#[test]
fn a_read_only_project_view_refreshes_from_the_store_and_stays_read_only() {
    let s = store_with_root_image();
    let (_d, t) = tmp();
    let root = t.join("v");
    let (mut v, _) = ScopedView::open(&s, &project_read("proj/"), &root).unwrap();
    s.seed("proj/d.txt", "delta 2");
    s.seed("proj/new/e.txt", "epsilon");
    s.seed("image/etc/shadow", "never shown");
    let r = v.refresh(&s).unwrap();
    assert_eq!(r.base.len(), 1, "{r:?}");
    assert_eq!(rd(&root.join("work/d.txt")), "delta 2");
    assert_eq!(rd(&root.join("work/new/e.txt")), "epsilon");
    assert_eq!(files(&root.join("work")), ["a.txt", "d.txt", "dir/", "dir/b.txt", "new/", "new/e.txt"]);
    assert_eq!((mode_of(&root.join("work")), mode_of(&root.join("work/new")), mode_of(&root.join("work/new/e.txt"))), (0o555, 0o555, 0o444));
    assert!(std::fs::write(root.join("work/new/f.txt"), "x").is_err());
}

#[test]
fn a_read_only_project_view_reloads_and_closes_clean_in_either_close_mode() {
    let s = store_with_root_image();
    let (_d, t) = tmp();
    for (i, mode) in [CloseMode::Discard, CloseMode::Publish].into_iter().enumerate() {
        let root = t.join(format!("v{i}"));
        ScopedView::open(&s, &project_read("proj/"), &root).unwrap();
        let again = ScopedView::load(&root).unwrap();
        assert_eq!((again.manifest().access, again.lease().is_none()), (Some(ViewAccess::Read), true));
        s.clear();
        let c = again.close(&s, mode).unwrap();
        let mut removed: Vec<_> = c.removed.iter().map(|p| p.strip_prefix(&root).unwrap().display().to_string()).collect();
        removed.sort();
        assert_eq!((removed, c.root_removed, c.lease_released, c.published.is_none()), (vec![".state".to_owned(), "view.json".into(), "work".into()], true, None, true));
        assert!(s.puts.lock().unwrap().is_empty(), "closing a read-only view publishes nothing");
        assert!(!root.exists());
    }
}

#[test]
fn a_manifest_that_disagrees_about_the_access_is_not_a_view() {
    let s = store_with_root_image();
    let (_d, t) = tmp();
    let root = t.join("v");
    ScopedView::open(&s, &project_read("proj/"), &root).unwrap();
    let path = root.join("view.json");
    let good = std::fs::read_to_string(&path).unwrap();
    assert!(good.contains("\"access\": \"read\""), "{good}");
    std::fs::write(&path, good.replace("\"access\": \"read\"", "\"access\": \"write\"")).unwrap();
    assert!(matches!(ScopedView::load(&root), Err(ViewError::NotAView(_))));
    // Dropping the key is the same disagreement: an old launcher's silence is not read as write access.
    std::fs::write(&path, good.replace("\"access\": \"read\",", "")).unwrap();
    assert!(matches!(ScopedView::load(&root), Err(ViewError::NotAView(_))));
    std::fs::write(&path, good).unwrap();
    assert!(ScopedView::load(&root).is_ok());
}

#[test]
fn the_read_only_project_form_is_strict_and_refuses_before_anything_is_created() {
    let s = store_with_root_image();
    let (_d, t) = tmp();
    let po = |base: Vec<Include>| ViewSpec { form: ViewForm::ProjectOnly, ..spec(base, None) };
    let inc = |p: &str, at: &str| Include { prefix: p.into(), at: at.into() };
    let cases: Vec<(&str, ViewSpec)> = vec![
        ("no tree at all", po(vec![])),
        ("two trees", po(vec![inc("proj/", ""), inc("docs", "")])),
        ("a tree placed under a path", po(vec![inc("proj/", "sub")])),
        ("an empty prefix", po(vec![inc("", "")])),
        ("a slash-only prefix", po(vec![inc("//", "")])),
        ("an absolute prefix", po(vec![inc("/proj/", "")])),
        ("dot-dot", po(vec![inc("../image/", "")])),
        ("dot-dot inside", po(vec![inc("proj/../image/", "")])),
        ("dot segment", po(vec![inc("proj/./x/", "")])),
        ("an empty segment", po(vec![inc("proj//x/", "")])),
        ("a backslash", po(vec![inc("proj\\x", "")])),
        ("the daemon's area", po(vec![inc(".wt/tree/", "")])),
        ("drive state", po(vec![inc(".drive/leases/", "")])),
        ("a mount point", ViewSpec { mount_points: vec!["tmp".into()], ..po(vec![inc("proj/", "")]) }),
        ("a tree and a project view", ViewSpec { work: Some(WorkSpec { prefix: "proj/".into(), start: WorkStart::Clone }), ..po(vec![inc("proj/", "")]) }),
    ];
    for (i, (what, sp)) in cases.iter().enumerate() {
        let root = t.join(format!("v{i}"));
        assert!(matches!(ScopedView::open(&s, sp, &root), Err(ViewError::Spec(_))), "{what}");
        assert!(!root.exists(), "{what}");
    }
    assert!(s.data_puts().is_empty() && s.inner.head(B, &lease_key(B, "proj/")).is_err());
}

#[test]
fn a_prefix_without_its_slash_does_not_reach_a_sibling_in_a_read_only_project_view() {
    let s = store_with_root_image();
    let (_d, t) = tmp();
    ScopedView::open(&s, &project_read("proj"), &t.join("v")).unwrap();
    assert_eq!(files(&t.join("v/work")), ["a.txt", "d.txt", "dir/", "dir/b.txt"]);
}

#[test]
fn a_hostile_listing_cannot_put_anything_outside_a_read_only_project_tree() {
    let mut s = store_with_root_image();
    s.ghosts = vec!["proj/../image/etc/passwd".into(), "proj/./dot.txt".into(), "proj//empty.txt".into(), "proj/a\\b.txt".into()];
    let (_d, t) = tmp();
    let root = t.join("v");
    let (_v, rep) = ScopedView::open(&s, &project_read("proj/"), &root).unwrap();
    assert_eq!(rep.skipped.iter().filter(|(_, k)| k.why == SkipWhy::BadPath).count(), 4, "{:?}", rep.skipped);
    assert_eq!(top(&t), ["v"]);
    assert_eq!(files(&root.join("work")), ["a.txt", "d.txt", "dir/", "dir/b.txt"]);
}

#[test]
fn into_read_only_turns_the_project_view_into_the_read_only_tree_and_leaves_the_old_forms_alone() {
    let work = WorkSpec { prefix: "projects/a/".into(), start: WorkStart::Empty };
    // project_only: the project prefix becomes the one read-only tree; the start is moot without writes.
    let ro = project_only("projects/a/", WorkStart::Empty).into_read_only();
    assert_eq!((ro.work.as_ref(), ro.base.clone(), ro.access()), (None, vec![Include { prefix: "projects/a/".into(), at: String::new() }], ViewAccess::Read));
    assert!(ro.validate().is_ok() && ro.project_only() && ro.schema() == PROJECT_ONLY_SCHEMA);
    // old form: the work tree is dropped and nothing else moves (the behaviour before this change).
    let old = spec(vec![docs()], Some(work));
    let old_ro = old.clone().into_read_only();
    assert_eq!((old_ro.work.as_ref(), &old_ro.base, old_ro.form), (None, &old.base, ViewForm::BasePlusWork));
    assert!(old_ro.validate().is_ok());
    // a project-only spec with no project view is not invented one.
    assert!(ViewSpec { form: ViewForm::ProjectOnly, ..spec(vec![], None) }.into_read_only().validate().is_err());
    // access: a writable project view says write, the old forms are not given an access in the manifest.
    assert_eq!(project_only("p/", WorkStart::Clone).access(), ViewAccess::Write);
}

#[test]
fn the_old_forms_carry_no_access_key_and_the_old_read_only_view_still_binds_the_base_at_root() {
    let s = store_with_root_image();
    let (_d, t) = tmp();
    let (_rw, _) = ScopedView::open(&s, &rw(WorkStart::Clone), &t.join("rw")).unwrap();
    let (old_ro, _) = ScopedView::open(&s, &spec(vec![docs()], None), &t.join("ro")).unwrap();
    for name in ["rw", "ro"] {
        let raw: serde_json::Value = serde_json::from_slice(&std::fs::read(t.join(name).join("view.json")).unwrap()).unwrap();
        assert!(raw.get("access").is_none() && raw.get("form").is_none() && raw["schema"] == 1, "{name}: {raw}");
    }
    assert_eq!(old_ro.manifest().access, None);
    assert_eq!(old_ro.manifest().binds, [Bind::Ro { src: t.join("ro/base"), dest: "/".into() }]);
    assert_eq!(top(&t.join("ro")), [".state", "base", "view.json"]);
}

#[test]
fn a_writable_project_manifest_now_says_write() {
    let s = store_with_root_image();
    let (_d, t) = tmp();
    let (v, _) = ScopedView::open(&s, &project_only("proj/", WorkStart::Clone), &t.join("v")).unwrap();
    assert_eq!(v.manifest().access, Some(ViewAccess::Write));
    let raw: serde_json::Value = serde_json::from_slice(&std::fs::read(t.join("v/view.json")).unwrap()).unwrap();
    assert_eq!(raw["access"].as_str(), Some("write"), "{raw}");
    // A writable manifest from before `access` existed (it names none) still loads, and is writable.
    let path = t.join("v/view.json");
    let good = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, good.replace("\"access\": \"write\",", "")).unwrap();
    assert!(ScopedView::load(&t.join("v")).is_ok_and(|v| v.lease().is_some()));
    // ...but one that says read for a writable spec does not.
    std::fs::write(&path, good.replace("\"access\": \"write\"", "\"access\": \"read\"")).unwrap();
    assert!(matches!(ScopedView::load(&t.join("v")), Err(ViewError::NotAView(_))));
}
