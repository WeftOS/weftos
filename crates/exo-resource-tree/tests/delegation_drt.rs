//! `validate_chain` against the Lean model (`formal/WeftGov/Delegation.lean`),
//! on certificates with real Ed25519 signatures.
//!
//! Regenerate the vectors from `formal/`:
//! `lake env lean --run tools/DelegationDrtGen.lean ../crates/exo-resource-tree/tests/data/delegation_drt_v1.txt`

use chrono::{DateTime, Duration, Utc};
use ed25519_dalek::{Signer, SigningKey};
use exo_resource_tree::{DelegationCert, ResourceId, validate_chain};

const VECTORS: &str = include_str!("data/delegation_drt_v1.txt");

fn key(n: u8) -> SigningKey {
    SigningKey::from_bytes(&[n + 1; 32])
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn time(tick: i64) -> DateTime<Utc> {
    DateTime::UNIX_EPOCH + Duration::seconds(tick)
}

fn optional(field: &str) -> Option<usize> {
    (field != "-").then(|| field.parse().expect("number"))
}

fn small(field: &str) -> u8 {
    field.parse().expect("small number")
}

/// Build one certificate, quoting an earlier one's signature as its parent.
fn cert(line: &str, earlier: &[DelegationCert]) -> DelegationCert {
    let f: Vec<&str> = line.split_whitespace().collect();
    let [
        grantor,
        grantee,
        scope,
        expires,
        revoked,
        signer,
        parent,
        grantee_key,
        intact,
    ] = f[..]
    else {
        panic!("nine fields: {line}");
    };
    let signer = key(small(signer));
    let mut cert = DelegationCert {
        grantor: format!("p{grantor}"),
        grantee: format!("p{grantee}"),
        resource: ResourceId::new(scope),
        created_at: time(0),
        expires_at: optional(expires).map(|t| time(t as i64)),
        revoked: revoked == "1",
        grantor_pubkey_hex: hex(&signer.verifying_key().to_bytes()),
        signature_hex: String::new(),
        parent_signature_hex: optional(parent).map(|i| {
            // A quote of a certificate that is not there matches nothing.
            earlier
                .get(i)
                .map_or_else(|| "00".repeat(64), |c| c.signature_hex.clone())
        }),
        grantee_pubkey_hex: optional(grantee_key)
            .map(|k| hex(&key(k as u8).verifying_key().to_bytes())),
    };
    let mut signature = signer.sign(&cert.canonical_message()).to_bytes();
    if intact == "0" {
        signature[0] ^= 1;
    }
    cert.signature_hex = hex(&signature);
    cert
}

#[test]
fn chains_are_judged_as_the_model_judges_them() {
    let (mut accepted, mut refused) = (0, 0);
    for line in VECTORS.lines() {
        let mut parts = line.split(" ; ");
        let mut head = parts.next().expect("head").split_whitespace();
        let verdict = head.next() == Some("1");
        let anchor = key(small(head.next().expect("anchor"))).verifying_key();
        let now = time(head.next().expect("now").parse().expect("tick"));
        let mut chain: Vec<DelegationCert> = Vec::new();
        for part in parts {
            chain.push(cert(part, &chain));
        }
        assert_eq!(
            validate_chain(&chain, &anchor, now).is_ok(),
            verdict,
            "{line}"
        );
        if verdict {
            accepted += 1;
        } else {
            refused += 1;
        }
    }
    assert!(
        accepted > 500 && refused > 500,
        "{accepted} accepted, {refused} refused"
    );
}
