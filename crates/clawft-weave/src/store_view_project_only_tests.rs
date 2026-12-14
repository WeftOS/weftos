//! `store.view.open` with `form: "project_only"` (owner call F-1): the reply, the refusals and the
//! deprecation warning of the old form.

use super::*;

fn po_spec(work: Value) -> Value {
    json!({"form": "project_only", "work": work})
}

#[test]
fn a_project_only_open_has_no_base_and_says_so() {
    let r = rig();
    let root = r.root("po");
    let o = r.call("open", json!({"name": r.name, "root": root, "spec": po_spec(json!({"prefix": "proj/"}))})).unwrap();
    assert_eq!((o["form"].as_str(), o["files"].as_u64(), o["warnings"].as_array().map(Vec::len)), (Some("project_only"), Some(2), Some(0)), "{o}");
    assert_eq!(std::fs::read_to_string(file(&root, "work/a.txt")).unwrap(), "alpha");
    assert!(!file(&root, "base").exists(), "no base/, so no docs/readme.md and nothing of any root image");
    let s = r.call("status", json!({"root": root})).unwrap();
    assert_eq!((s["form"].as_str(), s["manifest"]["schema"].as_u64(), s["manifest"].get("base")), (Some("project_only"), Some(2), None), "{s}");
    assert_eq!(s["manifest"]["binds"].as_array().map(Vec::len), Some(1), "{s}");
    let c = r.call("close", json!({"name": r.name, "root": root, "discard": true})).unwrap();
    assert_eq!(c["root_removed"], true, "{c}");
}

#[test]
fn the_old_form_still_opens_and_its_reply_warns() {
    let r = rig();
    let o = r.open(&r.root("old"));
    assert_eq!(o["form"].as_str(), Some("base_plus_work"), "{o}");
    let w = o["warnings"].as_array().unwrap();
    assert!(w.len() == 1 && w[0].as_str().unwrap().contains("deprecated") && w[0].as_str().unwrap().contains("project_only"), "{o}");
    let ro = r.call("open", json!({"name": r.name, "root": r.root("ro"), "spec": {"base": [{"prefix": "docs", "at": "docs"}]}})).unwrap();
    assert!(ro["warnings"].as_array().unwrap().is_empty(), "a read-only include view is not the deprecated shape: {ro}");
}

#[test]
fn project_only_refusals_are_the_spec_code_and_create_nothing() {
    let r = rig();
    let g = Guard::none();
    let bad = [
        po_spec(json!({"prefix": ""})),
        po_spec(json!({"prefix": "../docs/"})),
        json!({"form": "project_only"}),
        json!({"form": "project_only", "base": [{"prefix": "docs"}], "work": {"prefix": "proj/"}}),
    ];
    for (i, spec) in bad.into_iter().enumerate() {
        let root = r.root(&format!("bad{i}"));
        let e = run_kinded(&r.svc, "store.view.open", json!({"name": r.name, "root": root, "spec": spec}), &g).unwrap_err();
        assert_eq!(e.code, Some(ErrorCode::Spec), "case {i}: {}", e.msg);
        assert!(!Path::new(&root).exists(), "case {i}");
    }
    // A read-only open of a project-only spec with no project view has nothing to show.
    let e = run_kinded(&r.svc, "store.view.open", json!({"name": r.name, "root": r.root("ro"), "read_only": true, "spec": json!({"form": "project_only"})}), &g).unwrap_err();
    assert_eq!(e.code, Some(ErrorCode::Spec), "{}", e.msg);
    assert!(!Path::new(&r.root("ro")).exists());
}

