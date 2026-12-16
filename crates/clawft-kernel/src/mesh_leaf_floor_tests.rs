//! Card e821c460: `LeafIngress::reset_floor` recovers a reflashed leaf
//! without weakening replay protection. A reset needs a re-issued
//! certificate, so frames captured before it cannot be replayed.

use super::*;

struct Fixture {
    _dir: tempfile::TempDir,
    ingress: LeafIngress,
    parent: SigningKey,
    machine_pub: [u8; 32],
    scope: String,
    leaf: SigningKey,
    cert: LeafCertificate,
    id: String,
}

fn fixture(tag: u8) -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    #[cfg(unix)] { use std::os::unix::fs::PermissionsExt; fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).unwrap(); }
    let parent = SigningKey::from_bytes(&[tag; 32]);
    let user_id = key_id(&parent.verifying_key().to_bytes());
    let machine = SigningKey::from_bytes(&[tag + 1; 32]);
    let machine_pub = machine.verifying_key().to_bytes();
    let leaf = SigningKey::from_bytes(&[tag + 2; 32]);
    let scope = format!("user:{user_id}");
    let cert = issue(&parent, &scope, machine_pub, &leaf, 1);
    let id = cert.leaf_id();
    let ingress = LeafIngress::open(dir.path(), machine).unwrap();
    let fx = Fixture { _dir: dir, ingress, parent, machine_pub, scope, leaf, cert, id };
    fx.enrol();
    fx
}

/// A certificate with serial `serial`. Issue times rise with the serial (ten
/// seconds apart, all in the past), as successive re-issues do in the field.
fn issue(parent: &SigningKey, scope: &str, machine_pub: [u8; 32], leaf: &SigningKey, serial: u64) -> LeafCertificate {
    let now = Fixture::now();
    LeafCertificate::issue(parent, scope.into(), machine_pub, leaf.verifying_key().to_bytes(), serial, now - 1000 + serial * 10, now + 3600, vec!["input.publish".into()]).unwrap()
}

impl Fixture {
    fn enrol(&self) {
        fs::write(self.ingress.registry.join(format!("{}.json", self.id)), serde_json::json!({"node_id": self.id, "cert": self.cert}).to_string()).unwrap();
    }
    /// The owner re-issues the certificate (same leaf key, so the same id,
    /// new serial) and re-enrols it.
    fn reissue(&mut self, serial: u64) {
        self.cert = issue(&self.parent, &self.scope, self.machine_pub, &self.leaf, serial);
        assert_eq!(self.cert.leaf_id(), self.id, "the identity is kept");
        self.enrol();
    }
    fn frame(&self, seq: u64, body: &[u8]) -> SignedPublish {
        SignedPublish::sign(self.cert.clone(), &self.leaf, seq, format!("mesh.leaf.{}.input", self.id), body.to_vec()).unwrap()
    }
    fn now() -> u64 { std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() }
    fn accept(&self, seq: u64, body: &[u8]) {
        let f = self.frame(seq, body);
        assert_eq!(self.ingress.prepare(&f, Self::now()).unwrap(), Prepare::New);
        self.ingress.commit(&f).unwrap();
    }
}

#[test]
fn a_reflashed_leaf_is_refused_until_its_floor_is_reset_under_a_new_cert() {
    let mut fx = fixture(60);
    for seq in 1..=44 { fx.accept(seq, b"x"); }
    // The reflashed device starts again at 1: refused, the reported symptom.
    match fx.ingress.prepare(&fx.frame(1, b"y"), Fixture::now()) {
        Err(LeafError::Sequence { expected: 45, got: 1 }) => {}
        other => panic!("expected the sequence refusal, got {other:?}"),
    }
    assert_eq!(fx.ingress.floor_of(&fx.id).map(|f| f.0), Some(44));
    // Same certificate: the reset is refused and the floor stays (H1).
    assert!(matches!(fx.ingress.reset_floor(&fx.id), Err(LeafError::CertUnchanged)));
    assert_eq!(fx.ingress.floor_of(&fx.id).map(|f| f.0), Some(44));
    fx.reissue(2);
    fx.ingress.reset_floor(&fx.id).unwrap();
    assert_eq!(fx.ingress.floor_of(&fx.id), None);
    assert!(!fx.ingress.floor_path(&fx.id).exists());
    // Recovery: the new sequence under the new certificate starts at 1.
    fx.accept(1, b"y");
    fx.accept(2, b"z");
}

