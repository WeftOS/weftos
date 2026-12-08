//! The relay seal (ADR-063 E5): a daemon forwarding another author's
//! envelope across a node boundary seals it under its own dual signature.
//!
//! The seal binds the inner envelope's suite, author and id, and for an
//! edge inner the author's Ed25519 key. The inner envelope keeps its own
//! signature and is verified on its own: the relay vouches only for
//! faithful relay (and, for an edge inner, for the author being a
//! constrained edge identity), never for authorship. A relay cannot forge
//! the inner author, and a tampered inner envelope fails its own id check
//! or the seal's.
//!
//! Seal bytes (all lines fixed-form, so no length prefixes are needed):
//!
//! ```text
//! weftos.substrate.relay.v1\n
//! ed25519+ml-dsa-65.v3\n
//! {relay node id}\n
//! {seq}\n
//! {ts_ms}\n
//! {inner suite}\n
//! {inner author}\n
//! {inner envelope id, 64 hex}\n
//! {inner author's Ed25519 key, 64 hex, or "-" for a dual inner}\n
//! ```

use core::fmt;
use std::io::Write as _;

use weftos_pq_sign::{DualSignature, MlDsa65SigningKey};

use crate::dual::verify_error;
use crate::fields::{AUTHOR_ID_LEN, EnvelopeFields, EnvelopeSuite, Stamp};
use crate::id::EnvelopeId;
use crate::{
    AuthorKeys, DualEnvelope, DualSignError, EdgeEnvelope, IdentityClass, KeyRegistry, VerifyError,
};

/// The first line of every relay seal.
pub const RELAY_TAG: &[u8] = b"weftos.substrate.relay.v1\n";

/// The application context of relay seal signatures, distinct from
/// [`crate::PQ_CONTEXT`] so a seal signature can never pass as an envelope
/// signature or the other way round.
pub const RELAY_CONTEXT: &[u8] = b"weftos/substrate-relay/v1";

/// The suite every seal is signed under.
const SEAL_SUITE: EnvelopeSuite = EnvelopeSuite::Ed25519MlDsa65V3;

/// The envelope a relay forwards.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum RelayedEnvelope<'a> {
    /// An Ed25519-only edge envelope, with its author's Ed25519 key. The
    /// receiving node knows no edge identity enrolled elsewhere, so the key
    /// travels in the seal and must derive to the author id
    /// ([`KeyRegistry::relayed_edge_keys`]).
    Edge {
        /// The edge envelope, signature intact.
        envelope: EdgeEnvelope<'a>,
        /// Its author's Ed25519 key.
        key: ed25519_dalek::VerifyingKey,
    },
    /// Another daemon's dual envelope, verified under that daemon's
    /// registered keys.
    Dual(DualEnvelope<'a>),
}

impl<'a> RelayedEnvelope<'a> {
    /// The inner envelope's signed fields.
    pub const fn fields(&self) -> &EnvelopeFields<'a> {
        match self {
            Self::Edge { envelope, .. } => envelope.fields(),
            Self::Dual(envelope) => envelope.fields(),
        }
    }

    /// The inner envelope's carried id.
    pub const fn id(&self) -> EnvelopeId {
        match self {
            Self::Edge { envelope, .. } => envelope.id(),
            Self::Dual(envelope) => envelope.id(),
        }
    }

    /// The inner envelope's suite.
    pub const fn suite(&self) -> EnvelopeSuite {
        match self {
            Self::Edge { .. } => EnvelopeSuite::Ed25519,
            Self::Dual(_) => EnvelopeSuite::Ed25519MlDsa65V3,
        }
    }

    fn edge_key(&self) -> Option<&ed25519_dalek::VerifyingKey> {
        match self {
            Self::Edge { key, .. } => Some(key),
            Self::Dual(_) => None,
        }
    }
}

/// A relay's dual-signed seal around another author's envelope.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RelayEnvelope<'a> {
    relay: &'a str,
    stamp: Stamp,
    inner: RelayedEnvelope<'a>,
    id: EnvelopeId,
    signature: DualSignature,
}

