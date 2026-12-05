//! Ed25519-only edge envelope: encoding, forged boundaries and verify order.

#![cfg(feature = "std")]

use std::cell::Cell;

use weftos_substrate_envelope::ed25519_dalek::{Signature, SigningKey};
use weftos_substrate_envelope::{
    AuthorKeys, DeltaRef, EdgeEnvelope, EnvelopeFields, EnvelopeId, EnvelopeSuite, Field,
    FieldError, IdentityClass, KeyRegistry, Stamp, VerifyError,
};

const SUITE: EnvelopeSuite = EnvelopeSuite::Ed25519;
const AUTHOR: &str = "0123456789abcdef0123456789abcdef";
const OTHER: &str = "fedcba9876543210fedcba9876543210";
const PATH: &str = "substrate/0123456789abcdef0123456789abcdef/sensor/mic/summary";
const VALUE: &[u8] = br#"{"rms":0.25}"#;

/// A registry that counts lookups, so tests can prove a check ran before
/// any key was resolved.
struct Registry {
    entries: Vec<(&'static str, AuthorKeys)>,
    lookups: Cell<usize>,
}

impl Registry {
    fn new(entries: Vec<(&'static str, AuthorKeys)>) -> Self {
        Self {
            entries,
            lookups: Cell::new(0),
        }
    }

    fn edge(author: &'static str, key: &SigningKey) -> Self {
        Self::new(vec![(author, edge_keys(key))])
    }
}

impl KeyRegistry for Registry {
    fn author_keys(&self, author: &str) -> Option<AuthorKeys> {
        self.lookups.set(self.lookups.get() + 1);
        self.entries
            .iter()
            .find(|(id, _)| *id == author)
            .map(|(_, k)| k.clone())
    }
}

fn edge_keys(key: &SigningKey) -> AuthorKeys {
    AuthorKeys {
        ed25519: key.verifying_key(),
        ml_dsa65: None,
        class: IdentityClass::ConstrainedEdge,
    }
}

fn key(seed: u8) -> SigningKey {
    SigningKey::from_bytes(&[seed; 32])
}

fn fields<'a>(path: &'a str, value: &'a [u8], stamp: Stamp) -> EnvelopeFields<'a> {
    EnvelopeFields::new(AUTHOR, stamp, DeltaRef::replace(path, value)).expect("valid fields")
}

fn stamp() -> Stamp {
    Stamp {
        seq: 7,
        ts_ms: 1_764_892_800_000,
    }
}

#[test]
fn round_trip_signs_parses_and_verifies() {
    let sk = key(1);
    let f = fields(PATH, VALUE, stamp());

    let mut scratch = [0u8; 256];
    let env = EdgeEnvelope::sign_with_buf(f, &sk, &mut scratch).expect("scratch is big enough");
    assert_eq!(
        env,
        EdgeEnvelope::sign(f, &sk),
        "buffer and alloc signing agree"
    );
    assert_eq!(
        env.id(),
        f.id(SUITE),
        "streamed id equals hash of the encoded bytes"
    );

    let bytes = f.to_signing_bytes(SUITE);
    assert_eq!(&scratch[..bytes.len()], &bytes[..]);
    assert_eq!(
        EnvelopeFields::parse(&bytes),
        Ok((SUITE, f)),
        "parse inverts encode"
    );

    assert_eq!(env.verify(&Registry::edge(AUTHOR, &sk)), Ok(()));

    let text = env.id().to_string();
    assert_eq!(text.len(), 64);
    assert_eq!(text.parse::<EnvelopeId>(), Ok(env.id()));
}

#[test]
fn remove_and_append_round_trip() {
    for delta in [DeltaRef::remove(PATH), DeltaRef::append(PATH, b"[1,2]")] {
        let f = EnvelopeFields::new(AUTHOR, stamp(), delta).expect("valid fields");
        let bytes = f.to_signing_bytes(SUITE);
        assert_eq!(
            EnvelopeFields::parse(&bytes),
            Ok((SUITE, f)),
            "op {}",
            delta.op()
        );
    }
}

#[test]
fn small_scratch_is_refused_without_writing() {
    let f = fields(PATH, VALUE, stamp());
    let mut scratch = [0xAAu8; 16];
    let err = EdgeEnvelope::sign_with_buf(f, &key(1), &mut scratch).unwrap_err();
    assert_eq!(
        err,
        FieldError::BufferTooSmall {
            needed: f.encoded_len(SUITE),
            available: 16
        }
    );
    assert_eq!(scratch, [0xAA; 16]);
}

#[test]
fn author_must_be_a_full_node_id() {
    let bad = [
        "",
        "n-3f9a2c",                          // the 24-bit ESP32 journal form
        "0123456789abcdef0123456789abcde",   // 31 hex
        "0123456789abcdef0123456789abcdef0", // 33 hex
        "0123456789ABCDEF0123456789ABCDEF",  // upper case
        "0123456789abcdef0123456789abcde\n", // newline
        "0123456789abcdef/123456789abcdef",  // slash
        "0123456789abcdef0123456789abcdeg",  // non-hex
    ];
    for author in bad {
        let r = EnvelopeFields::new(author, stamp(), DeltaRef::remove(PATH));
        assert_eq!(r, Err(FieldError::InvalidAuthor), "author {author:?}");
    }
}

#[test]
fn newlines_colons_and_digits_inside_path_and_value_cannot_forge_boundaries() {
    let sneaky_path = "substrate/0123456789abcdef0123456789abcdef/a\n12:b:";
    let sneaky_value = b"7\n3:x\nreplace\n0:";
    let f = fields(sneaky_path, sneaky_value, stamp());
    let bytes = f.to_signing_bytes(SUITE);
    assert_eq!(EnvelopeFields::parse(&bytes), Ok((SUITE, f)));

    // Splits of the same concatenated text give distinct ids.
    let splits: [(&str, &[u8]); 4] = [
        ("substrate/0123456789abcdef0123456789abcdef/ab", b"c"),
        ("substrate/0123456789abcdef0123456789abcdef/a", b"bc"),
        ("substrate/0123456789abcdef0123456789abcdef/abc", b""),
        ("substrate/0123456789abcdef0123456789abcdef/a", b"b1:c"),
    ];
    let ids: Vec<EnvelopeId> = splits
        .iter()
        .map(|(p, v)| fields(p, v, stamp()).id(SUITE))
        .collect();
    for (i, a) in ids.iter().enumerate() {
        for b in &ids[i + 1..] {
            assert_ne!(a, b, "two splits share an id");
        }
    }

    // A signature over one split does not verify for another, even with the
    // id recomputed by the forger.
    let sk = key(1);
    let signed = EdgeEnvelope::sign(fields(splits[0].0, splits[0].1, stamp()), &sk);
    let moved = fields(splits[1].0, splits[1].1, stamp());
    let forged = EdgeEnvelope::from_parts(moved, moved.id(SUITE), *signed.signature());
    assert_eq!(
        forged.verify(&Registry::edge(AUTHOR, &sk)),
        Err(VerifyError::BadSignature)
    );
}

#[test]
fn length_prefix_lies_are_rejected() {
    let bytes = fields(PATH, VALUE, stamp()).to_signing_bytes(SUITE);
    let honest_path = format!("{}:{PATH}", PATH.len());
    let honest_value = format!("{}:", VALUE.len());

    let replace_once = |from: &str, to: &str| -> Vec<u8> {
        let text = String::from_utf8(bytes.clone()).expect("test bytes are UTF-8");
        assert_eq!(text.matches(from).count(), 1, "pattern {from:?} is unique");
        text.replacen(from, to, 1).into_bytes()
    };

    let cases = [
        // Value claims more bytes than are present.
        (
            replace_once(&honest_value, &format!("{}:", VALUE.len() + 1)),
            Field::Value,
        ),
        // Value claims fewer: the remainder is trailing garbage.
        (
            replace_once(&honest_value, &format!("{}:", VALUE.len() - 1)),
            Field::Trailing,
        ),
        // Non-canonical length (leading zero).
        (
            replace_once(&honest_value, &format!("0{}:", VALUE.len())),
            Field::Value,
        ),
        // Path claims one more byte and swallows the value's first length
        // digit; the shortened value prefix then leaves bytes over.
        (
            replace_once(&honest_path, &format!("{}:{PATH}", PATH.len() + 1)),
            Field::Trailing,
        ),
    ];
    for (forged, field) in cases {
        assert_eq!(
            EnvelopeFields::parse(&forged),
            Err(FieldError::Malformed(field)),
            "forged {:?}",
            String::from_utf8_lossy(&forged)
        );
    }

    let mut truncated = bytes.clone();
    truncated.pop();
    assert_eq!(
        EnvelopeFields::parse(&truncated),
        Err(FieldError::Malformed(Field::Value))
    );
}

#[test]
fn bad_suite_and_op_lines_and_remove_with_value_are_rejected() {
    let bytes = fields(PATH, VALUE, stamp()).to_signing_bytes(SUITE);
    let text = String::from_utf8(bytes).expect("UTF-8");
    for bad_suite in ["Ed25519", "ed25519 ", "ed25519+ml-dsa-65", "none", ""] {
        let forged = text.replacen("\ned25519\n", &format!("\n{bad_suite}\n"), 1);
        assert_eq!(
            EnvelopeFields::parse(forged.as_bytes()),
            Err(FieldError::Malformed(Field::Suite)),
            "suite {bad_suite:?}"
        );
    }
    for bad_op in ["Replace", "replace ", "replac", ""] {
        let forged = text.replacen("\nreplace\n", &format!("\n{bad_op}\n"), 1);
        assert_eq!(
            EnvelopeFields::parse(forged.as_bytes()),
            Err(FieldError::Malformed(Field::Op)),
            "op {bad_op:?}"
        );
    }
    let remove = text.replacen("\nreplace\n", "\nremove\n", 1);
    assert_eq!(
        EnvelopeFields::parse(remove.as_bytes()),
        Err(FieldError::RemoveWithValue)
    );
}

#[test]
fn rewriting_the_suite_line_changes_the_id() {
    let f = fields(PATH, VALUE, stamp());
    let env = EdgeEnvelope::sign(f, &key(1));
    let text = String::from_utf8(f.to_signing_bytes(SUITE)).expect("UTF-8");
    let relabelled = text.replacen("\ned25519\n", "\ned25519+ml-dsa-65.v2\n", 1);
    let (suite, parsed) = EnvelopeFields::parse(relabelled.as_bytes()).expect("still well formed");
    assert_eq!(suite, EnvelopeSuite::Ed25519MlDsa65V2);
    assert_eq!(parsed, f, "only the suite line differs");
    assert_ne!(parsed.id(suite), env.id(), "the suite is covered by the id");
}

#[test]
fn id_mismatch_is_rejected_before_any_lookup_or_signature_check() {
    let sk = key(1);
    let reg = Registry::edge(AUTHOR, &sk);
    let f = fields(PATH, VALUE, stamp());
    let garbage = Signature::from_bytes(&[0u8; 64]);
    let env = EdgeEnvelope::from_parts(f, EnvelopeId::from_bytes([9; 32]), garbage);
    assert_eq!(env.verify(&reg), Err(VerifyError::IdMismatch));
    assert_eq!(reg.lookups.get(), 0, "no key was resolved");
}

#[test]
fn wrong_author_key_is_rejected() {
    let env = EdgeEnvelope::sign(fields(PATH, VALUE, stamp()), &key(1));
    assert_eq!(
        env.verify(&Registry::edge(AUTHOR, &key(2))),
        Err(VerifyError::BadSignature)
    );
}

#[test]
fn unknown_author_is_rejected() {
    let env = EdgeEnvelope::sign(fields(PATH, VALUE, stamp()), &key(1));
    assert_eq!(
        env.verify(&Registry::edge(OTHER, &key(1))),
        Err(VerifyError::UnknownAuthor)
    );
}

#[test]
fn edge_form_needs_the_constrained_edge_marker() {
    let sk = key(1);
    let env = EdgeEnvelope::sign(fields(PATH, VALUE, stamp()), &sk);
    let daemon = AuthorKeys {
        class: IdentityClass::Daemon,
        ..edge_keys(&sk)
    };
    let reg = Registry::new(vec![(AUTHOR, daemon)]);
    assert_eq!(env.verify(&reg), Err(VerifyError::NotEdgeIdentity));
}

#[test]
fn tampered_seq_or_ts_is_rejected() {
    let sk = key(1);
    let reg = Registry::edge(AUTHOR, &sk);
    let env = EdgeEnvelope::sign(fields(PATH, VALUE, stamp()), &sk);

    let bumped_seq = Stamp {
        seq: stamp().seq + 1,
        ..stamp()
    };
    let bumped_ts = Stamp {
        ts_ms: stamp().ts_ms + 1,
        ..stamp()
    };
    for tampered in [bumped_seq, bumped_ts] {
        let f = fields(PATH, VALUE, tampered);
        // Carrying the original id: caught by the id check.
        let same_id = EdgeEnvelope::from_parts(f, env.id(), *env.signature());
        assert_eq!(
            same_id.verify(&reg),
            Err(VerifyError::IdMismatch),
            "{tampered:?}"
        );
        // With the id recomputed: caught by the signature.
        let new_id = EdgeEnvelope::from_parts(f, f.id(SUITE), *env.signature());
        assert_eq!(
            new_id.verify(&reg),
            Err(VerifyError::BadSignature),
            "{tampered:?}"
        );
    }
}

#[test]
fn tampered_value_is_rejected() {
    let sk = key(1);
    let env = EdgeEnvelope::sign(fields(PATH, VALUE, stamp()), &sk);
    let f = fields(PATH, br#"{"rms":9.99}"#, stamp());
    let forged = EdgeEnvelope::from_parts(f, env.id(), *env.signature());
    assert_eq!(
        forged.verify(&Registry::edge(AUTHOR, &sk)),
        Err(VerifyError::IdMismatch)
    );
}

#[test]
fn edge_write_outside_own_prefix_is_rejected() {
    let sk = key(1);
    let reg = Registry::edge(AUTHOR, &sk);
    let paths = [
        "substrate/fedcba9876543210fedcba9876543210/sensor/mic/summary",
        "substrate/0123456789abcdef0123456789abcdefx/a",
        "kernel/x",
        // `..` traversal out of the author's own prefix (ADR-063 E3).
        "substrate/0123456789abcdef0123456789abcdef/../m-7/acl/x",
        "substrate/0123456789abcdef0123456789abcdef//x",
    ];
    for path in paths {
        let env = EdgeEnvelope::sign(fields(path, VALUE, stamp()), &sk);
        assert_eq!(
            env.verify(&reg),
            Err(VerifyError::PathNotOwned),
            "path {path}"
        );
    }
}
