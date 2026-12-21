//! PQ cutover rule for user-key rotation (audit F6, card 04379bb9).

use super::*;
use chrono::TimeZone;
use weftos_pq_sign::DualSignature;

fn key(n: u8) -> SigningKey {
    SigningKey::from_bytes(&[n; 32])
}
fn ml(n: u8) -> mldsa65::SigningKey {
    mldsa65::SigningKey::from_seed(&[n; 32])
}
fn t(secs: i64) -> DateTime<Utc> {
    Utc.timestamp_opt(1_800_000_000 + secs, 0).unwrap()
}
fn pk(k: &SigningKey) -> [u8; 32] {
    k.verifying_key().to_bytes()
}

/// a -> b is the cutover (t10, b gets ML key 12), b -> c is dual (t20, c gets 13).
fn cut_then_dual() -> (RotationRecord, RotationRecord) {
    let r1 = RotationRecord::sign_pq(&key(1), &key(2), None, &ml(12), None, t(10)).unwrap();
    let r2 = RotationRecord::sign_pq(&key(2), &key(3), Some(&ml(12)), &ml(13), Some(&r1), t(20)).unwrap();
    (r1, r2)
}

#[test]
fn an_ed25519_only_rotation_after_the_cutover_is_a_downgrade() {
    let (r1, _) = cut_then_dual();
    let ed_only = RotationRecord::sign(&key(2), &key(3), Some(&r1), t(20));
    ed_only.verify().expect("the record itself is well signed");
    let err = UserKeyHistory::from_records(&pk(&key(3)), &[r1.clone(), ed_only]).unwrap_err();
    assert!(matches!(err, RotationError::Downgrade { seq: 2 }), "{err}");
    assert!(err.to_string().contains("after the ML-DSA-65 cutover"), "{err}");

    // A version-2 record that skips the previous ML-DSA-65 key's signature
    // is a second "cutover" and is refused the same way.
    let recut = RotationRecord::sign_pq(&key(2), &key(3), None, &ml(13), Some(&r1), t(20)).unwrap();
    let err = UserKeyHistory::from_records(&pk(&key(3)), &[r1.clone(), recut.clone()]).unwrap_err();
    assert!(matches!(err, RotationError::Downgrade { seq: 2 }), "{err}");

    // The log refuses to append either.
    let dir = tempfile::tempdir().unwrap();
    let log = RotationLog::new(dir.path());
    log.append(&r1).unwrap();
    assert!(matches!(log.append(&recut), Err(RotationError::Downgrade { .. })));
    assert_eq!(log.read().unwrap().len(), 1);
}

#[test]
fn a_dual_rotation_after_the_cutover_is_accepted() {
    let (r1, r2) = cut_then_dual();
    let h = UserKeyHistory::from_records(&pk(&key(3)), &[r1.clone(), r2.clone()]).unwrap();
    assert_eq!(h.rotations(), 2);
    assert_eq!(h.cutover_at(), Some(t(10)));
    assert_eq!(h.current_mldsa65(), Some(ml(13).verifying_key()));
    assert_eq!(h.mldsa65_for(&pk(&key(2))), Some(ml(12).verifying_key()));
    assert_eq!(h.mldsa65_for(&pk(&key(1))), None, "the pre-cutover key has no ML-DSA-65 key");

    // Signed by the wrong previous ML-DSA-65 key.
    let wrong = RotationRecord::sign_pq(&key(2), &key(3), Some(&ml(99)), &ml(13), Some(&r1), t(20)).unwrap();
    assert!(matches!(
        UserKeyHistory::from_records(&pk(&key(3)), &[r1.clone(), wrong]),
        Err(RotationError::BadSignature { which: "old ML-DSA-65", .. })
    ));
    // A previous-key signature with no PQ key before it is not a cutover.
    let orphan = RotationRecord::sign_pq(&key(1), &key(2), Some(&ml(11)), &ml(12), None, t(10)).unwrap();
    assert!(matches!(
        UserKeyHistory::from_records(&pk(&key(2)), &[orphan]),
        Err(RotationError::Broken { .. })
    ));
}

