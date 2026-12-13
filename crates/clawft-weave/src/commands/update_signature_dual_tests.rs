//! Tests for the Ed25519 + ML-DSA-65 release signature (`.dsig`).

use super::*;
use ed25519_dalek::{Signer, SigningKey};
use weftos_pq_sign::{MlDsa65SigningKey, SigSuite};

const DOC: &str = r#"{"schema":1,"kind":"weftos-release","tag":"v1.0.0","published":"2026-10-01T12:00:00Z","assets":{"dist-manifest.json":"0000000000000000000000000000000000000000000000000000000000000000"}}"#;

fn ed(n: u8) -> SigningKey {
    SigningKey::from_bytes(&[n; 32])
}

fn ml(n: u8) -> MlDsa65SigningKey {
    MlDsa65SigningKey::from_seed(&[n; 32])
}

fn sig(k: &SigningKey) -> String {
    let mut m = DOMAIN.to_vec();
    m.extend_from_slice(DOC.as_bytes());
    hex::encode(k.sign(&m).to_bytes())
}

fn transitional() -> ReleasePq {
    ReleasePq::Transitional(ml(7).verifying_key().clone())
}

fn required() -> ReleasePq {
    ReleasePq::Required(ml(7).verifying_key().clone())
}

fn check(dsig: Option<&str>, pq: &ReleasePq) -> anyhow::Result<(SignedRelease, Option<String>)> {
    verify_release(DOC.as_bytes(), &sig(&ed(1)), dsig, &ed(1).verifying_key(), pq)
}

#[test]
fn a_valid_dual_signature_is_accepted_under_both_policies() {
    let dsig = sign_dual(DOC.as_bytes(), &ed(1), &ml(7)).unwrap();
    for pq in [transitional(), required()] {
        let (rel, warning) = check(Some(&dsig), &pq).unwrap();
        assert_eq!(rel.tag, "v1.0.0");
        assert!(warning.is_none(), "{warning:?}");
    }
}

#[test]
fn a_missing_dsig_is_a_downgrade_once_required() {
    let e = check(None, &required()).unwrap_err().to_string();
    assert!(e.contains(DUAL_SIGNATURE) && e.contains("requires"), "{e}");
}

#[test]
fn a_missing_dsig_is_accepted_with_a_warning_before_the_cutover() {
    let (_, warning) = check(None, &transitional()).unwrap();
    let w = warning.expect("a classical-only release is flagged");
    assert!(w.contains("not post-quantum"), "{w}");
}

#[test]
fn an_unpinned_build_checks_only_the_ed25519_signature() {
    assert!(!ReleasePq::Unpinned.wants_dual());
    let (_, warning) = check(Some("not even hex"), &ReleasePq::Unpinned).unwrap();
    assert!(warning.is_none());
}

#[test]
fn a_forged_pq_half_is_refused() {
    // Right Ed25519 key, wrong ML-DSA-65 key.
    let dsig = sign_dual(DOC.as_bytes(), &ed(1), &ml(8)).unwrap();
    for pq in [transitional(), required()] {
        let e = check(Some(&dsig), &pq).unwrap_err().to_string();
        assert!(e.contains("ML-DSA-65"), "{e}");
    }
}

#[test]
fn a_forged_classical_half_is_refused() {
    // Right ML-DSA-65 key, wrong Ed25519 key inside the dual signature.
    let dsig = sign_dual(DOC.as_bytes(), &ed(2), &ml(7)).unwrap();
    let e = check(Some(&dsig), &transitional()).unwrap_err().to_string();
    assert!(e.contains("Ed25519"), "{e}");
}

#[test]
fn a_stripped_pq_half_is_refused() {
    let mut dual = DualSignature::sign_bound(DOC.as_bytes(), DUAL_CTX, &ed(1), &ml(7)).unwrap();
    dual.ml_dsa65 = None;
    let dsig = hex::encode(dual.to_bytes());
    // The bound suite's encoding has no slot for a missing PQ half, so the
    // decoder already refuses it; the verifier would say "absent".
    let e = check(Some(&dsig), &transitional()).unwrap_err().to_string();
    assert!(e.contains("absent") || e.contains("PQ half"), "{e}");
}

