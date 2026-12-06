//! ADR-133 at mesh admission: dual hellos, pin checks, and an admitted
//! remote daemon's dual envelope verifying through the node registry.

use std::sync::Arc;

use super::*;
use crate::mesh_admit::{AllowAll, Grant};
use crate::node_pq::{MlDsa65SigningKey, NodeEnvelopeSigner, unix_now_ms};
use crate::node_pq_pins::{PinSource, PqPins};
use crate::node_registry::NodeRegistry;
use clawft_substrate::signed::weftos_substrate_envelope::KeyRegistry as _;
use ed25519_dalek::SigningKey;

const GENESIS: [u8; 32] = [7u8; 32];
const HASH: [u8; 32] = [1u8; 32];
const STATIC: [u8; 32] = [2u8; 32];

fn now_s() -> u64 {
    unix_now_ms() / 1000
}

fn ed(seed: u8) -> SigningKey {
    SigningKey::from_bytes(&[seed; 32])
}

fn ml(seed: u8) -> MlDsa65SigningKey {
    MlDsa65SigningKey::from_seed(&[seed; 32])
}

fn channel() -> ChannelBinding<'static> {
    ChannelBinding { handshake_hash: &HASH, remote_static: Some(&STATIC) }
}

fn dual_hello(e: &SigningKey, m: &MlDsa65SigningKey) -> AdmitHello {
    AdmitHello::sign_dual(e, m, &HASH, &STATIC, &GENESIS, now_s(), "linux", vec![]).unwrap()
}

fn classical_hello(e: &SigningKey) -> AdmitHello {
    AdmitHello::sign(e, &HASH, &STATIC, &GENESIS, now_s(), "linux", vec![])
}

fn member() -> Grant {
    Grant { admitted: true, trust_scope: true, ..Grant::open(PeerClass::Node) }
}

#[test]
fn dual_hello_verifies_with_its_binding() {
    let v = dual_hello(&ed(1), &ml(1)).verify(Some(&channel()), now_s()).unwrap();
    assert!(v.is_post_quantum());
    assert_eq!(v.pq.as_ref().unwrap().ml_dsa65(), ml(1).verifying_key());
}

#[test]
fn stripped_dual_hello_is_a_classical_hello() {
    // What an old verifier sees, and what an old peer sends.
    let mut h = dual_hello(&ed(1), &ml(1));
    h.ml_dsa65.clear();
    h.pq_binding.clear();
    let v = h.verify(Some(&channel()), now_s()).unwrap();
    assert!(!v.is_post_quantum());
    let v = classical_hello(&ed(1)).verify(Some(&channel()), now_s()).unwrap();
    assert!(v.pq.is_none());
}

#[test]
fn half_present_or_tampered_pq_fields_fail_the_hello() {
    let mut half = dual_hello(&ed(1), &ml(1));
    half.pq_binding.clear();
    assert!(matches!(half.verify(Some(&channel()), now_s()), Err(HelloFailure::BadPqBinding)));

    // Swap in another node's ML-DSA key: the binding no longer verifies.
    let mut swapped = dual_hello(&ed(1), &ml(1));
    swapped.ml_dsa65 = dual_hello(&ed(1), &ml(2)).ml_dsa65;
    assert!(matches!(swapped.verify(Some(&channel()), now_s()), Err(HelloFailure::BadPqBinding)));

    let mut garbage = dual_hello(&ed(1), &ml(1));
    garbage.pq_binding = "not base64!".into();
    assert!(matches!(garbage.verify(Some(&channel()), now_s()), Err(HelloFailure::BadPqBinding)));
}

#[test]
fn pin_check_refuses_a_changed_key_and_a_downgrade() {
    let pins = PqPins::in_memory();
    let first = dual_hello(&ed(1), &ml(1)).verify(Some(&channel()), now_s()).unwrap();
    pins.pin(first.pq.as_ref().unwrap(), PinSource::Admission, unix_now_ms()).unwrap();

    let same = dual_hello(&ed(1), &ml(1)).verify(Some(&channel()), now_s()).unwrap();
    assert!(check_pq_pin(Some(&pins), same).is_ok());

    let changed = dual_hello(&ed(1), &ml(2)).verify(Some(&channel()), now_s()).unwrap();
    assert!(matches!(check_pq_pin(Some(&pins), changed), Err(HelloFailure::PqKeyMismatch)));

    let classical = classical_hello(&ed(1)).verify(Some(&channel()), now_s()).unwrap();
    assert!(matches!(check_pq_pin(Some(&pins), classical), Err(HelloFailure::PqDowngrade)));
}

