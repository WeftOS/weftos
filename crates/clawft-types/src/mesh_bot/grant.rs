//! Capability grants and the three standing-approval classes (owner decision
//! 1, PDR O6 and MB-16/MB-17).
//!
//! - [`ApprovalClass::Auto`]: allowed while the grant is valid.
//! - [`ApprovalClass::Go`]: allowed only with an owner GO that names the
//!   exact object.
//! - [`ApprovalClass::Never`]: no grant lifts it.
//!
//! Silence means no: a capability nobody granted is denied. The policy
//! floor ([`policy_floor`]) is fixed in code; a grant can raise a class
//! (`auto` to `go`) but never lower it, and a `never` capability cannot be
//! granted at all.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

/// Standing-approval class of a capability.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalClass {
    /// Allowed while granted.
    Auto,
    /// Needs an owner GO naming the object, every time.
    Go,
    /// Never allowed through a grant.
    Never,
}

impl ApprovalClass {
    /// Wire spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Go => "go",
            Self::Never => "never",
        }
    }
}

/// Capabilities no grant lifts (MB-17, PDR O6 "Never").
pub const NEVER: &[&str] = &[
    "repo.trunk.write",
    "approvals.edit",
    "permissions.edit",
    "claude_md.edit",
    "diff_gate.owner_approved",
    "prompt.answer_other",
    "release.sign",
    "credentials.write",
];

/// Capabilities that always need a GO naming the object (PDR O6
/// "GO-naming-the-object"), whatever class a grant asks for.
pub const GO: &[&str] = &[
    "merge.protected",
    "release.cut",
    "deploy.production",
    "db.production",
    "grant.write",
    "account.write",
    "client.send",
    "checkout.fast_forward",
    "bot.spawn",
];

/// Longest capability name.
pub const MAX_CAPABILITY_LEN: usize = 128;

/// Why a capability name is malformed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("capability {0:?} must be dot-separated [a-z0-9_-] segments, optionally ending in '.*'")]
pub struct BadCapability(pub String);

/// Validate a capability name or pattern (`fs.scope.*`).
pub fn validate_capability(c: &str) -> Result<(), BadCapability> {
    let bad = || BadCapability(c.chars().take(MAX_CAPABILITY_LEN).collect());
    if c.is_empty() || c.len() > MAX_CAPABILITY_LEN {
        return Err(bad());
    }
    let body = c.strip_suffix(".*").unwrap_or(c);
    for seg in body.split('.') {
        let ok = !seg.is_empty()
            && seg
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-');
        if !ok {
            return Err(bad());
        }
    }
    Ok(())
}

/// Whether pattern `pat` (exact, or a prefix ending in `.*`) covers `cap`.
pub fn capability_matches(pat: &str, cap: &str) -> bool {
    match pat.strip_suffix(".*") {
        Some(prefix) => {
            cap.len() > prefix.len()
                && cap.starts_with(prefix)
                && cap.as_bytes()[prefix.len()] == b'.'
        }
        None => pat == cap,
    }
}

fn listed(list: &[&str], cap: &str) -> bool {
    list.iter().any(|l| *l == cap || capability_matches(l, cap))
}

/// The lowest class `cap` may have. For a pattern, the strictest class of
/// anything it could cover (`*`-patterns over a `never` or `go` name are
/// raised accordingly), so a wildcard grant never sneaks under the floor.
pub fn policy_floor(cap: &str) -> ApprovalClass {
    let covers =
        |list: &[&str]| listed(list, cap) || list.iter().any(|l| capability_matches(cap, l));
    if covers(NEVER) {
        ApprovalClass::Never
    } else if covers(GO) {
        ApprovalClass::Go
    } else {
        ApprovalClass::Auto
    }
}

/// Who issued a grant.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Grantor {
    /// An owner key from the node's approver set.
    Owner {
        /// Key id of the owner key.
        key_id: String,
    },
    /// Another bot delegating part of its own grants.
    Bot {
        /// Key id of the granting bot.
        key_id: String,
    },
    /// A start order from a controller node: an Admin caller on that node,
    /// sent on the signed `workload.ctl` wire, and accepted only because this
    /// node lists that node's key as a controller and pins its tier.
    Controller {
        /// Node id of the controller.
        node_id: String,
    },
}

impl Grantor {
    /// Key id of the grantor.
    pub fn key_id(&self) -> &str {
        match self {
            Self::Owner { key_id } | Self::Bot { key_id } => key_id,
            Self::Controller { node_id } => node_id,
        }
    }
}

/// One grant held by a bot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Grant {
    /// Capability name or `prefix.*` pattern.
    pub capability: String,
    /// Class after the policy floor was applied.
    pub class: ApprovalClass,
    /// Optional object scope (a path prefix, a project id, a branch).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub object_scope: Option<String>,
    /// When it lapses; `None` until revoked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<DateTime<Utc>>,
    /// Who granted it.
    pub grantor: Grantor,
    /// When.
    pub granted_at: DateTime<Utc>,
}

impl Grant {
    /// True when the grant is in force at `now`.
    pub fn live(&self, now: DateTime<Utc>) -> bool {
        self.expires_at.is_none_or(|t| now < t)
    }

    /// True when the grant covers `cap` on `object`. A scoped grant covers
    /// only [`object_in_scope`] objects.
    pub fn covers(&self, cap: &str, object: Option<&str>) -> bool {
        if !capability_matches(&self.capability, cap) {
            return false;
        }
        match (&self.object_scope, object) {
            (None, _) => true,
            (Some(scope), Some(obj)) => object_in_scope(scope, obj),
            (Some(_), None) => false,
        }
    }
}

/// Whether `object` lies inside `scope`: equal to it, or below it at a `/`,
/// `.` or `:` boundary (`/work/a` covers `/work/a/x`, not `/work/ab`). An
/// object with a `..` path segment is never in scope, so a scoped grant
/// cannot be widened by climbing out of it.
pub fn object_in_scope(scope: &str, object: &str) -> bool {
    if scope.is_empty() || object.split(['/', '\\']).any(|seg| seg == "..") {
        return false;
    }
    let Some(rest) = object.strip_prefix(scope) else {
        return false;
    };
    rest.is_empty() || scope.ends_with(['/', '.', ':']) || rest.starts_with(['/', '.', ':'])
}

/// A grant as requested (before the registry applies the floor and stamps
/// the grantor and time).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GrantRequest {
    /// Capability name or pattern.
    pub capability: String,
    /// Requested class; raised to the floor. Defaults to `auto`.
    #[serde(default = "auto")]
    pub class: ApprovalClass,
    /// Optional object scope.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub object_scope: Option<String>,
    /// Optional expiry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<DateTime<Utc>>,
}

fn auto() -> ApprovalClass {
    ApprovalClass::Auto
}

impl GrantRequest {
    /// An `auto` grant for `capability` with no scope or expiry.
    pub fn auto(capability: &str) -> Self {
        Self {
            capability: capability.to_string(),
            class: ApprovalClass::Auto,
            object_scope: None,
            expires_at: None,
        }
    }
}

/// What the grant registry says about one use of a capability.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "verdict", rename_all = "snake_case")]
pub enum GrantVerdict {
    /// Granted as `auto`.
    Allow,
    /// Granted as `go`: needs an owner GO naming `object`.
    NeedsGo {
        /// The object the GO must name.
        object: String,
    },
    /// Not granted, expired or `never`.
    Deny {
        /// Why.
        reason: String,
    },
}
