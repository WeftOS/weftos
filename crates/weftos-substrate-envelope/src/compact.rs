//! The compact wire form of an [`EdgeEnvelope`], for constrained publishers.
//!
//! # Layout (version 1)
//!
//! ```text
//! offset   bytes  field
//! 0        4      magic, the ASCII bytes "WSEC"
//! 4        1      version, 0x01
//! 5        n      the v1 signing bytes, verbatim, suite `ed25519`
//! 5 + n    64     the Ed25519 signature over those n bytes
//! ```
//!
//! There is no length field: `n` is the total length minus [`OVERHEAD`].
//! The public key is not carried; the receiver resolves the author through
//! its trusted key registry (ADR-063 amendment 2). The id is not carried
//! either; the receiver recomputes it as BLAKE3 of the signing bytes.
//!
//! An edge publisher puts one compact envelope in the payload of an ADR-103
//! `SignedPublish` whose target is the envelope's own delta path
//! (`substrate/<node-id>/…`), so the leaf journal's durability and ACK
//! rules apply unchanged.
//!
//! # Why the signing bytes travel verbatim
//!
//! A packed form (a 16-byte binary author, varint `seq` and `ts_ms`, a
//! one-byte op, no tag or suite line) would save about 60 bytes on the
//! published test vector (250 bytes compact, 181 of them signing bytes).
//! The receiver would then have to re-render the exact signing bytes before
//! it could hash or verify, which makes a second encoder of a format where
//! every byte is load-bearing. Verbatim, decoding is the existing strict
//! [`EnvelopeFields::parse`] borrowing from the frame: no allocation, no
//! re-rendering, and the bytes hashed are the bytes received. The saving is
//! also small next to the carrier: the `SignedPublish` around the envelope
//! already holds the leaf certificate and a frame signature, several
//! hundred bytes of CBOR.

use core::fmt;

use ed25519_dalek::{Signature, Signer};

use crate::edge::EdgeEnvelope;
use crate::fields::{EnvelopeFields, EnvelopeSuite, FieldError};
use crate::id::EnvelopeId;
use crate::ownership;

/// The first four bytes of every compact envelope.
pub const MAGIC: [u8; 4] = *b"WSEC";

/// The compact layout version this crate writes and reads.
pub const VERSION: u8 = 1;

/// Bytes before the signing bytes: magic and version.
pub const HEADER_LEN: usize = MAGIC.len() + 1;

/// Length of the trailing Ed25519 signature.
pub const SIGNATURE_LEN: usize = Signature::BYTE_SIZE;

/// Bytes a compact envelope adds to its signing bytes.
pub const OVERHEAD: usize = HEADER_LEN + SIGNATURE_LEN;

/// The suite every compact envelope is signed under.
const SUITE: EnvelopeSuite = EnvelopeSuite::Ed25519;

/// Why bytes are not a compact envelope.
///
/// No variant carries field contents or signature bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum CompactError {
    /// Shorter than the header plus a signature.
    Truncated,
    /// The first four bytes are not [`MAGIC`].
    BadMagic,
    /// The version byte is not [`VERSION`].
    UnsupportedVersion(u8),
    /// The signing bytes are malformed.
    Fields(FieldError),
    /// The signing bytes name a suite other than `ed25519`.
    NotEdgeSuite,
}

impl fmt::Display for CompactError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Truncated => f.write_str("compact envelope is truncated"),
            Self::BadMagic => f.write_str("not a compact envelope (bad magic)"),
            Self::UnsupportedVersion(v) => write!(f, "unsupported compact envelope version {v}"),
            Self::Fields(e) => write!(f, "compact envelope signing bytes: {e}"),
            Self::NotEdgeSuite => f.write_str("compact envelope is not signed under ed25519"),
        }
    }
}

impl core::error::Error for CompactError {
    fn source(&self) -> Option<&(dyn core::error::Error + 'static)> {
        match self {
            Self::Fields(e) => Some(e),
            _ => None,
        }
    }
}

/// Why an edge publisher refused to sign.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum PublishError {
    /// The delta path is not under `substrate/<author>/`.
    PathNotOwned,
    /// The output buffer is too small.
    Fields(FieldError),
}

impl fmt::Display for PublishError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::PathNotOwned => f.write_str("delta path is outside the author's own prefix"),
            Self::Fields(e) => write!(f, "cannot encode compact envelope: {e}"),
        }
    }
}

impl core::error::Error for PublishError {
    fn source(&self) -> Option<&(dyn core::error::Error + 'static)> {
        match self {
            Self::Fields(e) => Some(e),
            Self::PathNotOwned => None,
        }
    }
}

impl From<FieldError> for PublishError {
    fn from(e: FieldError) -> Self {
        Self::Fields(e)
    }
}

