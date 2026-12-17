//! Grant registry (MB-16, MB-17; owner decision 1): grant sets bound to a
//! bot's key id, persisted, every change chained.
//!
//! Rules, in order, for [`GrantRegistry::grant`]:
//! 1. the capability is well formed and not in the `never` floor;
//! 2. the grantee is not the grantor (no bot grants itself anything);
//! 3. an owner grantor's key is in the approver set; a bot grantor holds
//!    `grant.write` and a live grant covering the capability, at a class no
//!    looser than the one it hands on, and, because grant writes are in the
//!    GO class (PDR O6), carries an owner-signed GO naming this exact grant
//!    ([`grant_subject`], [`grant_object`]);
//!    A controller grantor is accepted as is: its authority (Admin on the
//!    controller, controller key and pinned tier here) is checked by the
//!    caller before the order reaches the registry;
//! 4. the stored class is the requested class raised to the policy floor.
//!
//! An owner GO is single use: its nonce is kept (persisted with the grants,
//! until the GO expires), so a GO captured once cannot re-create a grant
//! the owner later revoked. A delegated grant never outlives the grant it
//! was delegated from.
//!
//! [`GrantRegistry::check`] answers one use: `never` and unknown are denied
//! (silence means no), expired grants are ignored, a `go` grant asks for an
//! owner GO naming the object.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use chrono::{DateTime, Utc};
use clawft_types::mesh_bot::{
    ApprovalClass, ApprovalDecision, ApproverSet, Grant, GrantRequest, GrantVerdict, Grantor,
    SignedApproval, policy_floor, validate_capability,
};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::BotJournal;
use crate::parent_policy::write_atomic_0600;

/// Persisted file name.
pub const GRANTS_FILE: &str = "grants.json";
/// Most grants one bot may hold.
pub const MAX_GRANTS_PER_BOT: usize = 128;

/// Chain kinds.
pub const EVENT_GRANT: &str = "mesh_bot.grant";
/// Chain kind of a revocation.
pub const EVENT_REVOKE: &str = "mesh_bot.revoke";
/// Chain kind of a refused grant.
pub const EVENT_GRANT_REFUSED: &str = "mesh_bot.grant_refused";

/// Why a grant was refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum GrantError {
    /// Malformed capability.
    #[error("{0}")]
    BadCapability(String),
    /// A `never` capability (MB-17).
    #[error("{0} is a hard limit; no grant can lift it")]
    Never(String),
    /// Grantee is the grantor.
    #[error("a bot cannot grant itself anything")]
    SelfGrant,
    /// Owner key not in the approver set.
    #[error("grantor key {0} is not an owner key on this node")]
    NotOwner(String),
    /// A bot tried to hand on more than it holds.
    #[error(
        "grantor bot {0} cannot delegate {1}: it does not hold it (and grant.write) at that class"
    )]
    CannotDelegate(String, String),
    /// Too many grants.
    #[error("bot holds the maximum of {MAX_GRANTS_PER_BOT} grants")]
    Full,
    /// A bot delegation without a valid owner GO.
    #[error("delegation by a bot needs an owner GO naming this grant: {0}")]
    NeedsGo(String),
    /// Persistence failed.
    #[error("grant store: {0}")]
    Store(String),
}

/// Subject an owner GO for a bot delegation to `grantee` names.
pub fn grant_subject(grantee: &str) -> String {
    format!("grant:{grantee}")
}

/// Object an owner GO for a delegation names: the exact grant handed on.
pub fn grant_object(grantor_key_id: &str, req: &GrantRequest) -> String {
    format!(
        "grant by={grantor_key_id} capability={} class={} scope={} expires={}",
        req.capability,
        req.class.as_str(),
        req.object_scope.as_deref().unwrap_or("-"),
        req.expires_at
            .map(|t| t.to_rfc3339())
            .unwrap_or_else(|| "-".into()),
    )
}

/// What `grants.json` holds.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Store {
    /// Grant sets by bot key id.
    #[serde(default)]
    grants: BTreeMap<String, Vec<Grant>>,
    /// Nonces of owner GOs already used, with the GO's expiry.
    #[serde(default)]
    used_go_nonces: BTreeMap<String, DateTime<Utc>>,
}

/// Most remembered GO nonces; expired ones are dropped first, and a full
/// store refuses further delegations (fail closed).
pub const MAX_USED_GO_NONCES: usize = 4096;

/// Grant sets by bot key id.
pub struct GrantRegistry {
    path: PathBuf,
    approvers: Arc<ApproverSet>,
    journal: Arc<dyn BotJournal>,
    store: Mutex<Store>,
}

impl std::fmt::Debug for GrantRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GrantRegistry")
            .field("path", &self.path)
            .finish_non_exhaustive()
    }
}

