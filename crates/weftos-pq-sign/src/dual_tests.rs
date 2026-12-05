use super::*;
use rand::rngs::OsRng;

fn keys() -> (ed25519_dalek::SigningKey, mldsa65::SigningKey) {
    (ed25519_dalek::SigningKey::generate(&mut OsRng), mldsa65::SigningKey::generate())
}

#[test]
fn v2_round_trip_is_post_quantum() {
    let (ed, ml) = keys();
    let sig = DualSignature::sign(b"m", CONTEXT_DUAL_V2, &ed, Some(&ml)).unwrap();
    assert_eq!(sig.suite, SigSuite::Ed25519MlDsa65V2);
    let v = sig.verify(b"m", CONTEXT_DUAL_V2, &ed.verifying_key(), Some(ml.verifying_key()));
    assert!(v.is_post_quantum());
    let none = sig.verify(b"m", CONTEXT_DUAL_V2, &ed.verifying_key(), None);
    assert_eq!(none, Verdict::Valid(PqStatus::NotChecked));
}

#[test]
fn tamper_rejects_each_half() {
    let (ed, ml) = keys();
    let (edv, mlv) = (ed.verifying_key(), ml.verifying_key().clone());
    let sig = DualSignature::sign(b"m", CONTEXT_DUAL_V2, &ed, Some(&ml)).unwrap();
    assert_eq!(
        sig.verify(b"x", CONTEXT_DUAL_V2, &edv, Some(&mlv)),
        Verdict::Rejected(RejectReason::Ed25519)
    );
    let mut bad = sig.clone();
    bad.ml_dsa65.as_mut().unwrap()[7] ^= 0x80;
    assert_eq!(
        bad.verify(b"m", CONTEXT_DUAL_V2, &edv, Some(&mlv)),
        Verdict::Rejected(RejectReason::MlDsa65)
    );
    assert_eq!(
        sig.verify(b"m", b"other-context", &edv, Some(&mlv)),
        Verdict::Rejected(RejectReason::MlDsa65)
    );
}

#[test]
fn legacy_is_valid_on_ed25519_but_never_post_quantum() {
    let (ed, ml) = keys();
    let legacy = DualSignature {
        ed25519: ed.sign(b"m").to_bytes().to_vec(),
        ml_dsa65: Some(vec![0xAB; LEGACY_PLACEHOLDER_LEN]),
        suite: SigSuite::LegacyPlaceholderV1,
    };
    let v = legacy.verify(b"m", CONTEXT_DUAL_V2, &ed.verifying_key(), Some(ml.verifying_key()));
    assert_eq!(v, Verdict::Valid(PqStatus::LegacyPlaceholder));
    assert!(v.is_valid() && v.is_legacy() && !v.is_post_quantum());
    // Ed25519 is still strict for legacy signatures.
    let v = legacy.verify(b"x", CONTEXT_DUAL_V2, &ed.verifying_key(), None);
    assert_eq!(v, Verdict::Rejected(RejectReason::Ed25519));
}

#[test]
fn old_serde_shape_deserializes_as_legacy() {
    let old = r#"{"ed25519":[1,2],"ml_dsa65":null}"#;
    let s: DualSignature = serde_json::from_str(old).unwrap();
    assert_eq!(s.suite, SigSuite::LegacyPlaceholderV1);
    let new = serde_json::to_value(DualSignature {
        ed25519: vec![],
        ml_dsa65: None,
        suite: SigSuite::Ed25519MlDsa65V2,
    })
    .unwrap();
    assert_eq!(new["suite"], "ed25519+ml-dsa-65/v2");
}

#[test]
fn binary_round_trip_and_rejections() {
    let (ed, ml) = keys();
    let sig = DualSignature::sign(b"m", CONTEXT_DUAL_V2, &ed, Some(&ml)).unwrap();
    let b = sig.to_bytes();
    assert_eq!(DualSignature::from_bytes(&b).unwrap(), sig);
    let mut bad_tag = b.clone();
    bad_tag[3] = 9;
    assert!(DualSignature::from_bytes(&bad_tag).is_err());
    assert!(DualSignature::from_bytes(&b[..b.len() - 1]).is_err());
    assert!(DualSignature::from_bytes(b"WDX").is_err());
}

