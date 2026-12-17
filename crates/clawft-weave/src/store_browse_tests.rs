//! WO-067 browse tests: names, policy, listing and capped reads, on an in-memory store with its
//! state and policy in a temp dir (never the real RustFS service or a real home). The file
//! backend is refused for browsing (`store_browse_fix_tests.rs`).

use std::sync::Arc;

use clawft_kernel::exposure::ExposureRegistry;
use serde_json::{Value, json};
use weftos_store::service::Caller;
use weftos_store::{AdminBackend, MemBackend, ObjectBackend, Principal, StoreName, StoreService};

use super::*;
#[cfg(unix)]
use crate::store_browse_policy::POLICY_FILE;
use crate::store_browse_policy::Policy;
use crate::store_rt::{ActivitySink, ChainAudit, RegistryGate};

pub(super) const PROJ: &str = "weftos://local/projects/01JBXK2M3N4P5Q6R7S8T9V0W1X/store";
pub(super) const ANN: &str = "member:ann";
const BOB: &str = "member:bob";
const WRITER: &str = "member:wri";

pub(super) struct Rig {
    pub d: tempfile::TempDir,
    pub reg: Arc<ExposureRegistry>,
    pub svc: Arc<StoreService>,
    pub store: BrowseStore,
}

/// A project store ann may read (bob holds no grant), filled by a writer, on a backend that
/// describes and lists without reading bytes.
pub(super) fn rig(objects: &[(&str, &[u8])]) -> Rig {
    let be = Arc::new(MemBackend::new());
    rig_on(be.clone(), be, objects)
}

/// [`rig`] on the given backends.
pub(super) fn rig_on(admin: Arc<dyn AdminBackend>, objs: Arc<dyn ObjectBackend>, objects: &[(&str, &[u8])]) -> Rig {
    let d = tempfile::tempdir().unwrap();
    let reg = Arc::new(ExposureRegistry::new("pg-1"));
    let svc = StoreService::open(
        weftos_store::service::Config { node_id: "pg-1".into(), state_path: Some(d.path().join("state.json")), clock: clawft_kernel::exposure::registry::now_ms },
        admin,
        objs,
        Arc::new(RegistryGate(reg.clone())),
        Arc::new(ActivitySink(reg.clone())),
        Arc::new(ChainAudit(None)),
    )
    .unwrap();
    crate::store_rpc::run(&svc, "store.create", json!({"name": PROJ, "read": [ANN], "write": [WRITER]})).unwrap();
    let w = Caller::local(Principal::parse(WRITER).unwrap());
    let name = StoreName::parse(PROJ).unwrap();
    for (k, v) in objects {
        svc.put(&w, &name, k, v, false).unwrap();
    }
    let svc = Arc::new(svc);
    Rig { d, reg, store: BrowseStore::new(svc.clone()), svc }
}

pub(super) fn policy(rules: Value) -> Policy {
    Policy::parse(&json!({"version": 1, "rules": rules}).to_string()).unwrap()
}

pub(super) fn ann_docs() -> Policy {
    policy(json!([{"principal": ANN, "store": PROJ, "prefixes": ["docs/"]}]))
}

fn lsp(v: Value) -> LsPayload {
    serde_json::from_value(v).unwrap()
}
fn getp(v: Value) -> GetPayload {
    serde_json::from_value(v).unwrap()
}
fn names(v: &Value) -> Vec<String> {
    v["objects"].as_array().unwrap().iter().map(|o| o["name"].as_str().unwrap().to_owned()).collect()
}

const TREE: &[(&str, &[u8])] = &[
    ("docs/a.txt", b"alpha"),
    ("docs/b.txt", b"bravo"),
    ("docs/sub/c.txt", b"charlie"),
    ("docs-private/x.txt", b"no"),
    ("secret/y.txt", b"no"),
];

// ---- names --------------------------------------------------------------------------------------

