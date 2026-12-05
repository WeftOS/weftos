//! Dual-signed (Ed25519 + ML-DSA-65) envelope: post-quantum-only acceptance.

#![cfg(feature = "std")]

use std::cell::Cell;

use weftos_substrate_envelope::ed25519_dalek::{Signature, Signer, SigningKey};
use weftos_substrate_envelope::weftos_pq_sign::dual::LEGACY_PLACEHOLDER_LEN;
use weftos_substrate_envelope::weftos_pq_sign::{DualSignature, MlDsa65SigningKey, SigSuite};
use weftos_substrate_envelope::{
    AuthorKeys, DeltaRef, DualEnvelope, EdgeEnvelope, EnvelopeFields, EnvelopeId, EnvelopeSuite,
    IdentityClass, KeyRegistry, PQ_CONTEXT, Stamp, VerifyError,
};

const SUITE: EnvelopeSuite = EnvelopeSuite::Ed25519MlDsa65V2;
const AUTHOR: &str = "d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0";
const PATH: &str = "substrate/d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0/agents/roster";
const VALUE: &[u8] = br#"["a-1","a-2"]"#;

struct Keys {
    ed: SigningKey,
    ml: MlDsa65SigningKey,
}

impl Keys {
    fn new(seed: u8) -> Self {
        Self {
            ed: SigningKey::from_bytes(&[seed; 32]),
            ml: MlDsa65SigningKey::from_seed(&[seed; 32]),
        }
    }

    fn registered(&self, class: IdentityClass) -> AuthorKeys {
        AuthorKeys {
            ed25519: self.ed.verifying_key(),
            ml_dsa65: Some(self.ml.verifying_key().clone()),
            class,
        }
    }
}

/// A one-entry registry that counts lookups.
struct Registry {
    author: &'static str,
    keys: AuthorKeys,
    lookups: Cell<usize>,
}

impl Registry {
    fn new(author: &'static str, keys: AuthorKeys) -> Self {
        Self {
            author,
            keys,
            lookups: Cell::new(0),
        }
    }

    fn daemon(keys: &Keys) -> Self {
        Self::new(AUTHOR, keys.registered(IdentityClass::Daemon))
    }
}

impl KeyRegistry for Registry {
    fn author_keys(&self, author: &str) -> Option<AuthorKeys> {
        self.lookups.set(self.lookups.get() + 1);
        (author == self.author).then(|| self.keys.clone())
    }
}

fn fields(stamp: Stamp) -> EnvelopeFields<'static> {
    EnvelopeFields::new(AUTHOR, stamp, DeltaRef::replace(PATH, VALUE)).expect("valid fields")
}

fn stamp() -> Stamp {
    Stamp {
        seq: 3,
        ts_ms: 1_764_892_800_000,
    }
}

fn signed(keys: &Keys) -> DualEnvelope<'static> {
    DualEnvelope::sign(fields(stamp()), &keys.ed, &keys.ml).expect("signs")
}

#[test]
fn dual_round_trip_verifies_post_quantum() {
    let keys = Keys::new(1);
    let env = signed(&keys);
    assert_eq!(env.signature().suite, SigSuite::Ed25519MlDsa65V3Bound);
    assert!(env.signature().ml_dsa65.is_some());
    assert_eq!(env.id(), fields(stamp()).id(SUITE));
    assert_eq!(env.verify(&Registry::daemon(&keys)), Ok(()));
}

#[test]
fn legacy_suite_is_refused_even_with_a_valid_ed25519_half() {
    let keys = Keys::new(1);
    let f = fields(stamp());
    let legacy = DualSignature {
        ed25519: keys.ed.sign(&f.to_signing_bytes(SUITE)).to_bytes().to_vec(),
        ml_dsa65: Some(vec![0xAB; LEGACY_PLACEHOLDER_LEN]),
        suite: SigSuite::LegacyPlaceholderV1,
    };
    let env = DualEnvelope::from_parts(f, f.id(SUITE), legacy);
    assert_eq!(
        env.verify(&Registry::daemon(&keys)),
        Err(VerifyError::PqLegacySuite)
    );
}

