//! The `tapestry-leader` kind (engine-shape option B, owner decision 1 of
//! 2026-11-09): a Tapestry leader process that this node starts, health-checks
//! and restarts for one principal.
//!
//! Like [`computer`](super::computer) and [`project`](super::project), a leader
//! has no signed package: the binary is the operator's own Tapestry build, named
//! by absolute path. The manifest body is checked here ([`LeaderBody::parse`],
//! used by [`WorkloadKind::validate`]); [`WorkloadKind::load`] always refuses a
//! package directory, and the host builds the workload from the validated
//! envelope with [`leader_workload`].
//!
//! # Body
//!
//! ```json
//! { "binary": "/opt/tapestry/bin/tapestry",
//!   "principal": "bot-sales",
//!   "env_passthrough": ["HOME", "AGENT_API_KEY"],
//!   "grace_secs": 20,
//!   "startup_secs": 15 }
//! ```
//!
//! `principal` is the leader's `TAPESTRY_PRINCIPAL`. The adapter gives it its own
//! `TAPESTRY_HOME` and `TAPESTRY_LEADER_SOCKET` under the instance's runtime
//! directory, so no two principals share a session list. A body has no `home`:
//! only the operator's `tapestry-leaders.json` may move a leader's home, because
//! a placed order must not be able to point a leader at someone else's sessions.
//! The argv is fixed by the adapter (`agent leader --no-exit-on-disconnect`): the
//! body cannot add arguments, and in particular cannot ask for `--relay-on-demand`.
//!
//! `env_passthrough` lists the names of daemon environment variables the leader
//! may see; nothing else is inherited. The adapter forwards only names the
//! operator also listed in `env_allow` (`tapestry-leaders.json`), so a body cannot
//! reach a secret the operator did not offer. The `TAPESTRY_` prefix, `PATH`,
//! loader and allocator variables are never forwardable. The values never enter
//! the body, the journal or the chain.
//!
//! A leader keeps its sessions in its home directory, so
//! [`LeaderKind::migratable`] is `false`.

#[cfg(all(feature = "workload-runtime", feature = "mesh", unix))]
use std::path::Path;
use std::time::Duration;

use serde::{Deserialize, Serialize};

#[cfg(all(feature = "workload-runtime", feature = "mesh", unix))]
use clawft_types::placement::engine::{PlacementPolicy, WorkloadRequirements, WorkloadSpec};
#[cfg(all(feature = "workload-runtime", feature = "mesh", unix))]
use clawft_types::placement::{CapabilityId, MemoryDemand, Requirement};

#[cfg(all(feature = "workload-runtime", feature = "mesh", unix))]
use crate::workload_ctl::PlaneError;
#[cfg(all(feature = "workload-runtime", feature = "mesh", unix))]
use crate::workload_pkg::TrustAnchors;
use crate::workload_pkg::{ManifestEnvelope, ManifestError};
#[cfg(all(feature = "workload-runtime", feature = "mesh", unix))]
use crate::workload_runtime::{LeaderPayload, VerifiedWorkload, WorkloadSource};

#[cfg(all(feature = "workload-runtime", feature = "mesh", unix))]
use super::KindRegistry;
use super::WorkloadKind;

/// Manifest kind string.
pub const KIND_TAPESTRY_LEADER: &str = "tapestry-leader";

/// Capability the leader adapter advertises and this kind requires.
pub const CAP_LEADER_TAPESTRY: &str = "runtime.leader.tapestry";

/// Longest principal id.
pub const MAX_PRINCIPAL_LEN: usize = 64;
/// Longest path in a body.
pub const MAX_PATH_LEN: usize = 1024;
/// Most environment names one body may forward.
pub const MAX_PASSTHROUGH: usize = 32;
/// Longest environment variable name.
pub const MAX_ENV_NAME_LEN: usize = 64;
/// Default SIGTERM-to-SIGKILL grace, seconds.
pub const DEFAULT_GRACE_SECS: u64 = 20;
/// Longest SIGTERM-to-SIGKILL grace, seconds. A start or a stop holds the host's
/// instances lock for as long as it waits, so this bounds how long one leader can
/// stall every other instance verb on the node.
pub const MAX_GRACE_SECS: u64 = 30;
/// Default startup wait, seconds.
pub const DEFAULT_STARTUP_SECS: u64 = 15;
/// Longest startup wait, seconds (see [`MAX_GRACE_SECS`]).
pub const MAX_STARTUP_SECS: u64 = 30;

/// Variables the supervisor sets itself. They are the isolation between
/// principals (home, socket, principal id) or the supervisor's own switch for
/// its clients. The whole [`REFUSED_ENV_PREFIXES`] `TAPESTRY_` family is refused,
/// not only these four, because other `TAPESTRY_` names change what a leader does
/// (relay on demand, for one).
pub const SUPERVISOR_ENV: [&str; 4] = [
    "TAPESTRY_HOME",
    "TAPESTRY_LEADER_SOCKET",
    "TAPESTRY_PRINCIPAL",
    "TAPESTRY_LEADER_NO_SPAWN",
];