impl GrantRegistry {
    /// Open `<dir>/grants.json`.
    pub fn open(
        dir: &Path,
        approvers: Arc<ApproverSet>,
        journal: Arc<dyn BotJournal>,
    ) -> Result<Self, GrantError> {
        let path = dir.join(GRANTS_FILE);
        let store = match std::fs::read(&path) {
            Ok(b) => serde_json::from_slice(&b).map_err(|e| GrantError::Store(e.to_string()))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Store::default(),
            Err(e) => return Err(GrantError::Store(e.to_string())),
        };
        Ok(Self {
            path,
            approvers,
            journal,
            store: Mutex::new(store),
        })
    }

    fn save(&self, store: &Store) -> Result<(), GrantError> {
        let bytes =
            serde_json::to_vec_pretty(store).map_err(|e| GrantError::Store(e.to_string()))?;
        write_atomic_0600(&self.path, &bytes).map_err(|e| GrantError::Store(e.to_string()))
    }

    fn lock(&self) -> Result<std::sync::MutexGuard<'_, Store>, GrantError> {
        self.store
            .lock()
            .map_err(|_| GrantError::Store("lock poisoned".into()))
    }

    /// Grant `req` to bot `grantee` (key id).
    pub fn grant(
        &self,
        grantor: &Grantor,
        grantee: &str,
        req: &GrantRequest,
        go: Option<&SignedApproval>,
        now: DateTime<Utc>,
    ) -> Result<Grant, GrantError> {
        let out = self.grant_inner(grantor, grantee, req, go, now);
        match &out {
            Ok(g) => self.journal.record(
                EVENT_GRANT,
                json!({ "grantee": grantee, "grantor": grantor, "capability": g.capability,
                        "class": g.class.as_str(), "object_scope": g.object_scope,
                        "expires_at": g.expires_at }),
            ),
            Err(e) => self.journal.record(
                EVENT_GRANT_REFUSED,
                json!({ "grantee": grantee, "grantor": grantor, "capability": req.capability,
                        "reason": e.to_string() }),
            ),
        }
        out
    }

    fn grant_inner(
        &self,
        grantor: &Grantor,
        grantee: &str,
        req: &GrantRequest,
        go: Option<&SignedApproval>,
        now: DateTime<Utc>,
    ) -> Result<Grant, GrantError> {
        validate_capability(&req.capability)
            .map_err(|e| GrantError::BadCapability(e.to_string()))?;
        let floor = policy_floor(&req.capability);
        if floor == ApprovalClass::Never {
            return Err(GrantError::Never(req.capability.clone()));
        }
        if grantor.key_id() == grantee {
            return Err(GrantError::SelfGrant);
        }
        let class = req.class.max(floor);
        let mut store = self.lock()?;
        let Store {
            grants: map,
            used_go_nonces,
        } = &mut *store;
        match grantor {
            Grantor::Owner { key_id } => {
                if !self.approvers.has_key_id(key_id) {
                    return Err(GrantError::NotOwner(key_id.clone()));
                }
            }
            Grantor::Controller { .. } => {}
            Grantor::Bot { key_id } => {
                let held = map.get(key_id).map(Vec::as_slice).unwrap_or_default();
                let can_write = held
                    .iter()
                    .any(|g| g.live(now) && g.covers("grant.write", None));
                // The grantor must hold a pattern at least as wide, at a class
                // no looser than the one handed on, lasting at least as long.
                let holds = held.iter().any(|g| {
                    g.live(now)
                        && g.object_scope.is_none()
                        && g.class <= class
                        && outlasts(g.expires_at, req.expires_at)
                        && (g.capability == req.capability
                            || clawft_types::mesh_bot::capability_matches(
                                &g.capability,
                                &req.capability,
                            ))
                });
                if !(can_write && holds) {
                    return Err(GrantError::CannotDelegate(
                        key_id.clone(),
                        req.capability.clone(),
                    ));
                }
                let go = go.ok_or_else(|| GrantError::NeedsGo("none supplied".into()))?;
                go.verify(
                    &self.approvers,
                    &grant_subject(grantee),
                    &grant_object(key_id, req),
                    ApprovalDecision::Allow,
                    now,
                )
                .map_err(|e| GrantError::NeedsGo(e.to_string()))?;
                burn_go_nonce(used_go_nonces, go, now)?;
            }
        }
        let g = Grant {
            capability: req.capability.clone(),
            class,
            object_scope: req.object_scope.clone(),
            expires_at: req.expires_at,
            grantor: grantor.clone(),
            granted_at: now,
        };
        let list = map.entry(grantee.to_string()).or_default();
        list.retain(|x| {
            x.live(now) && !(x.capability == g.capability && x.object_scope == g.object_scope)
        });
        if list.len() >= MAX_GRANTS_PER_BOT {
            return Err(GrantError::Full);
        }
        list.push(g.clone());
        self.save(&store)?;
        Ok(g)
    }

    /// Revoke every grant of `capability` (exact text) held by `grantee`.
    /// Only an owner key revokes. Returns how many were removed.
    pub fn revoke(
        &self,
        owner_key_id: &str,
        grantee: &str,
        capability: &str,
    ) -> Result<usize, GrantError> {
        if !self.approvers.has_key_id(owner_key_id) {
            return Err(GrantError::NotOwner(owner_key_id.to_string()));
        }
        let mut store = self.lock()?;
        let n = match store.grants.get_mut(grantee) {
            Some(list) => {
                let before = list.len();
                list.retain(|g| g.capability != capability);
                before - list.len()
            }
            None => 0,
        };
        self.save(&store)?;
        drop(store);
        self.journal.record(
            EVENT_REVOKE,
            json!({ "grantee": grantee, "by": owner_key_id, "capability": capability, "removed": n }),
        );
        Ok(n)
    }

    /// Remove every grant `grantee` holds from a controller (the grant set of
    /// a start order). The host calls this before it installs a new order's
    /// set, when a start fails and when the bot stops, so a bot never keeps a
    /// controller grant from an earlier or failed start. Owner and delegated
    /// grants are kept. Chained when anything was removed.
    ///
    /// # Errors
    ///
    /// [`GrantError`] when the store cannot be locked or saved.
    pub fn clear_controller_grants(&self, grantee: &str) -> Result<usize, GrantError> {
        let mut store = self.lock()?;
        let n = match store.grants.get_mut(grantee) {
            Some(list) => {
                let before = list.len();
                list.retain(|g| !matches!(g.grantor, Grantor::Controller { .. }));
                before - list.len()
            }
            None => 0,
        };
        if n == 0 {
            return Ok(0);
        }
        self.save(&store)?;
        drop(store);
        self.journal.record(
            EVENT_REVOKE,
            json!({ "grantee": grantee, "by": "controller-set", "removed": n }),
        );
        Ok(n)
    }

    /// Live grants of `grantee`.
    pub fn list(&self, grantee: &str, now: DateTime<Utc>) -> Vec<Grant> {
        self.store
            .lock()
            .map(|m| {
                m.grants
                    .get(grantee)
                    .map(|l| l.iter().filter(|g| g.live(now)).cloned().collect())
                    .unwrap_or_default()
            })
            .unwrap_or_default()
    }

    /// One use of `capability` on `object` by bot `grantee`.
    pub fn check(
        &self,
        grantee: &str,
        capability: &str,
        object: Option<&str>,
        now: DateTime<Utc>,
    ) -> GrantVerdict {
        if policy_floor(capability) == ApprovalClass::Never {
            return GrantVerdict::Deny {
                reason: format!("{capability} is a hard limit (never)"),
            };
        }
        let Ok(store) = self.store.lock() else {
            return GrantVerdict::Deny {
                reason: "grant store unavailable".into(),
            };
        };
        let best = store
            .grants
            .get(grantee)
            .into_iter()
            .flatten()
            .filter(|g| g.live(now) && g.covers(capability, object))
            .map(|g| g.class.max(policy_floor(capability)))
            .min();
        match best {
            None => GrantVerdict::Deny {
                reason: format!("{capability} is not granted (silence means no)"),
            },
            Some(ApprovalClass::Auto) => GrantVerdict::Allow,
            Some(ApprovalClass::Go) => GrantVerdict::NeedsGo {
                object: object.unwrap_or(capability).to_string(),
            },
            Some(ApprovalClass::Never) => GrantVerdict::Deny {
                reason: format!("{capability} is a hard limit (never)"),
            },
        }
    }

    /// A short digest of `grantee`'s live grant set (for directory records).
    pub fn digest(&self, grantee: &str, now: DateTime<Utc>) -> String {
        use sha2::{Digest, Sha256};
        let list = self.list(grantee, now);
        let v = serde_json::to_vec(&list).unwrap_or_default();
        clawft_types::project::canon::hex_encode(&Sha256::digest(&v)[..8])
    }
}

