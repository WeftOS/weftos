//! The Tapestry bot host inside the daemon (U1, slice S1).
//!
//! The vendored host library (`crates/vendor-tapestry-bots`) runs on one thread of this
//! process. The operator's file `tapestry-bot-host.json` in the runtime directory is the
//! whole switch: without it nothing is started, no key is derived and no directory is made,
//! and `mesh.bot.call` answers `mesh_bot_disabled`.
//!
//! ```json
//! {"data_dir": "/var/lib/weftos/bots", "cos": "cos", "bots": ["cos", "scout"]}
//! ```
//!
//! The host's owner is this node's identity. The model is the script model; the file cannot
//! name another, an owner or a key. Every call comes in through one route
//! (`mesh.bot.call`, params `{"body": <GW-19 envelope>}`) and the daemon, not the caller,
//! decides who is calling:
//!
//! - the envelope's `principal` is overwritten with the owner (a caller scoped to a project
//!   is refused in this slice: the host has one owner);
//! - the session is `owner_client` only for a caller holding `Admin`, else `delegated`, so
//!   a delegated caller can never resolve an approval;
//! - `session`, `token` and any other key beside `body` are refused, and the host's
//!   capability token is added here and never returned or logged;
//! - the commands in the `ManageAgents` and `Admin` scopes need the `Admin` capability;
//! - the daemon's governance gate decides `mesh.bot.<method>` before the host sees the line
//!   (no gate, a deny or a defer all refuse), and a cap on calls in flight bounds the
//!   daemon threads a slow host can hold;
//! - every call, served or refused, appends a `mesh_bot.call` event with the method, the
//!   session and the outcome class, never the body or the token.
//!
//! Events are polled (`transcript.*`, `subscribe` with a resume); a `push` subscribe is
//! refused. A host thread that ends is reported as `mesh_bot_down`.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use bot_host::commands::classify;
use bot_host::transport::Scope;
use bot_proto::ids::AgentId;
use bot_proto::topics::{TOPIC_PREFIX, find};
use clawft_kernel::chain::ChainManager;
use clawft_kernel::gate::{GateBackend, GateDecision};
use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::mesh_bot_backend::{Backend, BackendError, start_host};
use crate::shutdown_guard::Shutdown;

/// The operator's file, in the runtime directory.
pub const FILE: &str = "tapestry-bot-host.json";

/// How long one call waits for the host.
pub const CALL_WAIT: Duration = Duration::from_secs(30);

/// How long a stopping host is given to end.
pub const STOP_BOUND: Duration = Duration::from_secs(5);

/// Calls in flight at once: each holds a daemon blocking thread until the host answers.
const MAX_INFLIGHT: usize = 8;

/// Bots one host may run.
const MAX_BOTS: usize = 16;

/// The longest bot id the gate context carries.
const MAX_BOT_ID: usize = 128;

/// The chain source and kind of a call.
const CHAIN_SOURCE: &str = "mesh_bot";
const CHAIN_KIND: &str = "mesh_bot.call";

/// What the operator's file says.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    /// Where the host keeps its journals, ledger, lock and token.
    pub data_dir: PathBuf,
    /// The chief-of-staff bot.
    pub cos: String,
    /// Every bot the host runs, the CoS included.
    pub bots: Vec<String>,
}

impl Policy {
    fn check(&self, runtime_dir: &Path) -> Result<(), String> {
        if !self.data_dir.is_absolute() {
            return Err(format!("{FILE}: data_dir must be an absolute path"));
        }
        if self
            .data_dir
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
        {
            return Err(format!("{FILE}: data_dir may not contain `..`"));
        }
        // The host writes its lock, keys and token there: never the runtime directory itself
        // or anything above it.
        if runtime_dir.starts_with(&self.data_dir) {
            return Err(format!("{FILE}: data_dir may not be the runtime directory or above it"));
        }
        if self.bots.is_empty() || self.bots.len() > MAX_BOTS {
            return Err(format!("{FILE}: bots must name 1 to {MAX_BOTS} bots"));
        }
        for bot in &self.bots {
            AgentId::new(bot.as_str()).map_err(|e| format!("{FILE}: bot {bot:?}: {e}"))?;
        }
        let mut sorted: Vec<&String> = self.bots.iter().collect();
        sorted.sort();
        sorted.dedup();
        if sorted.len() != self.bots.len() {
            return Err(format!("{FILE}: a bot is listed twice"));
        }
        if !self.bots.contains(&self.cos) {
            return Err(format!("{FILE}: cos must be one of the bots"));
        }
        Ok(())
    }
}