impl<'a> RelayEnvelope<'a> {
    /// Seal `inner` as relay `relay` (a full node id) with the relay's
    /// Ed25519 and ML-DSA-65 keys, under the bound v3 dual suite with
    /// [`RELAY_CONTEXT`]. `stamp` is the relay's own seq and clock: one
    /// counter with every other envelope the relay authors.
    ///
    /// # Errors
    ///
    /// [`RelaySealError::InvalidRelay`] when `relay` is not a full node id,
    /// [`RelaySealError::SelfRelay`] when `relay` authored `inner`, and
    /// [`RelaySealError::Sign`] when ML-DSA-65 signing fails.
    pub fn seal(
        relay: &'a str,
        stamp: Stamp,
        inner: RelayedEnvelope<'a>,
        ed: &ed25519_dalek::SigningKey,
        ml: &MlDsa65SigningKey,
    ) -> Result<Self, RelaySealError> {
        if !is_node_id(relay) {
            return Err(RelaySealError::InvalidRelay);
        }
        if inner.fields().author() == relay {
            return Err(RelaySealError::SelfRelay);
        }
        let bytes = seal_bytes(relay, stamp, &inner);
        let signature = DualSignature::sign_bound(&bytes, RELAY_CONTEXT, ed, ml)
            .map_err(|e| RelaySealError::Sign(DualSignError::from_pq(e)))?;
        Ok(Self {
            relay,
            stamp,
            inner,
            id: EnvelopeId::from_bytes(*blake3::hash(&bytes).as_bytes()),
            signature,
        })
    }

    /// Reassemble a received seal from its parts. Only the relay id's form
    /// is checked here; everything else waits for [`verify`](Self::verify).
    ///
    /// # Errors
    ///
    /// [`RelaySealError::InvalidRelay`] when `relay` is not a full node id.
    pub fn from_parts(
        relay: &'a str,
        stamp: Stamp,
        inner: RelayedEnvelope<'a>,
        id: EnvelopeId,
        signature: DualSignature,
    ) -> Result<Self, RelaySealError> {
        if !is_node_id(relay) {
            return Err(RelaySealError::InvalidRelay);
        }
        Ok(Self {
            relay,
            stamp,
            inner,
            id,
            signature,
        })
    }

    /// The relay's node id.
    pub const fn relay(&self) -> &'a str {
        self.relay
    }

    /// The relay's own seq and clock.
    pub const fn stamp(&self) -> Stamp {
        self.stamp
    }

    /// The relayed envelope.
    pub const fn inner(&self) -> &RelayedEnvelope<'a> {
        &self.inner
    }

    /// The seal's carried id (BLAKE3 of the seal bytes).
    pub const fn id(&self) -> EnvelopeId {
        self.id
    }

    /// The seal's dual signature.
    pub const fn signature(&self) -> &DualSignature {
        &self.signature
    }

    /// The seal bytes the relay signed.
    #[must_use]
    pub fn seal_bytes(&self) -> Vec<u8> {
        seal_bytes(self.relay, self.stamp, &self.inner)
    }

    /// Verify the seal and the inner envelope against the trusted key
    /// registry.
    ///
    /// In order: the relay is not the inner author; the seal id recomputes
    /// from the seal bytes (which bind the inner id); the relay is a
    /// registered daemon with an ML-DSA-65 key; the seal's bound v3 dual
    /// signature verifies with both halves (post-quantum required). Then
    /// the inner envelope is verified as itself: a dual inner through the
    /// registry, an edge inner under the key the seal carries once
    /// [`KeyRegistry::relayed_edge_keys`] accepts it. The inner id is
    /// recomputed from the inner fields there, so a tampered inner fails.
    ///
    /// Path policy and replay are `apply_signed`'s, as for any envelope.
    ///
    /// # Errors
    ///
    /// [`RelayVerifyError`], the first check that fails.
    pub fn verify<R: KeyRegistry + ?Sized>(&self, registry: &R) -> Result<(), RelayVerifyError> {
        if self.inner.fields().author() == self.relay {
            return Err(RelayVerifyError::SelfRelay);
        }
        let bytes = self.seal_bytes();
        if EnvelopeId::from_bytes(*blake3::hash(&bytes).as_bytes()) != self.id {
            return Err(RelayVerifyError::Seal(VerifyError::IdMismatch));
        }
        let keys = registry
            .author_keys(self.relay)
            .ok_or(RelayVerifyError::Seal(VerifyError::UnknownAuthor))?;
        if keys.class != IdentityClass::Daemon {
            return Err(RelayVerifyError::RelayNotDaemon);
        }
        let Some(ml_key) = keys.ml_dsa65 else {
            return Err(RelayVerifyError::Seal(VerifyError::PqKeyMissing));
        };
        self.signature
            .verify_pq_required(&bytes, RELAY_CONTEXT, &keys.ed25519, &ml_key)
            .map_err(|r| RelayVerifyError::Seal(verify_error(r)))?;
        match &self.inner {
            RelayedEnvelope::Dual(envelope) => envelope.verify(registry),
            RelayedEnvelope::Edge { envelope, key } => {
                let author = envelope.fields().author();
                registry
                    .relayed_edge_keys(author, key)
                    .and_then(|keys| envelope.verify(&Vouched { author, keys }))
            }
        }
        .map_err(RelayVerifyError::Inner)
    }
}

