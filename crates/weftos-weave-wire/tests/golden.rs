//! Golden tests: every fixture in the shared wire set (`clawft-weave/tests/fixtures/wire/`,
//! the master; Tapestry's `weft-journal/tests/fixtures/wire/` is its twin) must parse into
//! these types, and a request built by [`RequestLine`] must equal its fixture line.

use std::path::PathBuf;

use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use weftos_weave_wire::agent::{DirectoryParams, DirectoryResult, SourcesParams, SourcesResult};
use weftos_weave_wire::chain::{
    AppendParams, AppendResult, CheckpointResult, CoverageStatus, EventDetail, GetParams,
    GetRangeParams, RangeDetail,
};
use weftos_weave_wire::governance::{CheckParams, CheckResult, Decision};
use weftos_weave_wire::{Reply, RequestLine};

fn dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../clawft-weave/tests/fixtures/wire")
}

fn load(name: &str) -> Value {
    let p = dir().join(format!("{name}.json"));
    let text = std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()));
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
}

/// Parse and write back: byte-stable (as JSON values) through the shared type.
fn roundtrip<T: DeserializeOwned + Serialize>(v: &Value, what: &str) -> T {
    let t: T = serde_json::from_value(v.clone()).unwrap_or_else(|e| panic!("{what}: {e}"));
    assert_eq!(&serde_json::to_value(&t).unwrap(), v, "{what}: not stable through the shared type");
    t
}

fn result(name: &str) -> Value {
    let v = load(name);
    assert_eq!(v["ok"], true, "{name}");
    v["result"].clone()
}

#[test]
fn every_request_fixture_is_what_the_client_writes() {
    for name in [
        "chain.append.request",
        "chain.status.request",
        "chain.tail.request",
        "chain.verify.request",
        "chain.get.request",
        "chain.checkpoint.request",
        "governance.check.request",
        "agent.sources.request",
        "unknown_method.request",
    ] {
        let v = load(name);
        let req: RequestLine = serde_json::from_value(v.clone()).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(serde_json::to_value(&req).unwrap(), v, "{name}");
        let rebuilt = RequestLine::local(&req.method, req.params.clone());
        assert_eq!(rebuilt, req, "{name}: not the local request the client builds");
        let line = rebuilt.to_line().unwrap();
        assert!(line.ends_with('\n') && line.matches('\n').count() == 1, "{name}");
        assert_eq!(serde_json::from_str::<Value>(&line).unwrap(), v, "{name}");
    }
}

#[test]
fn request_params_fit_the_typed_params() {
    let p = |n: &str| load(n)["params"].clone();
    let _: AppendParams = roundtrip(&p("chain.append.request"), "chain.append params");
    let get: GetParams = serde_json::from_value(p("chain.get.request")).unwrap();
    assert_eq!((get.sequence, get.signatures), (1, false));
    let g: CheckParams = roundtrip(&p("governance.check.request"), "governance.check params");
    assert_eq!(g.tool.as_deref(), Some("shell_exec"));
    assert_eq!(g.effect.unwrap().risk, Some(0.8));
    let _: SourcesParams = roundtrip(&p("agent.sources.request"), "agent.sources params");
}

#[test]
fn typed_results() {
    let a: AppendResult = roundtrip(&result("chain.append.response"), "chain.append");
    assert_eq!((a.sequence, a.chain_id), (1, 0));

    let e: EventDetail = roundtrip(&result("chain.get.response"), "chain.get");
    assert!(e.event.hash_valid && e.event.payload_hash_valid);
    assert_eq!(e.coverage.status, CoverageStatus::UnsignedPendingCheckpoint);

    let c: CheckpointResult = roundtrip(&result("chain.checkpoint.response"), "chain.checkpoint");
    assert_eq!(c.last_hash.len(), 32);
    assert!(!c.signed);

    let g: CheckResult = roundtrip(&result("governance.check.response"), "governance.check");
    assert_eq!(g.decision, Decision::Deny);
    assert_eq!(g.action, "tool.shell_exec");

    // The agent shapes carry optional nulls the types may omit; check they parse.
    let s: SourcesResult = serde_json::from_value(result("agent.sources.response")).unwrap();
    assert_eq!(s.nodes[0].agents[0].agent_id, "worker-1");
    assert!(s.nodes[0].exposures_error.is_some());
}

