//! The project-only view form (owner call F-1, 2026-12-12): the sandbox is given the project tree and
//! nothing else. Strict validation, the manifest shape, and the escapes a hostile store listing or a
//! hostile session could try. The base-plus-project form is pinned unchanged at the end.

use super::tests::{B, Probe, docs, files, probe, rd, rw, spec, tmp, wr};
use super::*;
use crate::drive::SkipWhy;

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
