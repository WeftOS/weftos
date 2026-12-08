//! The JSON form of a relay seal (ADR-063 E5), as the mesh substrate sync
//! topic carries it.

use std::fmt;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use serde::{Deserialize, Serialize};

use super::envelope::ed25519_dalek::VerifyingKey;
use super::envelope::weftos_pq_sign::DualSignature;
use super::envelope::{
    DualEnvelope, EdgeEnvelope, EnvelopeFields, EnvelopeId, EnvelopeSuite, RelayEnvelope,
    RelayedEnvelope, Stamp,
};
use super::{EnvelopeWire, EnvelopeWireError, SignedEnvelope, WireSignature, decode_ed25519};

/// A relay seal and the envelope it carries.
///
/// The seal bytes are not sent: they are rebuilt from these fields on
/// verification, and the carried `id` must match them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RelayWire {
    /// The relay's node id.
    pub relay: String,
    /// The relay's own seq.
    pub seq: u64,
    /// The relay's clock when it sealed, milliseconds since the Unix epoch.
    pub ts_ms: u64,
    /// The seal id: 64 lowercase hex characters.
    pub id: String,
    /// The relay's dual signature over the seal bytes.
    pub signature: DualSignature,
    /// For an edge inner envelope, its author's Ed25519 key (64 hex
    /// characters); absent for a dual inner envelope.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edge_key: Option<String>,
    /// The relayed envelope, signature intact.
    pub inner: EnvelopeWire,
}

impl RelayWire {
    /// The wire form of a relay seal.
    ///
    /// # Errors
    ///
    /// [`RelayWireError::SuiteMismatch`] for an inner envelope form this
    /// wire form does not carry (none today; the inner enum is
    /// non-exhaustive).
    pub fn from_relay(seal: &RelayEnvelope<'_>) -> Result<Self, RelayWireError> {
        let (inner, edge_key) = match seal.inner() {
            RelayedEnvelope::Edge { envelope, key } => (
                EnvelopeWire::from_edge(envelope),
                Some(hex::encode(key.as_bytes())),
            ),
            RelayedEnvelope::Dual(envelope) => (EnvelopeWire::from_dual(envelope), None),
            _ => return Err(RelayWireError::SuiteMismatch),
        };
        Ok(Self {
            relay: seal.relay().to_owned(),
            seq: seal.stamp().seq,
            ts_ms: seal.stamp().ts_ms,
            id: seal.id().to_string(),
            signature: seal.signature().clone(),
            edge_key,
            inner,
        })
    }

    /// Decode the seal and pass it to `use_envelope` as
    /// [`SignedEnvelope::Relay`].
    ///
    /// Decoding checks only the encoding: nothing is verified until the
    /// envelope reaches `publish_signed`.
    ///
    /// # Errors
    ///
    /// [`RelayWireError`] when a field is not valid, the inner envelope does
    /// not decode, or an edge key is present for a dual inner envelope or
    /// missing for an edge one.
    pub fn open<T>(
        &self,
        use_envelope: impl FnOnce(&SignedEnvelope<'_>) -> T,
    ) -> Result<T, RelayWireError> {
        let id: EnvelopeId = self.id.parse().map_err(|_| RelayWireError::Id)?;
        let bytes = BASE64
            .decode(&self.inner.signing_bytes)
            .map_err(|_| RelayWireError::Inner(EnvelopeWireError::SigningBytes))?;
        let inner_id: EnvelopeId = self
            .inner
            .id
            .parse()
            .map_err(|_| RelayWireError::Inner(EnvelopeWireError::Id))?;
        let (suite, fields) = EnvelopeFields::parse(&bytes)
            .map_err(|e| RelayWireError::Inner(EnvelopeWireError::Fields(e)))?;
        let inner = match (suite, &self.inner.signature, &self.edge_key) {
            (EnvelopeSuite::Ed25519, WireSignature::Ed25519(sig), Some(key)) => {
                let signature = decode_ed25519(sig).map_err(RelayWireError::Inner)?;
                RelayedEnvelope::Edge {
                    envelope: EdgeEnvelope::from_parts(fields, inner_id, signature),
                    key: decode_key(key)?,
                }
            }
            (EnvelopeSuite::Ed25519MlDsa65V3, WireSignature::Dual(sig), None) => {
                RelayedEnvelope::Dual(DualEnvelope::from_parts(fields, inner_id, sig.clone()))
            }
            _ => return Err(RelayWireError::SuiteMismatch),
        };
        let stamp = Stamp {
            seq: self.seq,
            ts_ms: self.ts_ms,
        };
        let seal = RelayEnvelope::from_parts(&self.relay, stamp, inner, id, self.signature.clone())
            .map_err(|_| RelayWireError::Relay)?;
        Ok(use_envelope(&SignedEnvelope::Relay(Box::new(seal))))
    }
}

fn decode_key(key: &str) -> Result<VerifyingKey, RelayWireError> {
    let bytes: [u8; 32] = hex::decode(key)
        .ok()
        .and_then(|b| b.try_into().ok())
        .ok_or(RelayWireError::EdgeKey)?;
    VerifyingKey::from_bytes(&bytes).map_err(|_| RelayWireError::EdgeKey)
}

/// A [`RelayWire`] could not be decoded.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum RelayWireError {
    /// `relay` is not a full node id.
    Relay,
    /// `id` is not 64 lowercase hex characters.
    Id,
    /// `edge_key` is not a valid Ed25519 key in 64 hex characters.
    EdgeKey,
    /// The inner envelope does not decode.
    Inner(EnvelopeWireError),
    /// The inner signature does not match its suite line, or `edge_key`
    /// does not match the inner form (required for edge, refused for dual).
    SuiteMismatch,
}

impl RelayWireError {
    /// A stable, machine-readable name for the error.
    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            Self::Relay => "relay_id_malformed",
            Self::Id => "relay_seal_id_malformed",
            Self::EdgeKey => "relay_edge_key_malformed",
            Self::Inner(_) => "relay_inner_malformed",
            Self::SuiteMismatch => "relay_suite_mismatch",
        }
    }
}

impl fmt::Display for RelayWireError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Relay => f.write_str("relay is not a 32-character lowercase hex node id"),
            Self::Id => f.write_str("relay seal id is not 64 lowercase hex characters"),
            Self::EdgeKey => f.write_str("relay edge_key is not an ed25519 key in 64 hex"),
            Self::Inner(err) => write!(f, "relayed envelope: {err}"),
            Self::SuiteMismatch => {
                f.write_str("relayed envelope signature or edge_key does not match its suite")
            }
        }
    }
}

impl std::error::Error for RelayWireError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Inner(err) => Some(err),
            _ => None,
        }
    }
}
