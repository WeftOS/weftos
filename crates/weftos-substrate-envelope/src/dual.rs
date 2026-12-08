//! The Ed25519 + ML-DSA-65 dual-signed envelope (ADR-063 amendment 4).

use core::fmt;

use weftos_pq_sign::{DualSignature, MlDsa65SigningKey, RejectReason};

use crate::fields::{EnvelopeFields, EnvelopeSuite};
use crate::id::EnvelopeId;
use crate::{KeyRegistry, VerifyError};

/// The application context of envelope dual signatures. Both halves sign
/// `weftos_pq_sign::dual::bound_signing_bytes(PQ_CONTEXT, signing_bytes)`,
/// which separates envelope signatures from every other dual-signed object
/// in WeftOS. (Under the bound suite the ML-DSA-65 FIPS 204 context is
/// `weftos_pq_sign::dual::BOUND_DOMAIN`; this string is bound into the
/// message instead.)
pub const PQ_CONTEXT: &[u8] = b"weftos/substrate-envelope/v1";

/// The suite every dual envelope is signed under. It is bound into the
/// signing bytes, so the Ed25519 half cannot be lifted into an edge
/// envelope.
const SUITE: EnvelopeSuite = EnvelopeSuite::Ed25519MlDsa65V3;

/// An envelope signed with Ed25519 and ML-DSA-65, under
/// [`EnvelopeSuite::Ed25519MlDsa65V3`], with a bound v3 dual signature
/// (`weftos_pq_sign::SigSuite::Ed25519MlDsa65V3Bound`).
///
/// Every envelope a daemon authors uses this form (ADR-063 amendment 5).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DualEnvelope<'a> {
    fields: EnvelopeFields<'a>,
    id: EnvelopeId,
    signature: DualSignature,
}

impl<'a> DualEnvelope<'a> {
    /// Dual-sign `fields` with `ed` and `ml` under the bound v3 suite
    /// (`DualSignature::sign_bound` with [`PQ_CONTEXT`]).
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
        let signature = DualSignature::sign_bound(&signing_bytes, PQ_CONTEXT, ed, ml)
            .map_err(DualSignError)?;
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
    /// registered ML-DSA-65 key; then `DualSignature::verify_pq_required`,
    /// which accepts only the bound v3 suite with both halves verifying.
    /// There is no weaker verify path for this form: the legacy placeholder
    /// suite, the unbound v2 suite and a missing ML-DSA-65 half are all
    /// refused.
    ///
    /// Path ownership is not checked here: a dual-signing identity may hold
    /// grants beyond its own prefix (mesh bootstrap, capability tokens), so
    /// `apply_signed` applies the policy with [`crate::ownership`].
    ///
    /// # Errors
    ///
    /// - [`VerifyError::IdMismatch`], [`VerifyError::UnknownAuthor`] or
    ///   [`VerifyError::PqKeyMissing`] before any signature work.
    /// - [`VerifyError::PqLegacySuite`] for the legacy placeholder suite.
    /// - [`VerifyError::PqDowngrade`] for the unbound v2 suite.
    /// - [`VerifyError::PqHalfMissing`] when the ML-DSA-65 half is absent.
    /// - [`VerifyError::BadSignature`] when the Ed25519 half fails.
    /// - [`VerifyError::BadPostQuantumSignature`] when the ML-DSA-65 half
    ///   fails, and for any other refusal.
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
        self.signature
            .verify_pq_required(&signing_bytes, PQ_CONTEXT, &keys.ed25519, &ml_key)
            .map_err(verify_error)
    }
}

/// The [`VerifyError`] for a refused post-quantum check.
pub(crate) fn verify_error(reason: RejectReason) -> VerifyError {
    match reason {
        RejectReason::Ed25519 => VerifyError::BadSignature,
        RejectReason::MlDsa65 => VerifyError::BadPostQuantumSignature,
        RejectReason::PqAbsent => VerifyError::PqHalfMissing,
        RejectReason::LegacySuite => VerifyError::PqLegacySuite,
        // v2 does not bind its suite tag: weaker than the required v3.
        RejectReason::Downgrade | RejectReason::UnboundSuite => VerifyError::PqDowngrade,
        // Context (PQ_CONTEXT is well under 255 bytes), UnsupportedSuite
        // (not returned by verify_pq_required) and any later reason.
        _ => VerifyError::BadPostQuantumSignature,
    }
}

/// ML-DSA-65 signing failed while dual-signing an envelope.
///
/// Carries the `weftos-pq-sign` error as its source; never key material.
#[derive(Debug)]
pub struct DualSignError(weftos_pq_sign::Error);

impl DualSignError {
    pub(crate) fn from_pq(err: weftos_pq_sign::Error) -> Self {
        Self(err)
    }
}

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
