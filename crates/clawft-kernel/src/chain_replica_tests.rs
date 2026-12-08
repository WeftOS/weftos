//! Replica proofs: forged, truncated, wrong-key and downgraded events are
//! refused; a valid replicated event and local appends still apply.

use std::sync::Arc;

use ed25519_dalek::SigningKey;
use weftos_pq_sign::{RejectReason, mldsa65};

use super::testing::{SIGNER, replicate, resolver, signer};
use super::*;
use crate::chain::{AppendSignedError, ChainManager};

/// A source chain with `n` extra events and a sink that shares its genesis.
fn pair(n: usize) -> (ChainManager, ChainManager) {
    let source = ChainManager::new(0, 1000);
    for i in 0..n {
        source.append("test", "e", Some(serde_json::json!({ "n": i })));
    }
    let sink = ChainManager::from_events(vec![source.tail(0)[0].clone()], 1000).unwrap();
    (source, sink)
}

fn unverified(r: Result<ChainEvent, AppendSignedError>) -> ReplicaProofError {
    match r {
        Err(AppendSignedError::Unverified { reason, .. }) => reason,
        other => panic!("expected Unverified, got {other:?}"),
    }
}

#[test]
fn a_valid_replicated_event_applies() {
    let (source, sink) = pair(2);
    for ev in source.tail_from(0) {
        replicate(&sink, ev).unwrap();
    }
    assert_eq!(sink.head_hash(), source.head_hash());
    assert!(sink.verify_integrity().valid);
}

#[test]
fn local_appends_need_no_proof() {
    let (_, sink) = pair(0);
    let ev = sink.append("kernel", "boot", None);
    assert_eq!(ev.sequence, 1);
    assert!(sink.verify_integrity().valid);
}

#[test]
fn a_forged_event_is_refused() {
    let (source, sink) = pair(1);
    let real = source.tail_from(0).remove(0);
    let proof = signer().sign_event(&real).unwrap();
    // Payload swapped, hashes recomputed by the forger: the proof's head no
    // longer matches.
    let forger = ChainManager::from_events(vec![source.tail(0)[0].clone()], 1000).unwrap();
    let forged = forger.append("test", "e", Some(serde_json::json!({ "n": "evil" })));
    assert_eq!(unverified(sink.append_signed(forged, &proof, &resolver())), ReplicaProofError::HeadMismatch);
    // Payload swapped, hash left alone: it no longer recomputes.
    let mut edited = real.clone();
    edited.payload = Some(serde_json::json!({ "n": "evil" }));
    assert_eq!(unverified(sink.append_signed(edited, &proof, &resolver())), ReplicaProofError::NotLinked);
    // A forged signature over the real event.
    let mut bad_sig = proof.clone();
    bad_sig.signature.ed25519[0] ^= 0x01;
    assert_eq!(
        unverified(sink.append_signed(real, &bad_sig, &resolver())),
        ReplicaProofError::BadSignature(RejectReason::Ed25519)
    );
    assert_eq!(sink.len(), 1, "nothing was applied");
}

#[test]
fn a_truncated_signature_or_batch_is_refused() {
    let (source, sink) = pair(3);
    let events = source.tail_from(0);
    let head = events.last().unwrap();
    let proof = signer().sign_event(head).unwrap();
    // Batch cut short before the signed head.
    assert_eq!(proof.verify_batch(&events[..2], &resolver()), Err(ReplicaProofError::HeadMismatch));
    // A hole in the middle.
    let holed = [events[0].clone(), events[2].clone()];
    assert_eq!(proof.verify_batch(&holed, &resolver()), Err(ReplicaProofError::NotLinked));
    // Empty batch.
    assert_eq!(proof.verify_batch(&[], &resolver()), Err(ReplicaProofError::HeadMismatch));
    // Signature bytes cut short.
    let mut short = proof.clone();
    short.signature.ed25519.truncate(10);
    assert_eq!(short.verify_batch(&events, &resolver()), Err(ReplicaProofError::BadSignature(RejectReason::Ed25519)));
    // The whole batch verifies.
    assert_eq!(proof.verify_batch(&events, &resolver()), Ok(()));
    assert_eq!(sink.len(), 1);
}

