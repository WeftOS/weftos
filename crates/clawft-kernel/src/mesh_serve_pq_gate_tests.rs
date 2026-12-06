//! ADR-133 through the shipped path: `admit_first_frame` with a real
//! `CryptoGate`, under `enforce` and `observe`, over a file-backed pin store;
//! plus the admission caps (a full store, open membership, leaf peers).

use std::sync::{Arc, Barrier};

use async_trait::async_trait;
use base64::Engine as _;

use super::*;
use crate::mesh_admit::{CryptoGate, OpenVerdicts, Verdict, VerdictRequest, VerdictSource};
use crate::mesh_noise::EncryptedChannel;
use crate::node_pq::{MlDsa65SigningKey, unix_now_ms};
use crate::node_pq_pins::{MAX_PINS, NODE_PQ_PINS_FILE, PqPins};
use crate::node_registry::NodeRegistry;
use crate::revocation::RevocationList;
use clawft_types::config::MeshAdmissionMode;
use ed25519_dalek::SigningKey;

const GENESIS: [u8; 32] = [7u8; 32];
const HASH: [u8; 32] = [1u8; 32];
const STATIC: [u8; 32] = [2u8; 32];

/// A session whose handshake hash and remote static the hellos sign.
struct Session;

#[async_trait]
impl EncryptedChannel for Session {
    async fn send_encrypted(&mut self, _: &[u8]) -> Result<(), crate::mesh::MeshError> {
        Ok(())
    }
    async fn recv_encrypted(&mut self) -> Result<Vec<u8>, crate::mesh::MeshError> {
        std::future::pending().await
    }
    fn remote_static_key(&self) -> Option<&[u8]> {
        Some(&STATIC)
    }
    fn handshake_hash(&self) -> Option<&[u8]> {
        Some(&HASH)
    }
    async fn close(&mut self) -> Result<(), crate::mesh::MeshError> {
        Ok(())
    }
}

/// A verdict source that decides membership (it is not open).
struct Members;

#[async_trait]
impl VerdictSource for Members {
    async fn verdict(&self, _: &VerdictRequest) -> Verdict {
        Verdict::Permit
    }
}

fn gate(mode: MeshAdmissionMode, source: Arc<dyn VerdictSource>) -> CryptoGate {
    let dir = tempfile::tempdir().unwrap().keep();
    CryptoGate::new(GENESIS, Arc::new(RevocationList::new(dir.join("revoked.json"))), source, mode)
}

fn enforce() -> CryptoGate {
    gate(MeshAdmissionMode::Enforce, Arc::new(Members))
}

fn now_s() -> u64 {
    unix_now_ms() / 1000
}

fn ed(seed: u8) -> SigningKey {
    SigningKey::from_bytes(&[seed; 32])
}

fn ml(seed: u8) -> MlDsa65SigningKey {
    MlDsa65SigningKey::from_seed(&[seed; 32])
}

fn dual(e: u8, m: u8) -> Vec<u8> {
    AdmitHello::sign_dual(&ed(e), &ml(m), &HASH, &STATIC, &GENESIS, now_s(), "linux", vec![])
        .unwrap()
        .to_bytes()
}

fn classical(e: u8) -> Vec<u8> {
    AdmitHello::sign(&ed(e), &HASH, &STATIC, &GENESIS, now_s(), "linux", vec![]).to_bytes()
}

fn node_id(e: u8) -> String {
    crate::node_id::node_id_from_pubkey(&ed(e).verifying_key().to_bytes())
}

async fn admit(
    gate: &dyn AdmissionGate,
    registry: &NodeRegistry,
    frame: Vec<u8>,
) -> Result<Active, Refusal> {
    admit_first_frame(&Session, ChannelKind::Noise, gate, frame, Some(registry))
        .await
        .map(|(active, _)| active)
}

fn file_registry(dir: &std::path::Path) -> NodeRegistry {
    NodeRegistry::with_pq_pins(PqPins::load(dir.join(NODE_PQ_PINS_FILE)).unwrap())
}