/// A one-entry registry holding the relayed edge author's accepted key.
struct Vouched<'a> {
    author: &'a str,
    keys: AuthorKeys,
}

impl KeyRegistry for Vouched<'_> {
    fn author_keys(&self, author: &str) -> Option<AuthorKeys> {
        (author == self.author).then(|| self.keys.clone())
    }
}

fn is_node_id(id: &str) -> bool {
    id.len() == AUTHOR_ID_LEN && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn seal_bytes(relay: &str, stamp: Stamp, inner: &RelayedEnvelope<'_>) -> Vec<u8> {
    let mut out = Vec::with_capacity(320);
    out.extend_from_slice(RELAY_TAG);
    let key = inner
        .edge_key()
        .map_or_else(|| "-".to_owned(), |k| hex64(k.as_bytes()));
    // Writing into a Vec cannot fail.
    let _ = write!(
        out,
        "{SEAL_SUITE}\n{relay}\n{seq}\n{ts}\n{suite}\n{author}\n{id}\n{key}\n",
        seq = stamp.seq,
        ts = stamp.ts_ms,
        suite = inner.suite(),
        author = inner.fields().author(),
        id = inner.id(),
    );
    out
}

fn hex64(bytes: &[u8; 32]) -> String {
    use core::fmt::Write as _;
    bytes.iter().fold(String::with_capacity(64), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

/// Why a relay seal could not be made or reassembled.
#[derive(Debug)]
#[non_exhaustive]
pub enum RelaySealError {
    /// The relay id is not a full node id (32 lowercase hex characters).
    InvalidRelay,
    /// The relay authored the inner envelope; it sends it directly instead.
    SelfRelay,
    /// ML-DSA-65 signing failed.
    Sign(DualSignError),
}

impl fmt::Display for RelaySealError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidRelay => {
                f.write_str("relay id is not a 32-character lowercase hex node id")
            }
            Self::SelfRelay => f.write_str("a relay does not seal its own envelope"),
            Self::Sign(_) => f.write_str("dual-signing the relay seal failed"),
        }
    }
}

impl std::error::Error for RelaySealError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Sign(err) => Some(err),
            _ => None,
        }
    }
}

/// Why a relay seal or its inner envelope failed verification.
///
/// No variant carries key material, signature bytes or field contents.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum RelayVerifyError {
    /// The relay names itself as the inner author.
    SelfRelay,
    /// The seal failed: id, relay lookup, ML-DSA-65 key or signature.
    Seal(VerifyError),
    /// The relay is registered, but not as a daemon: only daemons relay.
    RelayNotDaemon,
    /// The inner envelope failed its own verification.
    Inner(VerifyError),
}

impl RelayVerifyError {
    /// A stable, machine-readable name for the error. Never changes once
    /// shipped.
    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            Self::SelfRelay => "relay_self",
            Self::Seal(_) => "relay_seal_failed",
            Self::RelayNotDaemon => "relay_not_daemon",
            Self::Inner(_) => "relay_inner_failed",
        }
    }

    /// The underlying [`VerifyError`], for the seal or the inner envelope.
    #[must_use]
    pub const fn verify_error(self) -> Option<VerifyError> {
        match self {
            Self::Seal(err) | Self::Inner(err) => Some(err),
            Self::SelfRelay | Self::RelayNotDaemon => None,
        }
    }
}

impl fmt::Display for RelayVerifyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::SelfRelay => f.write_str("relay names itself as the inner author"),
            Self::Seal(err) => write!(f, "relay seal: {err}"),
            Self::RelayNotDaemon => f.write_str("relay is not a registered daemon"),
            Self::Inner(err) => write!(f, "relayed envelope: {err}"),
        }
    }
}

impl std::error::Error for RelayVerifyError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Seal(err) | Self::Inner(err) => Some(err),
            Self::SelfRelay | Self::RelayNotDaemon => None,
        }
    }
}
