//! Signed replication of chain events between nodes (ADR-089, WEFT-105).
//!
//! A replicated event is accepted only under a [`ReplicaProof`]: a node signs
//! the head `(chain_id, sequence, hash)` of the batch it sends, with Ed25519
//! and, when it holds one, ML-DSA-65 (the bound v3 suite of ADR-129). Every
//! event hash commits to its `prev_hash`, so one signature over the head
//! authenticates every event that links up to it. The receiver resolves the
//! signer's keys through a [`ReplicaKeyResolver`] (the node registry and its
//! ML-DSA-65 pins, ADR-133, plug in there) and refuses an unknown signer, a
//! signature that does not verify, a downgrade to Ed25519-only for a signer
//! with a pinned ML-DSA-65 key, and a batch that does not reach the head.
//!
//! What a proof means: "a node this receiver trusts says these events are on
//! its chain". It does not make each event's original author verifiable.

use std::fmt;
use std::sync::Arc;

use ed25519_dalek::{SigningKey, VerifyingKey};
use serde::{Deserialize, Serialize};
use weftos_pq_sign::{DualSignature, RejectReason, Verdict, mldsa65};

use crate::chain::{ChainEvent, compute_event_hash, compute_payload_hash};

/// Domain prefix of the signed head message. It does not start with
/// [`crate::chain::PROJECT_DOMAIN_PREFIX`], so a replica signature can never
/// pass for a project-key statement.
const REPLICA_DOMAIN: &[u8] = b"weftos-chain-replica-v1\0";

/// FIPS 204 context of the ML-DSA-65 half (and of the v3 bound bytes).
pub const REPLICA_PROOF_CONTEXT: &[u8] = b"weftos/exochain/replica-head/v1";

/// The verifying keys of one replica signer.
#[derive(Clone)]
pub struct ReplicaKeys {
    /// Ed25519 key; always required.
    pub ed25519: VerifyingKey,
    /// Pinned ML-DSA-65 key. When set, the proof must carry a bound v3
    /// dual signature that verifies under it (no Ed25519-only downgrade).
    pub ml_dsa65: Option<mldsa65::VerifyingKey>,
}

impl fmt::Debug for ReplicaKeys {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ReplicaKeys")
            .field("ed25519", &self.ed25519)
            .field("ml_dsa65", &self.ml_dsa65.as_ref().map(mldsa65::VerifyingKey::key_id))
            .finish()
    }
}

/// Looks up a replica signer's keys by its id. Return `None` for a signer
/// this node does not trust; the events are then refused.
///
/// Implemented for closures, so a registry can plug in as
/// `|id: &str| registry.replica_keys(id)`.
pub trait ReplicaKeyResolver: Send + Sync {
    /// The keys of `signer`, or `None` when it is not a trusted signer.
    fn replica_keys(&self, signer: &str) -> Option<ReplicaKeys>;
}

impl<F> ReplicaKeyResolver for F
where
    F: Fn(&str) -> Option<ReplicaKeys> + Send + Sync,
{
    fn replica_keys(&self, signer: &str) -> Option<ReplicaKeys> {
        self(signer)
    }
}

/// A signer's attestation of a chain head, carried next to the events it
/// covers (in [`crate::mesh_chain::ChainSyncResponse::proof`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplicaProof {
    /// Id of the signing node (resolved by the receiver's resolver).
    pub signer: String,
    /// Chain the head belongs to.
    pub chain_id: u32,
    /// Sequence of the head event.
    pub head_sequence: u64,
    /// Hash of the head event.
    pub head_hash: [u8; 32],
    /// Dual signature over the head message.
    pub signature: DualSignature,
}

/// Why a replicated batch was refused before anything was applied.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum ReplicaProofError {
    /// Events arrived without a proof.
    #[error("replicated events carry no replica proof")]
    MissingProof,
    /// The resolver does not know (or does not trust) the signer.
    #[error("replica signer is not a trusted node")]
    UnknownSigner,
    /// The signature failed for the stated reason.
    #[error("replica proof signature rejected: {0}")]
    BadSignature(RejectReason),
    /// The batch is empty, ends somewhere other than the signed head, or
    /// names another chain.
    #[error("replicated batch does not end at the signed head")]
    HeadMismatch,
    /// An event in the batch does not recompute or does not link to the
    /// one before it, so the head signature does not cover it.
    #[error("replicated event does not hash-link to the signed head")]
    NotLinked,
}

/// The bytes both signature halves cover.
fn head_message(chain_id: u32, head_sequence: u64, head_hash: &[u8; 32]) -> Vec<u8> {
    let mut msg = Vec::with_capacity(REPLICA_DOMAIN.len() + 4 + 8 + 32);
    msg.extend_from_slice(REPLICA_DOMAIN);
    msg.extend_from_slice(&chain_id.to_le_bytes());
    msg.extend_from_slice(&head_sequence.to_le_bytes());
    msg.extend_from_slice(head_hash);
    msg
}

/// A node's replica signing keys. Its `Debug` never prints key material.
#[derive(Clone)]
pub struct ReplicaSigner {
    id: String,
    ed25519: SigningKey,
    ml_dsa65: Option<Arc<mldsa65::SigningKey>>,
}

impl fmt::Debug for ReplicaSigner {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ReplicaSigner")
            .field("id", &self.id)
            .field("ml_dsa65", &self.ml_dsa65.is_some())
            .finish_non_exhaustive()
    }
}

impl ReplicaSigner {
    /// A signer that identifies itself as `id`. With an ML-DSA-65 key it
    /// signs the bound v3 suite; without one, Ed25519 only.
    pub fn new(id: impl Into<String>, ed25519: SigningKey, ml_dsa65: Option<Arc<mldsa65::SigningKey>>) -> Self {
        Self { id: id.into(), ed25519, ml_dsa65 }
    }

