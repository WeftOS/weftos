//! Compact wire form: the pinned E1 vector, round trips and rejections.
//!
//! The compact bytes below are a wire contract for the ESP32 publisher
//! (ADR-063 E4). Changing them is a wire break.

#![cfg(feature = "std")]

use weftos_substrate_envelope::compact::{
    self, CompactError, HEADER_LEN, MAGIC, OVERHEAD, PublishError, SIGNATURE_LEN, VERSION,
};
use weftos_substrate_envelope::ed25519_dalek::SigningKey;
use weftos_substrate_envelope::{
    AuthorKeys, DeltaRef, EdgeEnvelope, EnvelopeFields, EnvelopeSuite, Field, FieldError,
    IdentityClass, KeyRegistry, Stamp, VerifyError,
};

// The E1 test vector (tests/vector.rs).
const SEED: &[u8; 32] = b"weftos-adr063-e1-test-vector-key";
const AUTHOR: &str = "a16f6b62cb07bdf98a2419a9df2bd6c3";
const PATH: &str = "substrate/a16f6b62cb07bdf98a2419a9df2bd6c3/sensor/mic/summary";
const VALUE: &[u8] = b"{\"rms\":0.25,\"peak\":0.5}\n";
const STAMP: Stamp = Stamp {
    seq: 42,
    ts_ms: 1_764_892_800_000,
};
const ID_HEX: &str = "e00dc4867a5aa2f922725b7262402d7bc82961b9aa9eec5dcf13d12e267b4192";
const SIGNING_BYTES_LEN: usize = 181;

/// The E1 vector in compact form: `WSEC`, version 1, the 181 signing bytes,
/// the 64-byte signature. 250 bytes.
const COMPACT_HEX: &str = concat!(
    "57534543",
    "01",
    "776566746f732e7375627374726174652e656e762e76310a",
    "656432353531390a",
    "61313666366236326362303762646639386132343139613964663262643663330a",
    "34320a",
    "313736343839323830303030300a",
    "7265706c6163650a",
    "36313a",
    "7375627374726174652f61313666366236326362303762646639386132343139",
    "613964663262643663332f73656e736f722f6d69632f73756d6d617279",
    "32343a",
    "7b22726d73223a302e32352c227065616b223a302e357d0a",
    "869aedea0c480be0e3c5972d9a8ff56903e3d3ecf582f61d0c3e44a345f84c0e",
    "db039acdca08c9576eddc025d83189a808bce7441ed3b535d0938a8a29d5910c",
);

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).expect("hex"))
        .collect()
}

fn key() -> SigningKey {
    SigningKey::from_bytes(SEED)
}

fn vector_fields() -> EnvelopeFields<'static> {
    EnvelopeFields::new(AUTHOR, STAMP, DeltaRef::replace(PATH, VALUE)).expect("valid fields")
}

struct OneEdge(SigningKey);

impl KeyRegistry for OneEdge {
    fn author_keys(&self, author: &str) -> Option<AuthorKeys> {
        (author == AUTHOR).then(|| AuthorKeys {
            ed25519: self.0.verifying_key(),
            ml_dsa65: None,
            class: IdentityClass::ConstrainedEdge,
        })
    }
}

#[test]
fn layout_constants_are_pinned() {
    assert_eq!(MAGIC, *b"WSEC");
    assert_eq!(VERSION, 1);
    assert_eq!(HEADER_LEN, 5);
    assert_eq!(SIGNATURE_LEN, 64);
    assert_eq!(OVERHEAD, 69);
}

#[test]
fn vector_compact_bytes_are_pinned() {
    let mut out = [0u8; 256];
    let (env, len) = compact::sign_own(vector_fields(), &key(), &mut out).expect("signs");
    assert_eq!(len, SIGNING_BYTES_LEN + OVERHEAD, "compact length");
    assert_eq!(len, 250);
    assert_eq!(env.compact_len(), len);
    assert_eq!(hex(&out[..len]), COMPACT_HEX, "compact bytes");
    assert_eq!(env.id().to_string(), ID_HEX, "id matches the E1 vector");
    assert_eq!(env.verify(&OneEdge(key())), Ok(()));
}

