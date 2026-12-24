//! Hand-built chain events and replica proofs for the replication tests.
//!
//! The hash preimage is written out here again, on purpose: the kernel's own
//! `compute_event_hash` is private, and a second copy checks its layout.

#![allow(dead_code)]

use chrono::{DateTime, Utc};
use clawft_kernel::ChainEvent;
use clawft_kernel::chain_replica::{ReplicaKeyResolver, ReplicaSigner};
use ed25519_dalek::SigningKey;
use rvf_crypto::shake256_256;

pub const PEER: &str = "peer";

/// The one signer [`trusted`] accepts.
pub fn peer() -> ReplicaSigner {
    ReplicaSigner::new(PEER, SigningKey::from_bytes(&[7; 32]), None)
}

/// A signer no resolver here knows.
pub fn stranger() -> ReplicaSigner {
    ReplicaSigner::new("stranger", SigningKey::from_bytes(&[9; 32]), None)
}

pub fn trusted() -> impl ReplicaKeyResolver + 'static {
    let keys = peer().keys();
    move |id: &str| (id == PEER).then(|| keys.clone())
}

pub fn payload_hash(payload: Option<&serde_json::Value>) -> [u8; 32] {
    payload.map_or([0; 32], |p| {
        shake256_256(&serde_json::to_vec(p).expect("a JSON value serializes"))
    })
}

pub fn preimage(e: &ChainEvent) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend(e.sequence.to_le_bytes());
    out.extend(e.chain_id.to_le_bytes());
    out.extend(e.prev_hash);
    out.extend(e.source.as_bytes());
    out.push(0);
    out.extend(e.kind.as_bytes());
    out.push(0);
    out.extend(e.timestamp.timestamp().to_le_bytes());
    out.extend(e.payload_hash);
    if let Some(rule) = e.rule_hash {
        out.push(1);
        out.extend(rule);
    }
    out
}

/// Recompute the event hash over whatever the other fields now say.
pub fn rehash(mut e: ChainEvent) -> ChainEvent {
    e.hash = shake256_256(&preimage(&e));
    e
}

/// The event that honestly follows `prev`.
pub fn next_event(
    prev: &ChainEvent,
    source: &str,
    kind: &str,
    payload: Option<serde_json::Value>,
) -> ChainEvent {
    rehash(ChainEvent {
        sequence: prev.sequence + 1,
        chain_id: prev.chain_id,
        timestamp: prev.timestamp,
        prev_hash: prev.hash,
        hash: [0; 32],
        payload_hash: payload_hash(payload.as_ref()),
        source: source.into(),
        kind: kind.into(),
        payload,
        idempotency_key: None,
        rule_hash: None,
    })
}

pub fn genesis(chain_id: u32, timestamp: DateTime<Utc>) -> ChainEvent {
    rehash(ChainEvent {
        sequence: 0,
        chain_id,
        timestamp,
        prev_hash: [0; 32],
        hash: [0; 32],
        payload_hash: [0; 32],
        source: "chain".into(),
        kind: "genesis".into(),
        payload: None,
        idempotency_key: None,
        rule_hash: None,
    })
}
