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
//!   "env_allow": ["ANTHROPIC_API_KEY"],
//!   "leaders": [
//!     {"binary": "/opt/tapestry/bin/tapestry", "principal": "mathew",
//!      "env_passthrough": ["ANTHROPIC_API_KEY"], "grace_secs": 20,
//!      "home": "/data/tapestry/mathew"}
//!   ]
//! }
//! ```
//!
//! `allowed_binaries` is the only list of programs a leader may be; each must be
//! owned by root or the daemon's user and not writable by anyone else, and so must
//! the directories above it. `env_allow` is the only list of daemon environment
//! variables a leader may be given: a body's `env_passthrough` may name only those
//! (and never `PATH`, `LD_*`, `DYLD_*`, `MALLOC_*` or anything `TAPESTRY_*`).
//! `leaders` are the leaders this node keeps running: each is placed at boot,
//! through the same signed `workload.place` path and governance gate as any other
//! placement, unless the journal already restored it. The placed instance is then
//! supervised by the host (health poll, restart within the backoff budget, chain
//! events). Leaders can also be placed by a signed `workload.place` with a
//! `leader` body from this node's own key.
//!
//! `home` is read here and nowhere else: a placed order has no `home`, so a
//! placement cannot point a leader at another principal's sessions. A home may not
//! be the runtime directory or above it, nor under the leaders directory, and no
//! two homes may be or contain one another. `run_as` is not supported and the file
//! is refused when it names one: the daemon creates each leader's directories and
//! does not hand them over, so a leader dropped to another user could neither write
//! its home nor bind its socket.
//!
//! An edited file does not change a leader the journal restored. [`place_configured`]
//! reports it (and logs a warning) when the file's body for a restored leader differs
//! from the body the journal holds; the file applies once that leader is unloaded and
//! the daemon restarts.
//!
//! The file is read with the same ownership and permission checks as the other
//! policy files (`workload_place_policy::parse`).

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use clawft_kernel::chain::ChainManager;
use clawft_kernel::workload_ctl::WorkloadHostService;
use clawft_kernel::workload_ctl::msg::{CtlOutcome, CtlRequest, CtlResponse};
use clawft_kernel::workload_governance::{WorkloadPermitRule, leader_owner_permit};
use clawft_kernel::workload_kind::{LeaderBody, MAX_GRACE_SECS, check_abs_path, check_env_name};
use clawft_kernel::workload_runtime::{LEADER_ID, LeaderConfig, LeaderRuntime};
use ed25519_dalek::SigningKey;
use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::shutdown_guard::{KERNEL_RESERVE, Shutdown};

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

/// The largest `grace_secs` of any leader in `tapestry-leaders.json`, in seconds
/// (0: none configured). Read once the daemon is shutting down, to size its budget.
static CONFIGURED_GRACE_SECS: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct LeadersFile {
    allowed_binaries: Vec<PathBuf>,
    #[serde(default)]
    env_allow: Vec<String>,
    /// Read only so that a file asking for it fails with a reason.
    #[serde(default)]
    run_as: Option<Value>,
    #[serde(default)]
    leaders: Vec<Value>,
}

/// The adapter and the leaders this node keeps running.
pub struct LeaderSetup {
    /// The adapter, ready to be registered as the `leader` route.
    pub adapter: Arc<LeaderRuntime>,
    /// Validated `tapestry-leader` bodies to place at boot.
    pub leaders: Vec<Value>,
    /// The longest `grace_secs` among them (zero when there are none).
    pub max_grace: Duration,
}

/// One entry of `leaders`, split into the body a placement carries and the home
/// only this file may name.
fn split_entry(entry: &Value) -> Result<(Value, Option<PathBuf>), String> {
    let mut body: Map<String, Value> = entry
        .as_object()
        .cloned()
        .ok_or_else(|| "a leader entry is not an object".to_string())?;
    let home = match body.remove("home") {
        None => None,
        Some(Value::String(h)) => {
            check_abs_path("home", &h).map_err(|e| e.to_string())?;
            Some(PathBuf::from(h))
        }
        Some(_) => return Err("home must be an absolute path".into()),
    };
    Ok((Value::Object(body), home))
}

/// Homes must be distinct and not nested: one session list per principal.
fn check_homes(homes: &[(String, PathBuf)]) -> Result<(), String> {
    for (i, (a, ha)) in homes.iter().enumerate() {
        if let Some((b, _)) = homes[..i]
            .iter()
            .find(|(_, hb)| hb.starts_with(ha) || ha.starts_with(hb))
        {
            return Err(format!(
                "the homes of {b} and {a} are, or contain, one another"
            ));
        }
    }
    Ok(())
}