    /// The id written into every proof.
    pub fn id(&self) -> &str {
        &self.id
    }

    /// The keys a receiver needs to verify this signer's proofs.
    pub fn keys(&self) -> ReplicaKeys {
        ReplicaKeys {
            ed25519: self.ed25519.verifying_key(),
            ml_dsa65: self.ml_dsa65.as_ref().map(|k| k.verifying_key().clone()),
        }
    }

    /// Sign the head `(chain_id, head_sequence, head_hash)`.
    ///
    /// # Errors
    /// An ML-DSA-65 signing failure (RNG).
    pub fn sign_head(
        &self,
        chain_id: u32,
        head_sequence: u64,
        head_hash: [u8; 32],
    ) -> Result<ReplicaProof, weftos_pq_sign::Error> {
        let msg = head_message(chain_id, head_sequence, &head_hash);
        let signature = match &self.ml_dsa65 {
            Some(ml) => DualSignature::sign_bound(&msg, REPLICA_PROOF_CONTEXT, &self.ed25519, ml)?,
            None => DualSignature::sign(&msg, REPLICA_PROOF_CONTEXT, &self.ed25519, None)?,
        };
        Ok(ReplicaProof { signer: self.id.clone(), chain_id, head_sequence, head_hash, signature })
    }

    /// Sign `event` as the head of a one-event batch.
    ///
    /// # Errors
    /// As [`Self::sign_head`].
    pub fn sign_event(&self, event: &ChainEvent) -> Result<ReplicaProof, weftos_pq_sign::Error> {
        self.sign_head(event.chain_id, event.sequence, event.hash)
    }
}

impl ReplicaProof {
    /// Check the signature against the signer's resolved keys.
    ///
    /// # Errors
    /// [`ReplicaProofError::UnknownSigner`] or
    /// [`ReplicaProofError::BadSignature`].
    pub fn verify_signature(&self, keys: &dyn ReplicaKeyResolver) -> Result<(), ReplicaProofError> {
        let resolved = keys.replica_keys(&self.signer).ok_or(ReplicaProofError::UnknownSigner)?;
        let msg = head_message(self.chain_id, self.head_sequence, &self.head_hash);
        match &resolved.ml_dsa65 {
            Some(ml) => self
                .signature
                .verify_pq_required(&msg, REPLICA_PROOF_CONTEXT, &resolved.ed25519, ml)
                .map_err(ReplicaProofError::BadSignature),
            None => match self.signature.verify(&msg, REPLICA_PROOF_CONTEXT, &resolved.ed25519, None) {
                Verdict::Valid(_) => Ok(()),
                Verdict::Rejected(reason) => Err(ReplicaProofError::BadSignature(reason)),
            },
        }
    }

    /// Verify that `events` is a contiguous batch ending at this proof's
    /// signed head and that the signature holds. Nothing is applied.
    ///
    /// # Errors
    /// Any [`ReplicaProofError`] except `MissingProof`.
    pub fn verify_batch(
        &self,
        events: &[ChainEvent],
        keys: &dyn ReplicaKeyResolver,
    ) -> Result<(), ReplicaProofError> {
        let last = events.last().ok_or(ReplicaProofError::HeadMismatch)?;
        if last.sequence != self.head_sequence
            || last.hash != self.head_hash
            || events.iter().any(|e| e.chain_id != self.chain_id)
        {
            return Err(ReplicaProofError::HeadMismatch);
        }
        for (i, e) in events.iter().enumerate() {
            if !recomputes(e) {
                return Err(ReplicaProofError::NotLinked);
            }
            if let Some(prev) = i.checked_sub(1).map(|j| &events[j])
                && (e.prev_hash != prev.hash || prev.sequence.checked_add(1) != Some(e.sequence))
            {
                return Err(ReplicaProofError::NotLinked);
            }
        }
        self.verify_signature(keys)
    }
}

/// Does the event's stored hash (and payload hash) recompute?
fn recomputes(e: &ChainEvent) -> bool {
    e.payload_hash == compute_payload_hash(&e.payload)
        && e.hash
            == compute_event_hash(
                e.sequence,
                e.chain_id,
                &e.prev_hash,
                &e.source,
                &e.kind,
                &e.timestamp,
                &e.payload_hash,
                e.rule_hash.as_ref(),
            )
}

/// Fixed signer and matching resolver for tests across the crate.
#[cfg(test)]
pub(crate) mod testing {
    use super::*;

    /// Id of the test signer.
    pub(crate) const SIGNER: &str = "replica-test-signer";

    /// An Ed25519-only test signer.
    pub(crate) fn signer() -> ReplicaSigner {
        ReplicaSigner::new(SIGNER, SigningKey::from_bytes(&[7u8; 32]), None)
    }

    /// A resolver that trusts exactly [`signer`].
    pub(crate) fn resolver() -> impl ReplicaKeyResolver {
        let keys = signer().keys();
        move |id: &str| (id == SIGNER).then(|| keys.clone())
    }

    /// Replicate one event into `cm` under a valid proof from [`signer`].
    pub(crate) fn replicate(
        cm: &crate::chain::ChainManager,
        event: ChainEvent,
    ) -> Result<ChainEvent, crate::chain::AppendSignedError> {
        let proof = signer().sign_event(&event).expect("ed25519 signing cannot fail");
        cm.append_signed(event, &proof, &resolver())
    }
}

#[cfg(test)]
#[path = "chain_replica_tests.rs"]
mod tests;