#[test]
fn a_wrong_key_or_unknown_signer_is_refused() {
    let (source, sink) = pair(1);
    let ev = source.tail_from(0).remove(0);
    let impostor = ReplicaSigner::new(SIGNER, SigningKey::from_bytes(&[9u8; 32]), None);
    let proof = impostor.sign_event(&ev).unwrap();
    assert_eq!(
        unverified(sink.append_signed(ev.clone(), &proof, &resolver())),
        ReplicaProofError::BadSignature(RejectReason::Ed25519)
    );
    let stranger = ReplicaSigner::new("someone-else", SigningKey::from_bytes(&[7u8; 32]), None);
    let proof = stranger.sign_event(&ev).unwrap();
    assert_eq!(unverified(sink.append_signed(ev, &proof, &resolver())), ReplicaProofError::UnknownSigner);
    let nobody = |_: &str| -> Option<ReplicaKeys> { None };
    let ev = source.tail_from(0).remove(0);
    assert_eq!(
        unverified(sink.append_signed(ev.clone(), &signer().sign_event(&ev).unwrap(), &nobody)),
        ReplicaProofError::UnknownSigner
    );
    assert_eq!(sink.len(), 1);
}

#[test]
fn a_pinned_ml_dsa_signer_must_sign_post_quantum() {
    let (source, sink) = pair(1);
    let ev = source.tail_from(0).remove(0);
    let ed = SigningKey::from_bytes(&[5u8; 32]);
    let ml = Arc::new(mldsa65::SigningKey::from_seed(&[6u8; 32]));
    let pq = ReplicaSigner::new("pq-node", ed.clone(), Some(Arc::clone(&ml)));
    let pinned = pq.keys();
    let keys = move |id: &str| (id == "pq-node").then(|| pinned.clone());

    // Ed25519-only from a signer whose ML-DSA-65 key is pinned: downgrade.
    let downgraded = ReplicaSigner::new("pq-node", ed.clone(), None).sign_event(&ev).unwrap();
    assert!(matches!(
        unverified(sink.append_signed(ev.clone(), &downgraded, &keys)),
        ReplicaProofError::BadSignature(_)
    ));
    // ML-DSA-65 half from another key.
    let other_ml = Arc::new(mldsa65::SigningKey::from_seed(&[8u8; 32]));
    let wrong_pq = ReplicaSigner::new("pq-node", ed, Some(other_ml)).sign_event(&ev).unwrap();
    assert_eq!(
        unverified(sink.append_signed(ev.clone(), &wrong_pq, &keys)),
        ReplicaProofError::BadSignature(RejectReason::MlDsa65)
    );
    // The real dual signature applies.
    let good = pq.sign_event(&ev).unwrap();
    sink.append_signed(ev, &good, &keys).unwrap();
    assert_eq!(sink.head_hash(), source.head_hash());
}

#[test]
fn a_proof_for_another_chain_is_refused() {
    let (source, sink) = pair(1);
    let ev = source.tail_from(0).remove(0);
    let proof = signer().sign_head(ev.chain_id + 1, ev.sequence, ev.hash).unwrap();
    assert_eq!(unverified(sink.append_signed(ev, &proof, &resolver())), ReplicaProofError::HeadMismatch);
}

#[test]
fn the_proof_round_trips_through_json() {
    let (source, _) = pair(1);
    let proof = signer().sign_event(&source.tail_from(0)[0]).unwrap();
    let back: ReplicaProof = serde_json::from_value(serde_json::to_value(&proof).unwrap()).unwrap();
    assert_eq!(back, proof);
}

#[test]
fn the_signer_debug_prints_no_key_material() {
    let s = format!("{:?}", signer());
    assert!(s.contains(SIGNER) && !s.contains("07070707"), "{s}");
}