/// Name prefixes a leader is never given. The dynamic loader reads `LD_` and
/// `DYLD_` before the program runs (forwarding one would run someone else's code
/// inside the leader); `MALLOC_` tunes the allocator the same way; `TAPESTRY_` is
/// the leader's own configuration, which the supervisor owns.
pub const REFUSED_ENV_PREFIXES: [&str; 4] = ["LD_", "DYLD_", "MALLOC_", "TAPESTRY_"];

/// Names a leader is never given: the search path (a body must not choose which
/// programs a leader's tools resolve to) and the C library's loader hooks.
pub const REFUSED_ENV_NAMES: [&str; 5] =
    ["PATH", "GLIBC_TUNABLES", "GCONV_PATH", "LOCPATH", "NLSPATH"];

/// The validated `tapestry-leader` manifest body.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LeaderBody {
    /// Absolute path of the Tapestry binary (no shell, no search path).
    pub binary: String,
    /// The principal id (`[a-z0-9][a-z0-9_-]*`, at most 64 characters).
    pub principal: String,
    /// Names of daemon environment variables to forward.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub env_passthrough: Vec<String>,
    /// Seconds a stopping leader gets to write its journal entry and exit.
    #[serde(default = "default_grace")]
    pub grace_secs: u64,
    /// Seconds a start waits for the leader socket to answer.
    #[serde(default = "default_startup")]
    pub startup_secs: u64,
}

fn default_grace() -> u64 {
    DEFAULT_GRACE_SECS
}

fn default_startup() -> u64 {
    DEFAULT_STARTUP_SECS
}

fn invalid(msg: impl Into<String>) -> ManifestError {
    ManifestError::Invalid(msg.into())
}

fn clip(s: &str) -> String {
    s.chars().take(40).collect()
}

/// A principal id is a path component and a capability segment.
pub fn valid_principal(s: &str) -> bool {
    let b = s.as_bytes();
    !b.is_empty()
        && b.len() <= MAX_PRINCIPAL_LEN
        && (b[0].is_ascii_lowercase() || b[0].is_ascii_digit())
        && b.iter()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-' || *c == b'_')
}

/// An absolute path with no `.` or `..` component, no NUL and a bounded length.
/// Text only: nothing is read from the filesystem.
pub fn check_abs_path(what: &str, p: &str) -> Result<(), ManifestError> {
    if p.is_empty() || p.len() > MAX_PATH_LEN || p.contains('\0') {
        return Err(invalid(format!(
            "{what} must be a path of 1 to {MAX_PATH_LEN} characters"
        )));
    }
    let path = std::path::Path::new(p);
    if !path.is_absolute() {
        return Err(invalid(format!(
            "{what} {:?} must be an absolute path",
            clip(p)
        )));
    }
    // `Path::components` drops a `.` in the middle of a path, so look at the
    // text itself.
    if p.split('/').any(|seg| seg == "." || seg == "..") {
        return Err(invalid(format!(
            "{what} {:?} must not contain . or .. components",
            clip(p)
        )));
    }
    Ok(())
}

/// Shape and safety of one forwardable variable name. Used for a body's
/// `env_passthrough` and for the operator's `env_allow`.
///
/// # Errors
///
/// A name that is not upper case, is over-long, or is one a leader must never be
/// given ([`REFUSED_ENV_PREFIXES`], [`REFUSED_ENV_NAMES`]).
pub fn check_env_name(what: &str, n: &str) -> Result<(), ManifestError> {
    let b = n.as_bytes();
    let shape = !b.is_empty()
        && b.len() <= MAX_ENV_NAME_LEN
        && (b[0].is_ascii_uppercase() || b[0] == b'_')
        && b.iter()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || *c == b'_');
    if !shape {
        return Err(invalid(format!(
            "{what} is not an upper-case variable name"
        )));
    }
    if REFUSED_ENV_PREFIXES.iter().any(|p| n.starts_with(p)) || REFUSED_ENV_NAMES.contains(&n) {
        return Err(invalid(format!(
            "{what} {n} is set by the supervisor or changes how the program loads"
        )));
    }
    Ok(())
}

impl LeaderBody {
    /// Parse and validate a manifest body. A malformed body is refused with a
    /// reason, never defaulted.
    pub fn parse(body: &serde_json::Value) -> Result<Self, ManifestError> {
        let b: Self = serde_json::from_value(body.clone())
            .map_err(|e| ManifestError::Parse(format!("tapestry-leader body: {e}")))?;
        b.validate()?;
        Ok(b)
    }

