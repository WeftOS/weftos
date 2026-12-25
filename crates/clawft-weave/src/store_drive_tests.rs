use std::path::Path;
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};
use weftos_store::audit::MemSink;
use weftos_store::service::{Config, OpenGate, Parties};
use weftos_store::{FsBackend, StoreName, StoreService};

use super::*;

const PROJ: &str = "01JBXK2M3N4P5Q6R7S8T9V0W1X";

#[derive(Default)]
struct Chain(Mutex<Vec<(String, Value)>>);
impl weftos_store::service::ChainSink for Chain {
    fn record(&self, k: &str, v: Value) {
        self.0.lock().unwrap().push((k.to_owned(), v));
    }
}

struct Rig {
    _d: tempfile::TempDir,
    svc: StoreService,
    sink: Arc<MemSink>,
    chain: Arc<Chain>,
    name: String,
    bucket: String,
}

fn rig() -> Rig {
    let d = tempfile::tempdir().unwrap();
    let be = Arc::new(FsBackend::open(d.path()).unwrap());
    let sink = Arc::new(MemSink::default());
    let chain = Arc::new(Chain::default());
    let svc = StoreService::open(Config { node_id: "pg-1".into(), state_path: None, clock: || 5 }, be.clone(), be, Arc::new(OpenGate), sink.clone(), chain.clone()).unwrap();
    let n = StoreName::project("local", PROJ).unwrap();
    svc.ensure_store(&n, "cli", Parties::defaults_for(&n)).unwrap();
    Rig { _d: d, svc, sink, chain, name: n.to_string(), bucket: n.bucket() }
}

impl Rig {
    fn seed(&self, key: &str, data: &str) {
        self.svc.operator_objects().put(&self.bucket, key, data.as_bytes(), false).unwrap();
    }
    fn text(&self, key: &str) -> Option<String> {
        self.svc.operator_objects().get(&self.bucket, key).ok().map(|d| String::from_utf8(d).unwrap())
    }
    fn call(&self, verb: &str, mut p: Value) -> Result<Value, String> {
        p["agent"] = json!("bob");
        p["host"] = json!("m2");
        run_with(&self.svc, &format!("store.drive.{verb}"), p, &Guard::none())
    }
    fn kinds(&self) -> Vec<String> {
        self.chain.0.lock().unwrap().iter().map(|(k, _)| k.clone()).filter(|k| k.starts_with("store.drive.")).collect()
    }
}

