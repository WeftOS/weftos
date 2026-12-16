//! WO-067: nothing but reads is reachable through the browse actions, and a browse action makes
//! the full round trip through the reporter against the fake dashboard (never the real one).

use std::sync::Arc;

use serde_json::{Value, json};

use super::tests::{ANN, PROJ, rig};
use super::*;
use crate::dashboard_report::Beat;
use crate::dashboard_test_support::*;
use crate::store_browse_policy::POLICY_FILE;

fn env_with_policy(r: &super::tests::Rig, rules: Value) -> BrowseEnv {
    std::fs::write(r.d.path().join(POLICY_FILE), json!({"version": 1, "rules": rules}).to_string()).unwrap();
    BrowseEnv { svc: r.svc.clone(), dir: r.d.path().to_owned() }
}

fn ann_rules() -> Value {
    json!([{"principal": ANN, "store": PROJ, "prefixes": ["docs/"]}])
}

#[test]
fn only_the_two_read_kinds_exist_and_nothing_else_runs() {
    assert_eq!(KINDS, ["store.browse.ls", "store.browse.get"]);
    for k in KINDS {
        assert!(crate::dashboard_actions::KINDS.contains(&k), "{k} is a dashboard kind");
    }
    let r = rig(&[("docs/a.txt", b"alpha")]);
    let env = env_with_policy(&r, ann_rules());
    for k in ["store.put", "store.delete", "store.grant", "store.revoke", "store.create", "store.archive", "store.browse.put", "store.ls"] {
        let e = run(&env, k, &json!({"principal": ANN, "store": PROJ, "object": "docs/a.txt"})).unwrap_err();
        assert_eq!(e.code, "invalid_payload", "{k}");
    }
}

#[test]
fn write_shaped_payloads_are_refused_before_anything_runs() {
    let r = rig(&[("docs/a.txt", b"alpha")]);
    let env = env_with_policy(&r, ann_rules());
    let extras = [
        json!({"text": "overwrite"}),
        json!({"b64": "eA=="}),
        json!({"op": "put"}),
        json!({"op": "delete"}),
        json!({"access": "write"}),
        json!({"key": "docs/a.txt"}),
        json!({"confirmed": true}),
    ];
    for kind in KINDS {
        for x in &extras {
            let mut p = json!({"principal": ANN, "store": PROJ, "object": "docs/a.txt", "prefix": "docs/"});
            if kind == GET_KIND {
                p.as_object_mut().unwrap().remove("prefix");
            } else {
                p.as_object_mut().unwrap().remove("object");
            }
            p.as_object_mut().unwrap().extend(x.as_object().unwrap().clone());
            let e = run(&env, kind, &p).unwrap_err();
            assert_eq!(e.code, "invalid_payload", "{kind} {x}");
        }
    }
}

#[test]
fn browsing_changes_nothing_in_the_store() {
    let r = rig(&[("docs/a.txt", b"alpha"), ("docs/sub/b.txt", b"bravo"), ("secret/c.txt", b"charlie")]);
    let env = env_with_policy(&r, ann_rules());
    let before = crate::store_rpc::run(&r.svc, "store.ls", json!({"name": PROJ})).unwrap()["objects"].clone();
    let calls = [
        (LS_KIND, json!({"principal": ANN})),
        (LS_KIND, json!({"principal": ANN, "store": PROJ, "prefix": "docs/", "folders": true})),
        (LS_KIND, json!({"principal": ANN, "store": PROJ, "prefix": "secret/"})),
        (GET_KIND, json!({"principal": ANN, "store": PROJ, "object": "docs/a.txt"})),
        (GET_KIND, json!({"principal": ANN, "store": PROJ, "object": "secret/c.txt"})),
        (GET_KIND, json!({"principal": ANN, "store": PROJ, "object": "docs/../secret/c.txt"})),
    ];
    for (k, p) in &calls {
        let _ = run(&env, k, p);
    }
    let after = crate::store_rpc::run(&r.svc, "store.ls", json!({"name": PROJ})).unwrap()["objects"].clone();
    assert_eq!(before, after, "same objects, sizes and etags");
    let ops: Vec<String> = r.reg.activity().query(None, 200).into_iter().filter(|a| a.caller_node == ANN).filter_map(|a| a.caller_user).collect();
    assert!(!ops.is_empty());
    assert!(ops.iter().all(|o| o.starts_with("GetObject") || o.starts_with("HeadObject") || o.starts_with("Browse")), "only reads: {ops:?}");
}