#[test]
fn every_response_fixture_is_a_reply_line() {
    for name in [
        "chain.append.response",
        "chain.append.refused.response",
        "chain.status.response",
        "chain.tail.response",
        "chain.verify.response",
        "chain.get.response",
        "chain.get.not_found.response",
        "chain.checkpoint.response",
        "governance.check.response",
        "governance.check.invalid_params.response",
        "agent.sources.response",
        "unknown_method.response",
    ] {
        let v = load(name);
        let line = serde_json::to_string(&v).unwrap();
        let reply = Reply::parse_line(&line).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(serde_json::to_value(&reply).unwrap(), v, "{name}: not stable through Reply");
        assert_eq!(reply.ok, v["ok"] == true, "{name}");
    }
}

#[test]
fn refusals_carry_kind_and_message() {
    let r = |n: &str| Reply::parse_line(&serde_json::to_string(&load(n)).unwrap()).unwrap().into_result().unwrap_err();
    let e = r("chain.append.refused.response");
    assert_eq!(e.kind.as_deref(), Some("reserved_source"));
    assert!(e.message.starts_with("chain.append:"));
    let e = r("governance.check.invalid_params.response");
    assert_eq!(e.kind.as_deref(), Some("invalid_params"));
    let e = r("unknown_method.response");
    assert!(e.is_unknown_method());
    assert_eq!(e.kind, None);
    let e = r("chain.get.not_found.response");
    assert!(e.message.contains("no event at sequence"));
}

// chain.get_range and agent.directory have no fixture in the shared set yet (the README of the
// fixture folder says to add them there and in the twin); these samples are built from the
// daemon's shapes (`clawft-kernel/src/chain_coverage.rs`, `agent_directory_rpc.rs`).

#[test]
fn get_range_params_and_result() {
    let p: GetRangeParams = serde_json::from_value(json!({"from": 1, "to": 2, "signatures": false})).unwrap();
    assert_eq!((p.from, p.to, p.limit, p.signatures), (1, 2, None, false));
    let line = RequestLine::local("chain.get_range", &p).to_line().unwrap();
    assert!(line.contains("\"from\":1") && !line.contains("limit"));
    assert!(serde_json::from_value::<GetRangeParams>(json!({"from": 1, "to": 2, "nope": 1})).is_err());

    let ev = result("chain.get.response");
    let mut event = ev.clone();
    event.as_object_mut().unwrap().remove("coverage");
    event["coverage"] = json!({"status": "unsigned_pending_checkpoint", "reason": "unsigned: pending checkpoint"});
    let r: RangeDetail = roundtrip(
        &json!({"from": 1, "to": 1, "count": 1, "events": [event]}),
        "chain.get_range",
    );
    assert_eq!(r.events[0].event.sequence, 1);
}

#[test]
fn directory_not_modified_and_full() {
    let p: DirectoryParams = serde_json::from_value(json!({"since_etag": "abc", "mesh": true})).unwrap();
    assert_eq!(p.since_etag.as_deref(), Some("abc"));
    let nm: DirectoryResult = serde_json::from_value(json!({"etag": "abc", "not_modified": true})).unwrap();
    assert!(nm.not_modified && nm.directory.is_none());
    let full: DirectoryResult = serde_json::from_value(json!({"etag": "def", "directory": {"agents": []}})).unwrap();
    assert!(!full.not_modified && full.directory.is_some());
}

#[test]
fn newer_daemon_fields_do_not_break_results() {
    let mut v = result("chain.append.response");
    v["added_later"] = json!(true);
    let a: AppendResult = serde_json::from_value(v).unwrap();
    assert_eq!(a.sequence, 1);
}
