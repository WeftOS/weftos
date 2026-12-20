//! Tests for S10 key rotation and its PQ cutover rule.
use super::*;
use crate::mesh_clock::MockClock;
use std::time::Duration;

fn test_keys() -> (SigningKey, SigningKey) {
    let old = SigningKey::from_bytes(&[1u8; 32]);
    let new = SigningKey::from_bytes(&[2u8; 32]);
    (old, new)
}

#[test]
fn dual_sign_happy_path() {
    let (old, new) = test_keys();
    let payload = build_key_rotation_payload(&old, &new, 3600, 1_700_000_000);
    assert!(verify_key_rotation_payload(&payload).is_ok());
}

#[test]
fn rejects_missing_old_signature() {
    let (old, new) = test_keys();
    let mut payload = build_key_rotation_payload(&old, &new, 3600, 1_700_000_000);
    payload.old_signature_hex = bytes_to_hex(&[0u8; 64]);
    let err = verify_key_rotation_payload(&payload).unwrap_err();
    assert!(err.to_string().contains("old-key"));
}

#[test]
fn rejects_missing_new_signature() {
    let (old, new) = test_keys();
    let mut payload = build_key_rotation_payload(&old, &new, 3600, 1_700_000_000);
    // Sign with wrong key for new slot.
    let wrong = SigningKey::from_bytes(&[9u8; 32]);
    let old_pk = old.verifying_key().to_bytes();
    let new_pk = new.verifying_key().to_bytes();
    let msg = KeyRotationPayload::canonical_message(&old_pk, &new_pk, 3600, 1_700_000_000);
    payload.new_signature_hex = bytes_to_hex(&wrong.sign(&msg).to_bytes());
    let err = verify_key_rotation_payload(&payload).unwrap_err();
    assert!(err.to_string().contains("new-key"));
}

#[test]
fn rejects_only_one_of_two_signatures() {
    let (old, new) = test_keys();
    let mut payload = build_key_rotation_payload(&old, &new, 3600, 1_700_000_000);
    // Valid-length garbage sig.
    payload.new_signature_hex = bytes_to_hex(&[0xAAu8; 64]);
    assert!(verify_key_rotation_payload(&payload).is_err());
}

#[test]
fn chain_rotate_appends_and_swaps_key() {
    let old = SigningKey::from_bytes(&[3u8; 32]);
    let mut cm = ChainManager::new(0, 1000).with_signing_key(old.clone());
    let old_vk = cm.verifying_key().unwrap();
    let (event, new_key) = rotate_chain_signing_key_now(&mut cm, 7200).unwrap();
    assert_eq!(event.kind, KIND_KEY_ROTATION);
    assert_eq!(event.source, SOURCE_IDENTITY);
    let payload = verify_key_rotation_event(&event).unwrap();
    assert_eq!(
        payload.old_pubkey_hex,
        bytes_to_hex(&old_vk.to_bytes())
    );
    assert_eq!(
        payload.new_pubkey_hex,
        bytes_to_hex(&new_key.verifying_key().to_bytes())
    );
    // Manager now holds the new key.
    assert_eq!(
        cm.verifying_key().unwrap().to_bytes(),
        new_key.verifying_key().to_bytes()
    );
}

#[test]
fn verifier_accepts_then_rejects_replay() {
    let clock = MockClock::new();
    clock.set_unix_us(1_700_000_000_000_000);
    let verifier = KeyRotationVerifier::new(clock.clone().shared());

    let old = SigningKey::from_bytes(&[4u8; 32]);
    let mut cm = ChainManager::new(0, 1000).with_signing_key(old);
    let (event, _) = rotate_chain_signing_key(&mut cm, 3600, &clock).unwrap();

    let node = "n-test";
    verifier.apply_rotation(node, &event).unwrap();
    assert_eq!(verifier.applied_count(), 1);

    // Replay of same event must fail.
    let err = verifier.apply_rotation(node, &event).unwrap_err();
    assert!(matches!(err, KeyRotationError::Replay));
}

#[test]
fn grace_period_revokes_old_key() {
    let clock = MockClock::new();
    clock.set_unix_us(1_000_000_000_000_000); // 1e9 seconds
    let verifier = KeyRotationVerifier::new(clock.clone().shared());

    let old = SigningKey::from_bytes(&[5u8; 32]);
    let old_pk = old.verifying_key().to_bytes();
    verifier.trust_peer("peer-a", old_pk).unwrap();
    assert!(verifier.is_trusted("peer-a", &old_pk));

    let mut cm = ChainManager::new(0, 1000).with_signing_key(old);
    let grace = 100u64;
    let (event, new_key) = rotate_chain_signing_key(&mut cm, grace, &clock).unwrap();
    let new_pk = new_key.verifying_key().to_bytes();
    verifier.apply_rotation("peer-a", &event).unwrap();

    // During grace both keys trusted.
    assert!(verifier.is_trusted("peer-a", &old_pk));
    assert!(verifier.is_trusted("peer-a", &new_pk));

    // Advance past grace.
    clock.advance(Duration::from_secs(grace + 1));
    assert!(!verifier.is_trusted("peer-a", &old_pk));
    assert!(verifier.is_trusted("peer-a", &new_pk));
}

#[test]
fn rotate_without_key_errors() {
    let mut cm = ChainManager::new(0, 1000);
    let err = rotate_chain_signing_key_now(&mut cm, 60).unwrap_err();
    assert!(matches!(err, KeyRotationError::NoSigningKey));
}