fn path(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

#[test]
fn the_verbs_carry_a_tree_down_edit_it_back_up_and_report_the_conditional_write() {
    let r = rig();
    r.seed("proj/a.txt", "alpha");
    r.seed("proj/dir/b.txt", "beta");
    let t = tempfile::tempdir().unwrap();
    let root = path(&t.path().join("tree"));

    let m = r.call("materialise", json!({"name": r.name, "prefix": "proj", "dest": root})).unwrap();
    assert_eq!(m["created"].as_array().unwrap().len(), 2);
    assert_eq!(std::fs::read_to_string(t.path().join("tree/a.txt")).unwrap(), "alpha");

    std::fs::write(t.path().join("tree/a.txt"), "alpha v2").unwrap();
    std::fs::write(t.path().join("tree/new.txt"), "new").unwrap();
    // watch is one scan per call and changes nothing
    let w = r.call("watch", json!({"root": root})).unwrap();
    let mut seen: Vec<String> = w["changes"].as_array().unwrap().iter().map(|c| c["path"].as_str().unwrap().to_owned()).collect();
    seen.sort();
    assert_eq!(seen, ["a.txt", "new.txt"]);
    assert_eq!(r.call("watch", json!({"root": root})).unwrap(), w, "a second scan sees the same thing");
    assert_eq!(r.text("proj/a.txt").as_deref(), Some("alpha"));

    let u = r.call("sync-up", json!({"name": r.name, "root": root})).unwrap();
    assert_eq!(u["put"].as_array().unwrap().len(), 2);
    // The daemon's wrapper forwards the conditional write: the modify went out as one.
    assert_eq!((u["conditional"].as_u64(), u["head_then_write"].as_u64()), (Some(1), Some(0)), "{u}");
    assert_eq!((r.text("proj/a.txt").as_deref(), r.text("proj/new.txt").as_deref()), (Some("alpha v2"), Some("new")));
    assert!(r.call("watch", json!({"root": root})).unwrap()["changes"].as_array().unwrap().is_empty());

    // A remote change comes down.
    r.seed("proj/dir/b.txt", "beta v2");
    let d = r.call("sync-down", json!({"root": root})).unwrap();
    assert_eq!(d["updated"], json!(["dir/b.txt"]));
    assert_eq!(std::fs::read_to_string(t.path().join("tree/dir/b.txt")).unwrap(), "beta v2");
}

#[test]
fn an_executable_keeps_its_execute_bit_through_the_verbs_and_the_daemon_wrapper() {
    use std::os::unix::fs::PermissionsExt;
    let r = rig();
    r.seed("proj/old.sh", "#!/bin/sh\n");
    let t = tempfile::tempdir().unwrap();
    let (a, b) = (t.path().join("a"), t.path().join("b"));
    let m = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    r.call("materialise", json!({"name": r.name, "prefix": "proj", "dest": path(&a)})).unwrap();
    assert_eq!(m(&a.join("old.sh")) & 0o111, 0, "an object stored before the attribute is not executable");
    std::fs::write(a.join("run.sh"), "#!/bin/sh\necho hi\n").unwrap();
    std::fs::set_permissions(a.join("run.sh"), std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::set_permissions(a.join("old.sh"), std::fs::Permissions::from_mode(0o755)).unwrap();
    let u = r.call("sync-up", json!({"name": r.name, "root": path(&a)})).unwrap();
    assert_eq!(u["put"].as_array().unwrap().len(), 2, "{u}");
    let ops = r.svc.operator_objects();
    assert!(ops.attrs(&r.bucket, "proj/run.sh").unwrap().executable, "the wrapper forwards the attribute on a create");
    assert!(ops.attrs(&r.bucket, "proj/old.sh").unwrap().executable, "and on a modify with the same bytes");
    assert_eq!(u["conditional"], 1, "the chmod went out as a conditional write: {u}");
    r.call("materialise", json!({"name": r.name, "prefix": "proj", "dest": path(&b)})).unwrap();
    assert_eq!((m(&b.join("run.sh")), m(&b.join("old.sh"))), (0o755, 0o755));
}

#[test]
fn a_conflict_is_resolved_with_the_resolve_verb() {
    let r = rig();
    r.seed("proj/a.txt", "alpha");
    let t = tempfile::tempdir().unwrap();
    let root = path(&t.path().join("tree"));
    r.call("materialise", json!({"name": r.name, "prefix": "proj", "dest": root})).unwrap();
    std::fs::write(t.path().join("tree/a.txt"), "mine").unwrap();
    r.seed("proj/a.txt", "theirs");
    let u = r.call("sync-up", json!({"name": r.name, "root": root})).unwrap();
    assert_eq!(u["conflicts"], json!(["a.txt"]));
    assert_eq!(r.text("proj/a.txt").as_deref(), Some("theirs"), "the remote is left alone");
    assert_eq!(r.call("watch", json!({"root": root})).unwrap()["open_conflicts"], 1);

    assert!(r.call("resolve", json!({"name": r.name, "root": root, "path": "a.txt", "keep": "sideways"})).is_err());
    r.call("resolve", json!({"name": r.name, "root": root, "path": "a.txt", "keep": "local"})).unwrap();
    let u = r.call("sync-up", json!({"name": r.name, "root": root})).unwrap();
    assert_eq!(u["put"], json!(["a.txt"]));
    assert_eq!(r.text("proj/a.txt").as_deref(), Some("mine"));
}

#[test]
fn a_relative_dest_or_root_is_refused_by_the_path_guard() {
    let r = rig();
    for (verb, key) in [("materialise", "dest"), ("sync-down", "root"), ("sync-up", "root"), ("watch", "root"), ("resolve", "root")] {
        let e = r.call(verb, json!({"name": r.name, key: "relative/tree", "path": "x", "keep": "local"})).unwrap_err();
        assert!(e.contains("must be an absolute path"), "{verb}: {e}");
    }
    // and the daemon's own state is off limits, as for the S2 verbs
    let t = tempfile::tempdir().unwrap();
    let state = t.path().join("state");
    std::fs::create_dir_all(&state).unwrap();
    let g = Guard::new([state.clone()]);
    let e = run_with(&r.svc, "store.drive.materialise", json!({"name": r.name, "dest": path(&state.join("x"))}), &g).unwrap_err();
    assert!(e.contains("daemon's own state"), "{e}");
    assert!(!state.join("x").exists());
}

#[test]
fn a_read_only_call_refuses_sync_up_and_touches_nothing() {
    let r = rig();
    r.seed("proj/a.txt", "alpha");
    let t = tempfile::tempdir().unwrap();
    let root = path(&t.path().join("tree"));
    r.call("materialise", json!({"name": r.name, "prefix": "proj", "dest": root, "read_only": true})).unwrap();
    std::fs::write(t.path().join("tree/a.txt"), "edited").unwrap();
    let e = r.call("sync-up", json!({"name": r.name, "root": root, "read_only": true})).unwrap_err();
    assert!(e.contains("read-only"), "{e}");
    assert_eq!(r.text("proj/a.txt").as_deref(), Some("alpha"));
    // reads still work read-only
    r.call("sync-down", json!({"root": root, "read_only": true})).unwrap();
}

#[test]
fn only_the_ignore_file_holds_a_file_back_and_the_report_says_so() {
    let r = rig();
    r.seed("proj/a.txt", "alpha");
    let t = tempfile::tempdir().unwrap();
    let root = path(&t.path().join("tree"));
    r.call("materialise", json!({"name": r.name, "prefix": "proj", "dest": root})).unwrap();
    std::fs::write(t.path().join("tree/.env"), "TOKEN=1").unwrap();
    std::fs::write(t.path().join("tree/local.env"), "TOKEN=2").unwrap();
    std::fs::write(t.path().join("tree/.weftignore"), "local.env\n").unwrap();
    let u = r.call("sync-up", json!({"name": r.name, "root": root})).unwrap();
    assert_eq!(u["put"], json!([".env", ".weftignore"]), "{u}");
    assert_eq!((u["skipped"][0]["path"].as_str(), u["skipped"][0]["why"].as_str()), (Some("local.env"), Some("ignored")), "{u}");
    assert_eq!(u["unsynced"], 0, "{u}");
    assert!(r.text("proj/local.env").is_none());
}

#[test]
fn a_drive_bound_to_another_store_is_refused() {
    let r = rig();
    let t = tempfile::tempdir().unwrap();
    let root = path(&t.path().join("tree"));
    r.call("materialise", json!({"name": r.name, "prefix": "proj", "dest": root})).unwrap();
    let other = StoreName::project("local", "01JBXK2M3N4P5Q6R7S8T9V0W2Y").unwrap().to_string();
    let e = r.call("sync-up", json!({"name": other, "root": root})).unwrap_err();
    assert!(e.contains("is bound to bucket"), "{e}");
    assert!(r.call("sync-up", json!({"root": root})).unwrap_err().contains("missing --name"));
}

#[test]
fn materialise_sync_up_and_resolve_are_in_the_activity_log_and_on_the_chain_and_reads_are_not() {
    let r = rig();
    r.seed("proj/a.txt", "alpha");
    let t = tempfile::tempdir().unwrap();
    let root = path(&t.path().join("tree"));
    r.call("materialise", json!({"name": r.name, "prefix": "proj", "dest": root})).unwrap();
    std::fs::write(t.path().join("tree/a.txt"), "mine").unwrap();
    r.seed("proj/a.txt", "theirs");
    r.call("sync-up", json!({"name": r.name, "root": root})).unwrap();
    r.call("resolve", json!({"name": r.name, "root": root, "path": "a.txt", "keep": "remote"})).unwrap();
    // a refused call is recorded too
    let e = r.call("sync-up", json!({"name": r.name, "root": root, "read_only": true})).unwrap_err();
    // reads record nothing
    r.call("sync-down", json!({"root": root})).unwrap();
    r.call("watch", json!({"root": root})).unwrap();

    assert_eq!(r.kinds(), ["materialise", "sync-up", "resolve", "sync-up"].map(|v| format!("store.drive.{v}")));
    let ev: Vec<(String, String, String)> = r.sink.events().into_iter().filter(|e| e.op.starts_with("Drive")).map(|e| (e.op, e.principal, e.outcome.text())).collect();
    assert_eq!(ev.len(), 4, "{ev:?}");
    assert!(ev.iter().any(|(op, who, out)| op == "DriveMaterialise" && who == "bob@m2" && out == "ok"));
    assert!(ev.iter().any(|(op, _, out)| op == "DriveSyncUp" && *out == format!("error:{e}")));
    assert!(ev.iter().any(|(op, _, _)| op == "DriveResolve"));
    // the chain payload carries counts, not file lists
    let ch = r.chain.0.lock().unwrap();
    let up = ch.iter().find(|(k, _)| k == "store.drive.sync-up").unwrap();
    assert!(up.1["result"]["conflicts"].is_number(), "{}", up.1);
}

#[test]
fn unknown_params_and_verbs_are_rejected() {
    let r = rig();
    assert!(r.call("materialise", json!({"name": r.name, "dest": "/x", "bogus": 1})).unwrap_err().contains("invalid params"));
    assert!(r.call("teleport", json!({})).unwrap_err().contains("unknown drive verb"));
    assert!(r.call("sync-down", json!({"root": "/a", "dest": "/b"})).unwrap_err().contains("differ"));
}

#[test]
fn drive_refusals_carry_stable_codes_and_unchanged_messages() {
    let r = rig();
    r.seed("proj/a.txt", "alpha");
    let g = Guard::none();
    let t = tempfile::tempdir().unwrap();
    let root = path(&t.path().join("tree"));
    r.call("materialise", json!({"name": r.name, "prefix": "proj", "dest": root})).unwrap();
    let run = |verb: &str, p: Value| run_kinded(&r.svc, &format!("store.drive.{verb}"), p, &g).unwrap_err();
    let other = StoreName::project("local", "01JBXK2M3N4P5Q6R7S8T9V0W2Y").unwrap().to_string();

    let e = run("sync-up", json!({"name": other, "root": root}));
    assert_eq!((e.code, e.msg.contains("is bound to bucket")), (Some(ErrorCode::WrongStore), true), "{}", e.msg);
    assert_eq!(run("sync-up", json!({"root": root})).code, Some(ErrorCode::MissingFlag));
    assert_eq!(run("sync-down", json!({})).code, Some(ErrorCode::MissingFlag), "missing --root");
    assert_eq!(run("sync-down", json!({"root": "relative/tree"})).code, Some(ErrorCode::PathRefused));
    assert_eq!(run("materialise", json!({"name": r.name, "dest": "relative/tree"})).code, Some(ErrorCode::PathRefused));
    assert_eq!(run("sync-down", json!({"root": "/a", "dest": "/b"})).code, Some(ErrorCode::InvalidParams));
    assert_eq!(run("materialise", json!({"name": r.name, "dest": "/x", "bogus": 1})).code, Some(ErrorCode::InvalidParams));
    assert_eq!(run("teleport", json!({})).code, Some(ErrorCode::InvalidParams));
    assert_eq!(run("resolve", json!({"name": r.name, "root": root, "path": "a", "keep": "both"})).code, Some(ErrorCode::InvalidParams));
    let nothing = path(&t.path().join("no-such-drive"));
    std::fs::create_dir_all(&nothing).unwrap();
    assert_eq!(run("watch", json!({"root": nothing})).code, Some(ErrorCode::Drive), "a directory that is not a drive");

    // a read-only drive refuses sync-up with `read_only`
    let ro = path(&t.path().join("ro"));
    r.call("materialise", json!({"name": r.name, "prefix": "proj", "dest": ro, "read_only": true})).unwrap();
    let e = run("sync-up", json!({"name": r.name, "root": ro, "read_only": true}));
    assert_eq!(e.code, Some(ErrorCode::ReadOnly), "{}", e.msg);
    assert!(e.msg.contains("read-only"), "message text is unchanged: {}", e.msg);

    // the response carries the structured payload
    let resp = run("sync-down", json!({"root": "relative/tree"})).into_response();
    assert_eq!(resp.error_kind.as_deref(), Some("path_refused"));
    assert_eq!(resp.data.as_ref().map(|d| d["code"].clone()), Some(json!("path_refused")));
    assert_eq!(resp.data.as_ref().map(|d| d["message"].clone()), resp.error.map(|m| json!(m)));
}

#[test]
fn sparse_hydrate_evict_and_the_pool_work_through_the_verbs() {
    let r = rig();
    r.seed("proj/in/a.txt", "alpha");
    r.seed("proj/out/b.txt", "beta!!");
    let t = tempfile::tempdir().unwrap();
    let pools = t.path().join("pools");
    let call = |verb: &str, mut p: Value| {
        p["agent"] = json!("bob");
        p["host"] = json!("m2");
        run_pooled(&r.svc, &format!("store.drive.{verb}"), p, &Guard::none(), Some(&pools)).map_err(|f| f.msg)
    };
    let root = path(&t.path().join("tree"));

    let e = call("sparse", json!({"name": r.name, "prefix": "proj", "dest": root})).unwrap_err();
    assert_eq!(e, "missing --select");
    let s = call("sparse", json!({"name": r.name, "prefix": "proj", "dest": root, "select": "in/**", "shared_cas": true})).unwrap();
    assert_eq!((s["hydrated"].clone(), s["virtualised"].clone()), (json!(["in/a.txt"]), json!(["out/b.txt"])), "{s}");
    assert!(pools.join(&r.bucket).is_dir(), "the daemon names the pool");

    let h = call("hydrate", json!({"root": root, "path": "out/b.txt", "pin": true})).unwrap();
    assert_eq!(h["hydrated"], json!(["out/b.txt"]), "{h}");
    let ev = call("evict", json!({"root": root, "path": "in/a.txt,out/b.txt"})).unwrap();
    assert_eq!((ev["evicted"].clone(), ev["refused"].as_array().unwrap().len()), (json!(["in/a.txt"]), 1), "{ev}");
    assert_eq!(ev["bytes_still_cached"], 5, "the pool keeps the blob");
    assert!(call("evict", json!({"root": root})).is_err());

    // A second tree on the pool asks for nothing the first already fetched.
    let two = path(&t.path().join("two"));
    let m = call("materialise", json!({"name": r.name, "prefix": "proj", "dest": two, "shared_cas": true})).unwrap();
    assert_eq!(m["created"].as_array().unwrap().len(), 2);
    let gc = call("pool-gc", json!({"name": r.name, "budget_bytes": 0})).unwrap();
    assert_eq!(gc["blobs_kept"], 2, "young blobs stay: {gc}");

    // Without a pool directory the request is refused, not placed somewhere of the caller's choosing.
    let e = r.call("materialise", json!({"name": r.name, "dest": path(&t.path().join("three")), "shared_cas": true})).unwrap_err();
    assert!(e.contains("shared pool"), "{e}");
    assert_eq!(r.kinds().iter().filter(|k| *k == "store.drive.sparse").count(), 2, "the refused call is recorded too");
}

#[test]
fn a_named_path_holding_a_comma_goes_up_and_a_sync_down_applies_it() {
    let r = rig();
    r.seed("proj/a.txt", "alpha");
    r.seed("proj/b,c.txt", "beta");
    let t = tempfile::tempdir().unwrap();
    let (one, two) = (path(&t.path().join("one")), path(&t.path().join("two")));
    for dest in [&one, &two] {
        r.call("materialise", json!({"name": r.name, "prefix": "proj", "dest": dest})).unwrap();
    }
    std::fs::write(t.path().join("one/a.txt"), "alpha v2").unwrap();
    std::fs::write(t.path().join("one/b,c.txt"), "beta v2").unwrap();
    // A name holding a comma is still one path.
    let u = r.call("sync-up", json!({"name": r.name, "root": one, "path": "b,c.txt"})).unwrap();
    assert_eq!(u["put"], json!(["b,c.txt"]), "{u}");

    let d = r.call("sync-down", json!({"root": two})).unwrap();
    assert_eq!(d["updated"], json!(["b,c.txt"]), "{d}");
}
