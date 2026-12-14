//! The bot host in the daemon: the file is the switch, the daemon (not the caller) names the
//! principal and the session, the gate decides before the host sees anything, the chain
//! records the call without its body, and a dead or slow host never takes the daemon down.

use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use clawft_kernel::chain::ChainManager;
use clawft_kernel::gate::{GateBackend, GateDecision};
use serde_json::{Value, json};

use crate::mesh_bot_backend::{Backend, BackendError, ThreadBackend, clear_stale_lock, derive_keys, start_host};
use crate::mesh_bot_host::{BotHost, CallError, Caller, FILE, Policy, load_policy};
use crate::mesh_bot_rpc::respond;

const OWNER: &str = "node-test-owner";
const TOKEN: &str = "tok-0123456789abcdef";
const SEED: [u8; 32] = [7; 32];

const OPERATOR: Caller = Caller { admin: true, project_scoped: false };
const DELEGATE: Caller = Caller { admin: false, project_scoped: false };

// ---- doubles -------------------------------------------------------------------------

/// A backend that records every line and answers with a fixed reply; it can hold a call.
struct FakeBackend {
    lines: Mutex<Vec<String>>,
    calls: AtomicUsize,
    reply: String,
    hold: Mutex<bool>,
    released: Condvar,
}

impl FakeBackend {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            lines: Mutex::new(Vec::new()),
            calls: AtomicUsize::new(0),
            reply: json!({"ok": {"fake": true}}).to_string(),
            hold: Mutex::new(false),
            released: Condvar::new(),
        })
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }

    fn last_line(&self) -> Value {
        let lines = self.lines.lock().unwrap();
        serde_json::from_str(lines.last().expect("the host saw a line")).unwrap()
    }

    fn hold_calls(&self) {
        *self.hold.lock().unwrap() = true;
    }

    fn release(&self) {
        *self.hold.lock().unwrap() = false;
        self.released.notify_all();
    }
}

impl Backend for FakeBackend {
    fn call(&self, line: String, _wait: Duration) -> Result<String, BackendError> {
        self.lines.lock().unwrap().push(line);
        self.calls.fetch_add(1, Ordering::SeqCst);
        let mut held = self.hold.lock().unwrap();
        while *held {
            held = self.released.wait(held).unwrap();
        }
        Ok(self.reply.clone())
    }

    fn is_down(&self) -> bool {
        false
    }

    fn stop(&self, _bound: Duration) -> bool {
        true
    }
}

/// A gate that answers one way and remembers what it was asked.
struct StubGate {
    verdict: fn() -> GateDecision,
    asked: Mutex<Vec<(String, String, Value)>>,
}

impl StubGate {
    fn new(verdict: fn() -> GateDecision) -> Arc<Self> {
        Arc::new(Self { verdict, asked: Mutex::new(Vec::new()) })
    }
}

impl GateBackend for StubGate {
    fn check(&self, agent_id: &str, action: &str, context: &Value) -> GateDecision {
        self.asked
            .lock()
            .unwrap()
            .push((agent_id.to_owned(), action.to_owned(), context.clone()));
        (self.verdict)()
    }
}

fn permit() -> GateDecision {
    GateDecision::Permit { token: None }
}

fn defer() -> GateDecision {
    GateDecision::Defer { reason: "needs a person".to_owned() }
}

fn deny() -> GateDecision {
    GateDecision::Deny { reason: "not today".to_owned(), receipt: None }
}

fn chain() -> Arc<ChainManager> {
    Arc::new(ChainManager::new(0, 1000))
}

fn host_over(
    backend: &Arc<FakeBackend>,
    gate: Option<Arc<dyn GateBackend>>,
    chain: &Arc<ChainManager>,
) -> BotHost {
    BotHost::new(backend.clone(), OWNER.to_owned(), TOKEN.to_owned(), gate, Some(chain.clone()))
}

fn permitting_host(backend: &Arc<FakeBackend>, chain: &Arc<ChainManager>) -> BotHost {
    let gate: Arc<dyn GateBackend> = StubGate::new(permit);
    host_over(backend, Some(gate), chain)
}