/// True when a grant expiring at `held` lasts at least until `wanted`
/// (`None` is "until revoked").
fn outlasts(held: Option<DateTime<Utc>>, wanted: Option<DateTime<Utc>>) -> bool {
    match (held, wanted) {
        (None, _) => true,
        (Some(_), None) => false,
        (Some(h), Some(w)) => w <= h,
    }
}

/// Record `go`'s nonce as used, refusing a replay. Runs only after the GO
/// verified, so a forgery cannot burn a nonce.
fn burn_go_nonce(
    used: &mut BTreeMap<String, DateTime<Utc>>,
    go: &SignedApproval,
    now: DateTime<Utc>,
) -> Result<(), GrantError> {
    let expires = DateTime::parse_from_rfc3339(&go.statement.expires_at)
        .map_err(|_| GrantError::NeedsGo("expires_at is malformed".into()))?
        .with_timezone(&Utc);
    if used.len() >= MAX_USED_GO_NONCES {
        used.retain(|_, exp| *exp > now);
    }
    if used.len() >= MAX_USED_GO_NONCES {
        return Err(GrantError::NeedsGo(
            "GO nonce store is full; refusing (fail closed)".into(),
        ));
    }
    if used.contains_key(&go.statement.nonce) {
        return Err(GrantError::NeedsGo(
            "this GO was already used (nonce replay)".into(),
        ));
    }
    used.insert(go.statement.nonce.clone(), expires);
    Ok(())
}
