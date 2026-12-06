//! ADR-133: node ML-DSA-65 keys, bindings, rotations, pins, and the
//! daemon envelope signer.

use std::sync::Arc;

use super::*;
use crate::node_pq_pins::{NODE_PQ_PINS_FILE, PinCheck, PinError, PinOutcome, PinSource, PqPins};
use crate::node_registry::NodeRegistry;

const T0: u64 = 1_800_000_000_000;

fn ed(seed: u8) -> ed25519_dalek::SigningKey {
    ed25519_dalek::SigningKey::from_bytes(&[seed; 32])
}

fn ml(seed: u8) -> MlDsa65SigningKey {
    MlDsa65SigningKey::from_seed(&[seed; 32])
}

fn binding(ed_key: &ed25519_dalek::SigningKey, ml_key: &MlDsa65SigningKey, scope: &[u8]) -> VerifiedPqBinding {
    let sig = sign_binding(ed_key, ml_key, scope).expect("sign binding");
    VerifiedPqBinding::verify(&ed_key.verifying_key().to_bytes(), ml_key.verifying_key().clone(), scope, &sig)
        .expect("binding verifies")
}

// ── binding ──────────────────────────────────────────────────────

#[test]
fn binding_verifies_for_its_own_keys_and_scope() {
    let (e, m) = (ed(1), ml(1));
    let b = binding(&e, &m, b"hello-scope");
    assert_eq!(b.ed25519(), &e.verifying_key().to_bytes());
    assert_eq!(b.ml_dsa65(), m.verifying_key());
    assert_eq!(b.node_id(), crate::node_id::node_id_from_pubkey(b.ed25519()));
}

#[test]
fn binding_is_refused_for_another_scope_or_key() {
    let (e, m) = (ed(1), ml(1));
    let sig = sign_binding(&e, &m, b"scope-a").unwrap();
    let pk = e.verifying_key().to_bytes();
    assert!(VerifiedPqBinding::verify(&pk, m.verifying_key().clone(), b"scope-b", &sig).is_err());
    // A different ML-DSA key cannot claim the signature.
    assert!(VerifiedPqBinding::verify(&pk, ml(2).verifying_key().clone(), b"scope-a", &sig).is_err());
    // Nor a different Ed25519 key.
    let other = ed(2).verifying_key().to_bytes();
    assert!(VerifiedPqBinding::verify(&other, m.verifying_key().clone(), b"scope-a", &sig).is_err());
}

// ── rotation ─────────────────────────────────────────────────────

#[test]
fn rotation_record_verifies_and_forgeries_do_not() {
    let (e, old, new) = (ed(1), ml(1), ml(2));
    let rot = PqRotation::sign(&e, &old, &new, 1).unwrap();
    let v = rot.verify().expect("valid rotation");
    assert_eq!(v.old(), old.verifying_key());
    assert_eq!(v.binding().ml_dsa65(), new.verifying_key());
    assert_eq!(v.epoch(), 1);

    // Signed by an attacker's ML-DSA key in place of the old one.
    let forged = PqRotation::sign(&e, &ml(9), &new, 1).unwrap();
    let forged = PqRotation { old: old.verifying_key().clone(), ..forged };
    assert!(forged.verify().is_err(), "old-key signature must be checked");

    // A tampered epoch breaks both signatures.
    let tampered = PqRotation { epoch: 2, ..rot.clone() };
    assert!(tampered.verify().is_err());

    // Same key both sides.
    let same = PqRotation::sign(&e, &old, &old, 1).unwrap();
    assert!(matches!(same.verify(), Err(PqBindingError::NoChange)));
}

// ── pins ─────────────────────────────────────────────────────────

#[test]
fn first_admission_pins_and_the_same_key_matches() {
    let pins = PqPins::in_memory();
    let b = binding(&ed(1), &ml(1), b"s");
    assert_eq!(pins.check(&b.node_id(), b.ed25519(), Some(b.ml_dsa65())), Ok(PinCheck::Unpinned));
    assert_eq!(pins.pin(&b, PinSource::Admission, T0), Ok(PinOutcome::Pinned));
    assert_eq!(pins.pin(&b, PinSource::Admission, T0 + 1), Ok(PinOutcome::AlreadyPinned));
    assert_eq!(pins.check(&b.node_id(), b.ed25519(), Some(b.ml_dsa65())), Ok(PinCheck::Matches));
    let pin = pins.get(&b.node_id()).unwrap();
    assert_eq!(pin.source, PinSource::Admission);
    assert_eq!(pin.pinned_at_ms, T0);
}