fn params(method: &str, args: Value) -> Value {
    json!({"body": {
        "method": method,
        "request_id": "req-1",
        "acting_bot": "cos",
        "nonce": "nonce-1",
        "args": args,
    }})
}

fn write_policy(dir: &Path, text: &str, mode: u32) {
    let path = dir.join(FILE);
    std::fs::write(&path, text).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
}

fn good_policy(data: &Path) -> String {
    json!({"data_dir": data, "cos": "cos", "bots": ["cos"]}).to_string()
}

fn chain_calls(chain: &ChainManager) -> Vec<Value> {
    chain
        .tail(0)
        .into_iter()
        .filter(|e| e.kind == "mesh_bot.call")
        .filter_map(|e| e.payload)
        .collect()
}

/// A real host over a throwaway data directory, with the script model.
fn real_host(root: &Path, gate: Option<Arc<dyn GateBackend>>, chain: &Arc<ChainManager>) -> BotHost {
    let policy = Policy {
        data_dir: root.join("bots"),
        cos: "cos".to_owned(),
        bots: vec!["cos".to_owned()],
    };
    let (backend, token) = start_host(&policy, OWNER, "node-test", &SEED).expect("the host starts");
    BotHost::new(Arc::new(backend), OWNER.to_owned(), token, gate, Some(chain.clone()))
}

// ---- the switch ----------------------------------------------------------------------

#[tokio::test]
async fn no_file_means_no_host_and_no_route() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(load_policy(dir.path()), Ok(None));
    let started = crate::mesh_bot_host::start_at_boot(dir.path(), &SEED, "node-test", &chain(), None).await;
    assert_eq!(started, Ok(false), "no file: nothing starts");
    assert!(crate::mesh_bot_host::global().is_none());
    assert!(!dir.path().join("bots").exists(), "nothing was created either");

    let answer = respond(None, &OPERATOR, params("mesh.bot.status", json!({}))).await;
    assert!(!answer.ok);
    assert_eq!(answer.error_kind.as_deref(), Some("mesh_bot_disabled"));
}

#[tokio::test]
async fn bad_file_is_refused_and_node_keeps_running() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("bots");
    let good = good_policy(&data);

    write_policy(dir.path(), &good, 0o666);
    let err = load_policy(dir.path()).expect_err("a writable file is refused");
    assert!(err.contains("writable"), "{err}");

    let with_model = json!({"data_dir": data, "cos": "cos", "bots": ["cos"], "model": {"kind": "gateway"}});
    write_policy(dir.path(), &with_model.to_string(), 0o600);
    assert!(load_policy(dir.path()).is_err(), "the model is not the file's to choose");

    let relative = json!({"data_dir": "bots", "cos": "cos", "bots": ["cos"]});
    write_policy(dir.path(), &relative.to_string(), 0o600);
    assert!(load_policy(dir.path()).is_err(), "a relative data_dir is refused");

    let stray_cos = json!({"data_dir": data, "cos": "ghost", "bots": ["cos"]});
    write_policy(dir.path(), &stray_cos.to_string(), 0o600);
    assert!(load_policy(dir.path()).is_err(), "the CoS must be one of the bots");

    // Boot reports the refusal and returns: the daemon carries on without the feature.
    let started = crate::mesh_bot_host::start_at_boot(dir.path(), &SEED, "node-test", &chain(), None).await;
    assert!(started.is_err());
    assert!(crate::mesh_bot_host::global().is_none());

    write_policy(dir.path(), &good, 0o600);
    assert!(load_policy(dir.path()).unwrap().is_some());
}