#[test]
fn suite_names_round_trip() {
    for s in [SigSuite::LegacyPlaceholderV1, SigSuite::Ed25519MlDsa65V2] {
        assert_eq!(SigSuite::parse(s.as_str()).unwrap(), s);
        assert_eq!(SigSuite::from_tag(s.tag()).unwrap(), s);
    }
}

// Bound v3 suite and the post-quantum-required verify API.

const CTX_V3: &[u8] = b"weftos/test/v3";

fn sign_v3(msg: &[u8]) -> (DualSignature, ed25519_dalek::SigningKey, mldsa65::SigningKey) {
    let (ed, ml) = keys();
    let sig = DualSignature::sign_bound(msg, CTX_V3, &ed, &ml).expect("v3 signing succeeds");
    (sig, ed, ml)
}

/// Parse a `key=hex` line from a test-vector file.
fn field(vector: &str, key: &str) -> Vec<u8> {
    let prefix = format!("{key}=");
    let hex = vector
        .lines()
        .find_map(|l| l.strip_prefix(&prefix))
        .unwrap_or_else(|| panic!("vector has no {key}"));
    (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).expect("vector field is hex"))
        .collect()
}

#[test]
fn v3_round_trip_passes_pq_required() {
    let (sig, ed, ml) = sign_v3(b"m");
    assert_eq!(sig.suite, SigSuite::Ed25519MlDsa65V3Bound);
    let (edv, mlv) = (ed.verifying_key(), ml.verifying_key());
    assert_eq!(sig.verify_pq_required(b"m", CTX_V3, &edv, mlv), Ok(()));
    assert_eq!(sig.verify_pq_required_allow_v2(b"m", CTX_V3, &edv, mlv), Ok(()));
    assert_eq!(sig.verify(b"m", CTX_V3, &edv, Some(mlv)), Verdict::Valid(PqStatus::Verified));
    let decoded = DualSignature::from_bytes(&sig.to_bytes()).expect("v3 binary form parses");
    assert_eq!(decoded, sig);
    assert_eq!(decoded.verify_pq_required(b"m", CTX_V3, &edv, mlv), Ok(()));
    let json = serde_json::to_value(&sig).expect("serializes");
    assert_eq!(json["suite"], "ed25519+ml-dsa-65/v3-bound");
}

#[test]
fn v3_rejects_wrong_message_context_and_keys() {
    let (sig, ed, ml) = sign_v3(b"m");
    let (edv, mlv) = (ed.verifying_key(), ml.verifying_key());
    assert_eq!(sig.verify_pq_required(b"x", CTX_V3, &edv, mlv), Err(RejectReason::Ed25519));
    assert_eq!(sig.verify_pq_required(b"m", b"other", &edv, mlv), Err(RejectReason::Ed25519));
    let (other_ed, other_ml) = keys();
    assert_eq!(
        sig.verify_pq_required(b"m", CTX_V3, &other_ed.verifying_key(), mlv),
        Err(RejectReason::Ed25519)
    );
    assert_eq!(
        sig.verify_pq_required(b"m", CTX_V3, &edv, other_ml.verifying_key()),
        Err(RejectReason::MlDsa65)
    );
    let mut bad = sig.clone();
    bad.ml_dsa65.as_mut().expect("v3 has a PQ half")[7] ^= 0x80;
    assert_eq!(bad.verify_pq_required(b"m", CTX_V3, &edv, mlv), Err(RejectReason::MlDsa65));
}