#[test]
fn the_unbound_v2_suite_is_refused() {
    let dual = DualSignature::sign(DOC.as_bytes(), DUAL_CTX, &ed(1), Some(&ml(7))).unwrap();
    assert_eq!(dual.suite, SigSuite::Ed25519MlDsa65V2);
    let e = check(Some(&hex::encode(dual.to_bytes())), &transitional()).unwrap_err().to_string();
    assert!(e.contains("v3") || e.contains("bound"), "{e}");
}

#[test]
fn a_dsig_for_another_document_or_context_is_refused() {
    let other = DOC.replace("v1.0.0", "v9.0.0");
    let dsig = sign_dual(other.as_bytes(), &ed(1), &ml(7)).unwrap();
    assert!(check(Some(&dsig), &transitional()).is_err());
    let wrong_ctx = DualSignature::sign_bound(DOC.as_bytes(), b"weftos-cog/dual/v1", &ed(1), &ml(7)).unwrap();
    assert!(check(Some(&hex::encode(wrong_ctx.to_bytes())), &transitional()).is_err());
}

#[test]
fn a_good_dsig_does_not_rescue_a_bad_ed25519_sig() {
    let dsig = sign_dual(DOC.as_bytes(), &ed(1), &ml(7)).unwrap();
    let bad = verify_release(DOC.as_bytes(), &sig(&ed(2)), Some(&dsig), &ed(1).verifying_key(), &required());
    assert!(bad.is_err());
}

#[test]
fn garbage_dsig_is_refused() {
    for junk in ["zz", "abcd", ""] {
        assert!(check(Some(junk), &transitional()).is_err(), "{junk:?}");
    }
}

// ── `.sig` strictness: `verify_strict` ─────────────────────────────

/// The Ed25519 group order L, little endian.
const GROUP_ORDER_LE: [u8; 32] = [
    0xed, 0xd3, 0xf5, 0x5c, 0x1a, 0x63, 0x12, 0x58, 0xd6, 0x9c, 0xf7, 0xa2, 0xde, 0xf9, 0xde, 0x14,
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x10,
];

/// `R || (S + L)`: the same signature with `S` replaced by a non-canonical
/// scalar that is congruent to it modulo L.
fn malleate_s(sig_hex: &str) -> String {
    let mut raw: [u8; 64] = hex::decode(sig_hex)
        .expect("hex")
        .try_into()
        .expect("64 bytes");
    let mut carry = 0u16;
    for (i, l) in GROUP_ORDER_LE.iter().enumerate() {
        let sum = u16::from(raw[32 + i]) + u16::from(*l) + carry;
        raw[32 + i] = sum as u8;
        carry = sum >> 8;
    }
    assert_eq!(carry, 0, "S + L fits in 256 bits for any canonical S");
    hex::encode(raw)
}

#[test]
fn a_malleated_s_signature_is_refused_on_the_sig_path() {
    let key = ed(1);
    let good = sig(&key);
    verify(DOC.as_bytes(), &good, &key.verifying_key()).expect("the control signature verifies");

    let bent = malleate_s(&good);
    assert_ne!(bent, good);
    let err = verify(DOC.as_bytes(), &bent, &key.verifying_key())
        .expect_err("a non-canonical S must not verify")
        .to_string();
    assert!(err.contains("release signature rejected"), "{err}");
}

/// A small-order public key with `R` = the identity point and `S` = 0 is a
/// "signature" over every message under the cofactorless equation
/// `[S]B = R + [k]A`, which plain `verify` accepts; only `verify_strict`
/// rejects the weak key.
#[test]
fn a_weak_key_forgery_is_refused_on_the_sig_path() {
    let mut identity = [0u8; 32];
    identity[0] = 1;
    let weak = VerifyingKey::from_bytes(&identity).expect("the identity encodes a valid point");
    let forged = hex::encode([identity.as_slice(), &[0u8; 32]].concat());
    let err = verify(DOC.as_bytes(), &forged, &weak)
        .expect_err("a signature under a small-order key must not verify")
        .to_string();
    assert!(err.contains("release signature rejected"), "{err}");
}