// ---- who the daemon says is calling --------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn principal_comes_from_the_caller_not_the_envelope() {
    let backend = FakeBackend::new();
    let host = permitting_host(&backend, &chain());

    let mut p = params("mesh.bot.status", json!({}));
    p["body"]["principal"] = json!("mallory");
    host.call(&DELEGATE, p).await.expect("the call is served");
    assert_eq!(backend.last_line()["body"]["principal"], OWNER, "overwritten, not trusted");

    // Absent: the daemon supplies it.
    host.call(&DELEGATE, params("mesh.bot.status", json!({}))).await.unwrap();
    assert_eq!(backend.last_line()["body"]["principal"], OWNER);
    assert_eq!(backend.last_line()["token"], TOKEN, "the daemon adds the host token");

    // A project-scoped caller is not the host's owner: refused, host untouched.
    let before = backend.calls();
    let project = Caller { admin: true, project_scoped: true };
    let err = host.call(&project, params("mesh.bot.status", json!({}))).await.unwrap_err();
    assert_eq!(err.kind, "mesh_bot_project_unsupported");
    assert_eq!(backend.calls(), before);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn session_is_set_by_the_daemon() {
    let backend = FakeBackend::new();
    let host = permitting_host(&backend, &chain());

    host.call(&DELEGATE, params("mesh.bot.status", json!({}))).await.unwrap();
    assert_eq!(backend.last_line()["session"], "delegated");
    host.call(&OPERATOR, params("mesh.bot.status", json!({}))).await.unwrap();
    assert_eq!(backend.last_line()["session"], "owner_client");

    // The caller cannot name its own session, token or principal beside the body.
    let before = backend.calls();
    for key in ["session", "token", "principal"] {
        let mut p = params("mesh.bot.status", json!({}));
        p[key] = json!("owner_client");
        let err = host.call(&DELEGATE, p).await.unwrap_err();
        assert_eq!(err.kind, "mesh_bot_invalid", "{key}");
    }
    assert_eq!(backend.calls(), before);

    // Admin commands need the admin capability, before the host is asked.
    let err = host
        .call(&DELEGATE, params("mesh.bot.agent.create", json!({})))
        .await
        .unwrap_err();
    assert_eq!(err.kind, "mesh_bot_admin_required");
    assert_eq!(backend.calls(), before);

    // A pushed subscribe is not served in this build.
    let err = host
        .call(&OPERATOR, params("mesh.bot.subscribe", json!({"push": true})))
        .await
        .unwrap_err();
    assert_eq!(err.kind, "mesh_bot_push_unsupported");

    // And an unknown method never reaches the host.
    let err = host.call(&OPERATOR, params("mesh.bot.nope", json!({}))).await.unwrap_err();
    assert_eq!(err.kind, "mesh_bot_unknown_method");
    assert_eq!(backend.calls(), before);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn delegated_caller_cannot_resolve_an_approval_on_the_real_host() {
    let dir = tempfile::tempdir().unwrap();
    let gate: Arc<dyn GateBackend> = StubGate::new(permit);
    let host = real_host(dir.path(), Some(gate), &chain());
    let args = json!({});

    let delegated = host
        .call(&DELEGATE, params("mesh.bot.approval.resolve", args.clone()))
        .await
        .unwrap_err();
    assert_eq!(delegated.kind, "bot_not_permitted");
    assert_eq!(delegated.message, "not_owner_session");

    // The owner's client session gets past that check (and fails on the empty arguments).
    let owner = host
        .call(&OPERATOR, params("mesh.bot.approval.resolve", args))
        .await
        .unwrap_err();
    assert_ne!(owner.message, "not_owner_session", "{owner:?}");
    assert!(host.stop(Duration::from_secs(5)));
}

// ---- the gate and the quota ----------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn gate_deny_defer_noengine_quota_all_refuse_before_the_host() {
    let backend = FakeBackend::new();
    let chain = chain();
    let status = || params("mesh.bot.status", json!({}));

    let denied = host_over(&backend, Some(StubGate::new(deny)), &chain);
    assert_eq!(denied.call(&OPERATOR, status()).await.unwrap_err().kind, "mesh_bot_gate_denied");
    let deferred = host_over(&backend, Some(StubGate::new(defer)), &chain);
    assert_eq!(deferred.call(&OPERATOR, status()).await.unwrap_err().kind, "mesh_bot_gate_deferred");
    let no_engine = host_over(&backend, None, &chain);
    assert_eq!(no_engine.call(&OPERATOR, status()).await.unwrap_err().kind, "mesh_bot_gate_unavailable");
    assert_eq!(backend.calls(), 0, "no refusal reached the host");

    // The quota: one call in flight, the next is refused, and it never reaches the host.
    let gate: Arc<dyn GateBackend> = StubGate::new(permit);
    let host = Arc::new(host_over(&backend, Some(gate.clone()), &chain).with_max_inflight(1));
    backend.hold_calls();
    let first = {
        let host = host.clone();
        tokio::spawn(async move { host.call(&OPERATOR, params("mesh.bot.status", json!({}))).await })
    };
    let deadline = Instant::now() + Duration::from_secs(5);
    while backend.calls() < 1 {
        assert!(Instant::now() < deadline, "the first call never reached the host");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let err = host.call(&OPERATOR, status()).await.unwrap_err();
    assert_eq!(err.kind, "mesh_bot_busy");
    assert_eq!(backend.calls(), 1, "the refused call did not reach the host");
    backend.release();
    first.await.unwrap().expect("the held call completes");

    // What the gate was asked: the action is the method, the context names the source.
    let stub = StubGate::new(permit);
    let asked: Arc<dyn GateBackend> = stub.clone();
    let host = host_over(&backend, Some(asked), &chain);
    host.call(&OPERATOR, params("mesh.bot.status", json!({}))).await.unwrap();
    let seen = stub.asked.lock().unwrap();
    assert_eq!(seen[0].1, "mesh.bot.status");
    assert_eq!(seen[0].2["source"], "tapestry-bot");
    assert_eq!(seen[0].2["bot"], "cos");
}

// ---- the real host -------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn send_then_tail_round_trip() {
    let dir = tempfile::tempdir().unwrap();
    let gate: Arc<dyn GateBackend> = StubGate::new(permit);
    let host = real_host(dir.path(), Some(gate), &chain());

    let caps = host.call(&OPERATOR, params("mesh.bot.probe.capabilities", json!({}))).await.unwrap();
    let epoch = caps["ledger_epoch"].as_u64().expect("the probe names the ledger epoch");
    assert!(caps["methods"].as_array().is_some_and(|m| !m.is_empty()));

    let sent = host
        .call(&OPERATOR, params("mesh.bot.send", json!({"text": "hello there", "ledger_epoch": epoch})))
        .await
        .expect("the CoS accepts the send");
    assert_eq!(sent["outcome"]["status"], "accepted", "{sent}");
    assert!(sent["outcome"]["acceptance_id"].is_string());

    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let tail = host
            .call(&OPERATOR, params("mesh.bot.transcript.tail", json!({"read": {"read": "tail", "limit": 20}})))
            .await
            .expect("the tail is served");
        if tail.to_string().contains("ack: hello there") {
            break;
        }
        assert!(Instant::now() < deadline, "the scripted reply never reached the transcript: {tail}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(host.stop(Duration::from_secs(5)), "the host stops inside the bound");
}

// ---- the chain -----------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn chain_event_has_method_and_outcome_but_never_body_or_token() {
    let backend = FakeBackend::new();
    let chain = chain();
    let host = permitting_host(&backend, &chain);

    let body = params("mesh.bot.send", json!({"text": "SECRET-BODY-TEXT", "ledger_epoch": 1}));
    host.call(&OPERATOR, body).await.unwrap();
    let refused = host.call(&DELEGATE, params("mesh.bot.agent.create", json!({"text": "SECRET-BODY-TEXT"}))).await;
    assert!(refused.is_err());

    let events = chain_calls(&chain);
    assert_eq!(events.len(), 2, "one event per call, served or refused: {events:?}");
    assert_eq!(events[0]["method"], "mesh.bot.send");
    assert_eq!(events[0]["outcome"], "ok");
    assert_eq!(events[0]["principal"], OWNER);
    assert_eq!(events[1]["method"], "mesh.bot.agent.create");
    assert_eq!(events[1]["outcome"], "refused_mesh_bot_admin_required");

    let all = serde_json::to_string(&chain.tail(0)).unwrap();
    assert!(!all.contains("SECRET-BODY-TEXT"), "the body is not on the chain");
    assert!(!all.contains(TOKEN), "the token is not on the chain");
}