#[test]
fn object_names_must_be_canonical_relative_and_plain() {
    for bad in ["", "/etc/passwd", "a/../b", "..", "./a", "a/./b", "a//b", "a/", "a\0b", "a\nb", "a\u{7f}b", "a\u{85}b", "a\\b"] {
        assert!(path::object(bad).is_err(), "{bad:?} accepted");
    }
    assert!(path::object(&"a".repeat(513)).is_err(), "over 512 bytes");
    assert!(path::object(&format!("{}/b", "s".repeat(256))).is_err(), "segment over 255");
    for good in ["docs/a.txt", "a", "x/y/z.tar.gz", "名前/ファイル"] {
        path::object(good).unwrap_or_else(|e| panic!("{good:?}: {e}"));
    }
}

#[test]
fn prefixes_are_empty_or_folders() {
    for good in ["", "docs/", "docs/sub/"] {
        path::prefix(good).unwrap();
    }
    for bad in ["docs", "/docs/", "../", "docs/../", "docs//", "a\tb/", "\\/"] {
        assert!(path::prefix(bad).is_err(), "{bad:?} accepted");
    }
}

#[test]
fn the_dashboard_result_filter_is_mirrored() {
    assert!(path::trips_dashboard_filter(r#"{"api_key": 1}"#));
    assert!(path::trips_dashboard_filter(r#"{"Token"	:1}"#));
    assert!(path::trips_dashboard_filter(&json!({"content": "{\"password\": 1}"}).to_string()), "escaped quotes inside a value");
    assert!(!path::trips_dashboard_filter(&json!({"name": "config/api-key.json", "size": 1}).to_string()), "a value is not a field");
    assert!(!path::trips_dashboard_filter(&json!({"object": "a", "etag": "b"}).to_string()));
}

// ---- policy -------------------------------------------------------------------------------------

#[test]
fn policy_is_deny_by_default_and_a_bad_rule_allows_nothing() {
    let r = rig(&[]);
    let p = Policy::load(r.d.path()).unwrap();
    assert!(p.rules.is_empty(), "no file: no rules");
    let (ann, s) = (Principal::parse(ANN).unwrap(), StoreName::parse(PROJ).unwrap());
    assert!(!p.allows(&ann, &s, "docs/a.txt"));

    let p = policy(json!([
        {"principal": ANN, "store": PROJ, "prefixes": ["docs"]},
        {"principal": ANN, "store": PROJ, "prefixes": ["ok/", "../"]},
        {"principal": "*", "store": PROJ, "prefixes": ["docs/"]},
        {"principal": ANN, "store": PROJ, "prefixes": []},
        {"principal": ANN, "store": PROJ, "prefixes": ["docs/"], "write": true},
    ]));
    assert!(p.rules.is_empty(), "every malformed rule voids: {:?}", p.rules);

    let p = ann_docs();
    assert!(p.allows(&ann, &s, "docs/a.txt") && p.allows(&ann, &s, "docs/sub/"));
    assert!(!p.allows(&ann, &s, "docs-private/x.txt"), "a root is a folder, not a string prefix");
    assert!(!p.allows(&ann, &s, ""));
    assert!(!p.allows(&Principal::parse(BOB).unwrap(), &s, "docs/a.txt"), "rules are per principal");

    assert!(Policy::parse(r#"{"version": 2, "rules": []}"#).is_err());
    assert!(Policy::parse("not json").is_err());
}

#[cfg(unix)]
#[test]
fn a_group_writable_policy_file_refuses_everything() {
    use std::os::unix::fs::PermissionsExt;
    let r = rig(TREE);
    let f = r.d.path().join(POLICY_FILE);
    std::fs::write(&f, json!({"version": 1, "rules": [{"principal": ANN, "store": PROJ, "prefixes": ["docs/"]}]}).to_string()).unwrap();
    std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o664)).unwrap();
    let env = BrowseEnv { store: r.store.clone(), dir: r.d.path().to_owned() };
    let e = run(&env, LS_KIND, &json!({"principal": ANN, "store": PROJ, "prefix": "docs/"})).unwrap_err();
    assert_eq!(e.code, "policy_error", "{e:?}");
    std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(names(&run(&env, LS_KIND, &json!({"principal": ANN, "store": PROJ, "prefix": "docs/"})).unwrap()).len(), 3);
}

// ---- listing ------------------------------------------------------------------------------------

#[test]
fn listing_is_default_deny_and_scoped_to_the_roots() {
    let r = rig(TREE);
    let e = ls(&r.store, &Policy::default(), &lsp(json!({"principal": ANN, "store": PROJ, "prefix": "docs/"}))).unwrap_err();
    assert_eq!(e.code, "prefix_denied", "no policy: nothing");

    let p = ann_docs();
    let e = ls(&r.store, &p, &lsp(json!({"principal": ANN, "store": PROJ}))).unwrap_err();
    assert_eq!((e.code, e.roots.clone()), ("prefix_denied", Some(vec!["docs/".to_owned()])), "the whole store is not a root");
    let v = ls(&r.store, &p, &lsp(json!({"principal": ANN, "store": PROJ, "prefix": "docs/"}))).unwrap();
    assert_eq!(names(&v), ["docs/a.txt", "docs/b.txt", "docs/sub/c.txt"], "docs-private/ and secret/ never appear");
    assert_eq!(v["objects"][0], json!({"name": "docs/a.txt", "size": 5, "etag": weftos_store::backend::etag_of(b"alpha")}));

    let roots = ls(&r.store, &p, &lsp(json!({"principal": ANN}))).unwrap();
    assert_eq!(roots["stores"], json!([{"store": PROJ, "roots": ["docs/"], "present": true}]));
}

#[test]
fn the_listing_runs_as_the_principal_not_as_the_operator() {
    let r = rig(TREE);
    // bob has a browse rule but no grant on the store; the operator listing would show him everything.
    let p = policy(json!([{"principal": BOB, "store": PROJ, "prefixes": [""]}]));
    let op = crate::store_rpc::run(&r.svc, "store.ls", json!({"name": PROJ})).unwrap();
    assert_eq!(op["objects"].as_array().unwrap().len(), TREE.len(), "the operator sees all");
    let e = ls(&r.store, &p, &lsp(json!({"principal": BOB, "store": PROJ}))).unwrap_err();
    assert_eq!(e.code, "refused", "{e:?}");
    assert!(e.message.contains("no enabled grant"), "{e:?}");
    let e = get(&r.store, &p, &getp(json!({"principal": BOB, "store": PROJ, "object": "secret/y.txt"}))).unwrap_err();
    assert_eq!(e.code, "refused");
    // Both refusals (store gate) and policy denials are in the store's activity log.
    let _ = ls(&r.store, &ann_docs(), &lsp(json!({"principal": ANN, "store": PROJ, "prefix": "secret/"}))).unwrap_err();
    let log = r.reg.activity().query(None, 100);
    assert!(log.iter().any(|a| a.caller_node == BOB && a.outcome.starts_with("refused:")), "{log:?}");
    assert!(log.iter().any(|a| a.caller_node == ANN && a.outcome.contains("store-browse.json")), "{log:?}");
}

#[test]
fn a_listing_pages_without_gaps_or_repeats() {
    let objs: Vec<(String, Vec<u8>)> = (0..7).map(|i| (format!("docs/f{i}.txt"), vec![b'x'; i])).collect();
    let refs: Vec<(&str, &[u8])> = objs.iter().map(|(k, v)| (k.as_str(), v.as_slice())).collect();
    let r = rig(&refs);
    let p = ann_docs();
    let (mut seen, mut after) = (Vec::new(), None::<String>);
    for _ in 0..10 {
        let v = ls(&r.store, &p, &lsp(json!({"principal": ANN, "store": PROJ, "prefix": "docs/", "limit": 3, "after": after}))).unwrap();
        seen.extend(names(&v));
        if v["truncated"] == false {
            assert!(v["next_after"].is_null());
            break;
        }
        after = Some(v["next_after"].as_str().unwrap().to_owned());
    }
    let want: Vec<String> = objs.iter().map(|(k, _)| k.clone()).collect();
    assert_eq!(seen, want);
    let e = ls(&r.store, &p, &lsp(json!({"principal": ANN, "store": PROJ, "prefix": "docs/", "after": "secret/y.txt"}))).unwrap_err();
    assert_eq!(e.code, "invalid_path", "a cursor outside the prefix");
}

#[test]
fn folders_collapse_one_level() {
    let r = rig(TREE);
    let v = ls(&r.store, &ann_docs(), &lsp(json!({"principal": ANN, "store": PROJ, "prefix": "docs/", "folders": true}))).unwrap();
    assert_eq!(names(&v), ["docs/a.txt", "docs/b.txt"]);
    assert_eq!(v["folders"], json!(["docs/sub/"]));
}

#[test]
fn a_listing_result_stays_under_the_budget() {
    let long: Vec<(String, Vec<u8>)> = (0..200).map(|i| (format!("docs/{}-{i:03}.txt", "n".repeat(150)), vec![b'x'])).collect();
    let refs: Vec<(&str, &[u8])> = long.iter().map(|(k, v)| (k.as_str(), v.as_slice())).collect();
    let r = rig(&refs);
    let v = ls(&r.store, &ann_docs(), &lsp(json!({"principal": ANN, "store": PROJ, "prefix": "docs/", "limit": 500}))).unwrap();
    assert!(v.to_string().len() <= RESULT_BUDGET, "{}", v.to_string().len());
    assert_eq!(v["truncated"], true);
    assert!(names(&v).len() < 200);
}

// ---- reads --------------------------------------------------------------------------------------

#[test]
fn a_read_is_capped_and_ranged() {
    let body: Vec<u8> = (0..10_000u32).map(|i| b'a' + (i % 26) as u8).collect();
    let r = rig(&[("docs/big.txt", &body)]);
    let p = ann_docs();
    let v = get(&r.store, &p, &getp(json!({"principal": ANN, "store": PROJ, "object": "docs/big.txt"}))).unwrap();
    assert_eq!((v["length"].clone(), v["eof"].clone(), v["size"].clone()), (json!(DEFAULT_LENGTH), json!(false), json!(10_000)));
    assert_eq!(v["content"].as_str().unwrap().as_bytes(), &body[..DEFAULT_LENGTH as usize]);

    let v = get(&r.store, &p, &getp(json!({"principal": ANN, "store": PROJ, "object": "docs/big.txt", "length": 1_000_000}))).unwrap();
    assert_eq!(v["length"], json!(MAX_LENGTH), "length is clamped to the hard maximum");

    let v = get(&r.store, &p, &getp(json!({"principal": ANN, "store": PROJ, "object": "docs/big.txt", "offset": 9_995, "length": 100}))).unwrap();
    assert_eq!((v["offset"].clone(), v["length"].clone(), v["eof"].clone()), (json!(9_995), json!(5), json!(true)));
    assert_eq!(v["content"].as_str().unwrap().as_bytes(), &body[9_995..]);

    let e = get(&r.store, &p, &getp(json!({"principal": ANN, "store": PROJ, "object": "docs/big.txt", "offset": 10_001}))).unwrap_err();
    assert_eq!(e.code, "invalid_payload");
    let e = get(&r.store, &p, &getp(json!({"principal": ANN, "store": PROJ, "object": "docs/big.txt", "length": 0}))).unwrap_err();
    assert_eq!(e.code, "invalid_payload");
}

#[test]
fn binary_text_boundaries_escaping_and_filtered_text() {
    let utf = "é".repeat(100);
    let quotes = "\"".repeat(8192);
    let r = rig(&[("docs/bin", b"PK\x03\x04\0\0zip"), ("docs/utf.txt", utf.as_bytes()), ("docs/q.txt", quotes.as_bytes()), ("docs/cfg.json", b"{\"api_key\": \"x\"}")]);
    let p = ann_docs();
    let g = |o: &str, extra: Value| {
        let mut v = json!({"principal": ANN, "store": PROJ, "object": o});
        v.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        get(&r.store, &p, &getp(v)).unwrap()
    };
    let v = g("docs/bin", json!({}));
    assert_eq!((v["binary"].clone(), v["content"].clone(), v["size"].clone()), (json!(true), Value::Null, json!(9)));

    let v = g("docs/utf.txt", json!({"offset": 1, "length": 5}));
    assert_eq!((v["offset"].clone(), v["content"].clone()), (json!(2), json!("éé")), "start and end move onto character boundaries");

    let v = g("docs/q.txt", json!({"length": 8192}));
    assert!(v.to_string().len() <= RESULT_BUDGET && v["length"].as_u64().unwrap() < 8192, "escaping shrinks the window");

    let v = g("docs/cfg.json", json!({}));
    assert_eq!((v["withheld"].clone(), v["withheld_reason"].clone()), (json!(true), json!(WITHHELD_FILTER)), "credential-shaped text is withheld: {v}");
    assert_eq!((v["content"].clone(), v["encoding"].clone(), v["binary"].clone()), (Value::Null, Value::Null, json!(false)));
    assert_eq!((v["size"].clone(), v["offset"].clone(), v["length"].clone(), v["eof"].clone()), (json!(16), json!(0), json!(16), json!(true)), "metadata stays, so the page can step past it");
    assert!(!v.to_string().contains("api_key"), "no form of the text is posted: {v}");
    assert!(!path::trips_dashboard_filter(&v.to_string()));
    assert_eq!(g("docs/utf.txt", json!({}))["withheld"], json!(false), "plain text is not withheld");
}

#[test]
fn an_object_over_the_fetch_ceiling_is_described_not_read() {
    let big = vec![b'z'; FETCH_CEILING as usize + 1];
    let r = rig(&[("docs/huge.log", &big)]);
    let v = get(&r.store, &ann_docs(), &getp(json!({"principal": ANN, "store": PROJ, "object": "docs/huge.log"}))).unwrap();
    assert_eq!((v["too_large"].clone(), v["content"].clone(), v["size"].clone()), (json!(true), Value::Null, json!(FETCH_CEILING + 1)));
}

#[test]
fn a_read_outside_the_roots_or_by_a_non_member_is_refused() {
    let r = rig(TREE);
    let p = ann_docs();
    for o in ["secret/y.txt", "docs-private/x.txt"] {
        let e = get(&r.store, &p, &getp(json!({"principal": ANN, "store": PROJ, "object": o}))).unwrap_err();
        assert_eq!(e.code, "prefix_denied", "{o}");
    }
    let e = get(&r.store, &Policy::default(), &getp(json!({"principal": ANN, "store": PROJ, "object": "docs/a.txt"}))).unwrap_err();
    assert_eq!(e.code, "prefix_denied", "default deny");
    for bad in ["docs/../secret/y.txt", "/docs/a.txt", "docs//a.txt", "docs/a\u{0}.txt"] {
        let e = get(&r.store, &p, &getp(json!({"principal": ANN, "store": PROJ, "object": bad}))).unwrap_err();
        assert_eq!(e.code, "invalid_path", "{bad:?}");
    }
    let e = get(&r.store, &p, &getp(json!({"principal": "cog:c1", "store": PROJ, "object": "docs/a.txt"}))).unwrap_err();
    assert_eq!(e.code, "invalid_payload", "only member principals browse");
    let e = get(&r.store, &p, &getp(json!({"principal": ANN, "store": PROJ, "object": "docs/none.txt"}))).unwrap_err();
    assert_eq!(e.code, "not_found");
}