#[test]
fn changed_key_without_rotation_is_refused() {
    let pins = PqPins::in_memory();
    let first = binding(&ed(1), &ml(1), b"s");
    pins.pin(&first, PinSource::Admission, T0).unwrap();
    let second = binding(&ed(1), &ml(2), b"s");
    assert_eq!(pins.check(&second.node_id(), second.ed25519(), Some(second.ml_dsa65())), Err(PinError::Mismatch));
    assert_eq!(pins.pin(&second, PinSource::Admission, T0 + 1), Err(PinError::Mismatch));
    assert_eq!(pins.get(&first.node_id()).unwrap().ml_dsa65, *ml(1).verifying_key());
}

#[test]
fn pinned_node_offering_no_key_is_a_downgrade() {
    let pins = PqPins::in_memory();
    let b = binding(&ed(1), &ml(1), b"s");
    pins.pin(&b, PinSource::Admission, T0).unwrap();
    assert_eq!(pins.check(&b.node_id(), b.ed25519(), None), Err(PinError::Downgrade));
}

#[test]
fn ed25519_only_peer_upgrades_to_dual() {
    let pins = PqPins::in_memory();
    let e = ed(3);
    let id = crate::node_id::node_id_from_pubkey(&e.verifying_key().to_bytes());
    // Seen classical first: nothing pinned, nothing refused.
    assert_eq!(pins.check(&id, &e.verifying_key().to_bytes(), None), Ok(PinCheck::Unpinned));
    // Later it offers a dual hello: the first binding pins.
    let b = binding(&e, &ml(3), b"s");
    assert_eq!(pins.pin(&b, PinSource::Admission, T0), Ok(PinOutcome::Pinned));
    // From then on a classical hello is a downgrade.
    assert_eq!(pins.check(&id, &e.verifying_key().to_bytes(), None), Err(PinError::Downgrade));
}

#[test]
fn rotation_with_a_valid_record_replaces_the_pin() {
    let pins = PqPins::in_memory();
    let e = ed(1);
    pins.pin(&binding(&e, &ml(1), b"s"), PinSource::Admission, T0).unwrap();
    let rot = PqRotation::sign(&e, &ml(1), &ml(2), 1).unwrap().verify().unwrap();
    pins.rotate(&rot, T0 + 5).expect("rotation accepted");
    let id = crate::node_id::node_id_from_pubkey(&e.verifying_key().to_bytes());
    let pin = pins.get(&id).unwrap();
    assert_eq!(pin.ml_dsa65, *ml(2).verifying_key());
    assert_eq!(pin.source, PinSource::Rotation);
    assert_eq!(pin.epoch, 1);
    // The retired key is now a mismatch.
    assert_eq!(pins.check(&id, &e.verifying_key().to_bytes(), Some(ml(1).verifying_key())), Err(PinError::Mismatch));
}

#[test]
fn rotation_is_refused_when_forged_stale_or_unpinned() {
    let pins = PqPins::in_memory();
    let e = ed(1);
    // Unpinned node.
    let rot = PqRotation::sign(&e, &ml(1), &ml(2), 1).unwrap().verify().unwrap();
    assert_eq!(pins.rotate(&rot, T0), Err(PinError::NotPinned));

    pins.pin(&binding(&e, &ml(1), b"s"), PinSource::Admission, T0).unwrap();
    // A valid record whose old key is not the pin (attacker-held key 9).
    let wrong_old = PqRotation::sign(&e, &ml(9), &ml(2), 1).unwrap().verify().unwrap();
    assert_eq!(pins.rotate(&wrong_old, T0), Err(PinError::Mismatch));
    // A forged record never becomes a VerifiedPqRotation at all.
    let forged = PqRotation { old: ml(1).verifying_key().clone(), ..PqRotation::sign(&e, &ml(9), &ml(2), 1).unwrap() };
    assert!(forged.verify().is_err());
    let id = crate::node_id::node_id_from_pubkey(&e.verifying_key().to_bytes());
    assert_eq!(pins.get(&id).unwrap().ml_dsa65, *ml(1).verifying_key());
}

/// Rotate node `e` from `old` to `new` with `epoch`.
fn rotation(e: &ed25519_dalek::SigningKey, old: u8, new: u8, epoch: u64) -> VerifiedPqRotation {
    PqRotation::sign(e, &ml(old), &ml(new), epoch).unwrap().verify().unwrap()
}

