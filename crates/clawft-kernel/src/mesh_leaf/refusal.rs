//! Terminal refusal of a certified leaf frame (card e965610d).
//!
//! A leaf replays the oldest entry of its durable journal until the parent
//! ACKs it, so a frame the parent will never accept used to block every
//! later entry and was retried, and chained as a denial, on each
//! reconnect. When a frame that passed [`LeafIngress::prepare`] is refused
//! for a reason that cannot change on a retry, the parent instead commits
//! the replay floor at that frame with the refusal recorded and answers
//! with a machine-signed `WLR1` [`PublishRefusal`]. The leaf verifies it
//! like an ACK and drops the entry; a resend of the frame is
//! [`Prepare::Refused`](super::Prepare::Refused) and gets the same refusal
//! again, never a second apply.
//!
//! The leaf deletes the write on a refusal, so only reasons that hold for
//! that exact frame forever, whatever the daemon's version, config or
//! clock, are terminal ([`write_refusal`]): a path the leaf does not own, a
//! seq at or below its author's applied high-water mark, a stamp older
//! than the backlog bound once the daemon clock has settled. Everything
//! else keeps the old behaviour: no commit, no reply, the connection
//! closes, the leaf keeps the entry, and the wedge is chained once as
//! [`STUCK_EVENT`].
//!
//! The refusal is Ed25519 only, like `PublishAck`: a tracked post-quantum
//! gap with the ACK (card 4d347001).

use std::time::Duration;

use clawft_substrate::DenialReason;
use clawft_substrate::signed::weftos_substrate_envelope::VerifyError;
use weftos_leaf_types::link::{PublishRefusal, RefusalReason, SignedPublish};

use super::envelope::EnvelopeIngestError;
use super::{LeafError, LeafIngress};
use crate::substrate_service::SignedPublishError;

impl LeafIngress {
    /// Commit the replay floor at `frame` as refused for `reason` and sign
    /// the refusal to send. Call only where [`LeafIngress::commit`] would
    /// be called: after [`LeafIngress::prepare`] returned `Prepare::New`,
    /// holding [`LeafIngress::lock`].
    ///
    /// # Errors
    ///
    /// As [`LeafIngress::commit`]; send nothing then, so the leaf keeps
    /// the entry and retries.
    pub fn refuse(&self, frame: &SignedPublish, reason: RefusalReason) -> Result<PublishRefusal, LeafError> {
        self.write_floor(frame, Some(reason))?;
        Ok(self.refusal(frame, reason))
    }

    /// The machine-signed refusal of `frame`, for a frame already refused
    /// (`Prepare::Refused`).
    pub fn refusal(&self, frame: &SignedPublish, reason: RefusalReason) -> PublishRefusal {
        PublishRefusal::sign(&self.machine_key, frame, reason)
    }
}

/// Chain event kind (source `mesh`) for a frame refused for good: one per
/// refused frame, when the floor commits (ADR-022 mandatory audit). A
/// resend is [`Prepare::Refused`](super::Prepare::Refused) and is answered
/// from the floor, so it never chains a second one.
pub const FRAME_REFUSED_EVENT: &str = "leaf.frame.refused";

/// The [`FRAME_REFUSED_EVENT`] payload: leaf id, frame seq, frame digest
/// (hex) and reason. Never payload bytes or key material.
pub fn refused_event(frame: &SignedPublish, reason: RefusalReason) -> serde_json::Value {
    serde_json::json!({
        "leaf_id": frame.cert.leaf_id(),
        "seq": frame.seq,
        "frame_digest": hex::encode(frame.digest()),
        "reason": reason.name(),
        "reason_code": reason.code(),
    })
}

/// The terminal refusal for a refused signed write, or `None` when the
/// refusal may pass on a retry (the frame is then kept, see
/// [`STUCK_EVENT`]).
///
/// The outer WLF1 signature already proves the leaf wrote the frame, so a
/// payload the daemon cannot use is version skew between leaf and daemon
/// code, not an attack, and a later daemon may accept it. Terminal only:
///
/// - `PathNotOwned`: the author's own prefix is fixed by its certificate.
/// - `StaleSeq`: at or below the author's applied high-water mark, with
///   the envelope id not remembered as applied.
/// - `ClockSkew` in the past (`TOO_OLD`): a stamp only grows older.
///
/// Everything else is not: an id or signature that does not verify, an
/// operation the store does not take yet (append, remove), a value or path
/// form the daemon refuses, an ownership rule that depends on grants or
/// the bootstrap identity, an unknown author, a future stamp.
pub fn write_refusal(err: &SignedPublishError, clock: DaemonClock) -> Option<RefusalReason> {
    match err {
        SignedPublishError::UnsupportedOp(_) => None,
        SignedPublishError::Denied(denial) => denial_refusal(denial.reason(), clock),
    }
}

/// [`write_refusal`] for a gate denial of `reason`.
pub fn denial_refusal(reason: DenialReason, clock: DaemonClock) -> Option<RefusalReason> {
    match reason {
        DenialReason::Verify(VerifyError::PathNotOwned) => Some(RefusalReason::NOT_OWNED),
        DenialReason::StaleSeq { .. } => Some(RefusalReason::STALE_SEQ),
        // Too old only grows older, once the daemon's own clock can be
        // trusted; a future stamp comes into range.
        DenialReason::ClockSkew { ts_ms, now_ms } if ts_ms < now_ms && clock == DaemonClock::Settled => {
            Some(RefusalReason::TOO_OLD)
        }
        _ => None,
    }
}

/// Whether the daemon trusts its own wall clock to call a stamp too old.
///
/// A host that just booted may not have synced its clock yet: a clock that
/// starts far ahead and steps back would make fresh journal entries look
/// older than the backlog bound. The daemon has no clock-synced signal of
/// its own (its mesh `ClockSource` is always `Local`), so it waits out a
/// window after boot. A clock that steps forward by more than the backlog
/// bound (24 h) after the window still drops entries: a documented risk
/// (ADR-063, Leaf robustness).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DaemonClock {
    /// Within [`DaemonClock::SETTLE`] of boot: `too_old` is not terminal.
    Settling,
    /// Past the window: `too_old` is terminal.
    Settled,
}

impl DaemonClock {
    /// How long after boot the daemon distrusts its own wall clock.
    pub const SETTLE: Duration = Duration::from_secs(10 * 60);

    /// The clock state `uptime` after boot.
    pub fn after(uptime: Duration) -> Self {
        if uptime < Self::SETTLE { Self::Settling } else { Self::Settled }
    }
}

/// Chain event kind (source `mesh`) for a frame left at the head of the
/// leaf's journal by a non-terminal refusal: no floor commit, no reply, the
/// leaf retries it. Chained at most once per (leaf, seq) per hour and
/// within a budget ([`super::stuck::StuckFrames`]).
pub const STUCK_EVENT: &str = "leaf.frame.stuck";

/// Why a frame is stuck, as a stable code for [`STUCK_EVENT`].
pub fn ingest_stuck_reason(err: &EnvelopeIngestError) -> &'static str {
    match err {
        EnvelopeIngestError::NotSubstrateTarget => "not_substrate_target",
        EnvelopeIngestError::Decode(_) => "payload_decode",
        EnvelopeIngestError::AuthorMismatch => "author_mismatch",
        EnvelopeIngestError::PathMismatch => "path_mismatch",
        EnvelopeIngestError::Verify(_) => "verify_failed",
    }
}