#[test]
fn compact_signing_matches_the_scratch_buffer_path() {
    let mut scratch = [0u8; 192];
    let via_scratch =
        EdgeEnvelope::sign_with_buf(vector_fields(), &key(), &mut scratch).expect("fits");
    let mut out = [0u8; 250];
    let len = via_scratch.encode_compact(&mut out).expect("fits exactly");
    assert_eq!(hex(&out[..len]), COMPACT_HEX);

    let mut direct = [0u8; 250];
    let (env, _) = EdgeEnvelope::sign_compact(vector_fields(), &key(), &mut direct).expect("fits");
    assert_eq!(env, via_scratch);
    assert_eq!(direct, out);
}

#[test]
fn vector_decodes_verifies_and_round_trips() {
    let bytes = unhex(COMPACT_HEX);
    let env = EdgeEnvelope::decode_compact(&bytes).expect("decodes");
    assert_eq!(env.id().to_string(), ID_HEX, "recomputed id");
    assert_eq!(*env.fields(), vector_fields());
    assert_eq!(env.verify(&OneEdge(key())), Ok(()));

    let mut out = vec![0u8; env.compact_len()];
    let len = env.encode_compact(&mut out).expect("fits");
    assert_eq!(out[..len], bytes[..], "re-encodes byte for byte");
}

#[test]
fn remove_round_trips() {
    let path = "substrate/a16f6b62cb07bdf98a2419a9df2bd6c3/sensor/mic/summary";
    let fields = EnvelopeFields::new(AUTHOR, Stamp { seq: 0, ts_ms: 0 }, DeltaRef::remove(path))
        .expect("valid");
    let mut out = [0u8; 256];
    let (env, len) = compact::sign_own(fields, &key(), &mut out).expect("signs");
    let back = EdgeEnvelope::decode_compact(&out[..len]).expect("decodes");
    assert_eq!(back, env);
    assert_eq!(back.verify(&OneEdge(key())), Ok(()));
}

#[test]
fn sign_own_refuses_a_foreign_path_before_signing() {
    let foreign = "substrate/fedcba9876543210fedcba9876543210/sensor/mic/summary";
    let fields =
        EnvelopeFields::new(AUTHOR, STAMP, DeltaRef::replace(foreign, VALUE)).expect("valid");
    let mut out = [0xAAu8; 256];
    assert_eq!(
        compact::sign_own(fields, &key(), &mut out).map(|_| ()),
        Err(PublishError::PathNotOwned)
    );
    assert!(out.iter().all(|&b| b == 0xAA), "nothing written");

    // A sibling id sharing the author as a prefix is not the author's.
    let sibling = "substrate/a16f6b62cb07bdf98a2419a9df2bd6c3x/v";
    let fields =
        EnvelopeFields::new(AUTHOR, STAMP, DeltaRef::replace(sibling, VALUE)).expect("valid");
    assert_eq!(
        compact::sign_own(fields, &key(), &mut out).map(|_| ()),
        Err(PublishError::PathNotOwned)
    );
}

#[test]
fn short_author_ids_never_reach_signing() {
    for short in ["n-a16f6b", "a16f6b62", "A16F6B62CB07BDF98A2419A9DF2BD6C3"] {
        assert_eq!(
            EnvelopeFields::new(short, STAMP, DeltaRef::replace(PATH, VALUE)),
            Err(FieldError::InvalidAuthor),
            "author {short}"
        );
    }
}

#[test]
fn small_buffer_is_refused_untouched() {
    let mut out = [0xAAu8; 249];
    assert_eq!(
        compact::sign_own(vector_fields(), &key(), &mut out).map(|_| ()),
        Err(PublishError::Fields(FieldError::BufferTooSmall {
            needed: 250,
            available: 249
        }))
    );
    assert!(out.iter().all(|&b| b == 0xAA), "buffer untouched");

    let bytes = unhex(COMPACT_HEX);
    let env = EdgeEnvelope::decode_compact(&bytes).expect("decodes");
    assert_eq!(
        env.encode_compact(&mut out),
        Err(FieldError::BufferTooSmall {
            needed: 250,
            available: 249
        })
    );
    assert!(out.iter().all(|&b| b == 0xAA), "buffer untouched");
}