#[tokio::test]
async fn enforce_pins_the_first_dual_hello_then_closes_a_changed_key_and_a_downgrade() {
    let dir = tempfile::tempdir().unwrap();
    let registry = file_registry(dir.path());
    let gate = enforce();
    let id = node_id(1);

    let active = admit(&gate, &registry, dual(1, 1)).await.expect("first dual hello admitted");
    assert!(active.admitted);
    assert_eq!(active.bound.as_deref(), Some(id.as_str()));
    assert_eq!(registry.get(&id).unwrap().ml_dsa65.as_ref(), Some(ml(1).verifying_key()));

    // A different ML-DSA key for the pinned node closes the connection.
    let err = admit(&gate, &registry, dual(1, 2)).await.err().expect("mismatch refused");
    assert_eq!(err.code, "pq_key_mismatch");
    // So does a classical hello from it.
    let err = admit(&gate, &registry, classical(1)).await.err().expect("downgrade refused");
    assert_eq!(err.code, "pq_downgrade");
    // The pinned key still gets in, and the pin survived the attempts.
    admit(&gate, &registry, dual(1, 1)).await.expect("the pinned key is admitted");
    let reloaded = file_registry(dir.path());
    assert_eq!(reloaded.pq_pins().get(&id).unwrap().ml_dsa65, *ml(1).verifying_key());
}

#[tokio::test]
async fn observe_pins_and_registers_nothing_and_serves_a_mismatch_as_legacy() {
    let registry = NodeRegistry::new();
    let observe = gate(MeshAdmissionMode::Observe, Arc::new(Members));

    let active = admit(&observe, &registry, dual(1, 1)).await.unwrap();
    assert!(!active.admitted, "key possession is not membership");
    assert!(registry.pq_pins().is_empty());
    assert!(!registry.contains(&node_id(1)));

    // A node pinned earlier (under enforce): observe serves a changed key
    // as an unverified legacy peer, with no bound identity.
    let enforcing = enforce();
    admit(&enforcing, &registry, dual(2, 1)).await.unwrap();
    let active = admit(&observe, &registry, dual(2, 2)).await.expect("observe never closes");
    assert!(!active.admitted);
    assert_eq!(active.bound, None);
    assert_eq!(active.class, PeerClass::Legacy);
    let active = admit(&observe, &registry, classical(2)).await.expect("observe never closes");
    assert_eq!((active.admitted, active.bound), (false, None));
    assert_eq!(registry.pq_pins().get(&node_id(2)).unwrap().ml_dsa65, *ml(1).verifying_key());
}

#[test]
fn racing_hellos_with_different_keys_for_one_node_leave_exactly_one_pin() {
    let dir = tempfile::tempdir().unwrap();
    let registry = file_registry(dir.path());
    let gate = enforce();
    const NODES: u8 = 20;
    for e in 1..=NODES {
        let barrier = Barrier::new(2);
        let outcomes: Vec<Result<Active, Refusal>> = std::thread::scope(|s| {
            let racers: Vec<_> = [1u8, 2]
                .into_iter()
                .map(|m| {
                    let (registry, gate, barrier) = (&registry, &gate, &barrier);
                    let frame = dual(e, m);
                    s.spawn(move || {
                        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
                        barrier.wait();
                        rt.block_on(admit(gate, registry, frame))
                    })
                })
                .collect();
            racers.into_iter().map(|r| r.join().unwrap()).collect()
        });
        assert_eq!(outcomes.iter().filter(|o| o.is_ok()).count(), 1, "node {e}: exactly one hello wins");
        let loser = outcomes.iter().find_map(|o| o.as_ref().err()).unwrap();
        assert_eq!(loser.code, "pq_key_mismatch", "node {e}");
    }
    assert_eq!(registry.pq_pins().len(), usize::from(NODES), "one pin per node");
    assert_eq!(file_registry(dir.path()).pq_pins().len(), usize::from(NODES), "and on disk");
}

