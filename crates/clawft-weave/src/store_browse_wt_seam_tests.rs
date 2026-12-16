//! The tree-view adapter's own guard, tested as if the follower library were wrong (queue decision
//! 10, security review of `e900dc5ee`). A schema 2 tree keeps its bytes in the per-bucket pool
//! `.wt/obj/sha256/`, which also holds objects no browse may serve: the git bundle, retiring
//! objects, the bytes of unservable entries. A hash is not a capability: the adapter serves the one
//! object the manifest names for the path asked for, checks its bytes against the manifest's
//! SHA-256, and answers every other key as absent without asking the store.

use serde_json::{Value, json};
use weftos_store::follower_browse::served_object;
use weftos_store::overlay::ObjectBackend;
use weftos_store::share::{MANIFEST_KEY, obj_key, sha256_hex};
use weftos_store::{Principal, StoreName};

use super::tests::{ANN, Rig};
use super::wt_tests::{acts, full_policy, get_tree, world, wt};

fn ann() -> Principal {
    Principal::parse(ANN).unwrap()
}

fn name() -> StoreName {
    StoreName::parse(&wt()).unwrap()
}

fn bucket() -> String {
    name().bucket()
}

fn manifest(r: &Rig) -> Vec<u8> {
    r.svc.operator_objects().get(&bucket(), MANIFEST_KEY).unwrap()
}

/// Put `body` in the pool under its own hash, as a publish would (generation 1).
fn plant_pool(r: &Rig, body: &[u8]) -> String {
    let k = obj_key(&sha256_hex(body), 1);
    r.svc.operator_objects().put(&bucket(), &k, body, false).unwrap();
    k
}

/// The reads the library makes for a `get` of `want`: the manifest first, then the object.
fn read_manifest_through(g: &impl ObjectBackend) {
    assert!(g.head(&bucket(), MANIFEST_KEY).unwrap().is_some());
    assert!(g.get(&bucket(), MANIFEST_KEY).unwrap().is_some());
}

#[test]
fn the_tree_is_schema_2_so_the_pool_is_what_is_at_stake() {
    let r = world();
    let m: Value = serde_json::from_slice(&manifest(&r)).unwrap();
    assert_eq!(m["schema"], 2, "the RC publishes pooled trees: {m}");
    let (k, _) = served_object(&manifest(&r), "docs/plan.md").unwrap();
    assert!(k.starts_with(".wt/obj/sha256/"), "{k}");
}

#[test]
fn the_legitimate_read_still_works_end_to_end_and_through_the_adapter() {
    let r = world();
    let f = get_tree(&r, &full_policy(), json!({"principal": ANN, "store": wt(), "object": "src/lib.rs"})).unwrap();
    assert_eq!(f["content"], "pub fn a() {}\n");
    let who = ann();
    let g = crate::store_browse_wt::governed_for_test(&r.store, &who, &name(), Some("src/lib.rs"));
    read_manifest_through(&g);
    let (k, _) = served_object(&manifest(&r), "src/lib.rs").unwrap();
    assert!(g.head(&bucket(), &k).unwrap().is_some());
    assert_eq!(g.get(&bucket(), &k).unwrap().as_deref(), Some(&b"pub fn a() {}\n"[..]));
}

#[test]
fn a_pool_object_no_manifest_entry_names_is_not_served() {
    // A git bundle or a retiring object: in the pool, named by its hash, never a tree file.
    let r = world();
    let bundle = plant_pool(&r, b"# v2 git bundle\nprivate history\n");
    let who = ann();
    let g = crate::store_browse_wt::governed_for_test(&r.store, &who, &name(), Some("docs/plan.md"));
    read_manifest_through(&g);
    assert_eq!(g.head(&bucket(), &bundle).unwrap(), None, "head of {bundle}");
    assert_eq!(g.get(&bucket(), &bundle).unwrap(), None, "get of {bundle}");
}

#[test]
fn another_listed_paths_object_is_not_served_for_this_request() {
    // `docs/plan.md` is listed and allowed, but this request asked for `top.txt`.
    let r = world();
    let (other, _) = served_object(&manifest(&r), "docs/plan.md").unwrap();
    let who = ann();
    let g = crate::store_browse_wt::governed_for_test(&r.store, &who, &name(), Some("top.txt"));
    read_manifest_through(&g);
    assert_eq!(g.get(&bucket(), &other).unwrap(), None);
}

#[test]
fn a_listing_request_reads_no_object_at_all() {
    let r = world();
    let (k, _) = served_object(&manifest(&r), "docs/plan.md").unwrap();
    let who = ann();
    let g = crate::store_browse_wt::governed_for_test(&r.store, &who, &name(), None);
    read_manifest_through(&g);
    assert_eq!(g.get(&bucket(), &k).unwrap(), None);
}

