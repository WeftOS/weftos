//! Signed, content-addressed envelope for substrate writes (ADR-063).
//!
//! Every substrate delta that crosses a trust boundary is wrapped in an
//! envelope that names its author (a full kernel node id), carries a
//! per-author `seq` and a wall clock `ts_ms`, and is signed over a fixed,
//! length-prefixed encoding called the *signing bytes* (see
//! [`EnvelopeFields`]). The signature suite is a line of the signing bytes
//! ([`EnvelopeSuite`]). The envelope id is the BLAKE3 hash of those bytes
//! ([`EnvelopeId`]).
//!
//! Two forms exist:
//!
//! - [`EdgeEnvelope`]: Ed25519 only, for authors the registry marks as
//!   constrained edge identities, writing their own prefix. Signing needs
//!   no allocator; the caller supplies the scratch buffer. This form is
//!   classical-only (ADR-063 amendment 5 records it as a tracked
//!   post-quantum gap).
//! - `DualEnvelope` (feature `std`): a `weftos_pq_sign::DualSignature`
//!   (Ed25519 + ML-DSA-65). It verifies only when the ML-DSA-65 half
//!   verified under the author's registered ML-DSA-65 key.
//!
//! Verification (feature `std`) always recomputes the id first and rejects a
//! mismatch before any key lookup or signature check, then resolves the
//! author through a `KeyRegistry`. A key carried in a message is never
//! trusted.
//!
//! The path-ownership helpers in [`ownership`] are the single
//! implementation the RPC gate and `apply_signed` share (amendment 6).
//!
//! `RelayEnvelope` (feature `std`) is the relay seal (ADR-063 E5): a
//! daemon that forwards another author's envelope across a node boundary
//! dual-signs a seal that binds the inner envelope's id, author and suite.
//! The relay vouches for faithful relay; the inner envelope keeps its own
//! signature, so the relay cannot forge the author.
//!
//! [`compact`] is the wire form an edge publisher sends: magic, version,
//! the signing bytes verbatim and the signature, with no public key
//! (amendment 2). It encodes and decodes with no allocator.
//!
//! # Features
//!
//! - `std` (default): enables `alloc`, the dual-signed form, the key
//!   registry and verification of both forms.
//! - `alloc`: owned signing bytes, allocating edge signing and
//!   [`ownership::required_path_prefix`].
//! - neither: signing-bytes encoding and parsing, [`EnvelopeId`], edge
//!   signing into a caller buffer, the compact form and the
//!   allocation-free ownership checks.

#![cfg_attr(not(feature = "std"), no_std)]
#![forbid(unsafe_code)]

#[cfg(feature = "alloc")]
extern crate alloc;

pub mod compact;
mod edge;
mod fields;
mod id;
pub mod ownership;

#[cfg(feature = "std")]
mod dual;
#[cfg(feature = "std")]
mod registry;
#[cfg(feature = "std")]
mod relay;

pub use edge::EdgeEnvelope;
pub use fields::{
    AUTHOR_ID_LEN, DeltaOp, DeltaRef, EnvelopeFields, EnvelopeSuite, Field, FieldError,
    SIGNING_TAG, Stamp,
};
pub use id::{EnvelopeId, ParseEnvelopeIdError};

#[cfg(feature = "std")]
pub use dual::{DualEnvelope, DualSignError, PQ_CONTEXT};
#[cfg(feature = "std")]
pub use registry::{AuthorKeys, IdentityClass, KeyRegistry};
#[cfg(feature = "std")]
pub use relay::{
    RELAY_CONTEXT, RELAY_TAG, RelayEnvelope, RelaySealError, RelayVerifyError, RelayedEnvelope,
};

/// The Ed25519 crate whose key and signature types appear in this API.
pub use ed25519_dalek;
/// The dual-signature crate whose types appear in the `std` API.
#[cfg(feature = "std")]
pub use weftos_pq_sign;

use core::fmt;

/// Why an envelope failed verification.
///
/// No variant carries key material, signature bytes or field contents.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum VerifyError {
    /// The id recomputed from the fields differs from the carried id.
    /// Checked before any key lookup or signature check.
    IdMismatch,
    /// The registry does not know the author.
    UnknownAuthor,
    /// An edge envelope's author is not registered as a constrained edge
    /// identity.
    NotEdgeIdentity,
    /// The Ed25519 signature is malformed or did not verify.
    BadSignature,
    /// An edge envelope targets a path outside its author's prefix.
    PathNotOwned,
    /// The registry binds no ML-DSA-65 key to the author of a dual envelope.
    PqKeyMissing,
    /// A dual signature uses the legacy placeholder suite (ADR-129).
    PqLegacySuite,
    /// A dual signature has no ML-DSA-65 half.
    PqHalfMissing,
    /// The ML-DSA-65 half was not checked.
    PqNotChecked,
    /// The signature was refused as a downgrade (ADR-129), including an
    /// unbound v2 dual signature where the bound v3 suite is required.
    PqDowngrade,
    /// The ML-DSA-65 half is malformed or did not verify.
    BadPostQuantumSignature,
    /// A relayed edge envelope carries an Ed25519 key that does not derive
    /// to its author id, or whose author is registered as a daemon (which
    /// never signs the classical edge form).
    RelayedKeyMismatch,
    /// A relayed edge envelope's author is not enrolled. A key that derives
    /// to its author id is not enough on its own.
    EdgeNotEnrolled,
}

impl VerifyError {
    /// A stable, machine-readable name for the error, for audit records
    /// and peer refusals. Never changes once shipped.
    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            Self::IdMismatch => "id_mismatch",
            Self::UnknownAuthor => "unknown_author",
            Self::NotEdgeIdentity => "not_edge_identity",
            Self::BadSignature => "bad_signature",
            Self::PathNotOwned => "path_not_owned",
            Self::PqKeyMissing => "pq_key_missing",
            Self::PqLegacySuite => "pq_legacy_suite",
            Self::PqHalfMissing => "pq_half_missing",
            Self::PqNotChecked => "pq_not_checked",
            Self::PqDowngrade => "pq_downgrade",
            Self::BadPostQuantumSignature => "bad_pq_signature",
            Self::RelayedKeyMismatch => "relayed_key_mismatch",
            Self::EdgeNotEnrolled => "edge_not_enrolled",
        }
    }
}

impl fmt::Display for VerifyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let msg = match self {
            Self::IdMismatch => "envelope id does not match its fields",
            Self::UnknownAuthor => "envelope author is not registered",
            Self::NotEdgeIdentity => "author is not a registered constrained edge identity",
            Self::BadSignature => "ed25519 signature did not verify",
            Self::PathNotOwned => "envelope path is outside the author's prefix",
            Self::PqKeyMissing => "author has no registered ml-dsa-65 key",
            Self::PqLegacySuite => "legacy placeholder signature suite refused",
            Self::PqHalfMissing => "dual signature has no ml-dsa-65 half",
            Self::PqNotChecked => "ml-dsa-65 half was not checked",
            Self::PqDowngrade => "signature refused as a downgrade",
            Self::BadPostQuantumSignature => "ml-dsa-65 signature did not verify",
            Self::RelayedKeyMismatch => {
                "relayed edge key does not derive to its author, or the author is a daemon"
            }
            Self::EdgeNotEnrolled => "relayed edge author is not enrolled",
        };
        f.write_str(msg)
    }
}

impl core::error::Error for VerifyError {}
