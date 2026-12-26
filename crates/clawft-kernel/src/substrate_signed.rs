//! ADR-063 signed substrate writes: the kernel's pieces.
//!
//! - [`NodeRegistry`] is the trusted [`KeyRegistry`]: an author's keys
//!   come from registration, never from the envelope (amendment 2).
//! - [`ChainDenialSink`] turns every refused signed write into a
//!   [`WRITE_DENIED_EVENT`] ExoChain event (ADR-022), within the
//!   [`DenialBudgets`] for writes anyone can send, and at most once per
//!   window for each (author, envelope id) of a verified denial.
//! - [`EnvelopeWire`] is the JSON form `substrate.publish` carries in its
//!   `envelope` field.
//!
//! The write itself is
//! [`SubstrateService::publish_signed`](crate::substrate_service::SubstrateService::publish_signed).

use std::fmt;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use clawft_substrate::signed::weftos_substrate_envelope::{
    self as envelope, AuthorKeys, DualEnvelope, EdgeEnvelope, EnvelopeFields, EnvelopeId,
    EnvelopeSuite, FieldError, IdentityClass, KeyRegistry,
};
use clawft_substrate::{DenialReason, DenialSink, WriteDenied};
#[cfg(feature = "exochain")]
use clawft_substrate::WRITE_DENIED_EVENT;
use serde::{Deserialize, Serialize};
use tracing::warn;

use envelope::ed25519_dalek::{Signature, VerifyingKey};
use envelope::weftos_pq_sign::DualSignature;

use crate::node_registry::NodeRegistry;
use crate::refusal_budget::RefusalBudget;

mod dedup;
mod relay_wire;
mod sync_refusal;
pub(crate) use dedup::KeyedDedup;
pub use dedup::DenialDedup;
pub use relay_wire::{RelayWire, RelayWireError};
pub use sync_refusal::SyncRefused;

/// The envelope crate whose types [`EnvelopeWire`] converts from.
pub use clawft_substrate::signed::weftos_substrate_envelope;
/// The substrate types [`SubstrateService::publish_signed`] takes and
/// returns, re-exported so callers need no direct `clawft-substrate`
/// dependency.
///
/// [`SubstrateService::publish_signed`]: crate::substrate_service::SubstrateService::publish_signed
pub use clawft_substrate::{Admitted, SignedApplyContext, SignedEnvelope, WritePolicy};

/// Chain source of [`WRITE_DENIED_EVENT`] events.
pub const WRITE_DENIED_SOURCE: &str = "substrate";

impl KeyRegistry for NodeRegistry {
    /// The registered Ed25519 key of `author` and its pinned ML-DSA-65 key,
    /// as an [`IdentityClass::Daemon`] identity.
    ///
    /// Every node here registered through `node.register` (or is this
    /// daemon), which proves key possession only, so none is a constrained
    /// edge identity: an Ed25519-only edge envelope from any of them is
    /// refused with `NotEdgeIdentity` (ADR-063 amendment 5). Edge
    /// identities are enrolled leaves, checked on the leaf path.
    ///
    /// `ml_dsa65` is the key pinned for this node (ADR-133): this daemon's
    /// own key, or the key a peer bound at its first verified dual hello.
    /// An Ed25519-only node has none, so its dual envelopes are refused
    /// with `PqKeyMissing`.
    fn author_keys(&self, author: &str) -> Option<AuthorKeys> {
        let node = self.get(author)?;
        let ed25519 = VerifyingKey::from_bytes(&node.pubkey).ok()?;
        let keys = AuthorKeys::new(ed25519, IdentityClass::Daemon);
        Some(match node.ml_dsa65 {
            Some(ml) => keys.with_ml_dsa65(ml),
            None => keys,
        })
    }