/// A pin file holding `MAX_PINS` distinct peers (one shared ML-DSA key; the
/// store checks ids against Ed25519 keys, not key reuse).
fn full_store(dir: &std::path::Path) -> NodeRegistry {
    let ml_b64 = base64::engine::general_purpose::STANDARD.encode(ml(9).verifying_key().as_bytes());
    let pins: serde_json::Map<String, serde_json::Value> = (0..MAX_PINS as u32)
        .map(|i| {
            let mut seed = [0u8; 32];
            seed[..4].copy_from_slice(&i.to_be_bytes());
            seed[4] = 0xAA;
            let pk = SigningKey::from_bytes(&seed).verifying_key().to_bytes();
            let rec = serde_json::json!({
                "ed25519": hex::encode(pk), "ml_dsa65": ml_b64,
                "pinned_at_ms": 1, "source": "admission",
            });
            (crate::node_id::node_id_from_pubkey(&pk), rec)
        })
        .collect();
    let body = serde_json::json!({ "version": 1, "pins": pins });
    let path = dir.join(NODE_PQ_PINS_FILE);
    std::fs::write(&path, serde_json::to_vec(&body).unwrap()).unwrap();
    NodeRegistry::with_pq_pins(PqPins::load(path).unwrap())
}

#[tokio::test]
async fn enforce_refuses_a_new_dual_peer_when_the_pin_store_is_full() {
    let dir = tempfile::tempdir().unwrap();
    let registry = full_store(dir.path());
    assert_eq!(registry.pq_pins().len(), MAX_PINS);
    let gate = enforce();

    let err = admit(&gate, &registry, dual(1, 1)).await.err().expect("not admitted unpinned");
    assert_eq!(err.code, "pq_pins_full");
    assert_eq!(registry.pq_pins().full_refusals(), 1);
    assert!(!registry.contains(&node_id(1)), "a refused peer is not registered");
    assert_eq!(registry.pq_pins().len(), MAX_PINS, "the cap was not overshot");

    // A peer with no ML-DSA key takes no pin slot and still gets in.
    admit(&gate, &registry, classical(3)).await.expect("classical peers need no pin");
}

#[tokio::test]
async fn enforce_refuses_a_dual_peer_whose_pin_cannot_be_written() {
    let dir = tempfile::tempdir().unwrap();
    let blocked = dir.path().join("blocked");
    let registry = NodeRegistry::with_pq_pins(PqPins::load(blocked.join(NODE_PQ_PINS_FILE)).unwrap());
    std::fs::write(&blocked, b"not a directory").unwrap();

    let err = admit(&enforce(), &registry, dual(1, 1)).await.err().expect("not admitted unpinned");
    assert_eq!(err.code, "pq_pin_unwritten");
    assert!(registry.pq_pins().is_empty());
    assert!(!registry.contains(&node_id(1)));
}

#[tokio::test]
async fn open_membership_admits_but_neither_pins_nor_registers() {
    let registry = NodeRegistry::new();
    let open = gate(MeshAdmissionMode::Enforce, Arc::new(OpenVerdicts));
    assert!(open.open_membership());
    assert!(!enforce().open_membership());

    for e in 1..=3 {
        let active = admit(&open, &registry, dual(e, e)).await.expect("open membership admits");
        assert!(active.admitted);
    }
    assert!(registry.pq_pins().is_empty(), "strangers cannot fill the pin store");
    assert!(registry.is_empty(), "or the node registry");
}

#[tokio::test]
async fn a_leaf_class_peer_takes_no_pin_slot() {
    let registry = NodeRegistry::new();
    let hello = AdmitHello::sign_dual(
        &ed(1), &ml(1), &HASH, &STATIC, &GENESIS, now_s(), "esp32",
        vec![crate::mesh_admit::CAP_LEAF.to_owned()],
    )
    .unwrap();
    let active = admit(&enforce(), &registry, hello.to_bytes()).await.expect("leaf admitted");
    assert_eq!(active.class, PeerClass::Leaf);
    assert!(registry.pq_pins().is_empty());
    assert!(!registry.contains(&node_id(1)));
}

#[test]
fn a_second_node_registry_install_is_refused_and_keeps_the_first() {
    let runtime = crate::mesh_runtime::MeshRuntime::new("a".repeat(32));
    let first = NodeRegistry::new();
    let id = node_id(1);
    first.register_admitted(ed(1).verifying_key().to_bytes(), Some("first".into()), 8).unwrap();
    runtime.set_node_registry(first).expect("first install");

    // Boot turns this Err into a boot error rather than dropping it.
    assert!(runtime.set_node_registry(NodeRegistry::new()).is_err());
    assert!(runtime.node_registry().unwrap().contains(&id), "the first registry stays");
}