/// The module calls only the service's read methods. A static guard so a later edit that adds a
/// write path to the browse module fails here, not in review.
#[test]
fn the_browse_module_calls_no_write_or_admin_method() {
    let src = include_str!("store_browse.rs");
    let code = src.split("#[cfg(test)]").next().unwrap();
    for forbidden in [
        ".put(", ".put_", ".delete(", ".delete_", ".copy(", ".grant(", ".revoke(", ".set_grant_enabled(", ".create_store(",
        ".archive(", ".promote(", ".retire_node_store(", ".set_archive_keep(", ".archive_gc(", "list_as_operator(",
        "store_rpc::", "set_lifecycle(", ".suspend(",
    ] {
        assert!(!code.contains(forbidden), "store_browse.rs calls {forbidden}");
    }
    for allowed in ["svc.list(", "svc.head(", "svc.get("] {
        assert!(code.contains(allowed), "{allowed} is the governed read path");
    }
}

#[tokio::test]
async fn a_browse_action_round_trips_through_the_reporter() {
    let r = rig(&[("docs/a.txt", b"alpha"), ("secret/c.txt", b"charlie")]);
    let env = env_with_policy(&r, ann_rules());
    let fake = FakeDash::start().await;
    let acts = json!([
        {"id": "b1", "kind": "store.browse.ls", "payload": {"principal": ANN, "store": PROJ, "prefix": "docs/"}},
        {"id": "b2", "kind": "store.browse.get", "payload": {"principal": ANN, "store": PROJ, "object": "docs/a.txt"}},
        {"id": "b3", "kind": "store.browse.get", "payload": {"principal": ANN, "store": PROJ, "object": "secret/c.txt"}},
    ]);
    fake.answer("/api/nodes/heartbeat", &[(200, &json!({"ok": true, "actions": acts}).to_string())]);
    for id in ["b1", "b2", "b3"] {
        fake.answer(&format!("/api/nodes/actions/{id}/result"), &[(200, r#"{"ok":true}"#)]);
    }
    let (_t, path) = token_dir(&token('a'));
    let dash = dashboard(config(&fake.url, &path));
    for k in KINDS {
        dash.set_action_handler(Arc::new(BrowseHandler::new(k, env.clone())));
    }
    assert_eq!(dash.heartbeat_once().await, Beat::Ok);
    let posted = |id: &str| -> Vec<Value> {
        fake.requests(&format!("/api/nodes/actions/{id}/result")).iter().map(|s| serde_json::from_str(&s.body).unwrap()).collect()
    };
    let b1 = posted("b1");
    assert_eq!(b1[0], json!({"status": "running"}));
    assert_eq!((b1[1]["status"].clone(), b1[1]["result"]["objects"][0]["name"].clone()), (json!("succeeded"), json!("docs/a.txt")));
    let b2 = posted("b2");
    assert_eq!((b2[1]["status"].clone(), b2[1]["result"]["content"].clone()), (json!("succeeded"), json!("alpha")));
    let b3 = posted("b3");
    assert_eq!((b3[1]["status"].clone(), b3[1]["result"]["code"].clone()), (json!("failed"), json!("prefix_denied")));
    assert!(!b3[1].to_string().contains("charlie"));
    for id in ["b1", "b2", "b3"] {
        for body in fake.requests(&format!("/api/nodes/actions/{id}/result")) {
            assert!(body.body.len() <= 20_000, "the result route takes at most 20000 bytes");
            assert!(!path::trips_dashboard_filter(&body.body), "{id}: {}", body.body);
        }
    }
}
