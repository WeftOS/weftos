//! The Ed25519-only envelope for constrained edge publishers.
//!
//! Classical-only: this form has no post-quantum signature. ADR-063
//! amendment 5 accepts it only from an author the registry marks as a
//! constrained edge identity, and only for that author's own prefix, as a
//! tracked post-quantum gap.

use ed25519_dalek::Signer;

use crate::fields::{EnvelopeFields, EnvelopeSuite, FieldError};
use crate::id::EnvelopeId;

#[cfg(feature = "std")]
use crate::{IdentityClass, KeyRegistry, VerifyError, ownership};

/// The suite every edge envelope is signed under.
const SUITE: EnvelopeSuite = EnvelopeSuite::Ed25519;

/// An envelope signed with Ed25519 alone, under [`EnvelopeSuite::Ed25519`].
///
/// Signing works with no allocator: [`EdgeEnvelope::sign_with_buf`] encodes
/// the signing bytes into a caller-supplied scratch buffer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EdgeEnvelope<'a> {
    fields: EnvelopeFields<'a>,
    id: EnvelopeId,
    signature: ed25519_dalek::Signature,
}

impl<'a> EdgeEnvelope<'a> {
    /// Sign `fields` with `key`, using `scratch` to hold the signing bytes.
    ///
    /// `scratch` must hold at least
    /// `fields.encoded_len(EnvelopeSuite::Ed25519)` bytes; its contents
    /// afterwards are the signing bytes.
    ///
    /// # Errors
    ///
    /// [`FieldError::BufferTooSmall`] when `scratch` is too short.
    pub fn sign_with_buf(
        fields: EnvelopeFields<'a>,
        key: &ed25519_dalek::SigningKey,
        scratch: &mut [u8],
    ) -> Result<Self, FieldError> {
        let len = fields.encode_into(SUITE, scratch)?;
        let signing_bytes = &scratch[..len];
        Ok(Self {
            fields,
            id: EnvelopeId::from_bytes(*blake3::hash(signing_bytes).as_bytes()),
            signature: key.sign(signing_bytes),
        })
    }

    /// Sign `fields` with `key`, allocating the signing bytes.
    #[cfg(feature = "alloc")]
    #[must_use]
    pub fn sign(fields: EnvelopeFields<'a>, key: &ed25519_dalek::SigningKey) -> Self {
        let signing_bytes = fields.to_signing_bytes(SUITE);
        Self {
            fields,
            id: EnvelopeId::from_bytes(*blake3::hash(&signing_bytes).as_bytes()),
            signature: key.sign(&signing_bytes),
        }
    }

    /// Reassemble a received envelope from its parts. Nothing is checked
    /// until [`verify`](Self::verify).
    pub const fn from_parts(
        fields: EnvelopeFields<'a>,
        id: EnvelopeId,
        signature: ed25519_dalek::Signature,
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

    /// The Ed25519 signature.
    pub const fn signature(&self) -> &ed25519_dalek::Signature {
        &self.signature
    }

    /// Verify the envelope against the trusted key registry.
    ///
    /// In order: recompute the id and compare (before any lookup or
    /// signature work); resolve the author through `registry`; require the
    /// author to be registered as [`IdentityClass::ConstrainedEdge`];
    /// verify the Ed25519 signature strictly; require the path to lie under
    /// `substrate/<author>/`.
    ///
    /// # Errors
    ///
    /// [`VerifyError::IdMismatch`], [`VerifyError::UnknownAuthor`],
    /// [`VerifyError::NotEdgeIdentity`], [`VerifyError::BadSignature`] or
    /// [`VerifyError::PathNotOwned`], the first that applies in the order
    /// above.
    #[cfg(feature = "std")]
    pub fn verify<R: KeyRegistry + ?Sized>(&self, registry: &R) -> Result<(), VerifyError> {
        let signing_bytes = self.fields.to_signing_bytes(SUITE);
        if EnvelopeId::from_bytes(*blake3::hash(&signing_bytes).as_bytes()) != self.id {
            return Err(VerifyError::IdMismatch);
        }
        let author = self.fields.author();
        let keys = registry
            .author_keys(author)
            .ok_or(VerifyError::UnknownAuthor)?;
        if keys.class != IdentityClass::ConstrainedEdge {
            return Err(VerifyError::NotEdgeIdentity);
        }
        keys.ed25519
            .verify_strict(&signing_bytes, &self.signature)
            .map_err(|_| VerifyError::BadSignature)?;
        if !ownership::path_belongs_to(self.fields.delta().path(), author) {
            return Err(VerifyError::PathNotOwned);
        }
        Ok(())
    }
}
