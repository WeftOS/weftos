//! The `tapestry-leader` workload kind on this node (engine-shape option B).
//!
//! A node runs Tapestry supervised leaders only when the operator asks for it in
//! `tapestry-leaders.json` under the runtime directory. The file is the whole
//! switch: without it there is no `leader` adapter, no `leader` route and no
//! built-in permit, so no caller can make the daemon execute anything.
//!
//! ```json
//! {
//!   "allowed_binaries": ["/opt/tapestry/bin/tapestry"],
//!   "run_as": {"uid": 501, "gid": 20},
//!   "leaders": [
//!     {"binary": "/opt/tapestry/bin/tapestry", "principal": "mathew",
//!      "env_passthrough": ["ANTHROPIC_API_KEY"], "grace_secs": 20}
//!   ]
//! }
//! ```
//!
//! `allowed_binaries` is the only list of programs a leader may be. `leaders`
//! are the leaders this node keeps running: each is placed at boot, through the
//! same signed `workload.place` path and governance gate as any other
//! placement, unless the journal already restored it. The placed instance is then
//! supervised by the host (health poll, restart within the backoff budget, chain
//! events). Leaders can also be placed by a signed `workload.place` with a
//! `leader` body from this node's own key.
//!
//! The file is read with the same ownership and permission checks as the other
//! policy files (`workload_place_policy::parse`).

use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use clawft_kernel::chain::ChainManager;
use clawft_kernel::workload_ctl::WorkloadHostService;
use clawft_kernel::workload_ctl::msg::{CtlOutcome, CtlRequest, CtlResponse};
use clawft_kernel::workload_governance::{WorkloadPermitRule, leader_owner_permit};
use clawft_kernel::workload_kind::LeaderBody;
use clawft_kernel::workload_runtime::{LEADER_ID, LeaderConfig, LeaderRuntime};
use ed25519_dalek::SigningKey;
use serde::Deserialize;
use serde_json::{Value, json};

/// The operator's file, in the runtime directory.
pub const FILE: &str = "tapestry-leaders.json";

/// Where the per-principal instance directories (home, socket, client env) live.
///
/// Short on purpose: a Unix socket path holds about 100 bytes, and the runtime
/// directory is already long on macOS.
const ROOT_DIR: &str = "leaders";

const MAX_LEADERS: usize = 32;

