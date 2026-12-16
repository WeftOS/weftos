//! WO-069 -> WO-067: `store.browse.*` for shared worktree trees. The contract is section 11.1 of
//! the WO-069 design report: two rule forms (`worktrees/` on the project store, `.wt/tree/` on a
//! worktree store), the follower library as the only reader, trust filtering, audit, and every
//! refusal by construction. In-memory store with a real `store.worktree.create` + `publish`.

use std::path::Path;

use serde_json::{Value, json};
use weftos_store::{Access, Principal, StoreName};

use super::tests::{ANN, PROJ, Rig, policy, rig};
use super::*;
use crate::store_worktree::SignCfg;

const ULID: &str = "01JBXK2M3N4P5Q6R7S8T9V0W1X";
const SLUG: &str = "feat-x";
const BIG: usize = (weftos_store::follower_browse::MAX_GET_BYTES as usize) + 1;

pub(super) fn wt() -> String {
    format!("weftos://local/projects/{ULID}/worktrees/{SLUG}/store")
}

fn other_wt() -> String {
    format!("weftos://local/projects/{ULID}/worktrees/feat-y/store")
}

fn off() -> Result<SignCfg, String> {
    Ok(SignCfg::off())
}

fn lsp(v: Value) -> LsPayload {
    serde_json::from_value(v).unwrap()
}

fn getp(v: Value) -> GetPayload {
    serde_json::from_value(v).unwrap()
}