#[test]
fn an_unservable_entrys_pool_object_is_not_served_even_when_listed() {
    // A manifest that lists a protected editor/agent config tree and a secret-looking name (the
    // writer's claim; a fetch would refuse both). Their bytes are in the pool.
    let r = world();
    let mut m: Value = serde_json::from_slice(&manifest(&r)).unwrap();
    let mut planted = Vec::new();
    for (p, body) in [(".claude/settings.json", &b"{\"hooks\": 1}"[..]), (".vscode/tasks.json", b"{}"), (".env", b"X=1\n")] {
        let k = plant_pool(&r, body);
        m["entries"].as_array_mut().unwrap().push(json!({"path": p, "size": body.len(), "sha256": sha256_hex(body), "gen": 1}));
        planted.push((p, k));
    }
    r.svc.operator_objects().put(&bucket(), MANIFEST_KEY, m.to_string().as_bytes(), false).unwrap();
    let who = ann();
    for (p, k) in planted {
        assert_eq!(served_object(m.to_string().as_bytes(), p), None, "{p} is not servable");
        let g = crate::store_browse_wt::governed_for_test(&r.store, &who, &name(), Some(p));
        read_manifest_through(&g);
        assert_eq!(g.get(&bucket(), &k).unwrap(), None, "{p} via {k}");
        let e = get_tree(&r, &full_policy(), json!({"principal": ANN, "store": wt(), "object": p})).unwrap_err();
        assert!(matches!(e.code, "invalid_path" | "not_found"), "{p}: {e:?}");
    }
}

#[test]
fn traversal_and_lookalike_keys_under_the_pool_prefix_are_not_served() {
    let r = world();
    let b = r.svc.operator_objects();
    b.put(&bucket(), ".wt/git/branch.bundle", b"bundle", false).unwrap();
    b.put(&bucket(), ".wt/handoff.json", b"{}", false).unwrap();
    let real = plant_pool(&r, b"pooled");
    let who = ann();
    let g = crate::store_browse_wt::governed_for_test(&r.store, &who, &name(), Some("docs/plan.md"));
    read_manifest_through(&g);
    for k in [
        ".wt/obj/sha256/../../git/branch.bundle".to_string(),
        ".wt/obj/sha256/../../handoff.json".to_string(),
        ".wt/obj/sha256/%2e%2e/%2e%2e/git/branch.bundle".to_string(),
        format!("{real}/x"),
        real.to_uppercase(),
        format!("{real}."),
        format!("/{real}"),
        ".wt/obj/sha256/x".to_string(),
        ".wt/git/branch.bundle".to_string(),
        ".wt/tree/docs/plan.md".to_string(),
    ] {
        // Something is there under the literal key, where the backend accepts the key at all, so a
        // guard that let the key through would return bytes (or the store's own refusal).
        let _ = b.put(&bucket(), &k, b"lookalike", false);
        assert_eq!(g.get(&bucket(), &k).unwrap(), None, "{k}");
        assert_eq!(g.head(&bucket(), &k).unwrap(), None, "{k}");
    }
    // A listing of the pool is refused outright.
    assert!(g.list(&bucket(), ".wt/obj/sha256/").is_err());
}

#[test]
fn an_unreachable_key_is_absent_whether_or_not_it_exists_and_is_audited() {
    let r = world();
    let present = plant_pool(&r, b"exists");
    let missing = obj_key(&sha256_hex(b"does not exist"), 1);
    let who = ann();
    let g = crate::store_browse_wt::governed_for_test(&r.store, &who, &name(), Some("docs/plan.md"));
    read_manifest_through(&g);
    let (a, b) = (g.get(&bucket(), &present), g.get(&bucket(), &missing));
    assert_eq!(format!("{a:?}"), format!("{b:?}"), "no existence oracle");
    assert_eq!(a.unwrap(), None);
    let log = acts(&r);
    assert!(log.iter().any(|l| l.contains("Browse") && l.contains("not the object the manifest names")), "{log:?}");
}

#[test]
fn a_forged_object_at_the_pinned_key_is_refused_by_the_adapter() {
    // Bytes placed under the right key that are not the content its hash names.
    let r = world();
    let (k, _) = served_object(&manifest(&r), "top.txt").unwrap();
    r.svc.operator_objects().put(&bucket(), &k, b"forged", false).unwrap();
    let who = ann();
    let g = crate::store_browse_wt::governed_for_test(&r.store, &who, &name(), Some("top.txt"));
    read_manifest_through(&g);
    assert!(g.get(&bucket(), &k).is_err(), "forged bytes reached the library");
    let e = get_tree(&r, &full_policy(), json!({"principal": ANN, "store": wt(), "object": "top.txt"})).unwrap_err();
    assert_eq!(e.code, "store_error", "{e:?}");
}

#[test]
fn a_pool_key_of_another_worktree_is_outside_the_shared_tree() {
    let r = world();
    let other = StoreName::worktree("local", "01JBXK2M3N4P5Q6R7S8T9V0W1X", "feat-y").unwrap().bucket();
    let (k, _) = served_object(&manifest(&r), "top.txt").unwrap();
    let who = ann();
    let g = crate::store_browse_wt::governed_for_test(&r.store, &who, &name(), Some("top.txt"));
    read_manifest_through(&g);
    assert!(g.get(&other, &k).is_err());
}