/// The suite tag is inside the signed bytes: relabelling v3 as v2 fails
/// even through the v2-accepting method, and v2 relabelled as v3 fails too.
#[test]
fn suite_relabel_is_rejected_both_ways() {
    let (sig, ed, ml) = sign_v3(b"m");
    let (edv, mlv) = (ed.verifying_key(), ml.verifying_key());
    let mut as_v2 = sig.clone();
    as_v2.suite = SigSuite::Ed25519MlDsa65V2;
    assert_eq!(as_v2.verify_pq_required(b"m", CTX_V3, &edv, mlv), Err(RejectReason::UnboundSuite));
    assert_eq!(
        as_v2.verify_pq_required_allow_v2(b"m", CTX_V3, &edv, mlv),
        Err(RejectReason::Ed25519)
    );
    let mut bytes = sig.to_bytes();
    bytes[3] = SigSuite::Ed25519MlDsa65V2.tag();
    let parsed = DualSignature::from_bytes(&bytes).expect("relabelled form still parses");
    assert!(parsed.verify_pq_required_allow_v2(b"m", CTX_V3, &edv, mlv).is_err());

    let v2 = DualSignature::sign(b"m", CTX_V3, &ed, Some(&ml)).expect("v2 signing succeeds");
    let mut as_v3 = v2;
    as_v3.suite = SigSuite::Ed25519MlDsa65V3Bound;
    assert_eq!(as_v3.verify_pq_required(b"m", CTX_V3, &edv, mlv), Err(RejectReason::Ed25519));
}

/// A v2 signature over bytes that happen to look like a v3 bound string
/// cannot pass as v3: the v3 ML-DSA-65 half uses a context v2 refuses.
#[test]
fn v2_signature_over_bound_bytes_is_not_v3() {
    let (ed, ml) = keys();
    let (edv, mlv) = (ed.verifying_key(), ml.verifying_key());
    let bound = bound_signing_bytes(CTX_V3, b"m").expect("ctx fits");
    let mut forged = DualSignature::sign(&bound, CTX_V3, &ed, Some(&ml)).expect("v2 signs");
    forged.suite = SigSuite::Ed25519MlDsa65V3Bound;
    assert_eq!(forged.verify_pq_required(b"m", CTX_V3, &edv, mlv), Err(RejectReason::MlDsa65));
    assert!(matches!(
        DualSignature::sign(&bound, BOUND_DOMAIN, &ed, Some(&ml)),
        Err(Error::Malformed(_))
    ));
}

#[test]
fn stripped_pq_half_is_rejected() {
    let (sig, ed, ml) = sign_v3(b"m");
    let (edv, mlv) = (ed.verifying_key(), ml.verifying_key());
    let mut stripped = sig.clone();
    stripped.ml_dsa65 = None;
    assert_eq!(stripped.verify_pq_required(b"m", CTX_V3, &edv, mlv), Err(RejectReason::PqAbsent));
    assert_eq!(
        stripped.verify(b"m", CTX_V3, &edv, Some(mlv)),
        Verdict::Rejected(RejectReason::PqAbsent)
    );
    assert!(DualSignature::from_bytes(&stripped.to_bytes()).is_err());

    // A v2 signature made without an ML-DSA key is classical-only.
    let v2_ed_only = DualSignature::sign(b"m", CTX_V3, &ed, None).expect("v2 signing succeeds");
    assert!(v2_ed_only.verify(b"m", CTX_V3, &edv, Some(mlv)).is_valid());
    assert_eq!(
        v2_ed_only.verify_pq_required_allow_v2(b"m", CTX_V3, &edv, mlv),
        Err(RejectReason::PqAbsent)
    );
}

#[test]
fn legacy_placeholder_is_rejected_by_pq_required() {
    let (ed, ml) = keys();
    let legacy = DualSignature {
        ed25519: ed.sign(b"m").to_bytes().to_vec(),
        ml_dsa65: Some(vec![0xAB; LEGACY_PLACEHOLDER_LEN]),
        suite: SigSuite::LegacyPlaceholderV1,
    };
    let (edv, mlv) = (ed.verifying_key(), ml.verifying_key());
    assert!(legacy.verify(b"m", CTX_V3, &edv, Some(mlv)).is_valid());
    assert_eq!(legacy.verify_pq_required(b"m", CTX_V3, &edv, mlv), Err(RejectReason::LegacySuite));
    assert_eq!(
        legacy.verify_pq_required_allow_v2(b"m", CTX_V3, &edv, mlv),
        Err(RejectReason::LegacySuite)
    );
}

