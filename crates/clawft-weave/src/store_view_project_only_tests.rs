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
    // `read_only` would drop the one project view, which this form requires.
    let e = run_kinded(&r.svc, "store.view.open", json!({"name": r.name, "root": r.root("ro"), "read_only": true, "spec": po_spec(json!({"prefix": "proj/"}))}), &g).unwrap_err();
    assert_eq!(e.code, Some(ErrorCode::Spec), "{}", e.msg);
}