#[test]
fn relabelling_a_real_signature_as_legacy_is_refused() {
    // The DualSignature suite byte is not signed; flipping it to legacy
    // would make weftos-pq-sign skip the ML-DSA check. The envelope refuses.
    let keys = Keys::new(1);
    let env = signed(&keys);
    let mut relabelled = env.signature().clone();
    relabelled.suite = SigSuite::LegacyPlaceholderV1;
    let forged = DualEnvelope::from_parts(*env.fields(), env.id(), relabelled);
    assert_eq!(
        forged.verify(&Registry::daemon(&keys)),
        Err(VerifyError::PqLegacySuite)
    );
}

#[test]
fn relabelling_a_bound_signature_as_v2_is_refused() {
    let keys = Keys::new(1);
    let env = signed(&keys);
    let mut relabelled = env.signature().clone();
    relabelled.suite = SigSuite::Ed25519MlDsa65V2;
    let forged = DualEnvelope::from_parts(*env.fields(), env.id(), relabelled);
    assert_eq!(
        forged.verify(&Registry::daemon(&keys)),
        Err(VerifyError::PqDowngrade)
    );
}

#[test]
fn unbound_v2_signature_over_the_same_bytes_is_refused() {
    // A real v2 dual signature (both halves valid over the signing bytes,
    // same context) is not accepted: only the bound v3 suite is.
    let keys = Keys::new(1);
    let f = fields(stamp());
    let v2 = DualSignature::sign(&f.to_signing_bytes(SUITE), PQ_CONTEXT, &keys.ed, Some(&keys.ml))
        .expect("v2 dual signature");
    assert_eq!(v2.suite, SigSuite::Ed25519MlDsa65V2);
    let env = DualEnvelope::from_parts(f, f.id(SUITE), v2);
    assert_eq!(
        env.verify(&Registry::daemon(&keys)),
        Err(VerifyError::PqDowngrade)
    );
}

#[test]
fn ed25519_only_v2_signature_is_refused() {
    let keys = Keys::new(1);
    let f = fields(stamp());
    let classical = DualSignature::sign(&f.to_signing_bytes(SUITE), PQ_CONTEXT, &keys.ed, None)
        .expect("ed25519-only dual signature");
    let env = DualEnvelope::from_parts(f, f.id(SUITE), classical);
    assert_eq!(
        env.verify(&Registry::daemon(&keys)),
        Err(VerifyError::PqDowngrade)
    );
}

#[test]
fn missing_post_quantum_half_is_refused() {
    let keys = Keys::new(1);
    let env = signed(&keys);
    let mut stripped = env.signature().clone();
    stripped.ml_dsa65 = None;
    let env = DualEnvelope::from_parts(*env.fields(), env.id(), stripped);
    assert_eq!(
        env.verify(&Registry::daemon(&keys)),
        Err(VerifyError::PqHalfMissing)
    );
}

#[test]
fn author_without_a_registered_pq_key_is_refused() {
    let keys = Keys::new(1);
    let env = signed(&keys);
    let no_pq = AuthorKeys {
        ml_dsa65: None,
        ..keys.registered(IdentityClass::Daemon)
    };
    assert_eq!(
        env.verify(&Registry::new(AUTHOR, no_pq)),
        Err(VerifyError::PqKeyMissing)
    );
}

#[test]
fn tampered_or_foreign_post_quantum_half_is_rejected() {
    let keys = Keys::new(1);
    let reg = Registry::daemon(&keys);
    let env = signed(&keys);

    let mut flipped = env.signature().clone();
    flipped.ml_dsa65.as_mut().expect("pq half")[11] ^= 0x01;
    let bad = DualEnvelope::from_parts(*env.fields(), env.id(), flipped);
    assert_eq!(bad.verify(&reg), Err(VerifyError::BadPostQuantumSignature));

    // Signed under a different application context: the bound suite puts
    // the context in what both halves sign, so the Ed25519 half fails first.
    let f = fields(stamp());
    let bytes = f.to_signing_bytes(SUITE);
    let other_ctx = DualSignature::sign_bound(&bytes, b"weftos/other", &keys.ed, &keys.ml)
        .expect("signs");
    let bad = DualEnvelope::from_parts(f, f.id(SUITE), other_ctx);
    assert_eq!(bad.verify(&reg), Err(VerifyError::BadSignature));

    // Only the ML-DSA-65 half under the other context: domain separation
    // of the post-quantum half holds on its own.
    let mut mixed = env.signature().clone();
    mixed.ml_dsa65 = DualSignature::sign_bound(&bytes, b"weftos/other", &keys.ed, &keys.ml)
        .expect("signs")
        .ml_dsa65;
    let bad = DualEnvelope::from_parts(f, f.id(SUITE), mixed);
    assert_eq!(bad.verify(&reg), Err(VerifyError::BadPostQuantumSignature));
}

