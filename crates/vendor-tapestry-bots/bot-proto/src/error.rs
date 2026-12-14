//! Wire error codes, each with a stable string, and the error reply shape.
//!
//! Local validation errors live next to the types they check (`delivery`, `task`, `routine`
//! and so on); this module is the closed set of codes a host may put on the wire.

use serde::{Deserialize, Serialize};

use crate::wire_enum;

wire_enum! {
    /// A failure a host reports on the wire. The string is stable within a major version.
    pub enum ErrorCode {
        /// A repeated send nonce arrived with a different input digest (GW-5): a client bug or a replay.
        NonceDigestMismatch = "nonce_digest_mismatch",
        /// A request failed validation; the reply names the field (UI-11).
        ValidationFailed = "validation_failed",
        /// Approvals cannot be resolved in this conversation (AR-11, GR-17); do it from a direct chat.
        ApprovalsUnavailableHere = "approvals_unavailable_here",
        /// The conversation is over its hard size limit (TS-9). A dead end for retry (TR-8c).
        ConversationTooLarge = "conversation_too_large",
        /// Another held action is waiting for the owner (AR-6).
        AnotherActionWaiting = "another_action_waiting",
        /// The method is not in the registry (GW-3).
        UnknownMethod = "unknown_method",
        /// The method exists but is not offered in v1 (for example multi-person sharing, R16).
        NotInV1 = "not_in_v1",
        /// The named object does not exist.
        NotFound = "not_found",
        /// The caller's capability does not cover this request.
        NotPermitted = "not_permitted",
        /// A write came from a stale generation (TS-6, TR-19).
        StaleGeneration = "stale_generation",
        /// The approval is from an older user-message epoch or host generation (AR-9).
        EpochMoved = "epoch_moved",
        /// The card or approval has expired (UI-12, AR-8).
        Expired = "expired",
        /// A state change that the state machine does not allow (for example TK-9).
        IllegalTransition = "illegal_transition",
        /// The input was empty (TR-19).
        EmptyInput = "empty_input",
        /// The host is quiescing for an upgrade; retry after it returns (GW-11, TR-7).
        Quiescing = "quiescing",
        /// A text field was over its limit.
        TooLong = "too_long",
        /// A memory change cited no evidence (ME-12).
        MissingEvidence = "missing_evidence",
        /// The schedule did not parse (RT-1, RT-2).
        InvalidSchedule = "invalid_schedule",
        /// The capability is not offered by this host (GW-1).
        CapabilityMissing = "capability_missing",
        /// The record names a principal the deployment's policy does not admit (v1: anyone but
        /// the owner). The record itself was well formed.
        PrincipalNotAdmitted = "principal_not_admitted",
        /// The target lane is at capacity (GW-13). Nothing already accepted was dropped.
        QueueFull = "queue_full",
        /// A steer named a run or child that is not running (GW-19).
        NotRunning = "not_running",
        /// The lease's fencing token is older than the current one (GW-15, TS-15).
        StaleFence = "stale_fence",
        /// An internal failure; the request may be retried with the same nonce.
        Internal = "internal",
    }
}

impl ErrorCode {
    /// Whether a client may retry the same request (with the same nonce) after this code.
    ///
    /// `conversation_too_large` is a dead end for retry (TS-9, TR-8c); validation and mismatch
    /// errors will not change on retry.
    #[must_use]
    pub const fn is_retryable(self) -> bool {
        matches!(self, ErrorCode::Quiescing | ErrorCode::Internal)
    }
}

/// The body of a failed request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorReply {
    /// The stable code.
    pub code: ErrorCode,
    /// A short human-readable message; never contains a secret value (SE-12).
    pub message: String,
    /// The offending field, when the error is about one field (UI-11).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field: Option<String>,
    /// The allowed alternatives, when the error is about a choice (UI-11 names the allowed types).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_have_unique_strings() {
        let mut seen: Vec<&str> = ErrorCode::ALL.iter().map(|c| c.as_str()).collect();
        seen.sort_unstable();
        let before = seen.len();
        seen.dedup();
        assert_eq!(before, seen.len());
    }

    #[test]
    fn too_large_is_a_dead_end() {
        assert!(!ErrorCode::ConversationTooLarge.is_retryable());
        assert!(ErrorCode::Quiescing.is_retryable());
    }
}
