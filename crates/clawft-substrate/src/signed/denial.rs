//! Denials of signed writes and where they are reported.

use std::fmt;

use parking_lot::Mutex;
use weftos_substrate_envelope::{EnvelopeFields, EnvelopeId, VerifyError};

/// ExoChain event kind for a refused signed write (ADR-022).
pub const WRITE_DENIED_EVENT: &str = "substrate.write.denied";

/// Why a signed write was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum DenialReason {
    /// The envelope failed verification.
    Verify(VerifyError),
    /// The path has an empty, `.` or `..` segment, or a trailing `/`.
    NonCanonicalPath,
    /// The path is in the mesh-owned `acl` or `cluster` subtree and the
    /// author is not the mesh bootstrap identity.
    MeshOwnedRequiresBootstrap,
    /// The path is under another identity's `substrate/<id>/` prefix and no
    /// explicit grant covers it.
    ForeignPrefix,
    /// The path is under no `substrate/<id>/` prefix and no explicit grant
    /// covers it.
    Unowned,
    /// `ts_ms` lies outside the skew bound around the caller's clock.
    ClockSkew {
        /// The envelope's timestamp.
        ts_ms: u64,
        /// The caller's clock.
        now_ms: u64,
    },
    /// `seq` is not above the author's high-water mark.
    StaleSeq {
        /// The envelope's seq.
        seq: u64,
        /// The highest seq applied from this author.
        high_water: u64,
    },
    /// The value bytes are not valid JSON.
    MalformedValue,
    /// The delta's operation has no [`StateDelta`](crate::StateDelta)
    /// equivalent.
    UnsupportedOp,
}

impl DenialReason {
    /// A stable, machine-readable name for the reason, for audit records.
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            Self::Verify(_) => "verify_failed",
            Self::NonCanonicalPath => "non_canonical_path",
            Self::MeshOwnedRequiresBootstrap => "mesh_owned_requires_bootstrap",
            Self::ForeignPrefix => "foreign_prefix",
            Self::Unowned => "unowned",
            Self::ClockSkew { .. } => "clock_skew",
            Self::StaleSeq { .. } => "stale_seq",
            Self::MalformedValue => "malformed_value",
            Self::UnsupportedOp => "unsupported_op",
        }
    }
}

impl fmt::Display for DenialReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Verify(err) => write!(f, "verification failed: {err}"),
            Self::NonCanonicalPath => f.write_str("path is not canonical"),
            Self::MeshOwnedRequiresBootstrap => {
                f.write_str("mesh-owned path requires the mesh bootstrap identity")
            }
            Self::ForeignPrefix => f.write_str("path is under another identity's prefix"),
            Self::Unowned => f.write_str("path is under no identity's prefix"),
            Self::ClockSkew { ts_ms, now_ms } => {
                write!(f, "ts_ms {ts_ms} is outside the skew bound of now {now_ms}")
            }
            Self::StaleSeq { seq, high_water } => {
                write!(f, "seq {seq} is not above high-water mark {high_water}")
            }
            Self::MalformedValue => f.write_str("value bytes are not valid json"),
            Self::UnsupportedOp => f.write_str("delta operation is not supported"),
        }
    }
}

/// A refused signed write, for the audit trail.
///
/// Carries no key or signature material. When verification failed, the id
/// and author are as claimed by the envelope, not proven.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct WriteDenied {
    reason: DenialReason,
    envelope_id: EnvelopeId,
    author: String,
    path: String,
}

impl WriteDenied {
    pub(super) fn new(
        reason: DenialReason,
        envelope_id: EnvelopeId,
        fields: &EnvelopeFields<'_>,
    ) -> Self {
        Self {
            reason,
            envelope_id,
            author: fields.author().to_owned(),
            path: fields.delta().path().to_owned(),
        }
    }

    /// Why the write was refused.
    pub fn reason(&self) -> DenialReason {
        self.reason
    }

    /// The envelope's carried id.
    pub fn envelope_id(&self) -> EnvelopeId {
        self.envelope_id
    }

    /// The envelope's author node id.
    pub fn author(&self) -> &str {
        &self.author
    }

    /// The path the envelope targeted.
    pub fn path(&self) -> &str {
        &self.path
    }

    /// Whether the envelope's id and author were proven by a verified
    /// signature. False when verification failed before or at the
    /// signature check: the id and author are then only what the envelope
    /// claimed. An edge envelope refused for its path
    /// ([`VerifyError::PathNotOwned`]) was checked after its signature
    /// verified, so its identity is proven.
    #[must_use]
    pub fn identity_proven(&self) -> bool {
        match self.reason {
            DenialReason::Verify(err) => err == VerifyError::PathNotOwned,
            _ => true,
        }
    }

    /// The [`WRITE_DENIED_EVENT`] chain payload: envelope id, author, path
    /// and reason, and whether the id and author are proven or only
    /// claimed. Never key material, signatures or value bytes.
    #[must_use]
    pub fn chain_payload(&self) -> serde_json::Value {
        serde_json::json!({
            "envelope_id": self.envelope_id.to_string(),
            "author": self.author,
            "path": self.path,
            "reason": self.reason.to_string(),
            "code": self.reason.code(),
            "identity": if self.identity_proven() { "verified" } else { "claimed" },
        })
    }
}

impl fmt::Display for WriteDenied {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "signed write {} by {} to {} denied: {}",
            self.envelope_id, self.author, self.path, self.reason
        )
    }
}

impl std::error::Error for WriteDenied {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match &self.reason {
            DenialReason::Verify(err) => Some(err),
            _ => None,
        }
    }
}

/// Receives every [`WriteDenied`] from [`Substrate::apply_signed`].
///
/// Called after the substrate's locks are released. The kernel implements
/// it to emit `substrate.write.denied` (ADR-022).
pub trait DenialSink {
    /// Record one denial.
    fn denied(&self, denial: &WriteDenied);
}

/// A [`DenialSink`] that drops every denial.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct NoopDenialSink;

impl DenialSink for NoopDenialSink {
    fn denied(&self, _denial: &WriteDenied) {}
}

/// A [`DenialSink`] that keeps every denial in memory, for tests.
#[derive(Debug, Default)]
pub struct RecordingDenialSink {
    denials: Mutex<Vec<WriteDenied>>,
}

impl RecordingDenialSink {
    /// An empty sink.
    pub fn new() -> Self {
        Self::default()
    }

    /// The denials recorded so far, oldest first.
    pub fn denials(&self) -> Vec<WriteDenied> {
        self.denials.lock().clone()
    }

    /// Remove and return the denials recorded so far.
    pub fn take(&self) -> Vec<WriteDenied> {
        std::mem::take(&mut *self.denials.lock())
    }
}

impl DenialSink for RecordingDenialSink {
    fn denied(&self, denial: &WriteDenied) {
        self.denials.lock().push(denial.clone());
    }
}