#[test]
fn wrong_author_key_is_rejected() {
    let env = signed(&Keys::new(1));
    let wrong_ed = AuthorKeys {
        ed25519: Keys::new(2).ed.verifying_key(),
        ..Keys::new(1).registered(IdentityClass::Daemon)
    };
    assert_eq!(
        env.verify(&Registry::new(AUTHOR, wrong_ed)),
        Err(VerifyError::BadSignature)
    );
    let wrong_ml = AuthorKeys {
        ml_dsa65: Some(Keys::new(2).ml.verifying_key().clone()),
        ..Keys::new(1).registered(IdentityClass::Daemon)
    };
    assert_eq!(
        env.verify(&Registry::new(AUTHOR, wrong_ml)),
        Err(VerifyError::BadPostQuantumSignature)
    );
}

#[test]
fn unknown_author_is_rejected() {
    let keys = Keys::new(1);
    let reg = Registry::new(
        "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee",
        keys.registered(IdentityClass::Daemon),
    );
    assert_eq!(signed(&keys).verify(&reg), Err(VerifyError::UnknownAuthor));
}

#[test]
fn id_mismatch_is_rejected_before_any_lookup() {
    let keys = Keys::new(1);
    let reg = Registry::daemon(&keys);
    let env = signed(&keys);
    let wrong = DualEnvelope::from_parts(
        *env.fields(),
        EnvelopeId::from_bytes([0; 32]),
        env.signature().clone(),
    );
    assert_eq!(wrong.verify(&reg), Err(VerifyError::IdMismatch));
    assert_eq!(reg.lookups.get(), 0, "no key was resolved");
}

#[test]
fn tampered_seq_or_ts_is_rejected() {
    let keys = Keys::new(1);
    let reg = Registry::daemon(&keys);
    let env = signed(&keys);
    for tampered in [
        Stamp { seq: 4, ..stamp() },
        Stamp {
            ts_ms: 1,
            ..stamp()
        },
    ] {
        let f = fields(tampered);
        let same_id = DualEnvelope::from_parts(f, env.id(), env.signature().clone());
        assert_eq!(
            same_id.verify(&reg),
            Err(VerifyError::IdMismatch),
            "{tampered:?}"
        );
        let new_id = DualEnvelope::from_parts(f, f.id(SUITE), env.signature().clone());
        assert_eq!(
            new_id.verify(&reg),
            Err(VerifyError::BadSignature),
            "{tampered:?}"
        );
    }
}

#[test]
fn ed25519_half_cannot_be_lifted_into_an_edge_envelope() {
    // Even if the author were registered as an edge identity, the Ed25519
    // half signed the dual suite line, so it fails as an edge signature.
    let keys = Keys::new(1);
    let env = signed(&keys);
    let reg = Registry::new(AUTHOR, keys.registered(IdentityClass::ConstrainedEdge));
    let ed_half = Signature::from_slice(&env.signature().ed25519).expect("64 bytes");
    let f = *env.fields();

    let carried_id = EdgeEnvelope::from_parts(f, env.id(), ed_half);
    assert_eq!(carried_id.verify(&reg), Err(VerifyError::IdMismatch));
    let edge_id = EdgeEnvelope::from_parts(f, f.id(EnvelopeSuite::Ed25519), ed_half);
    assert_eq!(edge_id.verify(&reg), Err(VerifyError::BadSignature));
}

#[test]
fn daemon_identity_cannot_use_the_classical_edge_form() {
    // Amendment 5: Ed25519-only is accepted only from authors the registry
    // marks as constrained edge identities.
    let keys = Keys::new(1);
    let env = EdgeEnvelope::sign(fields(stamp()), &keys.ed);
    assert_eq!(
        env.verify(&Registry::daemon(&keys)),
        Err(VerifyError::NotEdgeIdentity)
    );
}
