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
//! Only reasons that hold for that exact frame forever are terminal: an
//! envelope that does not verify, a path the leaf does not own, a seq at or
//! below its author's high-water mark, a malformed payload, a stamp older
//! than the backlog bound. A missing store or write policy, an unknown
//! author (enrollment race) and a future stamp may pass later, so they keep
//! the old behaviour: no commit, no reply, the connection closes.
//!
//! The refusal is Ed25519 only, like `PublishAck`: a tracked post-quantum
//! gap with the ACK (card 4d347001).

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

/// The terminal refusal for a substrate payload that did not decode or did
/// not match its signed frame. Every such payload is malformed for good.
pub fn ingest_refusal(err: &EnvelopeIngestError) -> RefusalReason {
    match err {
        EnvelopeIngestError::Verify(e) => verify_refusal(*e).unwrap_or(RefusalReason::MALFORMED),
        _ => RefusalReason::MALFORMED,
    }
}

/// The terminal refusal for a refused signed write, or `None` when the
/// refusal may pass on a retry.
///
/// An operation the kernel store does not take yet (append, remove) is not
/// terminal: a later daemon may apply it, so the leaf keeps the entry.
pub fn write_refusal(err: &SignedPublishError) -> Option<RefusalReason> {
    let denial = match err {
        SignedPublishError::UnsupportedOp(_) => return None,
        SignedPublishError::Denied(denial) => denial,
    };
    match denial.reason() {
        DenialReason::Verify(e) => verify_refusal(e),
        DenialReason::NonCanonicalPath | DenialReason::MalformedValue | DenialReason::UnsupportedOp => {
            Some(RefusalReason::MALFORMED)
        }
        DenialReason::MeshOwnedRequiresBootstrap | DenialReason::ForeignPrefix | DenialReason::Unowned => {
            Some(RefusalReason::NOT_OWNED)
        }
        DenialReason::StaleSeq { .. } => Some(RefusalReason::STALE_SEQ),
        // Too old only grows older; a future stamp comes into range.
        DenialReason::ClockSkew { ts_ms, now_ms } if ts_ms < now_ms => Some(RefusalReason::TOO_OLD),
        _ => None,
    }
}

fn verify_refusal(err: VerifyError) -> Option<RefusalReason> {
    match err {
        VerifyError::IdMismatch | VerifyError::BadSignature => Some(RefusalReason::BAD_SIGNATURE),
        VerifyError::PathNotOwned => Some(RefusalReason::NOT_OWNED),
        _ => None,
    }
}