#[test]
fn rotation_epoch_must_be_exactly_the_pin_epoch_plus_one() {
    let pins = PqPins::in_memory();
    let e = ed(1);
    let id = crate::node_id::node_id_from_pubkey(&e.verifying_key().to_bytes());
    pins.pin(&binding(&e, &ml(1), b"s"), PinSource::Admission, T0).unwrap();
    assert_eq!(pins.get(&id).unwrap().epoch, 0);
    let epoch_err = |pinned, offered| Err(PinError::RotationEpoch { pinned, offered });

    // Equal epoch (0 = the pin's): refused.
    assert_eq!(pins.rotate(&rotation(&e, 1, 2, 0), T0), epoch_err(0, 0));
    // Skipped epoch: refused. A node's records form a chain, each signed by
    // the key the previous one installed, so there is no gap to bridge.
    assert_eq!(pins.rotate(&rotation(&e, 1, 2, 2), T0), epoch_err(0, 2));
    // u64::MAX cannot jump the counter and so block every later rotation.
    assert_eq!(pins.rotate(&rotation(&e, 1, 2, u64::MAX), T0), epoch_err(0, u64::MAX));
    // epoch + 1: accepted.
    pins.rotate(&rotation(&e, 1, 2, 1), T0).unwrap();
    pins.rotate(&rotation(&e, 2, 3, 2), T0).unwrap();
    assert_eq!(pins.get(&id).unwrap().epoch, 2);
    // Lower and equal epochs from the current key: refused.
    assert_eq!(pins.rotate(&rotation(&e, 3, 4, 1), T0), epoch_err(2, 1));
    assert_eq!(pins.rotate(&rotation(&e, 3, 4, 2), T0), epoch_err(2, 2));
    // A replay of an applied record fails on its old key first.
    assert_eq!(pins.rotate(&rotation(&e, 1, 2, 1), T0), Err(PinError::Mismatch));
    assert_eq!(pins.get(&id).unwrap().ml_dsa65, *ml(3).verifying_key());
}

#[test]
fn pin_file_without_epochs_loads_as_epoch_zero() {
    use base64::Engine as _;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(NODE_PQ_PINS_FILE);
    let e = ed(7);
    let pk = e.verifying_key().to_bytes();
    let id = crate::node_id::node_id_from_pubkey(&pk);
    let body = serde_json::json!({
        "version": 1,
        "pins": { id.clone(): {
            "ed25519": hex::encode(pk),
            "ml_dsa65": base64::engine::general_purpose::STANDARD.encode(ml(7).verifying_key().as_bytes()),
            "pinned_at_ms": T0,
            "source": "admission",
        }},
    });
    std::fs::write(&path, serde_json::to_vec(&body).unwrap()).unwrap();
    let pins = PqPins::load(&path).unwrap();
    assert_eq!(pins.get(&id).unwrap().epoch, 0);
    pins.rotate(&rotation(&e, 7, 8, 1), T0).expect("first rotation of a legacy pin");
}

#[test]
fn pins_persist_across_reload_without_the_local_pin() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(NODE_PQ_PINS_FILE);
    let peer = binding(&ed(1), &ml(1), b"s");
    let me = VerifiedPqBinding::local(&ed(2), &ml(2));
    {
        let pins = PqPins::load(&path).unwrap();
        assert!(pins.is_empty());
        pins.pin_local(&me, T0);
        pins.pin(&peer, PinSource::Admission, T0).unwrap();
        assert_eq!(pins.len(), 2);
    }
    let reloaded = PqPins::load(&path).unwrap();
    assert_eq!(reloaded.len(), 1, "local pin is not persisted");
    let pin = reloaded.get(&peer.node_id()).unwrap();
    assert_eq!(pin.ml_dsa65, *ml(1).verifying_key());
    assert_eq!(pin.ed25519, *peer.ed25519());
    assert_eq!(pin.source, PinSource::Admission);
}

#[test]
fn malformed_pin_file_refuses_load() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(NODE_PQ_PINS_FILE);
    std::fs::write(&path, b"{not json").unwrap();
    assert!(PqPins::load(&path).is_err());
}

// ── registry + signer ────────────────────────────────────────────

#[test]
fn next_stamp_is_strictly_increasing() {
    let s = NodeEnvelopeSigner::new(ed(1), Arc::new(ml(1)));
    let a = s.next_stamp(T0);
    let b = s.next_stamp(T0);
    let c = s.next_stamp(T0 - 1_000);
    assert!(a.seq < b.seq && b.seq < c.seq);
    assert!(a.seq >= T0 * 1000);
}