/// Reads and checks the operator's file; `None` when there is none.
///
/// # Errors
///
/// The file has the wrong mode or owner, cannot be read, or says something this host refuses.
pub fn load_policy(dir: &Path) -> Result<Option<Policy>, String> {
    let policy: Option<Policy> = crate::workload_place_policy::parse(dir, FILE)?;
    if let Some(p) = &policy {
        p.check(dir)?;
    }
    Ok(policy)
}

/// A refused or failed call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallError {
    /// Wire discriminator.
    pub kind: String,
    /// Human text; never the request body.
    pub message: String,
}

impl CallError {
    fn new(kind: &str, message: impl Into<String>) -> Self {
        Self { kind: kind.to_owned(), message: message.into() }
    }

    fn invalid(field: &str) -> Self {
        Self::new("mesh_bot_invalid", format!("mesh.bot.call: bad or unexpected field `{field}`"))
    }
}

/// Who is calling, as the daemon verified it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Caller {
    /// The caller holds the admin capability.
    pub admin: bool,
    /// The caller is scoped to a project.
    pub project_scoped: bool,
}

/// A call that passed the shape checks.
struct Parsed {
    body: Map<String, Value>,
    method: String,
    suffix: String,
    scope: Option<Scope>,
}

impl Parsed {
    fn new(params: Value, method_out: &mut Option<String>) -> Result<Self, CallError> {
        let Value::Object(mut top) = params else {
            return Err(CallError::invalid("params"));
        };
        let body = top.remove("body");
        if let Some(extra) = top.keys().next() {
            return Err(CallError::invalid(&format!("params.{}", extra.chars().take(32).collect::<String>())));
        }
        let Some(Value::Object(body)) = body else {
            return Err(CallError::invalid("body"));
        };
        let method = match body.get("method") {
            Some(Value::String(m)) => m.clone(),
            _ => return Err(CallError::invalid("body.method")),
        };
        let known = find(&method).is_some();
        let suffix = method.strip_prefix(TOPIC_PREFIX).filter(|_| known);
        let Some((suffix, classified)) = suffix.and_then(|s| classify(s).map(|c| (s, c))) else {
            return Err(CallError::new("mesh_bot_unknown_method", "mesh.bot.call: not a bot host method"));
        };
        *method_out = Some(method.clone());
        Ok(Self { body, suffix: suffix.to_owned(), method, scope: classified.0 })
    }

    fn bot(&self) -> &str {
        match self.body.get("acting_bot") {
            Some(Value::String(b)) if b.len() <= MAX_BOT_ID => b,
            _ => "-",
        }
    }

    /// Whether this is a subscribe that asks for pushed lines.
    fn wants_push(&self) -> bool {
        self.suffix == "subscribe"
            && self
                .body
                .get("args")
                .and_then(|a| a.get("push"))
                .is_some_and(|p| *p != Value::Bool(false))
    }

    fn needs_admin(&self) -> bool {
        matches!(self.scope, Some(Scope::ManageAgents | Scope::Admin))
    }
}

/// Counts a call in flight until dropped.
struct Slot(Arc<AtomicUsize>);

impl Drop for Slot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// The host as the daemon holds it.
pub struct BotHost {
    backend: Arc<dyn Backend>,
    owner: String,
    token: String,
    gate: Option<Arc<dyn GateBackend>>,
    chain: Option<Arc<ChainManager>>,
    inflight: Arc<AtomicUsize>,
    max_inflight: usize,
}

impl std::fmt::Debug for BotHost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The token is a secret: it is never printed.
        f.debug_struct("BotHost").field("owner", &self.owner).finish_non_exhaustive()
    }
}