/// Sign `fields` with `key` as a compact envelope for the author's own
/// prefix, writing it into `out`. Returns the envelope and the number of
/// bytes written.
///
/// This is the edge publisher's entry point. The author is already a full
/// node id ([`EnvelopeFields::new`] refuses anything else); the caller must
/// derive it from `key`'s public key as the kernel does
/// (`hex(SHA-256(public key)[..16])`), or the daemon will not find the key
/// it registered for that id. No allocation.
///
/// # Errors
///
/// [`PublishError::PathNotOwned`] unless the delta path lies under
/// `substrate/<author>/` (checked before any signing work);
/// [`PublishError::Fields`] with [`FieldError::BufferTooSmall`] when `out`
/// is shorter than [`EdgeEnvelope::compact_len`] would be.
pub fn sign_own<'a>(
    fields: EnvelopeFields<'a>,
    key: &ed25519_dalek::SigningKey,
    out: &mut [u8],
) -> Result<(EdgeEnvelope<'a>, usize), PublishError> {
    if !ownership::path_belongs_to(fields.delta().path(), fields.author()) {
        return Err(PublishError::PathNotOwned);
    }
    Ok(EdgeEnvelope::sign_compact(fields, key, out)?)
}

impl<'a> EdgeEnvelope<'a> {
    /// Length in bytes of this envelope's compact form.
    #[must_use]
    pub fn compact_len(&self) -> usize {
        compact_len_of(self.fields())
    }

    /// Sign `fields` with `key` straight into `out` as a compact envelope.
    /// Returns the envelope and the number of bytes written.
    ///
    /// The signing bytes are encoded in place inside `out`, so no scratch
    /// buffer and no allocator are needed. Prefer [`sign_own`], which also
    /// refuses a path outside the author's prefix.
    ///
    /// # Errors
    ///
    /// [`FieldError::BufferTooSmall`] when `out` is too short; `out` is left
    /// untouched.
    pub fn sign_compact(
        fields: EnvelopeFields<'a>,
        key: &ed25519_dalek::SigningKey,
        out: &mut [u8],
    ) -> Result<(Self, usize), FieldError> {
        let len = check_room(&fields, out)?;
        let body_end = len - SIGNATURE_LEN;
        fields.encode_into(SUITE, &mut out[HEADER_LEN..body_end])?;
        let signing_bytes = &out[HEADER_LEN..body_end];
        let id = EnvelopeId::from_bytes(*blake3::hash(signing_bytes).as_bytes());
        let signature = key.sign(signing_bytes);
        write_header(out);
        out[body_end..len].copy_from_slice(&signature.to_bytes());
        Ok((Self::from_parts(fields, id, signature), len))
    }

    /// Write this envelope's compact form into `out` and return its length.
    ///
    /// The carried signature is written as is; nothing is re-signed or
    /// checked.
    ///
    /// # Errors
    ///
    /// [`FieldError::BufferTooSmall`] when `out` is shorter than
    /// [`compact_len`](Self::compact_len); `out` is left untouched.
    pub fn encode_compact(&self, out: &mut [u8]) -> Result<usize, FieldError> {
        let len = check_room(self.fields(), out)?;
        let body_end = len - SIGNATURE_LEN;
        self.fields()
            .encode_into(SUITE, &mut out[HEADER_LEN..body_end])?;
        write_header(out);
        out[body_end..len].copy_from_slice(&self.signature().to_bytes());
        Ok(len)
    }

    /// Decode a compact envelope, borrowing from `bytes`.
    ///
    /// The id is recomputed from the signing bytes. Nothing is verified:
    /// call `EdgeEnvelope::verify` (feature `std`) before trusting any
    /// field.
    ///
    /// # Errors
    ///
    /// [`CompactError::Truncated`], [`CompactError::BadMagic`],
    /// [`CompactError::UnsupportedVersion`], [`CompactError::Fields`] when
    /// the strict signing-bytes parse fails, or
    /// [`CompactError::NotEdgeSuite`].
    pub fn decode_compact(bytes: &'a [u8]) -> Result<Self, CompactError> {
        let (header, rest) = bytes
            .split_first_chunk::<HEADER_LEN>()
            .ok_or(CompactError::Truncated)?;
        let (signing_bytes, signature) = rest
            .split_last_chunk::<SIGNATURE_LEN>()
            .ok_or(CompactError::Truncated)?;
        if header[..MAGIC.len()] != MAGIC {
            return Err(CompactError::BadMagic);
        }
        let version = header[MAGIC.len()];
        if version != VERSION {
            return Err(CompactError::UnsupportedVersion(version));
        }
        let (suite, fields) = EnvelopeFields::parse(signing_bytes).map_err(CompactError::Fields)?;
        if suite != SUITE {
            return Err(CompactError::NotEdgeSuite);
        }
        let id = EnvelopeId::from_bytes(*blake3::hash(signing_bytes).as_bytes());
        Ok(Self::from_parts(
            fields,
            id,
            Signature::from_bytes(signature),
        ))
    }
}

fn compact_len_of(fields: &EnvelopeFields<'_>) -> usize {
    fields.encoded_len(SUITE).saturating_add(OVERHEAD)
}

/// The compact length of `fields`, or the error when `out` cannot hold it.
fn check_room(fields: &EnvelopeFields<'_>, out: &[u8]) -> Result<usize, FieldError> {
    let needed = compact_len_of(fields);
    if out.len() < needed {
        return Err(FieldError::BufferTooSmall {
            needed,
            available: out.len(),
        });
    }
    Ok(needed)
}

fn write_header(out: &mut [u8]) {
    out[..MAGIC.len()].copy_from_slice(&MAGIC);
    out[MAGIC.len()] = VERSION;
}