// ---- the thread ----------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn host_thread_panic_marks_feature_down() {
    let backend = ThreadBackend::spawn_with(|_rx| panic!("the host crashed")).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !backend.is_down() {
        assert!(Instant::now() < deadline, "a dead host thread is reported down");
        std::thread::sleep(Duration::from_millis(10));
    }
    let host = BotHost::new(
        Arc::new(backend),
        OWNER.to_owned(),
        TOKEN.to_owned(),
        Some(StubGate::new(permit)),
        None,
    );
    assert!(host.is_down());
    let err: CallError = host.call(&OPERATOR, params("mesh.bot.status", json!({}))).await.unwrap_err();
    assert_eq!(err.kind, "mesh_bot_down");

    let answer = respond(Some(&host), &OPERATOR, params("mesh.bot.status", json!({}))).await;
    assert!(!answer.ok);
    assert_eq!(answer.error_kind.as_deref(), Some("mesh_bot_down"));
}

#[test]
fn shutdown_joins_the_host_within_the_bound() {
    // A host that ends when its request channel closes is joined promptly.
    let ends = ThreadBackend::spawn_with(|rx| while rx.recv().is_ok() {}).unwrap();
    let started = Instant::now();
    assert!(ends.stop(Duration::from_secs(5)));
    assert!(started.elapsed() < Duration::from_secs(2));
    assert!(ends.is_down());

    // One that never ends is abandoned at the bound, and the call still returns.
    let hangs = ThreadBackend::spawn_with(|_rx| std::thread::sleep(Duration::from_secs(30))).unwrap();
    let started = Instant::now();
    assert!(!hangs.stop(Duration::from_millis(300)));
    assert!(started.elapsed() < Duration::from_secs(3));
    assert!(hangs.is_down(), "a stopped host takes no more calls");
}

