//! Post-quantum node identity (ADR-133).
//!
//! A node holds an ML-DSA-65 key beside its Ed25519 `node.key`
//! ([`NODE_PQ_KEY_FILE`]). The two are tied by a *binding*: a v3 bound
//! [`DualSignature`] that both keys make over
//! [`binding_message`]`(ed25519, ml_dsa65, scope)`. A verified binding
//! ([`VerifiedPqBinding`]) is the only thing the pin store
//! ([`crate::node_pq_pins`]) accepts, so an ML-DSA key is never pinned on
//! the word of the Ed25519 key alone.
//!
//! A pinned key changes only through a [`PqRotation`] that the old Ed25519
//! and ML-DSA keys sign and the new ML-DSA key proves possession of.
//!
//! [`NodeEnvelopeSigner`] seals substrate envelopes as this node, dual
//! signed (ADR-063 amendment 5), and relay seals around other authors'
//! envelopes (E5).
//!
//! The node id is unchanged: `SHA-256(ed25519)[..16]`. The hybrid id is a
//! proposal in ADR-133 and is not implemented.

use std::fmt;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use clawft_substrate::signed::weftos_substrate_envelope::{
    DeltaRef, DualEnvelope, DualSignError, EnvelopeFields, FieldError, RelayEnvelope,
    RelaySealError, RelayedEnvelope, Stamp, ed25519_dalek, weftos_pq_sign,
};

pub use weftos_pq_sign::{
    DualSignature, Error as PqSignError, MlDsa65SigningKey, MlDsa65VerifyingKey, PqStatus,
    RejectReason,
};

use crate::node_id::node_id_from_pubkey;

/// File name of a node's ML-DSA-65 key under its runtime directory, beside
/// `node.key` (`chain_pq::pq_key_path_for("node.key")`).
pub const NODE_PQ_KEY_FILE: &str = "node.mldsa65";

/// Application context of node binding signatures.
pub const BINDING_CONTEXT: &[u8] = b"weftos/node-pq-binding/v1";

/// Application context of node ML-DSA key rotation records.
pub const ROTATION_CONTEXT: &[u8] = b"weftos/node-pq-rotation/v1";

/// Wall clock in milliseconds since the Unix epoch (0 before the epoch).
pub fn unix_now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// Load `<runtime_dir>/node.mldsa65`, generating it (owner-only, 0600) on
/// first use. The boolean is `true` when a key was generated.
///
/// # Errors
///
/// The `weftos-pq-sign` keyfile error: unreadable, group- or
/// world-readable, a symlink, malformed, or the RNG failed.
pub fn load_or_generate_node_pq_key(
    runtime_dir: &Path,
) -> Result<(MlDsa65SigningKey, bool), weftos_pq_sign::Error> {
    std::fs::create_dir_all(runtime_dir)?;
    weftos_pq_sign::keyfile::load_or_create(&runtime_dir.join(NODE_PQ_KEY_FILE))
}

/// Append `bytes` with a big-endian `u32` length prefix.
fn put(buf: &mut Vec<u8>, bytes: &[u8]) {
    let len = u32::try_from(bytes.len()).expect("binding fields are far below 4 GiB");
    buf.extend_from_slice(&len.to_be_bytes());
    buf.extend_from_slice(bytes);
}

/// The bytes a binding signs:
/// `BINDING_CONTEXT || 0 || ed25519 || len(vk) || vk || len(scope) || scope`
/// (lengths are big-endian `u32`).
///
/// `scope` is where the binding is valid: a mesh hello uses its own signed
/// bytes (which include the session's handshake hash), so a binding cannot
/// be replayed into another session.
pub fn binding_message(ed25519: &[u8; 32], ml_dsa65: &MlDsa65VerifyingKey, scope: &[u8]) -> Vec<u8> {
    let vk = ml_dsa65.as_bytes();
    let mut msg = Vec::with_capacity(BINDING_CONTEXT.len() + 1 + 32 + 8 + vk.len() + scope.len());
    msg.extend_from_slice(BINDING_CONTEXT);
    msg.push(0);
    msg.extend_from_slice(ed25519);
    put(&mut msg, vk);
    put(&mut msg, scope);
    msg
}