#[test]
fn frames_captured_before_a_reset_cannot_be_replayed_after_it() {
    let mut fx = fixture(65);
    let captured: Vec<SignedPublish> = (1..=3).map(|s| fx.frame(s, b"old")).collect();
    for f in &captured {
        assert_eq!(fx.ingress.prepare(f, Fixture::now()).unwrap(), Prepare::New);
        fx.ingress.commit(f).unwrap();
    }
    fx.reissue(2);
    fx.ingress.reset_floor(&fx.id).unwrap();
    // Anyone who recorded frames 1..3 holds only the old certificate.
    for f in &captured {
        assert!(matches!(fx.ingress.prepare(f, Fixture::now()), Err(LeafError::NotEnrolled)), "seq {}", f.seq);
    }
    // Fresh frames under the new certificate are accepted from seq 1.
    fx.accept(1, b"new");
}

#[test]
fn replay_protection_still_holds_after_a_reset() {
    let mut fx = fixture(70);
    for seq in 1..=5 { fx.accept(seq, b"old"); }
    fx.reissue(2);
    fx.ingress.reset_floor(&fx.id).unwrap();
    fx.accept(1, b"new1");
    fx.accept(2, b"new2");
    // An exact replay of the accepted frame is a duplicate, never delivered again.
    assert_eq!(fx.ingress.prepare(&fx.frame(2, b"new2"), Fixture::now()).unwrap(), Prepare::Duplicate);
    // The same sequence with other content is equivocation.
    assert!(matches!(fx.ingress.prepare(&fx.frame(2, b"other"), Fixture::now()), Err(LeafError::Equivocation)));
    // A regression or a gap is refused against the new floor.
    assert!(matches!(fx.ingress.prepare(&fx.frame(1, b"new1"), Fixture::now()), Err(LeafError::Sequence { expected: 3, got: 1 })));
    assert!(matches!(fx.ingress.prepare(&fx.frame(5, b"old"), Fixture::now()), Err(LeafError::Sequence { expected: 3, got: 5 })));
    // The new floor is bound to the new certificate: another reset needs a third.
    assert!(matches!(fx.ingress.reset_floor(&fx.id), Err(LeafError::CertUnchanged)));
    fx.reissue(3);
    fx.ingress.reset_floor(&fx.id).unwrap();
    // After a reset the first frame must be seq 1, not a high number.
    assert!(matches!(fx.ingress.prepare(&fx.frame(6, b"x"), Fixture::now()), Err(LeafError::Sequence { expected: 1, got: 6 })));
}

#[test]
fn a_floor_written_before_the_cert_binding_is_not_reset() {
    let mut fx = fixture(75);
    fx.accept(1, b"x");
    // A floor as an older daemon wrote it: no cert field.
    let (seq, digest) = fx.ingress.floor_of(&fx.id).unwrap();
    fs::write(fx.ingress.floor_path(&fx.id), serde_json::json!({"seq": seq, "digest": digest}).to_string()).unwrap();
    fx.reissue(2);
    assert!(matches!(fx.ingress.reset_floor(&fx.id), Err(LeafError::FloorUnbound)));
    assert!(fx.ingress.floor_path(&fx.id).exists());
    // A frame under the enrolled certificate rebinds the floor; then it can be reset.
    let f = fx.frame(2, b"y");
    assert_eq!(fx.ingress.prepare(&f, Fixture::now()).unwrap(), Prepare::New);
    fx.ingress.commit(&f).unwrap();
    assert!(matches!(fx.ingress.reset_floor(&fx.id), Err(LeafError::CertUnchanged)));
}