#[test]
fn every_truncation_is_rejected() {
    let bytes = unhex(COMPACT_HEX);
    for len in 0..bytes.len() {
        let got = EdgeEnvelope::decode_compact(&bytes[..len]);
        assert!(got.is_err(), "prefix of {len} bytes decoded");
        if len < OVERHEAD {
            assert_eq!(got, Err(CompactError::Truncated), "prefix of {len} bytes");
        }
    }
}

#[test]
fn trailing_bytes_are_rejected() {
    let mut bytes = unhex(COMPACT_HEX);
    bytes.push(0);
    assert_eq!(
        EdgeEnvelope::decode_compact(&bytes),
        Err(CompactError::Fields(FieldError::Malformed(Field::Trailing)))
    );
}

#[test]
fn every_bit_flip_is_rejected() {
    let registry = OneEdge(key());
    let original = unhex(COMPACT_HEX);
    for pos in 0..original.len() {
        for bit in [0, 7] {
            let mut bytes = original.clone();
            bytes[pos] ^= 1 << bit;
            if let Ok(env) = EdgeEnvelope::decode_compact(&bytes) {
                assert!(
                    env.verify(&registry).is_err(),
                    "flip of bit {bit} at byte {pos} verified"
                );
            }
        }
    }
}

#[test]
fn flipped_value_and_signature_fail_verification() {
    let registry = OneEdge(key());
    let original = unhex(COMPACT_HEX);

    // Inside the value: still parses, so the id changes and the signature fails.
    let value_at = original.len() - SIGNATURE_LEN - 4;
    let mut bytes = original.clone();
    bytes[value_at] ^= 0x01;
    let env = EdgeEnvelope::decode_compact(&bytes).expect("still well formed");
    assert_ne!(env.id().to_string(), ID_HEX);
    assert_eq!(env.verify(&registry), Err(VerifyError::BadSignature));

    // Inside the signature.
    let mut bytes = original;
    let last = bytes.len() - 1;
    bytes[last] ^= 0x01;
    let env = EdgeEnvelope::decode_compact(&bytes).expect("still well formed");
    assert_eq!(env.id().to_string(), ID_HEX, "id covers fields only");
    assert_eq!(env.verify(&registry), Err(VerifyError::BadSignature));
}

#[test]
fn wrong_magic_is_rejected() {
    let mut bytes = unhex(COMPACT_HEX);
    bytes[0] = b'X';
    assert_eq!(
        EdgeEnvelope::decode_compact(&bytes),
        Err(CompactError::BadMagic)
    );
}

#[test]
fn wrong_version_is_rejected() {
    for version in [0u8, 2, 0xFF] {
        let mut bytes = unhex(COMPACT_HEX);
        bytes[MAGIC.len()] = version;
        assert_eq!(
            EdgeEnvelope::decode_compact(&bytes),
            Err(CompactError::UnsupportedVersion(version))
        );
    }
}

#[test]
fn dual_suite_signing_bytes_are_rejected() {
    let mut bytes = MAGIC.to_vec();
    bytes.push(VERSION);
    bytes.extend_from_slice(&vector_fields().to_signing_bytes(EnvelopeSuite::Ed25519MlDsa65V2));
    bytes.extend_from_slice(&[0u8; SIGNATURE_LEN]);
    assert_eq!(
        EdgeEnvelope::decode_compact(&bytes),
        Err(CompactError::NotEdgeSuite)
    );
}

#[test]
fn unknown_author_and_daemon_class_are_refused() {
    let bytes = unhex(COMPACT_HEX);
    let env = EdgeEnvelope::decode_compact(&bytes).expect("decodes");

    struct Nobody;
    impl KeyRegistry for Nobody {
        fn author_keys(&self, _: &str) -> Option<AuthorKeys> {
            None
        }
    }
    assert_eq!(env.verify(&Nobody), Err(VerifyError::UnknownAuthor));

    struct AsDaemon(SigningKey);
    impl KeyRegistry for AsDaemon {
        fn author_keys(&self, _: &str) -> Option<AuthorKeys> {
            Some(AuthorKeys {
                ed25519: self.0.verifying_key(),
                ml_dsa65: None,
                class: IdentityClass::Daemon,
            })
        }
    }
    assert_eq!(
        env.verify(&AsDaemon(key())),
        Err(VerifyError::NotEdgeIdentity)
    );
}