// ── PQ cutover (audit F6, card 04379bb9) ─────────────────────────────

fn ml(n: u8) -> mldsa65::SigningKey {
    mldsa65::SigningKey::from_seed(&[n; 32])
}

fn ed(n: u8) -> SigningKey {
    SigningKey::from_bytes(&[n; 32])
}

fn event_for(payload: &KeyRotationPayload) -> ChainEvent {
    let cm = ChainManager::new(0, 1000);
    cm.append(SOURCE_IDENTITY, KIND_KEY_ROTATION, Some(serde_json::to_value(payload).unwrap()))
}

fn verifier_at(secs: u64) -> KeyRotationVerifier {
    let clock = MockClock::new();
    clock.set_unix_us(secs * 1_000_000);
    KeyRotationVerifier::new(clock.shared())
}

#[test]
fn pq_rotation_after_cutover_must_be_dual_signed() {
    let v = verifier_at(1_700_000_000);
    v.trust_peer("n1", ed(1).verifying_key().to_bytes()).unwrap();
    let cut = build_pq_key_rotation_payload(&ed(1), &ed(2), None, &ml(2), 60, 1_700_000_000).unwrap();
    verify_key_rotation_payload(&cut).unwrap();
    v.apply_rotation("n1", &event_for(&cut)).unwrap();
    assert_eq!(v.pq_key("n1").as_ref(), Some(ml(2).verifying_key()));

    // Ed25519-only rotation after the cutover: refused, nothing changes.
    let ed_only = build_key_rotation_payload(&ed(2), &ed(3), 60, 1_700_000_010);
    let err = v.apply_rotation("n1", &event_for(&ed_only)).unwrap_err();
    assert!(matches!(err, KeyRotationError::Downgrade), "{err}");
    assert!(!v.is_trusted("n1", &ed(3).verifying_key().to_bytes()));

    // A PQ rotation without the pinned key's signature (a second "cutover").
    let recut = build_pq_key_rotation_payload(&ed(2), &ed(3), None, &ml(3), 60, 1_700_000_010).unwrap();
    assert!(matches!(v.apply_rotation("n1", &event_for(&recut)), Err(KeyRotationError::Downgrade)));
    // Signed by the wrong previous ML-DSA-65 key.
    let wrong = build_pq_key_rotation_payload(&ed(2), &ed(3), Some(&ml(9)), &ml(3), 60, 1_700_000_010).unwrap();
    assert!(matches!(v.apply_rotation("n1", &event_for(&wrong)), Err(KeyRotationError::PqInvalid(_))));
    assert_eq!(v.pq_key("n1").as_ref(), Some(ml(2).verifying_key()), "pin unchanged");

    // The dual rotation is accepted and moves the pin.
    let dual = build_pq_key_rotation_payload(&ed(2), &ed(3), Some(&ml(2)), &ml(3), 60, 1_700_000_010).unwrap();
    v.apply_rotation("n1", &event_for(&dual)).unwrap();
    assert!(v.is_trusted("n1", &ed(3).verifying_key().to_bytes()));
    assert_eq!(v.pq_key("n1").as_ref(), Some(ml(3).verifying_key()));
}

#[test]
fn a_peer_pinned_with_an_mldsa_key_refuses_ed25519_only_rotation() {
    let v = verifier_at(1_700_000_000);
    v.trust_peer_pq("n2", ed(1).verifying_key().to_bytes(), ml(1).verifying_key().clone()).unwrap();
    let ed_only = build_key_rotation_payload(&ed(1), &ed(2), 60, 1_700_000_000);
    assert!(matches!(v.apply_rotation("n2", &event_for(&ed_only)), Err(KeyRotationError::Downgrade)));
    // Ed25519-only nodes that never cut over are unaffected.
    v.trust_peer("n3", ed(1).verifying_key().to_bytes()).unwrap();
    v.apply_rotation("n3", &event_for(&ed_only)).unwrap();
    assert_eq!(v.pq_key("n3"), None);
}

#[test]
fn the_pq_half_cannot_be_stripped_or_swapped() {
    let cut = build_pq_key_rotation_payload(&ed(1), &ed(2), None, &ml(2), 60, 1_700_000_000).unwrap();
    let mut stripped = cut.clone();
    stripped.pq = None;
    assert!(verify_key_rotation_payload(&stripped).is_err(), "Ed25519 signed the v2 message");
    let mut swapped = cut.clone();
    if let Some(h) = swapped.pq.as_mut() {
        h.mldsa65_vk_hex = bytes_to_hex(ml(7).verifying_key().as_bytes());
    }
    assert!(verify_key_rotation_payload(&swapped).is_err());
    let mut no_possession = cut;
    if let Some(h) = no_possession.pq.as_mut() {
        h.new_mldsa65_signature_hex = bytes_to_hex(&[0u8; 3309]);
    }
    assert!(matches!(verify_key_rotation_payload(&no_possession), Err(KeyRotationError::PqInvalid(_))));
}

#[test]
fn ed25519_only_payloads_keep_their_wire_form() {
    let payload = build_key_rotation_payload(&ed(1), &ed(2), 60, 1_700_000_000);
    let json = serde_json::to_value(&payload).unwrap();
    assert!(json.get("pq").is_none(), "{json}");
    let pk1 = ed(1).verifying_key().to_bytes();
    let pk2 = ed(2).verifying_key().to_bytes();
    assert_eq!(
        payload.signed_message(&pk1, &pk2),
        KeyRotationPayload::canonical_message(&pk1, &pk2, 60, 1_700_000_000)
    );
}