    /// Check every field. Shape only; the adapter checks the binary on disk.
    pub fn validate(&self) -> Result<(), ManifestError> {
        if !valid_principal(&self.principal) {
            return Err(invalid(format!(
                "principal {:?} must match [a-z0-9][a-z0-9_-]* and be at most {MAX_PRINCIPAL_LEN} characters",
                clip(&self.principal)
            )));
        }
        check_abs_path("binary", &self.binary)?;
        if self.env_passthrough.len() > MAX_PASSTHROUGH {
            return Err(invalid(format!(
                "env_passthrough lists more than {MAX_PASSTHROUGH} names"
            )));
        }
        for (i, n) in self.env_passthrough.iter().enumerate() {
            check_env_name(&format!("env_passthrough[{i}]"), n)?;
            if self.env_passthrough[..i].contains(n) {
                return Err(invalid(format!("env_passthrough lists {n} twice")));
            }
        }
        if !(1..=MAX_GRACE_SECS).contains(&self.grace_secs) {
            return Err(invalid(format!("grace_secs must be 1 to {MAX_GRACE_SECS}")));
        }
        if !(1..=MAX_STARTUP_SECS).contains(&self.startup_secs) {
            return Err(invalid(format!(
                "startup_secs must be 1 to {MAX_STARTUP_SECS}"
            )));
        }
        Ok(())
    }

    /// The grace a stopping leader gets.
    pub fn grace(&self) -> Duration {
        Duration::from_secs(self.grace_secs)
    }

    /// The startup wait.
    pub fn startup_wait(&self) -> Duration {
        Duration::from_secs(self.startup_secs)
    }
}

/// Tapestry supervised leaders.
#[derive(Debug, Clone, Copy, Default)]
pub struct LeaderKind;

impl WorkloadKind for LeaderKind {
    fn id(&self) -> &'static str {
        KIND_TAPESTRY_LEADER
    }

    fn health(&self) -> super::HealthSpec {
        // A leader that stops answering its socket is replaced quickly; two
        // misses at five seconds leave room for one slow poll.
        super::HealthSpec {
            interval_ms: 5_000,
            miss_limit: 2,
        }
    }

    /// A leader's sessions live in its home directory on this node: never moved.
    fn migratable(&self) -> bool {
        false
    }

    fn validate(&self, envelope: &ManifestEnvelope) -> Result<(), ManifestError> {
        if envelope.kind != KIND_TAPESTRY_LEADER {
            return Err(invalid(format!(
                "kind {:?} is not {KIND_TAPESTRY_LEADER:?}",
                clip(&envelope.kind)
            )));
        }
        LeaderBody::parse(&envelope.body).map(|_| ())
    }

    #[cfg(all(feature = "workload-runtime", feature = "mesh", unix))]
    fn load(
        &self,
        _package_dir: &Path,
        _anchors: &TrustAnchors,
        _kinds: &KindRegistry,
    ) -> Result<VerifiedWorkload, PlaneError> {
        Err(PlaneError::Package(
            "tapestry-leader workloads have no signed package: the host builds them from a validated \
             manifest (`leader_workload`)"
                .into(),
        ))
    }

    #[cfg(all(feature = "workload-runtime", feature = "mesh", unix))]
    fn spec(&self, workload: &VerifiedWorkload) -> Result<WorkloadSpec, String> {
        if !matches!(workload.source, WorkloadSource::Leader(_)) {
            return Err("not a tapestry-leader workload".into());
        }
        let id = CapabilityId::new(CAP_LEADER_TAPESTRY).map_err(|e| e.to_string())?;
        let spec = WorkloadSpec {
            kind: workload.kind.clone(),
            name: workload.id.clone(),
            requirements: WorkloadRequirements {
                common: vec![Requirement::exact(id)],
                variants: Vec::new(),
                memory: MemoryDemand::default(),
            },
            policy: PlacementPolicy::default(),
        };
        spec.validate().map_err(|e| e.to_string())?;
        Ok(spec)
    }

    #[cfg(all(feature = "workload-runtime", feature = "mesh", unix))]
    fn adapters(&self) -> &'static [&'static str] {
        &["leader"]
    }
}

/// Build the workload for a validated `tapestry-leader` envelope. Authority is
/// the operator's own declaration, so this refuses anything but a
/// `tapestry-leader` envelope whose body passes [`LeaderBody::parse`].
#[cfg(all(feature = "workload-runtime", feature = "mesh", unix))]
pub fn leader_workload(envelope: &ManifestEnvelope) -> Result<VerifiedWorkload, ManifestError> {
    LeaderKind.validate(envelope)?;
    let b = LeaderBody::parse(&envelope.body)?;
    let (grace, startup_wait) = (b.grace(), b.startup_wait());
    Ok(VerifiedWorkload {
        kind: KIND_TAPESTRY_LEADER.to_string(),
        id: b.principal.clone(),
        version: "1".to_string(),
        source: WorkloadSource::Leader(Box::new(LeaderPayload {
            binary: b.binary.into(),
            principal: b.principal,
            env_passthrough: b.env_passthrough,
            grace,
            startup_wait,
        })),
    })
}