/// Sign a binding of `ml`'s verifying key to `ed`'s public key in `scope`
/// with both keys (v3 bound suite).
///
/// # Errors
///
/// The ML-DSA-65 signing error (the operating system RNG failed).
pub fn sign_binding(
    ed: &ed25519_dalek::SigningKey,
    ml: &MlDsa65SigningKey,
    scope: &[u8],
) -> Result<DualSignature, weftos_pq_sign::Error> {
    let msg = binding_message(&ed.verifying_key().to_bytes(), ml.verifying_key(), scope);
    DualSignature::sign_bound(&msg, BINDING_CONTEXT, ed, ml)
}

/// Why a binding or a rotation record was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum PqBindingError {
    /// The Ed25519 public key is not a valid curve point.
    #[error("ed25519 public key is not a valid point")]
    BadEd25519Key,
    /// A dual signature did not pass `verify_pq_required`.
    #[error("dual signature refused: {0}")]
    Signature(RejectReason),
    /// A rotation record names the same key as old and new.
    #[error("rotation record does not change the key")]
    NoChange,
}

fn ed25519_key(pk: &[u8; 32]) -> Result<ed25519_dalek::VerifyingKey, PqBindingError> {
    ed25519_dalek::VerifyingKey::from_bytes(pk).map_err(|_| PqBindingError::BadEd25519Key)
}

/// An Ed25519 key and an ML-DSA-65 key whose binding verified (or that are
/// this node's own keys).
///
/// Only [`VerifiedPqBinding::verify`] and [`VerifiedPqBinding::local`] build
/// one, so a value of this type always means both keys signed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerifiedPqBinding {
    ed25519: [u8; 32],
    ml_dsa65: MlDsa65VerifyingKey,
}

impl VerifiedPqBinding {
    /// Check that both `ed25519` and `ml_dsa65` signed
    /// [`binding_message`]`(ed25519, ml_dsa65, scope)` under the bound v3
    /// suite.
    ///
    /// # Errors
    ///
    /// [`PqBindingError::BadEd25519Key`] for a key off the curve;
    /// [`PqBindingError::Signature`] when either half fails, the suite is
    /// not v3 bound, or the ML-DSA half is missing.
    pub fn verify(
        ed25519: &[u8; 32],
        ml_dsa65: MlDsa65VerifyingKey,
        scope: &[u8],
        signature: &DualSignature,
    ) -> Result<Self, PqBindingError> {
        let ed = ed25519_key(ed25519)?;
        let msg = binding_message(ed25519, &ml_dsa65, scope);
        signature
            .verify_pq_required(&msg, BINDING_CONTEXT, &ed, &ml_dsa65)
            .map_err(PqBindingError::Signature)?;
        Ok(Self { ed25519: *ed25519, ml_dsa65 })
    }

    /// This node's own keys: holding both secrets is the proof.
    pub fn local(ed: &ed25519_dalek::SigningKey, ml: &MlDsa65SigningKey) -> Self {
        Self {
            ed25519: ed.verifying_key().to_bytes(),
            ml_dsa65: ml.verifying_key().clone(),
        }
    }

    /// The Ed25519 public key.
    pub fn ed25519(&self) -> &[u8; 32] {
        &self.ed25519
    }

    /// The bound ML-DSA-65 verifying key.
    pub fn ml_dsa65(&self) -> &MlDsa65VerifyingKey {
        &self.ml_dsa65
    }

    /// The node id of the Ed25519 key (unchanged by the binding).
    pub fn node_id(&self) -> String {
        node_id_from_pubkey(&self.ed25519)
    }
}

/// The bytes a rotation record's old keys sign: `ROTATION_CONTEXT || 0 ||
/// ed25519 || len(old) || old || len(new) || new || epoch (u64 BE)`.
///
/// `epoch` is the pin's rotation counter after this record: a node's first
/// pin is epoch 0, its first rotation epoch 1, and so on. It is signed, so
/// a verifier never compares the record against its own clock.
pub fn rotation_message(
    ed25519: &[u8; 32],
    old: &MlDsa65VerifyingKey,
    new: &MlDsa65VerifyingKey,
    epoch: u64,
) -> Vec<u8> {
    let mut msg = Vec::with_capacity(ROTATION_CONTEXT.len() + 1 + 32 + 16 + 2 * old.as_bytes().len());
    msg.extend_from_slice(ROTATION_CONTEXT);
    msg.push(0);
    msg.extend_from_slice(ed25519);
    put(&mut msg, old.as_bytes());
    put(&mut msg, new.as_bytes());
    msg.extend_from_slice(&epoch.to_be_bytes());
    msg
}