fn files(root: &Path, slug: &str) -> Vec<(&'static str, Vec<u8>)> {
    let _ = (root, slug);
    vec![
        ("docs/plan.md", b"# Plan\nbody\n".to_vec()),
        ("src/lib.rs", b"pub fn a() {}\n".to_vec()),
        ("top.txt", b"top".to_vec()),
        ("conf/app.json", br#"{"api_key": "x"}"#.to_vec()),
        ("big.bin", vec![b'z'; BIG]),
    ]
}

fn call(svc: &weftos_store::StoreService, verb: &str, p: Value) -> Result<Value, String> {
    crate::store_worktree::run(svc, "local", &format!("store.worktree.{verb}"), p, 10)
}

/// A project store ann can read, plus worktree `slug` created and published with the tree above,
/// and ann granted read on the worktree store.
fn publish(r: &Rig, slug: &str) {
    let d = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(d.path().join(".git")).unwrap();
    let (mut z, mut c) = (Vec::new(), Vec::new());
    for (p, body) in files(d.path(), slug) {
        let f = d.path().join(p);
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(f, body).unwrap();
        z.extend_from_slice(p.as_bytes());
        z.push(0);
        c.extend_from_slice(b"A\0");
        c.extend_from_slice(p.as_bytes());
        c.push(0);
    }
    let (zp, cp) = (d.path().join("paths.z"), d.path().join("chg.z"));
    std::fs::write(&zp, &z).unwrap();
    std::fs::write(&cp, &c).unwrap();
    let (zs, cs) = (zp.to_string_lossy().into_owned(), cp.to_string_lossy().into_owned());
    call(&r.svc, "create", json!({"project": ULID, "slug": slug, "branch": slug, "base": "abc"})).unwrap();
    call(
        &r.svc,
        "publish",
        json!({"project": ULID, "slug": slug, "root": d.path().to_string_lossy(), "branch": slug, "base": "abc", "head": "h1",
               "paths_z": zs, "uncommitted_z": zs, "changes_z": cs}),
    )
    .unwrap();
    let name = StoreName::worktree("local", ULID, slug).unwrap();
    r.svc.grant(&name, Principal::parse(ANN).unwrap(), Access::Read, "test").unwrap();
}

pub(super) fn world() -> Rig {
    let r = rig(&[]);
    publish(&r, SLUG);
    r
}

fn rules() -> weftos_store::StoreName {
    StoreName::parse(PROJ).unwrap()
}

/// Both rule forms, exactly as the contract writes them.
pub(super) fn full_policy() -> crate::store_browse_policy::Policy {
    let _ = rules();
    policy(json!([
        {"principal": ANN, "store": PROJ, "prefixes": ["worktrees/"]},
        {"principal": ANN, "store": wt(), "prefixes": [".wt/tree/"]},
    ]))
}

fn ls_tree(r: &Rig, pol: &crate::store_browse_policy::Policy, p: Value) -> Result<Value, BrowseError> {
    ls_with(&r.store, pol, &off, &lsp(p))
}

pub(super) fn get_tree(r: &Rig, pol: &crate::store_browse_policy::Policy, p: Value) -> Result<Value, BrowseError> {
    get_with(&r.store, pol, &off, &getp(p))
}

pub(super) fn acts(r: &Rig) -> Vec<String> {
    r.reg.activity().query(None, 500).into_iter().filter(|a| a.caller_node == ANN).map(|a| format!("{:?} {}", a.caller_user, a.outcome)).collect()
}

// ---- the defaults stay shut ---------------------------------------------------------------------

#[test]
fn with_no_rules_everything_is_refused_as_today() {
    let r = world();
    let none = policy(json!([]));
    for p in [
        json!({"principal": ANN, "store": PROJ, "worktrees": true}),
        json!({"principal": ANN, "store": wt()}),
        json!({"principal": ANN, "store": wt(), "prefix": "docs/"}),
    ] {
        let e = ls_tree(&r, &none, p.clone()).unwrap_err();
        assert_eq!(e.code, "prefix_denied", "{p}");
    }
    let e = get_tree(&r, &none, json!({"principal": ANN, "store": wt(), "object": "docs/plan.md"})).unwrap_err();
    assert_eq!(e.code, "prefix_denied");
    // The refusal is in the activity log, as for plain store browsing.
    assert!(acts(&r).iter().any(|a| a.contains("store-browse.json")), "{:?}", acts(&r));
}

#[test]
fn the_project_rule_alone_does_not_open_a_tree_and_the_tree_rule_alone_does_not_open_the_list() {
    let r = world();
    let proj_only = policy(json!([{"principal": ANN, "store": PROJ, "prefixes": ["worktrees/"]}]));
    let wt_only = policy(json!([{"principal": ANN, "store": wt(), "prefixes": [".wt/tree/"]}]));
    assert!(ls_tree(&r, &proj_only, json!({"principal": ANN, "store": PROJ, "worktrees": true})).is_ok());
    assert_eq!(ls_tree(&r, &proj_only, json!({"principal": ANN, "store": wt()})).unwrap_err().code, "prefix_denied");
    assert_eq!(ls_tree(&r, &wt_only, json!({"principal": ANN, "store": PROJ, "worktrees": true})).unwrap_err().code, "prefix_denied");
    // A tree needs both: the registry entry is read from the project store.
    assert_eq!(ls_tree(&r, &wt_only, json!({"principal": ANN, "store": wt()})).unwrap_err().code, "prefix_denied");
    // Another worktree store has no rule of its own.
    assert_eq!(ls_tree(&r, &full_policy(), json!({"principal": ANN, "store": other_wt()})).unwrap_err().code, "prefix_denied");
}

#[test]
fn a_rule_for_one_principal_is_not_a_rule_for_another() {
    let r = world();
    let bob = policy(json!([{"principal": "member:bob", "store": PROJ, "prefixes": ["worktrees/"]}]));
    assert_eq!(ls_tree(&r, &bob, json!({"principal": ANN, "store": PROJ, "worktrees": true})).unwrap_err().code, "prefix_denied");
}

// ---- the three reads ----------------------------------------------------------------------------

#[test]
fn the_registry_lists_through_the_library() {
    let r = world();
    let v = ls_tree(&r, &full_policy(), json!({"principal": ANN, "store": PROJ, "worktrees": true})).unwrap();
    assert_eq!(v["view"], "worktrees");
    let w = &v["worktrees"][0];
    assert_eq!((w["slug"].clone(), w["branch"].clone(), w["head"].clone()), (json!(SLUG), json!(SLUG), json!("h1")));
    assert_eq!(v["unreadable"], json!([]));
    assert!(!path::trips_dashboard_filter(&v.to_string()), "{v}");
}

#[test]
fn a_tree_lists_one_level_folders_first_and_reads_a_file() {
    let r = world();
    let p = full_policy();
    let root = ls_tree(&r, &p, json!({"principal": ANN, "store": wt()})).unwrap();
    assert_eq!((root["view"].clone(), root["slug"].clone(), root["head"].clone()), (json!("worktree_tree"), json!(SLUG), json!("h1")));
    let names: Vec<&str> = root["entries"].as_array().unwrap().iter().map(|e| e["name"].as_str().unwrap()).collect();
    assert_eq!(&names[..3], ["conf", "docs", "src"], "folders first: {names:?}");
    assert!(names.contains(&"top.txt") && names.contains(&"big.bin"));
    let docs = ls_tree(&r, &p, json!({"principal": ANN, "store": wt(), "prefix": "docs/"})).unwrap();
    assert_eq!(docs["entries"][0]["path"], "docs/plan.md");
    assert_eq!(docs["entries"][0]["title"], "Plan");
    let f = get_tree(&r, &p, json!({"principal": ANN, "store": wt(), "object": "docs/plan.md"})).unwrap();
    assert_eq!((f["content"].clone(), f["eof"].clone(), f["withheld"].clone(), f["binary"].clone()), (json!("# Plan\nbody\n"), json!(true), json!(false), json!(false)));
    assert_eq!(f["sha256"], weftos_store::share::sha256_hex(b"# Plan\nbody\n"));
    assert_eq!(f["uncommitted"], json!(true));
    assert!(!path::trips_dashboard_filter(&f.to_string()));
}

#[test]
fn a_file_pages_by_offset_on_the_returned_bytes() {
    let r = world();
    let p = full_policy();
    let a = get_tree(&r, &p, json!({"principal": ANN, "store": wt(), "object": "docs/plan.md", "length": 4})).unwrap();
    assert_eq!((a["content"].clone(), a["eof"].clone(), a["length"].clone()), (json!("# Pl"), json!(false), json!(4)));
    let b = get_tree(&r, &p, json!({"principal": ANN, "store": wt(), "object": "docs/plan.md", "offset": 4, "length": 4096})).unwrap();
    assert_eq!((b["content"].clone(), b["eof"].clone()), (json!("an\nbody\n"), json!(true)));
}

#[test]
fn bytes_over_the_library_cap_are_withheld_with_size_and_checksum() {
    let r = world();
    let f = get_tree(&r, &full_policy(), json!({"principal": ANN, "store": wt(), "object": "big.bin"})).unwrap();
    assert_eq!((f["withheld"].clone(), f["withheld_reason"].clone(), f["content"].clone(), f["size"].clone()), (json!(true), json!("over_cap"), Value::Null, json!(BIG)));
    assert!(f["sha256"].as_str().is_some_and(|s| s.len() == 64));
    assert!(f["too_large"].as_bool().unwrap());
}

#[test]
fn credential_shaped_text_is_withheld_not_re_encoded() {
    let r = world();
    let f = get_tree(&r, &full_policy(), json!({"principal": ANN, "store": wt(), "object": "conf/app.json"})).unwrap();
    assert_eq!((f["withheld"].clone(), f["withheld_reason"].clone(), f["content"].clone()), (json!(true), json!(WITHHELD_FILTER), Value::Null));
    assert!(!path::trips_dashboard_filter(&f.to_string()), "{f}");
}

#[test]
fn a_listing_pages_by_path_without_gaps_and_stays_in_budget() {
    let r = world();
    let p = full_policy();
    let (mut seen, mut after) = (Vec::<String>::new(), None::<String>);
    loop {
        let mut q = json!({"principal": ANN, "store": wt(), "limit": 2});
        if let Some(a) = &after {
            q["after"] = json!(a);
        }
        let v = ls_tree(&r, &p, q).unwrap();
        assert!(v.to_string().len() <= RESULT_BUDGET);
        seen.extend(v["entries"].as_array().unwrap().iter().map(|e| e["path"].as_str().unwrap().to_owned()));
        match v["next_after"].as_str() {
            Some(a) => after = Some(a.to_owned()),
            None => break,
        }
    }
    assert_eq!(seen, ["conf", "docs", "src", "big.bin", "top.txt"]);
    let e = ls_tree(&r, &p, json!({"principal": ANN, "store": wt(), "after": "nope"})).unwrap_err();
    assert_eq!(e.code, "invalid_path");
}

// ---- refusals by construction -------------------------------------------------------------------

#[test]
fn traversal_vcs_control_and_unlisted_paths_are_refused_and_audited() {
    let r = world();
    let p = full_policy();
    for bad in [
        "../x", "docs/../src/lib.rs", "/etc/passwd", ".git/config", ".git/HEAD", ".wt/meta.json", ".wt/git/branch.bundle", ".wt/handoff.json",
        ".wt/tree.manifest.json", ".wt/tree/docs/plan.md", "docs/.wt/x", "docs//plan.md", "docs/missing.md", "unlisted.txt", ".env",
    ] {
        let e = get_tree(&r, &p, json!({"principal": ANN, "store": wt(), "object": bad})).unwrap_err();
        assert!(matches!(e.code, "invalid_path" | "refused" | "not_found"), "{bad}: {e:?}");
    }
    for bad in ["../", ".git/", ".wt/", ".wt/git/", "docs/.wt/", "nothere/"] {
        let e = ls_tree(&r, &p, json!({"principal": ANN, "store": wt(), "prefix": bad})).unwrap_err();
        assert!(matches!(e.code, "invalid_path" | "refused" | "not_found"), "{bad}: {e:?}");
    }
    let log = acts(&r);
    assert!(log.iter().filter(|a| a.contains("Browse")).count() >= 10, "refusals are recorded: {log:?}");
}

#[test]
fn an_object_present_in_the_bucket_but_not_in_the_manifest_is_not_served() {
    let r = world();
    let b = r.svc.operator_objects();
    let bucket = StoreName::parse(&wt()).unwrap().bucket();
    b.put(&bucket, ".wt/tree/planted.txt", b"planted", false).unwrap();
    b.put(&bucket, ".wt/git/x", b"git", false).unwrap();
    let p = full_policy();
    assert!(get_tree(&r, &p, json!({"principal": ANN, "store": wt(), "object": "planted.txt"})).is_err());
    let root = ls_tree(&r, &p, json!({"principal": ANN, "store": wt()})).unwrap();
    assert!(!root.to_string().contains("planted"));
}

#[test]
fn a_slug_whose_meta_names_another_project_is_refused() {
    let r = world();
    let b = r.svc.operator_objects();
    let bucket = StoreName::parse(&wt()).unwrap().bucket();
    let meta = json!({"slug": SLUG, "project": "01ZZZZZZZZZZZZZZZZZZZZZZZZ", "branch": SLUG, "base_commit": "abc", "created_ms": 1});
    b.put(&bucket, ".wt/meta.json", meta.to_string().as_bytes(), false).unwrap();
    let p = full_policy();
    let e = ls_tree(&r, &p, json!({"principal": ANN, "store": wt()})).unwrap_err();
    assert_eq!(e.code, "refused", "{e:?}");
    assert!(e.message.contains("names project"), "{e:?}");
    let e = get_tree(&r, &p, json!({"principal": ANN, "store": wt(), "object": "docs/plan.md"})).unwrap_err();
    assert_eq!(e.code, "refused");
}

#[test]
fn a_store_grant_is_still_required() {
    let r = world();
    let name = StoreName::parse(&wt()).unwrap();
    r.svc.revoke(&name, &Principal::parse(ANN).unwrap(), "test").unwrap();
    let e = ls_tree(&r, &full_policy(), json!({"principal": ANN, "store": wt()})).unwrap_err();
    assert_eq!(e.code, "refused", "{e:?}");
    assert!(acts(&r).iter().any(|a| a.contains("refused")), "{:?}", acts(&r));
}

#[test]
fn a_worktree_store_is_never_read_raw_even_with_a_whole_store_rule() {
    // A rule with prefix "" on a worktree store must not make `.wt/git/` or the manifest reachable.
    let r = world();
    let wide = policy(json!([
        {"principal": ANN, "store": PROJ, "prefixes": ["worktrees/"]},
        {"principal": ANN, "store": wt(), "prefixes": [""]},
    ]));
    for bad in [".wt/git/branch.bundle", ".wt/meta.json", ".wt/tree.manifest.json", ".wt/tree/docs/plan.md"] {
        assert!(get_tree(&r, &wide, json!({"principal": ANN, "store": wt(), "object": bad})).is_err(), "{bad}");
    }
}

// ---- trust --------------------------------------------------------------------------------------

#[test]
fn with_signing_on_only_a_trusted_entry_is_listed_or_browsed_and_trust_is_reported() {
    use ed25519_dalek::SigningKey;
    let r = world();
    let p = full_policy();
    let key = SigningKey::from_bytes(&[7u8; 32]);
    let trusted = vec![key.verifying_key().to_bytes()];
    let on = move || Ok(SignCfg::new(None, Some(trusted.clone()), true));
    // The entry published above is unsigned, so a deployment that requires signatures drops it.
    let v = ls_with(&r.store, &p, &on, &lsp(json!({"principal": ANN, "store": PROJ, "worktrees": true}))).unwrap();
    assert_eq!(v["worktrees"], json!([]), "{v}");
    assert!(v["unreadable"].as_array().unwrap().iter().any(|s| s == SLUG), "refused entries are named: {v}");
    let e = ls_with(&r.store, &p, &on, &lsp(json!({"principal": ANN, "store": wt()}))).unwrap_err();
    assert_eq!(e.code, "untrusted", "{e:?}");
    let e = get_with(&r.store, &p, &on, &getp(json!({"principal": ANN, "store": wt(), "object": "docs/plan.md"}))).unwrap_err();
    assert_eq!(e.code, "untrusted");
    // Audit mode (REQUIRE_SIGNED off): visible, with the trust shown.
    let trusted = vec![key.verifying_key().to_bytes()];
    let audit = move || Ok(SignCfg::new(None, Some(trusted.clone()), false));
    let v = ls_with(&r.store, &p, &audit, &lsp(json!({"principal": ANN, "store": wt()}))).unwrap();
    assert_eq!(v["trust"][SLUG], "unsigned", "{v}");
    // Signing off: unchanged, the trust map is empty.
    let v = ls_tree(&r, &p, json!({"principal": ANN, "store": wt()})).unwrap();
    assert_eq!(v["trust"], json!({}));
}

#[test]
fn a_broken_trust_config_refuses_closed() {
    let r = world();
    let bad = || -> Result<SignCfg, String> { Err("WEFTOS_WT_REGISTRY_TRUSTED: nope".into()) };
    let e = ls_with(&r.store, &full_policy(), &bad, &lsp(json!({"principal": ANN, "store": wt()}))).unwrap_err();
    assert_eq!(e.code, "trust_config");
}

// ---- unchanged for plain stores -----------------------------------------------------------------

#[test]
fn a_plain_project_listing_is_unchanged_and_worktrees_needs_a_project_store() {
    let r = rig(&[("docs/a.txt", b"alpha")]);
    let p = policy(json!([{"principal": ANN, "store": PROJ, "prefixes": ["docs/"]}]));
    let v = ls_tree(&r, &p, json!({"principal": ANN, "store": PROJ, "prefix": "docs/"})).unwrap();
    assert_eq!(v["objects"][0]["name"], "docs/a.txt");
    assert!(v.get("view").is_none());
    let e = ls_tree(&r, &p, json!({"principal": ANN, "store": wt(), "worktrees": true})).unwrap_err();
    assert_eq!(e.code, "invalid_payload");
    let e = ls_tree(&r, &p, json!({"principal": ANN, "store": PROJ, "prefix": "docs/", "worktrees": true})).unwrap_err();
    assert_eq!(e.code, "invalid_payload");
}

#[test]
fn the_registry_switch_is_refused_not_guessed_at() {
    // The registry store (WEFTOS_WT_REGISTRY_STORE=1) is not browsed by this change.
    assert!(crate::store_browse_wt::REGISTRY_STORE_UNSUPPORTED.contains("WEFTOS_WT_REGISTRY_STORE"));
}

// ---- the tree view reaches the store only through the read view ---------------------------------

#[test]
fn the_worktree_module_has_no_write_path_and_names_only_the_read_view() {
    let code = |src: &'static str| src.split("#[cfg(test)]").next().unwrap();
    let wt = code(include_str!("store_browse_wt.rs"));
    for w in [
        ".put(", ".put_", ".delete(", ".delete_", ".grant(", ".revoke(", ".create_store(", ".archive(", ".promote(", "list_as_operator(",
        "operator_objects", "store_rpc::", "StoreService", "Caller", "store_rt", "::put(", "::delete(", "::copy(",
    ] {
        assert!(!wt.contains(w), "store_browse_wt.rs mentions {w}");
    }
    // The adapter's write-shaped trait methods only refuse.
    assert!(wt.contains("fn put(") && wt.contains("read-only"));
    for call in ["self.store.get(", "self.store.head(", "self.store.list("] {
        assert!(wt.contains(call), "{call} is the governed read, as the principal");
    }
}