/// The adapter the daemon built, kept so shutdown can stop its leaders gracefully.
static ADAPTER: OnceLock<Arc<LeaderRuntime>> = OnceLock::new();

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RunAs {
    uid: u32,
    gid: u32,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct LeadersFile {
    allowed_binaries: Vec<PathBuf>,
    #[serde(default)]
    run_as: Option<RunAs>,
    #[serde(default)]
    leaders: Vec<Value>,
}

/// The adapter and the leaders this node keeps running.
pub struct LeaderSetup {
    /// The adapter, ready to be registered as the `leader` route.
    pub adapter: Arc<LeaderRuntime>,
    /// Validated `tapestry-leader` bodies to place at boot.
    pub leaders: Vec<Value>,
}

/// Read `tapestry-leaders.json`; `None` when the node has no such file.
///
/// # Errors
///
/// A file that is unreadable, has the wrong owner or mode, names a relative or
/// repeated binary, or carries an invalid leader body: the daemon does not start
/// placements with a half-understood file.
pub fn load(dir: &std::path::Path) -> Result<Option<LeaderSetup>, String> {
    let Some(f) = crate::workload_place_policy::parse::<LeadersFile>(dir, FILE)? else {
        return Ok(None);
    };
    if f.allowed_binaries.is_empty() {
        return Err(format!("{FILE}: allowed_binaries is empty"));
    }
    if let Some(p) = f.allowed_binaries.iter().find(|p| !p.is_absolute()) {
        return Err(format!(
            "{FILE}: allowed binary {} is not absolute",
            p.display()
        ));
    }
    if f.leaders.len() > MAX_LEADERS {
        return Err(format!("{FILE}: more than {MAX_LEADERS} leaders"));
    }
    let mut principals = Vec::new();
    for body in &f.leaders {
        let parsed = LeaderBody::parse(body).map_err(|e| format!("{FILE}: {e}"))?;
        if principals.contains(&parsed.principal) {
            return Err(format!(
                "{FILE}: principal {} is listed twice",
                parsed.principal
            ));
        }
        principals.push(parsed.principal);
    }
    let mut cfg = LeaderConfig::new(dir.join(ROOT_DIR), f.allowed_binaries);
    if let Some(r) = f.run_as {
        cfg = cfg.with_run_as(r.uid, r.gid);
    }
    let adapter = Arc::new(LeaderRuntime::new(cfg));
    let _ = ADAPTER.set(adapter.clone());
    Ok(Some(LeaderSetup {
        adapter,
        leaders: f.leaders,
    }))
}

/// The built-in permit, only on a node that has the adapter, and only for this
/// node's own principal (the key the daemon signs placements with). A remote
/// controller is not an owner of this kind; to admit one, add a permit with
/// `principals` to `workload-permits.json`.
#[must_use]
pub fn permits(node_id: &str, adapter_present: bool) -> Vec<WorkloadPermitRule> {
    if adapter_present {
        vec![leader_owner_permit([node_id])]
    } else {
        Vec::new()
    }
}

/// Place each configured leader the journal did not restore. A refusal is logged
/// and the rest are still tried: one bad leader must not stop the others.
/// Returns one `(principal, outcome)` per leader this call tried; the outcome is
/// the refusal reason on failure. A leader the journal restored is not listed.
pub async fn place_configured(
    svc: &WorkloadHostService,
    key: &SigningKey,
    chain: &Arc<ChainManager>,
    leaders: &[Value],
) -> Vec<(String, Result<(), String>)> {
    let node = svc.node_id().to_string();
    let mut placed = Vec::new();
    for body in leaders {
        let Ok(parsed) = LeaderBody::parse(body) else {
            continue;
        };
        let principal = parsed.principal;
        if svc
            .lifecycle_of(&format!("{LEADER_ID}-{principal}"))
            .await
            .is_some()
        {
            tracing::info!(%principal, "tapestry leader already restored from the journal");
            continue;
        }
        // The decision id is the chain hash of this placement decision.
        let decision = chain.append(
            "workload.leader",
            "place_configured",
            Some(json!({ "principal": principal, "source": FILE })),
        );
        let decision_id: String = decision.hash.iter().map(|b| format!("{b:02x}")).collect();
        let order = json!({
            "name": principal, "variant": LEADER_ID, "start": true,
            "config": { "mode": { "mode": "listener" } }, "leader": body,
        });
        let now = chrono::Utc::now().timestamp_millis().max(0) as u64;
        let req = CtlRequest::new(
            key,
            "workload.place",
            &node,
            now,
            60_000,
            Some(decision_id),
            order,
        );
        let signed = match req.sign(key) {
            Ok(s) => s,
            Err(e) => {
                tracing::warn!(%principal, error = %e.reason, "tapestry leader placement could not be signed");
                placed.push((principal, Err(e.reason)));
                continue;
            }
        };
        let resp = svc.handle("workload.place", &signed, None).await;
        match serde_json::from_str::<CtlResponse>(&resp.payload).map(|r| r.outcome) {
            Ok(CtlOutcome::Ok { .. }) => {
                tracing::info!(%principal, "tapestry leader placed");
                placed.push((principal, Ok(())));
            }
            Ok(CtlOutcome::Refused { refusal }) => {
                tracing::warn!(%principal, reason = %refusal.reason, "tapestry leader refused");
                placed.push((principal, Err(refusal.reason)));
            }
            Err(e) => {
                tracing::warn!(%principal, error = %e, "tapestry leader placement answer unreadable");
                placed.push((principal, Err(e.to_string())));
            }
        }
    }
    placed
}

/// Stop every leader gracefully (SIGTERM, wait the spec's grace for the session
/// journal entry, then SIGKILL). Called when the daemon shuts down; the adapter's
/// drop would kill them outright and lose the journal entry.
pub async fn shutdown() {
    if let Some(a) = ADAPTER.get() {
        a.shutdown().await;
    }
}

#[cfg(test)]
#[path = "workload_leader_tests.rs"]
mod tests;
