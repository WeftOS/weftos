//! The package-less place path for kind `tapestry-leader` (engine-shape
//! option B).
//!
//! A leader has no signed package to fetch: the order carries the kind's manifest
//! body, which names the Tapestry binary and the principal. This module turns that
//! order into a [`VerifiedWorkload`]. It does not load anything; `place` continues
//! with the same governance, journal and lifecycle code every other kind uses.
//!
//! What it checks, in order:
//!
//! 1. the order routes to the `leader` adapter, and nothing in it contradicts a
//!    leader: no extra arguments (the adapter owns the argv), listener mode only;
//! 2. the body passes [`LeaderBody::parse`] (principal id, absolute binary path,
//!    environment allowlist, bounds) and the placed name is the principal id, which
//!    is also how the adapter names the instance;
//! 3. the governance gate admits `workload.place` for the **requester's** principal
//!    at operator-attested trust: see `leader_owner_permit`. The host's own gated
//!    `load` then checks the node's principal too.
//!
//! Whether the binary exists is the adapter's admission check, so a missing binary
//! is refused at `load` with its path.

use std::sync::Arc;

use serde_json::Value;

use super::host_service::{PlaceBody, WorkloadHostService, refuse};
use super::msg::{CtlRequest, Refusal, RefusalCode};
use crate::workload_governance::policy::ACTION_PLACE;
use crate::workload_kind::{LeaderBody, leader_workload};
use crate::workload_pkg::ManifestEnvelope;
use crate::workload_runtime::{LEADER_ID, RunMode, VerifiedWorkload, WorkloadHost};

impl WorkloadHostService {
    /// Validate and admit a package-less `tapestry-leader` order; see the module docs.
    pub(super) fn leader_order(
        &self,
        b: &PlaceBody,
        body: &Value,
        route: &str,
        host: &Arc<WorkloadHost>,
        req: &CtlRequest,
    ) -> Result<VerifiedWorkload, Refusal> {
        if route != LEADER_ID {
            return Err(refuse(
                RefusalCode::InvalidRequest,
                format!("a tapestry-leader order routes to the {LEADER_ID} adapter, not {route}"),
            ));
        }
        if !b.config.args.is_empty() || b.config.mode != RunMode::Listener {
            return Err(refuse(
                RefusalCode::InvalidRequest,
                "a leader takes no arguments and runs as a listener: the adapter owns its command line",
            ));
        }
        let principal = LeaderBody::parse(body)
            .map_err(|e| {
                refuse(
                    RefusalCode::InvalidRequest,
                    format!("tapestry-leader body: {e}"),
                )
            })?
            .principal;
        if principal != b.name {
            return Err(refuse(
                RefusalCode::InvalidRequest,
                "the placed name must be the leader's principal id",
            ));
        }
        let w = leader_workload(&ManifestEnvelope::new(
            crate::workload_kind::KIND_TAPESTRY_LEADER,
            body.clone(),
        ))
        .map_err(|e| {
            refuse(
                RefusalCode::InvalidRequest,
                format!("tapestry-leader body: {e}"),
            )
        })?;
        host.check_principal(&req.requester, ACTION_PLACE, &w)
            .map_err(|e| crate::workload_ctl::host_service::runtime_refusal(&e))?;
        Ok(w)
    }
}