    /// Accept the Ed25519 key a relay seal carries for an edge author
    /// (ADR-063 E5 and amendment 7) only when all of these hold:
    ///
    /// - `author` is not a daemon here: not registered, and no ML-DSA-65 key
    ///   pinned for it (a pin outlives revocation and removal). A daemon
    ///   never signs the classical edge form (amendment 5).
    /// - the key derives to `author` under the node-id rule
    ///   (`SHA-256(key)[..16]`, the leaf id rule too).
    /// - `author` is enrolled. Deriving to its id is not enough: anyone can
    ///   make such a key. Nothing enrols an edge id yet, so every relayed
    ///   edge author is refused ([`EdgeNotEnrolled`]).
    ///
    /// [`EdgeNotEnrolled`]: envelope::VerifyError::EdgeNotEnrolled
    fn relayed_edge_keys(
        &self,
        author: &str,
        key: &VerifyingKey,
    ) -> Result<AuthorKeys, envelope::VerifyError> {
        if self.contains(author) || self.pq_pins().get(author).is_some() {
            return Err(envelope::VerifyError::RelayedKeyMismatch);
        }
        if crate::node_id::node_id_from_pubkey(key.as_bytes()) != author {
            return Err(envelope::VerifyError::RelayedKeyMismatch);
        }
        if !self.is_enrolled_edge(author) {
            return Err(envelope::VerifyError::EdgeNotEnrolled);
        }
        Ok(AuthorKeys::new(*key, IdentityClass::ConstrainedEdge))
    }
}

/// The [`RefusalBudget`]s a [`ChainDenialSink`] draws from.
///
/// Two kinds of refused write cost nothing to send, so neither may grow
/// the chain without limit:
///
/// - `unproven`: the signature never verified, so the id and author are
///   only claimed and the sender may be anyone.
/// - `replay`: a verified envelope refused for its seq ([`StaleSeq`]) or
///   timestamp ([`ClockSkew`]), or a verified relay seal refused for its
///   own seq or timestamp. Anyone holding a copy of a signed envelope
///   can send it again, so a verified identity says nothing about the
///   sender here either.
///
/// Every denial of a verified envelope is first deduplicated per
/// (author, envelope id) by a [`DenialDedup`]; a repeat within its window
/// is only counted (card e965610d). The first one is chained, under the
/// `replay` budget when it is a replay denial and always otherwise. Keep
/// one `DenialBudgets` for the life of the daemon and lend it to each sink.
///
/// [`StaleSeq`]: clawft_substrate::DenialReason::StaleSeq
/// [`ClockSkew`]: clawft_substrate::DenialReason::ClockSkew
///
/// Refusals of a peer daemon's write before the gate (ADR-063 E5, see
/// [`ChainDenialSink::sync_refused`]) are deduplicated per (peer, code)
/// by a [`KeyedDedup`] of the same kind, and those from an unverified
/// connection are chained under `unproven` too.
#[derive(Debug)]
pub struct DenialBudgets {
    unproven: RefusalBudget,
    replay: RefusalBudget,
    repeats: DenialDedup,
    sync_repeats: KeyedDedup<(String, &'static str)>,
}

impl Default for DenialBudgets {
    fn default() -> Self {
        Self::new(RefusalBudget::default(), RefusalBudget::default())
    }
}

impl DenialBudgets {
    /// Budgets for unproven-identity denials and for verified replay
    /// denials, with the default [`DenialDedup`].
    pub fn new(unproven: RefusalBudget, replay: RefusalBudget) -> Self {
        Self::with_dedup(unproven, replay, DenialDedup::default())
    }

    /// [`DenialBudgets::new`] with a caller-chosen [`DenialDedup`].
    pub fn with_dedup(unproven: RefusalBudget, replay: RefusalBudget, repeats: DenialDedup) -> Self {
        Self {
            unproven,
            replay,
            repeats,
            sync_repeats: KeyedDedup::new(dedup::DEFAULT_CAPACITY, dedup::DEFAULT_WINDOW),
        }
    }