impl BotHost {
    /// A host over `backend`, owned by `owner` (the node's identity) and called with `token`.
    #[must_use]
    pub fn new(
        backend: Arc<dyn Backend>,
        owner: String,
        token: String,
        gate: Option<Arc<dyn GateBackend>>,
        chain: Option<Arc<ChainManager>>,
    ) -> Self {
        Self {
            backend,
            owner,
            token,
            gate,
            chain,
            inflight: Arc::new(AtomicUsize::new(0)),
            max_inflight: MAX_INFLIGHT,
        }
    }

    /// Caps concurrent calls.
    #[must_use]
    pub fn with_max_inflight(mut self, n: usize) -> Self {
        self.max_inflight = n;
        self
    }

    /// One `mesh.bot.call`: `params` is `{"body": <envelope>}`.
    ///
    /// # Errors
    ///
    /// A refusal (`mesh_bot_*`) or the host's own error (`bot_<code>`).
    pub async fn call(&self, caller: &Caller, params: Value) -> Result<Value, CallError> {
        let mut method = None;
        let result = self.serve(caller, params, &mut method).await;
        self.record(caller, method.as_deref(), &result);
        result
    }

    async fn serve(
        &self,
        caller: &Caller,
        params: Value,
        method: &mut Option<String>,
    ) -> Result<Value, CallError> {
        let parsed = Parsed::new(params, method)?;
        if caller.project_scoped {
            return Err(CallError::new(
                "mesh_bot_project_unsupported",
                "the bot host has one owner; a project-scoped caller cannot use it yet",
            ));
        }
        if parsed.needs_admin() && !caller.admin {
            return Err(CallError::new("mesh_bot_admin_required", "this command needs the admin capability"));
        }
        if parsed.wants_push() {
            return Err(CallError::new(
                "mesh_bot_push_unsupported",
                "pushed events are not served; poll with a resume",
            ));
        }
        let _slot = self.slot()?;
        self.gate_check(&parsed)?;
        let line = self.line(caller, parsed);
        let backend = Arc::clone(&self.backend);
        let reply = tokio::task::spawn_blocking(move || backend.call(line, CALL_WAIT))
            .await
            .unwrap_or(Err(BackendError::Down));
        interpret(reply)
    }

    fn slot(&self) -> Result<Slot, CallError> {
        if self.inflight.fetch_add(1, Ordering::SeqCst) >= self.max_inflight {
            self.inflight.fetch_sub(1, Ordering::SeqCst);
            return Err(CallError::new("mesh_bot_busy", "too many bot host calls are in flight"));
        }
        Ok(Slot(Arc::clone(&self.inflight)))
    }

    fn gate_check(&self, call: &Parsed) -> Result<(), CallError> {
        let Some(gate) = &self.gate else {
            return Err(CallError::new("mesh_bot_gate_unavailable", "no governance gate decides for the bot host"));
        };
        let context = json!({"source": "tapestry-bot", "bot": call.bot(), "method": call.method});
        match gate.check(&self.owner, &call.method, &context) {
            GateDecision::Permit { .. } => Ok(()),
            GateDecision::Defer { reason } => Err(CallError::new("mesh_bot_gate_deferred", reason)),
            GateDecision::Deny { reason, .. } => Err(CallError::new("mesh_bot_gate_denied", reason)),
            // A decision this build does not know is not a permit.
            _ => Err(CallError::new("mesh_bot_gate_denied", "unrecognised gate decision")),
        }
    }

    /// The request line: the daemon names the principal and the session and adds the token.
    fn line(&self, caller: &Caller, mut call: Parsed) -> String {
        call.body.insert("principal".to_owned(), Value::String(self.owner.clone()));
        json!({"token": self.token, "session": session(caller), "body": call.body}).to_string()
    }

    fn record(&self, caller: &Caller, method: Option<&str>, result: &Result<Value, CallError>) {
        let Some(chain) = &self.chain else {
            return;
        };
        let outcome = match result {
            Ok(_) => "ok".to_owned(),
            Err(e) => outcome_class(&e.kind),
        };
        chain.append(
            CHAIN_SOURCE,
            CHAIN_KIND,
            Some(json!({
                "principal": self.owner,
                "method": method.unwrap_or("-"),
                "session": session(caller),
                "outcome": outcome,
            })),
        );
    }