/// Read `tapestry-leaders.json`; `None` when the node has no such file.
///
/// # Errors
///
/// A file that is unreadable, has the wrong owner or mode, names a relative or
/// repeated binary, asks for `run_as`, lists a forbidden `env_allow` name, or
/// carries an invalid leader: the daemon does not start placements with a
/// half-understood file.
pub fn load(dir: &std::path::Path) -> Result<Option<LeaderSetup>, String> {
    let Some(f) = crate::workload_place_policy::parse::<LeadersFile>(dir, FILE)? else {
        return Ok(None);
    };
    if f.run_as.is_some() {
        return Err(format!(
            "{FILE}: run_as is not supported (the daemon does not hand a leader's directories to another user); run the daemon as the user the leaders should be"
        ));
    }
    if f.allowed_binaries.is_empty() {
        return Err(format!("{FILE}: allowed_binaries is empty"));
    }
    if let Some(p) = f.allowed_binaries.iter().find(|p| !p.is_absolute()) {
        return Err(format!(
            "{FILE}: allowed binary {} is not absolute",
            p.display()
        ));
    }
    for (i, n) in f.env_allow.iter().enumerate() {
        check_env_name(&format!("env_allow[{i}]"), n).map_err(|e| format!("{FILE}: {e}"))?;
    }
    if f.leaders.len() > MAX_LEADERS {
        return Err(format!("{FILE}: more than {MAX_LEADERS} leaders"));
    }
    let mut cfg = LeaderConfig::new(dir.join(ROOT_DIR), f.allowed_binaries)
        .with_env_allow(f.env_allow)
        .with_daemon_uid(nix::unistd::geteuid().as_raw());
    let (mut leaders, mut principals, mut homes) = (Vec::new(), Vec::new(), Vec::new());
    let mut max_grace_secs = 0;
    for entry in &f.leaders {
        let (body, home) = split_entry(entry).map_err(|e| format!("{FILE}: {e}"))?;
        let parsed = LeaderBody::parse(&body).map_err(|e| format!("{FILE}: {e}"))?;
        if principals.contains(&parsed.principal) {
            return Err(format!(
                "{FILE}: principal {} is listed twice",
                parsed.principal
            ));
        }
        max_grace_secs = max_grace_secs.max(parsed.grace_secs);
        if let Some(h) = home {
            homes.push((parsed.principal.clone(), h.clone()));
            cfg = cfg.with_home(parsed.principal.clone(), h);
        }
        principals.push(parsed.principal);
        leaders.push(body);
    }
    check_homes(&homes).map_err(|e| format!("{FILE}: {e}"))?;
    let adapter = Arc::new(LeaderRuntime::new(cfg));
    let _ = ADAPTER.set(adapter.clone());
    CONFIGURED_GRACE_SECS.fetch_max(max_grace_secs, Ordering::SeqCst);
    Ok(Some(LeaderSetup {
        adapter,
        leaders,
        max_grace: Duration::from_secs(max_grace_secs),
    }))
}

/// The daemon's shutdown budget on this node: `base`, or the longest configured
/// leader grace plus the kernel's reserve when that is more.
///
/// A leader writes its session-journal entry only on a graceful stop and gets its
/// whole `grace_secs` to do it, but the leaders step may use only what the budget
/// leaves above [`KERNEL_RESERVE`]. Without leaders configured the budget is
/// `base` unchanged.
#[must_use]
pub fn shutdown_budget(base: Duration) -> Duration {
    budget_for(base, Duration::from_secs(CONFIGURED_GRACE_SECS.load(Ordering::SeqCst)))
}

/// [`shutdown_budget`] for an explicit longest grace.
fn budget_for(base: Duration, max_grace: Duration) -> Duration {
    if max_grace.is_zero() {
        return base;
    }
    base.max(max_grace + KERNEL_RESERVE)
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
/// the refusal reason on failure. A leader the journal restored is not listed,
/// unless the journal's body for it differs from the file's: that is listed as a
/// failure (the file is not applied to a restored leader; unload it first).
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
        let iid = format!("{LEADER_ID}-{principal}");
        if svc.lifecycle_of(&iid).await.is_some() {
            match svc.journaled_leader_body(&iid) {
                Some(j) if !same_body(&j, body) => {
                    let why = format!(
                        "the journal restored this leader with a body that differs from {FILE}; the file is not applied until it is unloaded (workload.unload) and the daemon restarts"
                    );
                    tracing::warn!(%principal, "{why}");
                    placed.push((principal, Err(why)));
                }
                _ => {
                    tracing::info!(%principal, "tapestry leader already restored from the journal")
                }
            }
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

/// Whether two leader bodies mean the same leader. Compared parsed, so key order
/// and defaults do not count; a body that does not parse is never the same.
fn same_body(journaled: &Value, file: &Value) -> bool {
    matches!(
        (LeaderBody::parse(journaled), LeaderBody::parse(file)),
        (Ok(a), Ok(b)) if a == b
    )
}

/// Stop every leader gracefully (SIGTERM, wait the spec's grace for the session
/// journal entry, then SIGKILL) as one step of the daemon's bounded shutdown, and
/// refuse restarts afterwards. The daemon awaits it before the kernel's final step:
/// a leader writes its journal entry only on a graceful stop, and the adapter's drop
/// would kill it outright.
///
/// The step gets at most the longest grace a leader may ask for
/// ([`MAX_GRACE_SECS`]) and never more than the shutdown budget leaves; a leader
/// still writing when that runs out is killed.
pub async fn stop_for_exit(shutdown: &Shutdown) {
    if let Some(a) = ADAPTER.get() {
        stop_all(a, shutdown).await;
    }
}

async fn stop_all(adapter: &LeaderRuntime, shutdown: &Shutdown) {
    let cap = std::time::Duration::from_secs(MAX_GRACE_SECS);
    if shutdown
        .step("tapestry leaders", cap, adapter.shutdown())
        .await
        .is_none()
    {
        tracing::warn!("tapestry leaders were not all stopped inside the shutdown budget");
    }
}

#[cfg(test)]
#[path = "workload_leader_tests.rs"]
mod tests;