#[test]
fn a_read_only_project_only_open_binds_the_project_read_only_and_says_so() {
    let r = rig();
    let g = Guard::none();
    let root = r.root("ro");
    // `start: empty` only describes how writes are staged; a read-only view has none, so it is not refused.
    for (i, work) in [json!({"prefix": "proj/"}), json!({"prefix": "proj/", "start": "empty"})].into_iter().enumerate() {
        let root = r.root(&format!("ro{i}"));
        let o = r.call("open", json!({"name": r.name, "root": root, "read_only": true, "spec": po_spec(work)})).unwrap();
        assert_eq!((o["form"].as_str(), o["read_only"].as_bool(), o["files"].as_u64(), o["warnings"].as_array().map(Vec::len)), (Some("project_only"), Some(true), Some(2), Some(0)), "{o}");
        assert_eq!(o["lease"], Value::Null, "{o}");
        assert_eq!(std::fs::read_to_string(file(&root, "work/a.txt")).unwrap(), "alpha");
        assert!(!file(&root, "base").exists());
        r.call("close", json!({"name": r.name, "root": root, "discard": true})).unwrap();
    }
    r.call("open", json!({"name": r.name, "root": root, "read_only": true, "spec": po_spec(json!({"prefix": "proj/"}))})).unwrap();
    let s = r.call("status", json!({"root": root})).unwrap();
    let m = &s["manifest"];
    assert_eq!((s["form"].as_str(), s["read_only"].as_bool(), m["schema"].as_u64(), m["access"].as_str(), m.get("base")), (Some("project_only"), Some(true), Some(2), Some("read"), None), "{s}");
    // The daemon binds the canonical path; on macOS the temp dir sits behind the /var -> /private/var link.
    let canonical_work = std::fs::canonicalize(file(&root, "work")).unwrap();
    assert_eq!(m["binds"], json!([{"kind": "ro", "src": canonical_work, "dest": "/work"}]), "{s}");

    // The write is refused where it is served: the files on disk, and publish, renew and resolve on the daemon.
    assert!(std::fs::write(file(&root, "work/a.txt"), "x").is_err() && std::fs::write(file(&root, "work/new.txt"), "x").is_err());
    for (verb, params) in [
        ("publish", json!({"name": r.name, "root": root})),
        ("renew", json!({"name": r.name, "root": root})),
        ("resolve", json!({"name": r.name, "root": root, "path": "a.txt", "keep": "local"})),
    ] {
        let e = run_kinded(&r.svc, &format!("store.view.{verb}"), params, &g).unwrap_err();
        assert_eq!((e.code, e.msg.contains("no work tree")), (Some(ErrorCode::ReadOnly), true), "{verb}: {}", e.msg);
    }
    assert_eq!(r.text("proj/a.txt").as_deref(), Some("alpha"));
    assert_eq!(r.text("proj/new.txt"), None);

    // A refresh brings the store's change in and the tree stays read-only; a close needs no lease.
    r.seed("proj/a.txt", "alpha v2");
    r.call("refresh", json!({"root": root, "name": r.name})).unwrap();
    assert_eq!(std::fs::read_to_string(file(&root, "work/a.txt")).unwrap(), "alpha v2");
    assert!(std::fs::write(file(&root, "work/a.txt"), "x").is_err());
    let c = r.call("close", json!({"name": r.name, "root": root, "publish": true})).unwrap();
    assert_eq!((c["lease_released"].clone(), c["root_removed"].as_bool(), c["published"].clone()), (Value::Null, Some(true), Value::Null), "{c}");
}

#[test]
fn a_writable_project_only_open_and_the_old_read_only_open_are_unchanged() {
    let r = rig();
    let w = r.call("open", json!({"name": r.name, "root": r.root("w"), "spec": po_spec(json!({"prefix": "proj/"}))})).unwrap();
    assert_eq!((w["form"].as_str(), w["read_only"].as_bool()), (Some("project_only"), Some(false)), "{w}");
    assert!(w["lease"]["id"].is_string(), "{w}");
    assert_eq!(r.call("status", json!({"root": r.root("w")})).unwrap()["manifest"]["access"].as_str(), Some("write"));
    // The old form with `read_only`: the work tree dropped, the base kept, bound at / as before.
    let o = r.call("open", json!({"name": r.name, "root": r.root("old"), "spec": spec(), "read_only": true})).unwrap();
    assert_eq!((o["form"].as_str(), o["read_only"].as_bool(), o["files"].as_u64()), (Some("base_plus_work"), Some(true), Some(1)), "{o}");
    let m = &r.call("status", json!({"root": r.root("old")})).unwrap()["manifest"];
    assert_eq!((m["schema"].as_u64(), m.get("access"), m.get("form"), m["binds"][0]["dest"].as_str()), (Some(1), None, None, Some("/")), "{m}");
}