    /// Whether the host thread is gone.
    #[must_use]
    pub fn is_down(&self) -> bool {
        self.backend.is_down()
    }

    /// Stops the host; true when its thread ended within `bound`.
    pub fn stop(&self, bound: Duration) -> bool {
        self.backend.stop(bound)
    }
}

fn session(caller: &Caller) -> &'static str {
    if caller.admin { "owner_client" } else { "delegated" }
}

/// The outcome class chained for an error kind: the host's own code, a transport state, or
/// a refusal made here.
fn outcome_class(kind: &str) -> String {
    match kind {
        "mesh_bot_down" => "down".to_owned(),
        "mesh_bot_timeout" => "timeout".to_owned(),
        k if k.starts_with("bot_") => k.to_owned(),
        k => format!("refused_{k}"),
    }
}

/// A reply line as the call's result.
fn interpret(reply: Result<String, BackendError>) -> Result<Value, CallError> {
    let text = match reply {
        Ok(text) => text,
        Err(BackendError::Down) => return Err(CallError::new("mesh_bot_down", "the bot host is not running")),
        Err(BackendError::Timeout) => {
            return Err(CallError::new(
                "mesh_bot_timeout",
                "the bot host did not answer in time; check send.status before sending again",
            ));
        }
    };
    let bad = || CallError::new("mesh_bot_bad_reply", "the bot host sent a reply this daemon cannot read");
    let value: Value = serde_json::from_str(&text).map_err(|_| bad())?;
    if let Some(ok) = value.get("ok") {
        return Ok(ok.clone());
    }
    let error = value.get("error").ok_or_else(bad)?;
    let code = error.get("code").and_then(Value::as_str).ok_or_else(bad)?;
    let mut message = error.get("message").and_then(Value::as_str).unwrap_or("").to_owned();
    if let Some(field) = error.get("field").and_then(Value::as_str) {
        message = format!("{message} (field: {field})");
    }
    Err(CallError::new(&format!("bot_{code}"), message))
}

static HOST: OnceLock<Arc<BotHost>> = OnceLock::new();

/// The daemon's one host, once started.
#[must_use]
pub fn global() -> Option<Arc<BotHost>> {
    HOST.get().cloned()
}

/// Starts the host when `tapestry-bot-host.json` exists; `Ok(false)` when it does not.
///
/// # Errors
///
/// The file is refused or the host did not start. The caller logs it and carries on: the
/// daemon runs without the feature.
pub async fn start_at_boot(
    dir: &Path,
    node_seed: &[u8; 32],
    node_id: &str,
    chain: &Arc<ChainManager>,
    gate: Option<Arc<dyn GateBackend>>,
) -> Result<bool, String> {
    let Some(policy) = load_policy(dir)? else {
        return Ok(false);
    };
    let (owner, id, seed) = (node_id.to_owned(), node_id.to_owned(), *node_seed);
    let (backend, token) = tokio::task::spawn_blocking(move || start_host(&policy, &owner, &id, &seed))
        .await
        .map_err(|e| format!("host start: {e}"))??;
    let host = Arc::new(BotHost::new(
        Arc::new(backend),
        node_id.to_owned(),
        token,
        gate,
        Some(Arc::clone(chain)),
    ));
    HOST.set(host).map_err(|_| "the bot host was already started".to_owned())?;
    Ok(true)
}

/// Stops the host as a step of the bounded shutdown.
pub async fn stop_for_exit(shutdown: &Shutdown) {
    let Some(host) = global() else {
        return;
    };
    let stopped = shutdown
        .step(
            "tapestry bot host",
            STOP_BOUND + Duration::from_secs(1),
            tokio::task::spawn_blocking(move || host.stop(STOP_BOUND)),
        )
        .await;
    if !matches!(stopped, Some(Ok(true))) {
        tracing::warn!("the tapestry bot host did not stop inside its bound");
    }
}

#[cfg(test)]
#[path = "mesh_bot_host_tests.rs"]
mod tests;
