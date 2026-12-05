//! Published v1 test vector. E4 (the ESP32 publisher) must reproduce these
//! bytes exactly. Changing any constant here is a wire break.

#![cfg(feature = "std")]

use weftos_substrate_envelope::ed25519_dalek::SigningKey;
use weftos_substrate_envelope::{
    AuthorKeys, DeltaRef, EdgeEnvelope, EnvelopeFields, EnvelopeId, EnvelopeSuite, IdentityClass,
    KeyRegistry, Stamp,
};

/// The Ed25519 secret seed: these 32 ASCII bytes.
const SEED: &[u8; 32] = b"weftos-adr063-e1-test-vector-key";
/// The kernel node id of the seed's public key:
/// hex(SHA-256(public key)[..16]), as `clawft-kernel` derives it.
const AUTHOR: &str = "a16f6b62cb07bdf98a2419a9df2bd6c3";
const SEQ: u64 = 42;
const TS_MS: u64 = 1_764_892_800_000;
const PATH: &str = "substrate/a16f6b62cb07bdf98a2419a9df2bd6c3/sensor/mic/summary";
/// Opaque value bytes, with a trailing newline on purpose.
const VALUE: &[u8] = b"{\"rms\":0.25,\"peak\":0.5}\n";

const SIGNING_BYTES: &[u8] = b"weftos.substrate.env.v1\n\
ed25519\n\
a16f6b62cb07bdf98a2419a9df2bd6c3\n\
42\n\
1764892800000\n\
replace\n\
61:substrate/a16f6b62cb07bdf98a2419a9df2bd6c3/sensor/mic/summary\
24:{\"rms\":0.25,\"peak\":0.5}\n";

const PUBLIC_KEY_HEX: &str = "07c48800f0f8e83842bcd6f49396e7f74b142744c834537bfd143805dc4fbd38";
const ID_HEX: &str = "e00dc4867a5aa2f922725b7262402d7bc82961b9aa9eec5dcf13d12e267b4192";
const SIGNATURE_HEX: &str = concat!(
    "869aedea0c480be0e3c5972d9a8ff56903e3d3ecf582f61d0c3e44a345f84c0e",
    "db039acdca08c9576eddc025d83189a808bce7441ed3b535d0938a8a29d5910c",
);

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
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
fn v1_vector_is_stable() {
    let key = SigningKey::from_bytes(SEED);
    let fields = EnvelopeFields::new(
        AUTHOR,
        Stamp {
            seq: SEQ,
            ts_ms: TS_MS,
        },
        DeltaRef::replace(PATH, VALUE),
    )
    .expect("valid fields");

    assert_eq!(
        fields.to_signing_bytes(EnvelopeSuite::Ed25519),
        SIGNING_BYTES,
        "signing bytes"
    );
    assert_eq!(
        fields.encoded_len(EnvelopeSuite::Ed25519),
        SIGNING_BYTES.len()
    );

    let mut scratch = [0u8; 192];
    let env = EdgeEnvelope::sign_with_buf(fields, &key, &mut scratch).expect("fits");

    assert_eq!(
        hex(key.verifying_key().as_bytes()),
        PUBLIC_KEY_HEX,
        "public key"
    );
    assert_eq!(env.id().to_string(), ID_HEX, "envelope id");
    assert_eq!(hex(&env.signature().to_bytes()), SIGNATURE_HEX, "signature");
    assert_eq!(ID_HEX.parse::<EnvelopeId>(), Ok(env.id()));
    assert_eq!(env.verify(&OneEdge(key)), Ok(()));
}