    /// The budget `denial` is chained under, if any.
    fn for_denial(&self, denial: &WriteDenied) -> Option<&RefusalBudget> {
        if !denial.identity_proven() {
            return Some(&self.unproven);
        }
        match denial.reason() {
            DenialReason::StaleSeq { .. }
            | DenialReason::ClockSkew { .. }
            | DenialReason::RelayStaleSeq { .. }
            | DenialReason::RelayClockSkew { .. } => Some(&self.replay),
            _ => None,
        }
    }
}

/// A [`DenialSink`] that logs a refused signed write and appends a
/// [`WRITE_DENIED_EVENT`] chain event for it.
///
/// The payload is [`WriteDenied::chain_payload`]: envelope id, author,
/// path, reason and whether the id and author are `verified` or only
/// `claimed` (when the signature was never checked or failed). It never
/// holds key material, signatures or value bytes.
///
/// A verified denial already chained for the same (author, envelope id)
/// within the [`DenialDedup`] window is neither logged nor chained, only
/// counted; the count rides on the next one chained for that pair
/// (`repeats`). Denials of unproven identity and verified replay denials
/// are logged and chained at most at their [`DenialBudgets`] allowance per
/// window; the rest are counted, and the count rides on the next one
/// chained under the same budget (`suppressed`). Other denials of verified
/// envelopes are logged and chained. The sink borrows the budgets so a
/// caller can build one per request while the budgets live as long as the
/// daemon.
///
/// `ChainManager::append` is synchronous and in-memory under the chain's
/// own mutex. The substrate calls the sink after releasing its replay
/// lock, and the sink takes no substrate lock, so the append cannot
/// deadlock with a write and blocks the caller only for the append itself.
#[derive(Clone, Copy, Debug)]
pub struct ChainDenialSink<'a> {
    #[cfg(feature = "exochain")]
    chain: Option<&'a crate::chain::ChainManager>,
    budgets: &'a DenialBudgets,
}

impl<'a> ChainDenialSink<'a> {
    /// A sink that only logs (no chain attached).
    pub fn new(budgets: &'a DenialBudgets) -> Self {
        Self {
            #[cfg(feature = "exochain")]
            chain: None,
            budgets,
        }
    }

    /// A sink that appends to `chain`.
    #[cfg(feature = "exochain")]
    pub fn with_chain(chain: &'a crate::chain::ChainManager, budgets: &'a DenialBudgets) -> Self {
        Self {
            chain: Some(chain),
            budgets,
        }
    }
}

impl DenialSink for ChainDenialSink<'_> {
    /// Log and chain `denial`, both under its dedup window and budget: a
    /// denial either suppresses is neither logged nor chained, only
    /// counted.
    fn denied(&self, denial: &WriteDenied) {
        let dedup = &self.budgets.repeats;
        let proven = denial.identity_proven();
        if proven && dedup.is_repeat(denial.author(), denial.envelope_id()) {
            return;
        }
        let suppressed = match self.budgets.for_denial(denial) {
            Some(budget) => match budget.take() {
                Some(suppressed) => Some(suppressed),
                None => return,
            },
            None => None,
        };
        // Marked only once the budget granted it: a denial the budget
        // suppressed is chained on its next occurrence.
        let repeats = if proven {
            dedup.chained(denial.author(), denial.envelope_id())
        } else {
            0
        };
        // The path is whatever the sender put in the envelope: Debug
        // escapes control characters, and the cut bounds the line.
        let path = denial.path();
        warn!(
            envelope_id = %denial.envelope_id(),
            author = %denial.author(),
            path = ?log_path(path),
            path_len = path.len(),
            reason = %denial.reason(),
            identity_proven = denial.identity_proven(),
            suppressed = suppressed.unwrap_or(0),
            repeats,
            "substrate write denied"
        );
        let mut payload = denial.chain_payload();
        if let Some(suppressed) = suppressed {
            payload["suppressed"] = suppressed.into();
        }
        if repeats > 0 {
            payload["repeats"] = repeats.into();
        }
        #[cfg(feature = "exochain")]
        if let Some(chain) = &self.chain {
            chain.append(WRITE_DENIED_SOURCE, WRITE_DENIED_EVENT, Some(payload));
        }
        #[cfg(not(feature = "exochain"))]
        let _ = payload;
    }
}

/// Most bytes of a denied write's path that a log line carries.
const LOG_PATH_MAX: usize = 256;

/// `path` cut to at most [`LOG_PATH_MAX`] bytes, on a char boundary.
fn log_path(path: &str) -> &str {
    if path.len() <= LOG_PATH_MAX {
        return path;
    }
    let mut end = LOG_PATH_MAX;
    while !path.is_char_boundary(end) {
        end -= 1;
    }
    &path[..end]
}

/// The JSON form of a signed envelope, as `substrate.publish` carries it
/// in its `envelope` field.
///
/// The signing bytes hold everything signed: author, seq, ts, suite, op,
/// path and value. The suite line decides which signature the envelope
/// must carry.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EnvelopeWire {
    /// The signing bytes, standard base64.
    pub signing_bytes: String,
    /// The envelope id: 64 lowercase hex characters.
    pub id: String,
    /// The signature, by form.
    pub signature: WireSignature,
}