// ---- keys ----------------------------------------------------------------------------

#[test]
fn derived_keys_are_a_subkey_not_the_node_key() {
    let a = derive_keys(&SEED, "node-a");
    let again = derive_keys(&SEED, "node-a");
    let other = derive_keys(&[8; 32], "node-a");
    assert_eq!(a.host.id(), again.host.id());
    assert_eq!(a.host.verifying().to_bytes(), again.host.verifying().to_bytes(), "deterministic per node");
    assert_ne!(a.host.verifying().to_bytes(), other.host.verifying().to_bytes(), "a different node, a different key");
    let node = ed25519_dalek::SigningKey::from_bytes(&SEED).verifying_key().to_bytes();
    assert_ne!(a.host.verifying().to_bytes(), node, "never the node key itself");
}

// ---- the lock ------------------------------------------------------------------------

#[test]
fn stale_lock_of_a_dead_host_is_cleared_and_a_live_one_is_not() {
    let dir = tempfile::tempdir().unwrap();
    let lock = dir.path().join("host.lock");
    let write = |pid: u64| {
        std::fs::write(&lock, json!({"pid": pid, "start_time": "t", "command": "bot-hostd"}).to_string()).unwrap();
    };

    clear_stale_lock(&lock).expect("no lock is nothing to clear");

    // A process id no live process has.
    write(2_147_483_000);
    clear_stale_lock(&lock).expect("a dead holder's lock is cleared");
    assert!(!lock.exists());

    // This process, and its parent, are alive: the lock stays and the start is refused.
    write(u64::from(std::process::id()));
    assert!(clear_stale_lock(&lock).is_err());
    write(u64::try_from(nix::unistd::getppid().as_raw()).unwrap());
    assert!(clear_stale_lock(&lock).is_err());
    assert!(lock.exists());

    write(0);
    assert!(clear_stale_lock(&lock).is_err(), "pid 0 is never looked up");

    // A lock that names no process is the host's own to reclaim.
    std::fs::write(&lock, "not json").unwrap();
    assert!(clear_stale_lock(&lock).is_ok());
}