#[test]
fn v2_needs_the_explicit_legacy_method() {
    let (ed, ml) = keys();
    let (edv, mlv) = (ed.verifying_key(), ml.verifying_key());
    let v2 = DualSignature::sign(b"m", CONTEXT_DUAL_V2, &ed, Some(&ml)).expect("v2 signs");
    assert_eq!(
        v2.verify_pq_required(b"m", CONTEXT_DUAL_V2, &edv, mlv),
        Err(RejectReason::UnboundSuite)
    );
    assert_eq!(v2.verify_pq_required_allow_v2(b"m", CONTEXT_DUAL_V2, &edv, mlv), Ok(()));
    let (_, other_ml) = keys();
    assert_eq!(
        v2.verify_pq_required_allow_v2(b"m", CONTEXT_DUAL_V2, &edv, other_ml.verifying_key()),
        Err(RejectReason::MlDsa65)
    );
}

#[test]
fn context_limit_is_enforced() {
    let (ed, ml) = keys();
    let long = [b'c'; 256];
    assert!(matches!(bound_signing_bytes(&long, b"m"), Err(Error::ContextTooLong(256))));
    assert!(DualSignature::sign_bound(b"m", &long, &ed, &ml).is_err());
    let (sig, ed, ml) = sign_v3(b"m");
    assert_eq!(
        sig.verify_pq_required(b"m", &long, &ed.verifying_key(), ml.verifying_key()),
        Err(RejectReason::Context)
    );
    let max = [b'c'; 255];
    let bound = bound_signing_bytes(&max, b"").expect("255-byte context fits");
    assert_eq!(bound[BOUND_DOMAIN.len() + 1], 255);
}

/// Known answer, made independently with OpenSSL 4.1.0 from fixed public
/// test seeds: the bound layout, the deterministic Ed25519 half and a
/// deterministic ML-DSA-65 half must stay byte-for-byte compatible.
#[test]
fn v3_known_answer_vector() {
    let v = include_str!("../testdata/dual-v3-bound.vector");
    let (ctx, msg) = (field(v, "ctx"), field(v, "msg"));
    assert_eq!(bound_signing_bytes(&ctx, &msg).expect("ctx fits"), field(v, "bound"));

    let ed_seed: [u8; 32] = field(v, "ed_seed").try_into().expect("32-byte seed");
    let ml_seed: [u8; mldsa65::SEED_LEN] = field(v, "ml_seed").try_into().expect("32-byte seed");
    let ed = ed25519_dalek::SigningKey::from_bytes(&ed_seed);
    let ml = mldsa65::SigningKey::from_seed(&ml_seed);
    assert_eq!(ed.verifying_key().as_bytes().as_slice(), field(v, "ed_pk"));
    assert_eq!(ml.verifying_key().as_bytes(), field(v, "ml_pk"));

    // Ed25519 is deterministic, so our signer reproduces OpenSSL's half.
    let ours = DualSignature::sign_bound(&msg, &ctx, &ed, &ml).expect("v3 signs");
    assert_eq!(ours.ed25519, field(v, "ed_sig"));

    let theirs = DualSignature::from_bytes(&field(v, "dual")).expect("vector parses");
    assert_eq!(theirs.suite, SigSuite::Ed25519MlDsa65V3Bound);
    assert_eq!(theirs.ed25519, field(v, "ed_sig"));
    assert_eq!(theirs.ml_dsa65.as_deref(), Some(field(v, "ml_sig").as_slice()));
    let (edv, mlv) = (ed.verifying_key(), ml.verifying_key());
    assert_eq!(theirs.verify_pq_required(&msg, &ctx, &edv, mlv), Ok(()));
    assert!(theirs.verify_pq_required(b"other", &ctx, &edv, mlv).is_err());
}
