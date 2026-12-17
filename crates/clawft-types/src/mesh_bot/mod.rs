//! Mesh bots, Phase A wire types (PDR `docs/grok-build-fork/pdr-mesh-bots.md`
//! section 9; design note `docs/grok-build-fork/phase-a-design.md`).
//!
//! - [`uri`]: `weftos://mesh.bot.*` names.
//! - [`grant`]: capability grants and the Auto / GO / Never classes.
//! - [`approval`]: owner-signed approvals naming the exact object.
//! - [`record`]: directory records and the start order.

pub mod approval;
pub mod grant;
pub mod record;
pub mod uri;

pub use approval::{
    ApprovalDecision, ApprovalError, ApprovalStatement, ApproverEntry, ApproverSet, SignedApproval,
    object_digest,
};
pub use grant::{
    ApprovalClass, Grant, GrantRequest, GrantVerdict, Grantor, capability_matches, object_in_scope,
    policy_floor, validate_capability,
};
pub use record::{BotEngine, BotRecord, BotStartOrder, BotState};
pub use uri::{BotUri, BotUriError};

#[cfg(test)]
mod tests;
