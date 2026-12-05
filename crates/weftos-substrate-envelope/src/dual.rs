//! The Ed25519 + ML-DSA-65 dual-signed envelope (ADR-063 amendment 4).

use core::fmt;

use weftos_pq_sign::{DualSignature, MlDsa65SigningKey, PqStatus, RejectReason, SigSuite, Verdict};

use crate::fields::{EnvelopeFields, EnvelopeSuite};
use crate::id::EnvelopeId;
use crate::{KeyRegistry, VerifyError};

/// The FIPS 204 context string for the ML-DSA-65 half of envelope
/// signatures. Separates envelope signatures from every other dual-signed
/// object in WeftOS.
pub const PQ_CONTEXT: &[u8] = b"weftos/substrate-envelope/v1";

/// The suite every dual envelope is signed under. It is bound into the
/// signing bytes, so the Ed25519 half cannot be lifted into an edge
/// envelope.
const SUITE: EnvelopeSuite = EnvelopeSuite::Ed25519MlDsa65V2;

/// An envelope signed with Ed25519 and ML-DSA-65, under
/// [`EnvelopeSuite::Ed25519MlDsa65V2`].
///
/// Every envelope a daemon authors uses this form (ADR-063 amendment 5).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DualEnvelope<'a> {
    fields: EnvelopeFields<'a>,
    id: EnvelopeId,
    signature: DualSignature,
}

impl<'a> DualEnvelope<'a> {
    /// Dual-sign `fields` with `ed` and `ml`.
    ///
    /// # Errors
    ///
    /// [`DualSignError`] when ML-DSA-65 signing fails (the operating system
    /// RNG failed).
    pub fn sign(
        fields: EnvelopeFields<'a>,
        ed: &ed25519_dalek::SigningKey,
        ml: &MlDsa65SigningKey,
    ) -> Result<Self, DualSignError> {
        let signing_bytes = fields.to_signing_bytes(SUITE);
        let signature =
            DualSignature::sign(&signing_bytes, PQ_CONTEXT, ed, Some(ml)).map_err(DualSignError)?;
        Ok(Self {
            fields,
            id: EnvelopeId::from_bytes(*blake3::hash(&signing_bytes).as_bytes()),
            signature,
        })
    }

    /// Reassemble a received envelope from its parts. Nothing is checked
    /// until [`verify`](Self::verify).
    pub const fn from_parts(
        fields: EnvelopeFields<'a>,
        id: EnvelopeId,
        signature: DualSignature,
    ) -> Self {
        Self {
            fields,
            id,
            signature,
        }
    }

    /// The signed fields.
    pub const fn fields(&self) -> &EnvelopeFields<'a> {
        &self.fields
    }

    /// The carried id (not yet checked unless this envelope was verified).
    pub const fn id(&self) -> EnvelopeId {
        self.id
    }

    /// The dual signature.
    pub const fn signature(&self) -> &DualSignature {
        &self.signature
    }

    /// Verify the envelope against the trusted key registry.
    ///
    /// In order: recompute the id and compare (before any lookup or
    /// signature work); resolve the author through `registry`; require a
    /// registered ML-DSA-65 key; refuse the legacy placeholder suite and a
    /// missing post-quantum half; verify both halves, always passing the
    /// ML-DSA-65 key, and accept only `Verdict::Valid(PqStatus::Verified)`.
    /// There is no weaker verify path for this form.
    ///
    /// Path ownership is not checked here: a dual-signing identity may hold
    /// grants beyond its own prefix (mesh bootstrap, capability tokens), so
    /// `apply_signed` applies the policy with [`crate::ownership`].
    ///
    /// # Errors
    ///
    /// [`VerifyError::IdMismatch`], [`VerifyError::UnknownAuthor`],
    /// [`VerifyError::PqKeyMissing`], [`VerifyError::PqLegacySuite`],
    /// [`VerifyError::PqHalfMissing`], [`VerifyError::BadSignature`],
    /// [`VerifyError::BadPostQuantumSignature`], [`VerifyError::PqNotChecked`]
    /// or [`VerifyError::PqDowngrade`].
    pub fn verify<R: KeyRegistry + ?Sized>(&self, registry: &R) -> Result<(), VerifyError> {
        let signing_bytes = self.fields.to_signing_bytes(SUITE);
        if EnvelopeId::from_bytes(*blake3::hash(&signing_bytes).as_bytes()) != self.id {
            return Err(VerifyError::IdMismatch);
        }
        let keys = registry
            .author_keys(self.fields.author())
            .ok_or(VerifyError::UnknownAuthor)?;
        let Some(ml_key) = keys.ml_dsa65 else {
            return Err(VerifyError::PqKeyMissing);
        };
        match self.signature.suite {
            SigSuite::Ed25519MlDsa65V2 | SigSuite::Ed25519MlDsa65V3Bound => {}
            SigSuite::LegacyPlaceholderV1 => return Err(VerifyError::PqLegacySuite),
        }
        if self.signature.ml_dsa65.is_none() {
            return Err(VerifyError::PqHalfMissing);
        }
        let verdict =
            self.signature
                .verify(&signing_bytes, PQ_CONTEXT, &keys.ed25519, Some(&ml_key));
        match verdict {
            Verdict::Valid(PqStatus::Verified) => Ok(()),
            Verdict::Valid(PqStatus::Absent) => Err(VerifyError::PqHalfMissing),
            Verdict::Valid(PqStatus::LegacyPlaceholder) => Err(VerifyError::PqLegacySuite),
            Verdict::Valid(PqStatus::NotChecked) => Err(VerifyError::PqNotChecked),
            Verdict::Rejected(RejectReason::Ed25519) => Err(VerifyError::BadSignature),
            Verdict::Rejected(RejectReason::MlDsa65) => Err(VerifyError::BadPostQuantumSignature),
            Verdict::Rejected(RejectReason::Downgrade) => Err(VerifyError::PqDowngrade),
            Verdict::Rejected(RejectReason::PqAbsent) => Err(VerifyError::PqHalfMissing),
            Verdict::Rejected(RejectReason::LegacySuite) => Err(VerifyError::PqLegacySuite),
            // UnboundSuite, UnsupportedSuite, Context and any later reason.
            Verdict::Rejected(_) => Err(VerifyError::BadPostQuantumSignature),
        }
    }
}

/// ML-DSA-65 signing failed while dual-signing an envelope.
///
/// Carries the `weftos-pq-sign` error as its source; never key material.
#[derive(Debug)]
pub struct DualSignError(weftos_pq_sign::Error);

impl fmt::Display for DualSignError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("dual-signing the envelope failed")
    }
}

impl std::error::Error for DualSignError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.0)
    }
}
