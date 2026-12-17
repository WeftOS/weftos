//! WO-067 review fixes: folder cursors, the policy file opened safely, no browsing on a backend
//! whose listing reads every byte, and credential-shaped text withheld.

use std::sync::Arc;

use serde_json::{Value, json};
use weftos_store::FsBackend;

use super::tests::{ANN, PROJ, ann_docs, rig, rig_on};
use super::*;
use crate::store_browse_policy::POLICY_FILE;
#[cfg(unix)]
use crate::store_browse_policy::Policy;

fn lsp(v: Value) -> LsPayload {
    serde_json::from_value(v).unwrap()
}

fn env_with(r: &super::tests::Rig) -> BrowseEnv {
    BrowseEnv { store: r.store.clone(), dir: r.d.path().to_owned() }
}

fn rules_text() -> String {
    json!({"version": 1, "rules": [{"principal": ANN, "store": PROJ, "prefixes": ["docs/"]}]}).to_string()
}

fn ls_docs() -> Value {
    json!({"principal": ANN, "store": PROJ, "prefix": "docs/"})
}

// ---- 1. a page that ends on a folder ------------------------------------------------------------

#[test]
fn a_cursor_may_name_a_folder_with_one_trailing_slash() {
    for good in ["docs/sub/", "a/", "docs/a.txt"] {
        path::cursor(good).unwrap_or_else(|e| panic!("{good:?}: {e}"));
    }
    for bad in ["/", "docs//", "docs/sub//", "/docs/", "docs/../", "./", "docs\\/", "a\n/", ""] {
        assert!(path::cursor(bad).is_err(), "{bad:?} accepted");
    }
}

#[test]
fn folder_mode_pages_across_a_boundary_that_lands_on_a_folder() {
    let tree: &[(&str, &[u8])] = &[
        ("docs/a.txt", b"a"),
        ("docs/b/x.txt", b"x"),
        ("docs/b/y.txt", b"y"),
        ("docs/c.txt", b"c"),
        ("docs/d/z.txt", b"z"),
        ("docs/e.txt", b"e"),
    ];
    let r = rig(tree);
    let p = ann_docs();
    let (mut seen, mut cursors, mut after) = (Vec::<String>::new(), Vec::<String>::new(), None::<String>);
    for _ in 0..10 {
        let v = ls(&r.store, &p, &lsp(json!({"principal": ANN, "store": PROJ, "prefix": "docs/", "folders": true, "limit": 2, "after": after})))
            .unwrap_or_else(|e| panic!("page after {after:?}: {e:?}"));
        let mut page: Vec<String> = v["objects"].as_array().unwrap().iter().map(|o| o["name"].as_str().unwrap().to_owned()).collect();
        page.extend(v["folders"].as_array().unwrap().iter().map(|f| f.as_str().unwrap().to_owned()));
        page.sort();
        seen.extend(page);
        if v["truncated"] == false {
            break;
        }
        after = Some(v["next_after"].as_str().unwrap().to_owned());
        cursors.push(after.clone().unwrap());
    }
    assert_eq!(cursors, ["docs/b/", "docs/d/"], "both page boundaries land on a folder");
    assert_eq!(seen, ["docs/a.txt", "docs/b/", "docs/c.txt", "docs/d/", "docs/e.txt"], "no gaps, no repeats");
}

// ---- 2. the policy file is opened without following a link, checked on the open descriptor ------

#[cfg(unix)]
#[test]
fn a_symlinked_policy_file_refuses_everything_even_to_a_good_file() {
    let r = rig(&[("docs/a.txt", b"alpha")]);
    let real = r.d.path().join("elsewhere.json");
    std::fs::write(&real, rules_text()).unwrap();
    std::os::unix::fs::symlink(&real, r.d.path().join(POLICY_FILE)).unwrap();
    let e = run(&env_with(&r), LS_KIND, &ls_docs()).unwrap_err();
    assert_eq!(e.code, "policy_error", "{e:?}");
    assert!(e.message.contains("symlink"), "{e:?}");
}