/// The signature of an [`EnvelopeWire`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum WireSignature {
    /// Edge form: an Ed25519 signature, 128 hex characters.
    Ed25519(String),
    /// Dual form: Ed25519 + ML-DSA-65 under the bound v3 dual suite.
    Dual(DualSignature),
}

impl EnvelopeWire {
    /// The wire form of an edge envelope.
    pub fn from_edge(env: &EdgeEnvelope<'_>) -> Self {
        Self {
            signing_bytes: BASE64.encode(env.fields().to_signing_bytes(EnvelopeSuite::Ed25519)),
            id: env.id().to_string(),
            signature: WireSignature::Ed25519(hex::encode(env.signature().to_bytes())),
        }
    }

    /// The wire form of a dual envelope.
    pub fn from_dual(env: &DualEnvelope<'_>) -> Self {
        Self {
            signing_bytes: BASE64.encode(
                env.fields()
                    .to_signing_bytes(EnvelopeSuite::Ed25519MlDsa65V3),
            ),
            id: env.id().to_string(),
            signature: WireSignature::Dual(env.signature().clone()),
        }
    }

    /// Decode the envelope and pass it to `use_envelope`.
    ///
    /// Decoding checks only the encoding: nothing is verified until the
    /// envelope reaches `publish_signed`.
    ///
    /// # Errors
    ///
    /// [`EnvelopeWireError`] when a field is not valid base64 or hex, the
    /// signing bytes do not parse, or the signature does not match the
    /// suite line.
    pub fn open<T>(
        &self,
        use_envelope: impl FnOnce(&SignedEnvelope<'_>) -> T,
    ) -> Result<T, EnvelopeWireError> {
        let bytes = BASE64
            .decode(&self.signing_bytes)
            .map_err(|_| EnvelopeWireError::SigningBytes)?;
        let id: EnvelopeId = self.id.parse().map_err(|_| EnvelopeWireError::Id)?;
        let (suite, fields) = EnvelopeFields::parse(&bytes).map_err(EnvelopeWireError::Fields)?;
        let env = match (suite, &self.signature) {
            (EnvelopeSuite::Ed25519, WireSignature::Ed25519(sig)) => {
                SignedEnvelope::Edge(EdgeEnvelope::from_parts(fields, id, decode_ed25519(sig)?))
            }
            (EnvelopeSuite::Ed25519MlDsa65V3, WireSignature::Dual(sig)) => {
                SignedEnvelope::Dual(DualEnvelope::from_parts(fields, id, sig.clone()))
            }
            _ => return Err(EnvelopeWireError::SuiteMismatch),
        };
        Ok(use_envelope(&env))
    }
}

fn decode_ed25519(sig: &str) -> Result<Signature, EnvelopeWireError> {
    let bytes: [u8; Signature::BYTE_SIZE] = hex::decode(sig)
        .ok()
        .and_then(|b| b.try_into().ok())
        .ok_or(EnvelopeWireError::Signature)?;
    Ok(Signature::from_bytes(&bytes))
}

/// An [`EnvelopeWire`] could not be decoded.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum EnvelopeWireError {
    /// `signing_bytes` is not standard base64.
    SigningBytes,
    /// `id` is not 64 lowercase hex characters.
    Id,
    /// The Ed25519 signature is not 128 hex characters.
    Signature,
    /// The signing bytes do not parse.
    Fields(FieldError),
    /// The signature form does not match the suite line.
    SuiteMismatch,
}

impl fmt::Display for EnvelopeWireError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::SigningBytes => f.write_str("envelope signing_bytes is not base64"),
            Self::Id => f.write_str("envelope id is not 64 lowercase hex characters"),
            Self::Signature => f.write_str("envelope ed25519 signature is not 64 bytes of hex"),
            Self::Fields(err) => write!(f, "envelope signing bytes: {err}"),
            Self::SuiteMismatch => f.write_str("envelope signature does not match its suite"),
        }
    }
}

impl std::error::Error for EnvelopeWireError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Fields(err) => Some(err),
            _ => None,
        }
    }
}

#[cfg(all(test, feature = "exochain"))]
#[path = "substrate_signed_tests.rs"]
mod tests;