#[test]
fn the_pq_fields_cannot_be_stripped_or_swapped() {
    let (r1, _) = cut_then_dual();
    let mut stripped = r1.clone();
    stripped.v = ROTATION_VERSION;
    stripped.new_mldsa65_vk = None;
    stripped.sig_pq_new = None;
    assert!(matches!(stripped.verify(), Err(RotationError::BadSignature { which: "old", .. })));

    let mut swapped = r1.clone();
    swapped.new_mldsa65_vk = Some(hex_encode(ml(77).verifying_key().as_bytes()));
    assert!(swapped.verify().is_err(), "the ML-DSA-65 key is covered by the Ed25519 signatures");

    let mut no_possession = r1;
    no_possession.sig_pq_new = None;
    assert!(matches!(no_possession.verify(), Err(RotationError::Malformed { .. })));
}

#[test]
fn backdated_retired_key_material_after_the_cutover_needs_a_dual_signature() {
    let (r1, r2) = cut_then_dual();
    let h = UserKeyHistory::from_records(&pk(&key(3)), &[r1, r2]).unwrap();
    let b = pk(&key(2));
    // Key b was retired at t20, but the identity cut over at t10: Ed25519-only
    // material dated in between is what a quantum forger would backdate.
    assert!(!h.accepts(&b, t(15)), "Ed25519-only retired-key material after the cutover");
    assert!(h.accepts(&b, t(10)) && h.accepts(&b, t(5)), "up to the cutover it still counts");
    assert!(h.accepts(&pk(&key(1)), t(10)), "the pre-cutover key up to its rotation point");
    assert!(h.accepts(&pk(&key(3)), t(1_000)), "the current key");

    let (msg, ctx) = (b"cert body".as_slice(), b"weftos/test/cert".as_slice());
    let dual = DualSignature::sign_bound(msg, ctx, &key(2), &ml(12)).unwrap();
    assert!(h.accepts_dual(&b, t(15), msg, ctx, &dual));
    assert!(!h.accepts_dual(&b, t(21), msg, ctx, &dual), "past b's rotation point");
    assert!(!h.accepts_dual(&b, t(15), b"other", ctx, &dual));
    let wrong_pq = DualSignature::sign_bound(msg, ctx, &key(2), &ml(99)).unwrap();
    assert!(!h.accepts_dual(&b, t(15), msg, ctx, &wrong_pq));
    let classical = DualSignature::sign(msg, ctx, &key(2), None).unwrap();
    assert!(!h.accepts_dual(&b, t(15), msg, ctx, &classical), "a stripped PQ half");
    let a_dual = DualSignature::sign_bound(msg, ctx, &key(1), &ml(12)).unwrap();
    assert!(!h.accepts_dual(&pk(&key(1)), t(5), msg, ctx, &a_dual), "no ML-DSA-65 key bound to a");
}

#[test]
fn version_1_records_keep_their_wire_form() {
    let r = RotationRecord::sign(&key(1), &key(2), None, t(10));
    let line = serde_json::to_string(&r).unwrap();
    assert!(!line.contains("mldsa65") && !line.contains("sig_pq"), "{line}");
    let h = UserKeyHistory::from_records(&pk(&key(2)), std::slice::from_ref(&r)).unwrap();
    assert_eq!(h.cutover_at(), None);
    assert!(h.accepts(&pk(&key(1)), t(10)));

    let mut smuggled = r;
    smuggled.sig_pq_new = Some("00".into());
    assert!(matches!(smuggled.verify(), Err(RotationError::Malformed { .. })));
}

#[test]
fn the_history_refuses_an_ml_dsa_key_other_than_the_one_held() {
    let (r1, r2) = cut_then_dual();
    let h = UserKeyHistory::from_records(&pk(&key(3)), &[r1.clone(), r2]).unwrap();
    h.check_held_mldsa65(ml(13).verifying_key()).expect("the key the history binds to the current user key");
    let err = h.check_held_mldsa65(ml(12).verifying_key()).unwrap_err();
    assert!(matches!(err, RotationError::PqKeyMismatch { .. }), "{err}");
    let shown = err.to_string();
    assert!(shown.contains("ML-DSA-65"), "{shown}");

    // Before the cutover the history binds no ML-DSA-65 key: nothing to compare.
    UserKeyHistory::single(&pk(&key(1))).check_held_mldsa65(ml(99).verifying_key()).unwrap();
    let v1 = RotationRecord::sign(&key(1), &key(2), None, t(10));
    UserKeyHistory::from_records(&pk(&key(2)), &[v1]).unwrap().check_held_mldsa65(ml(99).verifying_key()).unwrap();
}