/// A request to replace a node's pinned ML-DSA-65 key (ADR-133 section 4).
///
/// `by_old` is the old Ed25519 and old ML-DSA keys' bound signature over
/// [`rotation_message`]; `by_new` is a binding of the new key with the
/// rotation message as its scope, proving possession of the new key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PqRotation {
    /// The node's Ed25519 public key (unchanged by the rotation).
    pub ed25519: [u8; 32],
    /// The ML-DSA-65 key being retired.
    pub old: MlDsa65VerifyingKey,
    /// The ML-DSA-65 key replacing it.
    pub new: MlDsa65VerifyingKey,
    /// The pin's rotation epoch after this record: exactly the current
    /// pin's epoch plus one ([`crate::node_pq_pins::PqPins::rotate`]).
    pub epoch: u64,
    /// Signed by the Ed25519 key and the old ML-DSA-65 key.
    pub by_old: DualSignature,
    /// The new key's binding, scoped to the rotation message.
    pub by_new: DualSignature,
}

impl PqRotation {
    /// Make a rotation record from `old` to `new`.
    ///
    /// # Errors
    ///
    /// An ML-DSA-65 signing error (the operating system RNG failed).
    pub fn sign(
        ed: &ed25519_dalek::SigningKey,
        old: &MlDsa65SigningKey,
        new: &MlDsa65SigningKey,
        epoch: u64,
    ) -> Result<Self, weftos_pq_sign::Error> {
        let ed25519 = ed.verifying_key().to_bytes();
        let msg = rotation_message(&ed25519, old.verifying_key(), new.verifying_key(), epoch);
        Ok(Self {
            ed25519,
            old: old.verifying_key().clone(),
            new: new.verifying_key().clone(),
            epoch,
            by_old: DualSignature::sign_bound(&msg, ROTATION_CONTEXT, ed, old)?,
            by_new: sign_binding(ed, new, &msg)?,
        })
    }

    /// Check both signatures. Whether `old` is the pinned key is the pin
    /// store's check ([`crate::node_pq_pins::PqPins::rotate`]).
    ///
    /// # Errors
    ///
    /// [`PqBindingError::NoChange`] when old and new are equal; otherwise
    /// as [`VerifiedPqBinding::verify`], for either signature.
    pub fn verify(&self) -> Result<VerifiedPqRotation, PqBindingError> {
        if self.old == self.new {
            return Err(PqBindingError::NoChange);
        }
        let ed = ed25519_key(&self.ed25519)?;
        let msg = rotation_message(&self.ed25519, &self.old, &self.new, self.epoch);
        self.by_old
            .verify_pq_required(&msg, ROTATION_CONTEXT, &ed, &self.old)
            .map_err(PqBindingError::Signature)?;
        let binding = VerifiedPqBinding::verify(&self.ed25519, self.new.clone(), &msg, &self.by_new)?;
        Ok(VerifiedPqRotation {
            old: self.old.clone(),
            binding,
            epoch: self.epoch,
        })
    }
}

/// A rotation record whose two signatures verified.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VerifiedPqRotation {
    old: MlDsa65VerifyingKey,
    binding: VerifiedPqBinding,
    epoch: u64,
}

impl VerifiedPqRotation {
    /// The key being retired.
    pub fn old(&self) -> &MlDsa65VerifyingKey {
        &self.old
    }

    /// The Ed25519 key with its new ML-DSA-65 key.
    pub fn binding(&self) -> &VerifiedPqBinding {
        &self.binding
    }

    /// The pin's rotation epoch after this record (signed).
    pub fn epoch(&self) -> u64 {
        self.epoch
    }
}

