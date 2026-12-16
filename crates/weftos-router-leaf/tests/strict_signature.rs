//! Release item 7 (2026-11-17): the router leaf's signatures must pass the
//! strict Ed25519 verifier the parent runs (`weftos-leaf-types`
//! `verify_strict`, called from `clawft-kernel` `mesh_leaf::prepare`).
//! The frame is signed on the router's own path (`Journal::enqueue`), from a
//! fixed seed and fixed clock, so the signature is a reproducible vector.

use std::sync::atomic::{AtomicU32, Ordering};

use ed25519_dalek::{SigningKey, VerifyingKey};
use weftos_leaf_types::link::{LeafCertificate, LinkError, SignedPublish};
use weftos_router_leaf::envelope;
use weftos_router_leaf::identity::Identity;
use weftos_router_leaf::journal::{Enqueued, Journal};

/// Gives each `signed_frame` call its own scratch directory: the two tests run
/// in parallel in one process and must not delete each other's journal.
static CALL: AtomicU32 = AtomicU32::new(0);

const SCOPE: &str = "user:0123456789abcdef0123456789abcdef";
const NOW: u64 = 1_794_716_610; // 2026-11-15T04:23:30Z

/// Deterministic RFC 8032 signature of the fixed frame below.
const VECTOR_SIG: &str = "3722f81d9a3b5fa5db2b07da1efb476e0b107a1743df3a707d71f30faa7f9c76aba270f459c3dc4c9162357f1c6b7a69c19a43a524444af45c9c42638e34f808";

/// Ed25519 group order l, little-endian.
const L: [u8; 32] = [
    0xed, 0xd3, 0xf5, 0x5c, 0x1a, 0x63, 0x12, 0x58, 0xd6, 0x9c, 0xf7, 0xa2, 0xde, 0xf9, 0xde, 0x14,
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x10,
];

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn signed_frame() -> (SignedPublish, [u8; 32]) {
    let parent = SigningKey::from_bytes(&[3; 32]);
    let mesh = SigningKey::from_bytes(&[5; 32]);
    let leaf = SigningKey::from_bytes(&[11; 32]);
    let cert = LeafCertificate::issue(&parent, SCOPE.into(), mesh.verifying_key().to_bytes(),
        leaf.verifying_key().to_bytes(), 9, NOW - 60, NOW + 3600, vec!["input.publish".into()]).unwrap();
    let id = Identity::from_parts(leaf, cert, NOW).unwrap();
    let call = CALL.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("weftos-router-leaf-strict-{}-{call}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let mut journal = Journal::open(&dir.join("journal.cbor"), &id).unwrap();
    let topic = envelope::input_topic(&id.leaf_id());
    let payload = envelope::publish(&id.leaf_id(), &topic, 1, NOW, &serde_json::json!({"type": "router_telemetry"}));
    assert_eq!(journal.enqueue(&id, topic, payload).unwrap(), Enqueued::Stored(1));
    let frame = journal.queue.pending[0].clone();
    let _ = std::fs::remove_dir_all(&dir);
    (frame, parent.verifying_key().to_bytes())
}

#[test]
fn router_signatures_pass_the_strict_verifier() {
    let (frame, pinned) = signed_frame();
    // Both the parent-issued certificate and the leaf's frame signature.
    frame.verify(&pinned, NOW).expect("strict verify of the router frame");
    // S is canonical (< l): the top byte of a reduced scalar is at most 0x10.
    assert!(frame.sig[63] <= 0x10);
    // Neither key is small-order or otherwise weak.
    for key in [frame.cert.leaf_pubkey, frame.cert.parent_pubkey] {
        assert!(!VerifyingKey::from_bytes(&key).unwrap().is_weak());
    }
    assert_eq!(hex(&frame.sig), VECTOR_SIG, "deterministic signature vector changed");
}

#[test]
fn the_verifier_is_strict_about_a_non_canonical_s() {
    let (mut frame, pinned) = signed_frame();
    // S + l is the same scalar mod l; a lax verifier would still accept it.
    let mut carry = 0u16;
    for (i, l) in L.iter().enumerate() {
        let sum = u16::from(frame.sig[32 + i]) + u16::from(*l) + carry;
        frame.sig[32 + i] = sum as u8;
        carry = sum >> 8;
    }
    assert_eq!(frame.verify(&pinned, NOW), Err(LinkError::BadSignature));
}