#[cfg(unix)]
#[test]
fn a_fifo_or_a_directory_as_the_policy_file_refuses_everything_without_blocking() {
    let r = rig(&[("docs/a.txt", b"alpha")]);
    let f = r.d.path().join(POLICY_FILE);
    nix::unistd::mkfifo(&f, nix::sys::stat::Mode::from_bits_truncate(0o600)).unwrap();
    // No writer ever opens the FIFO: a blocking open or read would hang this test.
    let (tx, rx) = std::sync::mpsc::channel();
    let env = env_with(&r);
    std::thread::spawn(move || {
        let _ = tx.send(run(&env, LS_KIND, &ls_docs()));
    });
    let e = rx.recv_timeout(std::time::Duration::from_secs(10)).expect("loading a FIFO policy blocked").unwrap_err();
    assert_eq!(e.code, "policy_error", "{e:?}");
    assert!(e.message.contains("not a regular file"), "{e:?}");

    std::fs::remove_file(&f).unwrap();
    std::fs::create_dir(&f).unwrap();
    let e = run(&env_with(&r), LS_KIND, &ls_docs()).unwrap_err();
    assert_eq!(e.code, "policy_error", "a directory: {e:?}");
}

#[cfg(unix)]
#[test]
fn a_policy_file_owned_by_another_user_or_group_writable_refuses_everything() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let r = rig(&[("docs/a.txt", b"alpha")]);
    let f = r.d.path().join(POLICY_FILE);
    std::fs::write(&f, rules_text()).unwrap();
    std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o600)).unwrap();
    let mine = std::fs::metadata(&f).unwrap().uid();
    let ok = Policy::load(r.d.path()).unwrap();
    assert_eq!(ok.rules.len(), 1, "a private regular file loads");
    if mine != 0 {
        // Root may own the file, so only a non-root owner can stand for "another user".
        let other = |p: &std::path::Path, m: &std::fs::Metadata| crate::project_fetch_grants::private_file_ok_for(p, m, mine + 1);
        let e = Policy::load_checked(r.d.path(), &other).unwrap_err();
        assert!(e.contains("owned by another user"), "{e}");
    }
    for mode in [0o620, 0o602, 0o666] {
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(mode)).unwrap();
        let e = run(&env_with(&r), LS_KIND, &ls_docs()).unwrap_err();
        assert_eq!(e.code, "policy_error", "mode {mode:o}: {e:?}");
    }
}

// ---- 3. no browsing on the local file backend -----------------------------------------------------

#[test]
fn the_file_backend_is_refused_before_anything_is_read() {
    let d = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(d.path().join("objects")).unwrap();
    let be = Arc::new(FsBackend::open(&d.path().join("objects")).unwrap());
    let r = rig_on(be.clone(), be, &[("docs/a.txt", b"alpha"), ("docs/big.log", &[b'z'; 4096])]);
    std::fs::write(r.d.path().join(POLICY_FILE), rules_text()).unwrap();
    let before = r.reg.activity().query(None, 200).len();
    let env = env_with(&r);
    for (k, p) in [(LS_KIND, ls_docs()), (GET_KIND, json!({"principal": ANN, "store": PROJ, "object": "docs/big.log"}))] {
        let e = run(&env, k, &p).unwrap_err();
        assert_eq!(e.code, "unsupported", "{k}: {e:?}");
        assert!(e.message.contains("RustFS"), "{e:?}");
        assert!(!path::trips_dashboard_filter(&failed(&e, k).result.to_string()));
    }
    let log = r.reg.activity().query(None, 200);
    let ann = log.iter().filter(|a| a.caller_node == ANN).count();
    assert_eq!((ann, log.len()), (0, before), "no List, Head or Get ran for the principal: {log:?}");
    // Policy still decides first: a denied name is a denial, not a backend answer.
    let e = run(&env, GET_KIND, &json!({"principal": ANN, "store": PROJ, "object": "secret/x"})).unwrap_err();
    assert_eq!(e.code, "prefix_denied");
}

// ---- 4. credential-shaped text is withheld, end to end ---------------------------------------------

#[test]
fn credential_shaped_text_is_withheld_not_encoded() {
    let r = rig(&[("docs/app.env.json", b"{\n  \"db_password\" : \"hunter2\"\n}\n"), ("docs/ok.json", b"{\"name\": \"x\"}")]);
    std::fs::write(r.d.path().join(POLICY_FILE), rules_text()).unwrap();
    let env = env_with(&r);
    let v = run(&env, GET_KIND, &json!({"principal": ANN, "store": PROJ, "object": "docs/app.env.json"})).unwrap();
    assert_eq!((v["withheld"].clone(), v["withheld_reason"].clone(), v["content"].clone()), (json!(true), json!("dashboard_filter"), Value::Null));
    let text = v.to_string();
    assert!(!text.contains("hunter2") && !text.contains("base64") && v["encoding"].is_null(), "{text}");
    let v = run(&env, GET_KIND, &json!({"principal": ANN, "store": PROJ, "object": "docs/ok.json"})).unwrap();
    assert_eq!((v["withheld"].clone(), v["content"].clone()), (json!(false), json!("{\"name\": \"x\"}")));
}