#[test]
fn reset_floor_takes_only_a_canonical_leaf_id_and_touches_only_that_floor() {
    let mut fx = fixture(80);
    fx.accept(1, b"x");
    fx.reissue(2);
    let other = "a".repeat(32);
    fs::write(fx.ingress.floor_path(&other), b"{}").unwrap();
    for bad in ["", "..", "../registry/x", "a/b", &"A".repeat(32), &"a".repeat(31), &"a".repeat(33), &format!("{}/..", "a".repeat(29))] {
        assert!(fx.ingress.reset_floor(bad).is_err(), "{bad:?} must be refused");
    }
    assert!(fx.ingress.floor_path(&other).exists(), "another leaf's floor is untouched");
    assert!(fx.ingress.floor_path(&fx.id).exists(), "refused ids removed nothing");
    assert!(fx.ingress.registry.join(format!("{}.json", fx.id)).exists());
    // No floor: a reset is a harmless no-op.
    fx.ingress.reset_floor(&"b".repeat(32)).unwrap();
    assert_eq!(fx.ingress.check_reset(&"b".repeat(32)).unwrap(), None);
}

#[test]
fn an_older_certificate_cannot_be_re_enrolled_and_then_reset_to_replay_its_frames() {
    // The downgrade a plain "the enrolled certificate differs" rule allows:
    // frames recorded under certificate 1 are refused while certificate 2 is
    // enrolled, but if the registry is rolled back to certificate 1 (a restore
    // from backup, a mistaken `enroll --replace`) and the floor is then reset,
    // every one of them verifies and is accepted again.
    let mut fx = fixture(85);
    let cert1 = fx.cert.clone();
    let captured: Vec<SignedPublish> = (1..=3).map(|s| fx.frame(s, b"old")).collect();
    for f in &captured {
        assert_eq!(fx.ingress.prepare(f, Fixture::now()).unwrap(), Prepare::New);
        fx.ingress.commit(f).unwrap();
    }
    fx.reissue(2);
    fx.ingress.reset_floor(&fx.id).unwrap();
    fx.accept(1, b"new1");
    fx.accept(2, b"new2");
    let floor_before = fx.ingress.floor_of(&fx.id).unwrap();
    // The registry goes back to certificate 1.
    fx.cert = cert1;
    fx.enrol();
    assert!(matches!(fx.ingress.reset_floor(&fx.id), Err(LeafError::CertNotNewer)), "no reset to an older certificate");
    assert_eq!(fx.ingress.floor_of(&fx.id), Some(floor_before), "the refused reset changed nothing");
    // Certificate 1's recorded frames 1 and 2 stay refused against the floor.
    assert!(fx.ingress.prepare(&captured[0], Fixture::now()).is_err());
    assert!(fx.ingress.prepare(&captured[1], Fixture::now()).is_err());
    // Re-issuing later than certificate 2 is the way forward.
    fx.reissue(3);
    fx.ingress.reset_floor(&fx.id).unwrap();
}

#[test]
fn a_certificate_issued_at_the_same_second_is_not_newer() {
    let mut fx = fixture(90);
    fx.accept(1, b"x");
    // Same issue time as the committing certificate, different serial.
    let now = Fixture::now();
    let same_time = LeafCertificate::issue(&fx.parent, fx.scope.clone(), fx.machine_pub, fx.leaf.verifying_key().to_bytes(), 9, fx.cert.issued_at, now + 3600, vec!["input.publish".into()]).unwrap();
    fx.cert = same_time;
    fx.enrol();
    assert!(matches!(fx.ingress.reset_floor(&fx.id), Err(LeafError::CertNotNewer)));
    assert!(fx.ingress.floor_path(&fx.id).exists());
}

#[test]
fn a_floor_bound_to_a_certificate_but_without_an_issue_time_still_resets_on_a_different_certificate() {
    // Floors written by the first cut of the reset (digest only) must not
    // strand a reflashed leaf, which cannot commit another frame.
    let mut fx = fixture(95);
    fx.accept(1, b"x");
    let floor: serde_json::Value = serde_json::from_slice(&fs::read(fx.ingress.floor_path(&fx.id)).unwrap()).unwrap();
    assert!(floor.get("cert_issued_at").is_some(), "a new floor records the issue time: {floor}");
    let mut legacy = floor.clone();
    legacy.as_object_mut().unwrap().remove("cert_issued_at");
    fs::write(fx.ingress.floor_path(&fx.id), legacy.to_string()).unwrap();
    assert!(matches!(fx.ingress.reset_floor(&fx.id), Err(LeafError::CertUnchanged)));
    fx.reissue(2);
    fx.ingress.reset_floor(&fx.id).unwrap();
    assert_eq!(fx.ingress.floor_of(&fx.id), None);
}