/// Seals substrate envelopes as this node: Ed25519 + ML-DSA-65 under the
/// bound v3 suite (ADR-063 amendments 4 and 5). There is no Ed25519-only
/// form.
pub struct NodeEnvelopeSigner {
    node_id: String,
    ed: ed25519_dalek::SigningKey,
    ml: Arc<MlDsa65SigningKey>,
    last_seq: AtomicU64,
}

/// Why [`NodeEnvelopeSigner::seal_replace`] produced no envelope.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum SealError {
    /// The path or value cannot be encoded into envelope fields.
    #[error("envelope fields: {0}")]
    Fields(FieldError),
    /// ML-DSA-65 signing failed.
    #[error(transparent)]
    Sign(#[from] DualSignError),
}

impl NodeEnvelopeSigner {
    /// A signer for the node whose keys these are.
    pub fn new(ed: ed25519_dalek::SigningKey, ml: Arc<MlDsa65SigningKey>) -> Self {
        let node_id = node_id_from_pubkey(&ed.verifying_key().to_bytes());
        Self { node_id, ed, ml, last_seq: AtomicU64::new(0) }
    }

    /// This node's id, the author of every sealed envelope.
    pub fn node_id(&self) -> &str {
        &self.node_id
    }

    /// This node's keys as a binding, for the local registry entry.
    pub fn local_binding(&self) -> VerifiedPqBinding {
        VerifiedPqBinding::local(&self.ed, &self.ml)
    }

    /// The ML-DSA-65 signing key (shared with the mesh hello signer).
    pub fn ml_dsa65_key(&self) -> &Arc<MlDsa65SigningKey> {
        &self.ml
    }

    /// The next ordering stamp. `seq` is strictly increasing within this
    /// process and starts from the wall clock in microseconds, so it stays
    /// above the high-water mark a peer kept from an earlier run (as long as
    /// the clock does not step back).
    pub fn next_stamp(&self, now_ms: u64) -> Stamp {
        let floor = now_ms.saturating_mul(1000);
        let prev = self
            .last_seq
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |last| {
                Some(floor.max(last.saturating_add(1)))
            })
            .expect("the update closure always returns Some");
        Stamp { seq: floor.max(prev.saturating_add(1)), ts_ms: now_ms }
    }

    /// Seal a `replace` of `path` with `value_bytes` (signed exactly as
    /// given) as this node.
    ///
    /// # Errors
    ///
    /// [`SealError::Fields`] for a path or value the envelope cannot carry;
    /// [`SealError::Sign`] when ML-DSA-65 signing fails.
    pub fn seal_replace<'a>(
        &'a self,
        path: &'a str,
        value_bytes: &'a [u8],
        now_ms: u64,
    ) -> Result<DualEnvelope<'a>, SealError> {
        let fields = EnvelopeFields::new(
            &self.node_id,
            self.next_stamp(now_ms),
            DeltaRef::replace(path, value_bytes),
        )
        .map_err(SealError::Fields)?;
        Ok(DualEnvelope::sign(fields, &self.ed, &self.ml)?)
    }

    /// Seal `inner`, another author's envelope, as this node relaying it
    /// across a node boundary (ADR-063 E5). The seal takes this node's next
    /// stamp, from the same counter as [`seal_replace`](Self::seal_replace).
    /// It vouches for faithful relay (and, for an edge inner, that its
    /// author is a constrained edge identity enrolled here); the inner
    /// envelope's own signature still proves authorship.
    ///
    /// # Errors
    ///
    /// [`RelaySealError::SelfRelay`] when this node authored `inner` (send
    /// it directly), [`RelaySealError::Sign`] when ML-DSA-65 signing fails.
    pub fn seal_relay<'a>(
        &'a self,
        inner: RelayedEnvelope<'a>,
        now_ms: u64,
    ) -> Result<RelayEnvelope<'a>, RelaySealError> {
        RelayEnvelope::seal(&self.node_id, self.next_stamp(now_ms), inner, &self.ed, &self.ml)
    }
}

impl fmt::Debug for NodeEnvelopeSigner {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Never the secret keys.
        f.debug_struct("NodeEnvelopeSigner")
            .field("node_id", &self.node_id)
            .field("ml_dsa65", self.ml.verifying_key())
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
#[path = "node_pq_tests.rs"]
mod tests;