#[test]
fn local_signer_envelope_verifies_through_the_registry() {
    use clawft_substrate::signed::weftos_substrate_envelope::KeyRegistry as _;
    let signer = NodeEnvelopeSigner::new(ed(4), Arc::new(ml(4)));
    let registry = NodeRegistry::new();
    let node = registry.register_local(&signer.local_binding(), Some("self".into()));
    assert_eq!(node.ml_dsa65.as_ref(), Some(ml(4).verifying_key()));
    let keys = registry.author_keys(signer.node_id()).expect("own keys resolve");
    assert_eq!(keys.ml_dsa65.as_ref(), Some(ml(4).verifying_key()));

    let env = signer.seal_replace("demo/x", b"\"v\"", unix_now_ms()).unwrap();
    assert_eq!(env.fields().author(), signer.node_id());
    env.verify(&registry).expect("daemon dual envelope verifies (v3 bound, ML-DSA required)");
}

#[test]
fn registry_without_a_pin_has_no_ml_key() {
    use clawft_substrate::signed::weftos_substrate_envelope::{KeyRegistry as _, VerifyError};
    let signer = NodeEnvelopeSigner::new(ed(5), Arc::new(ml(5)));
    let registry = NodeRegistry::new();
    registry.register(ed(5).verifying_key().to_bytes(), None);
    assert!(registry.author_keys(signer.node_id()).unwrap().ml_dsa65.is_none());
    let env = signer.seal_replace("demo/x", b"1", unix_now_ms()).unwrap();
    assert_eq!(env.verify(&registry), Err(VerifyError::PqKeyMissing));
}

#[test]
fn node_pq_key_is_generated_once_and_reloaded() {
    let dir = tempfile::tempdir().unwrap();
    let (k1, created) = load_or_generate_node_pq_key(dir.path()).unwrap();
    assert!(created);
    let (k2, created) = load_or_generate_node_pq_key(dir.path()).unwrap();
    assert!(!created);
    assert_eq!(k1.verifying_key(), k2.verifying_key());
    assert!(dir.path().join(NODE_PQ_KEY_FILE).exists());
}

// ── bounded registration and revocation ──────────────────────────

#[test]
fn admitted_registrations_never_overshoot_the_cap_under_contention() {
    const MAX: usize = 8;
    let registry = NodeRegistry::new();
    // An entry made another way does not count against the cap.
    registry.register(ed(200).verifying_key().to_bytes(), None);
    let accepted: usize = std::thread::scope(|s| {
        let workers: Vec<_> = (0..4u8)
            .map(|t| {
                let registry = &registry;
                s.spawn(move || {
                    (0..10u8)
                        .filter(|i| {
                            let pk = ed(t * 10 + i + 1).verifying_key().to_bytes();
                            registry.register_admitted(pk, None, MAX).is_ok()
                        })
                        .count()
                })
            })
            .collect();
        workers.into_iter().map(|w| w.join().unwrap()).sum()
    });
    assert_eq!(accepted, MAX, "exactly the cap, never more");
    assert_eq!(registry.len(), MAX + 1);
    // An already registered node is returned, not counted twice or refused.
    let known = ed(200).verifying_key().to_bytes();
    assert!(registry.register_admitted(known, None, MAX).is_ok());
}

#[test]
fn a_revoked_node_no_longer_resolves_to_any_key() {
    use clawft_substrate::signed::weftos_substrate_envelope::{KeyRegistry as _, VerifyError};
    use crate::revocation::RevocationList;
    let dir = tempfile::tempdir().unwrap();
    let list = RevocationList::new(dir.path().join("revoked.json"));
    let registry = NodeRegistry::with_pq_pins(PqPins::in_memory());
    registry.follow_revocations(&list).unwrap_or_else(|_| panic!("first hook installs"));

    let (peer_ed, peer_ml) = (ed(6), Arc::new(ml(6)));
    let peer = binding(&peer_ed, &peer_ml, b"s");
    registry.pq_pins().pin(&peer, PinSource::Admission, T0).unwrap();
    registry.register_admitted(*peer.ed25519(), None, 10).unwrap();
    let id = peer.node_id();
    let signer = NodeEnvelopeSigner::new(peer_ed, peer_ml);
    let env = signer.seal_replace("demo/x", b"1", unix_now_ms()).unwrap();
    assert!(registry.author_keys(&id).unwrap().ml_dsa65.is_some());
    env.verify(&registry).expect("verifies before the revocation");

    assert!(list.revoke_host(&id, "banned"));
    assert!(registry.get(&id).is_none(), "registry entry dropped");
    assert!(registry.author_keys(&id).is_none(), "neither key resolves");
    assert!(matches!(env.verify(&registry), Err(VerifyError::UnknownAuthor)));
    // The pin stays, so an un-revoked node cannot re-pin another key.
    assert!(registry.pq_pins().get(&id).is_some());
    // The admitted-set slot is free again.
    assert!(registry.register_admitted(*peer.ed25519(), None, 1).is_ok());
}