#[tokio::test]
async fn only_an_admitted_member_is_pinned_and_registered() {
    let registry = NodeRegistry::new();
    let v = dual_hello(&ed(1), &ml(1)).verify(Some(&channel()), now_s()).unwrap();

    // observe / off / AllowAll: key possession is not membership.
    record_admitted(&AllowAll, Some(&registry), &v, &Grant::open(PeerClass::Node)).await.unwrap();
    assert!(registry.pq_pins().is_empty());
    assert!(!registry.contains(&v.node_id));

    record_admitted(&AllowAll, Some(&registry), &v, &member()).await.unwrap();
    assert_eq!(registry.pq_pins().len(), 1);
    let node = registry.get(&v.node_id).expect("registered");
    assert_eq!(node.ml_dsa65.as_ref(), Some(ml(1).verifying_key()));
}

#[tokio::test]
async fn ed25519_only_member_registers_then_upgrades_to_dual() {
    let registry = NodeRegistry::new();
    let classical = classical_hello(&ed(2)).verify(Some(&channel()), now_s()).unwrap();
    record_admitted(&AllowAll, Some(&registry), &classical, &member()).await.unwrap();
    assert!(registry.get(&classical.node_id).unwrap().ml_dsa65.is_none());

    let dual = dual_hello(&ed(2), &ml(2)).verify(Some(&channel()), now_s()).unwrap();
    let dual = check_pq_pin(Some(registry.pq_pins()), dual).expect("unpinned: accepted");
    record_admitted(&AllowAll, Some(&registry), &dual, &member()).await.unwrap();
    assert_eq!(registry.get(&dual.node_id).unwrap().ml_dsa65.as_ref(), Some(ml(2).verifying_key()));
}

/// The card's done condition: a remote daemon admitted over the mesh
/// resolves to a trusted ML-DSA-65 key, and its dual envelope verifies
/// through the registry with the post-quantum half checked.
#[tokio::test]
async fn remote_daemon_dual_envelope_verifies_through_the_registry() {
    let dir = tempfile::tempdir().unwrap();
    let pins_path = dir.path().join(crate::node_pq_pins::NODE_PQ_PINS_FILE);
    let registry = NodeRegistry::with_pq_pins(PqPins::load(&pins_path).unwrap());

    // The remote daemon's keys and its first dual hello.
    let (remote_ed, remote_ml) = (ed(9), Arc::new(ml(9)));
    let v = dual_hello(&remote_ed, &remote_ml).verify(Some(&channel()), now_s()).unwrap();
    let v = check_pq_pin(Some(registry.pq_pins()), v).unwrap();
    record_admitted(&AllowAll, Some(&registry), &v, &member()).await.unwrap();

    let keys = registry.author_keys(&v.node_id).expect("remote daemon resolves");
    assert_eq!(keys.ml_dsa65.as_ref(), Some(remote_ml.verifying_key()));

    // An envelope the remote daemon sealed verifies here.
    let remote = NodeEnvelopeSigner::new(remote_ed.clone(), Arc::clone(&remote_ml));
    let env = remote.seal_replace("peer/state", b"{\"ok\":true}", unix_now_ms()).unwrap();
    env.verify(&registry).expect("remote dual envelope verifies");
    let signing_bytes = env
        .fields()
        .to_signing_bytes(clawft_substrate::signed::weftos_substrate_envelope::EnvelopeSuite::Ed25519MlDsa65V3);
    let verdict = env.signature().verify(
        &signing_bytes,
        clawft_substrate::signed::weftos_substrate_envelope::PQ_CONTEXT,
        &keys.ed25519,
        keys.ml_dsa65.as_ref(),
    );
    assert_eq!(
        verdict,
        clawft_substrate::signed::weftos_substrate_envelope::weftos_pq_sign::Verdict::Valid(
            crate::node_pq::PqStatus::Verified
        )
    );

    // The pin survived to disk: a restarted daemon still refuses a new key.
    let reloaded = NodeRegistry::with_pq_pins(PqPins::load(&pins_path).unwrap());
    let impostor = dual_hello(&remote_ed, &ml(10)).verify(Some(&channel()), now_s()).unwrap();
    assert!(matches!(check_pq_pin(Some(reloaded.pq_pins()), impostor), Err(HelloFailure::PqKeyMismatch)));
}
