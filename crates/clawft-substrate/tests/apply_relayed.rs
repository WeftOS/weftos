//! `Substrate::apply_signed` with relayed envelopes (ADR-063 E5): the
//! relay vouches for faithful relay, the inner author's signature, path
//! ownership and seq still decide the write.

#![cfg(not(target_arch = "wasm32"))]

use clawft_substrate::{
    ApplyOutcome, DenialReason, RecordingDenialSink, SignedApplyContext, SignedEnvelope, Substrate,
    WriteDenied, WritePolicy,
};
use serde_json::json;
use weftos_substrate_envelope::ed25519_dalek::{SigningKey, VerifyingKey};
use weftos_substrate_envelope::weftos_pq_sign::MlDsa65SigningKey;
use weftos_substrate_envelope::{
    AuthorKeys, DeltaRef, DualEnvelope, EdgeEnvelope, EnvelopeFields, IdentityClass, KeyRegistry,
    RelayEnvelope, RelayVerifyError, RelayedEnvelope, Stamp, VerifyError,
};

/// The relaying daemon.
const RELAY: &str = "a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1";
/// Another daemon whose envelopes are relayed.
const PEER: &str = "c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3";
/// An edge identity enrolled at the relay, unknown to this registry.
const LEAF: &str = "e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5";
/// The mesh bootstrap identity (this node).
const BOOT: &str = "b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0";
const MESH: &str = "mesh-1";
const NOW: u64 = 1_764_892_800_000;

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

    fn daemon(&self) -> AuthorKeys {
        AuthorKeys::new(self.ed.verifying_key(), IdentityClass::Daemon)
            .with_ml_dsa65(self.ml.verifying_key().clone())
    }
}

struct Fixture {
    relay: Keys,
    peer: Keys,
    leaf: SigningKey,
    policy: WritePolicy,
    sink: RecordingDenialSink,
    substrate: Substrate,
}

impl KeyRegistry for Fixture {
    fn author_keys(&self, author: &str) -> Option<AuthorKeys> {
        match author {
            RELAY => Some(self.relay.daemon()),
            PEER => Some(self.peer.daemon()),
            _ => None,
        }
    }

    /// Stands in for the kernel's node-id derivation: only the leaf's own
    /// key is accepted for the leaf.
    fn relayed_edge_keys(
        &self,
        author: &str,
        key: &VerifyingKey,
    ) -> Result<AuthorKeys, VerifyError> {
        if author == LEAF && *key == self.leaf.verifying_key() {
            Ok(AuthorKeys::new(*key, IdentityClass::ConstrainedEdge))
        } else {
            Err(VerifyError::RelayedKeyMismatch)
        }
    }
}

impl Fixture {
    fn new() -> Self {
        Self {
            relay: Keys::new(1),
            peer: Keys::new(3),
            leaf: SigningKey::from_bytes(&[5; 32]),
            policy: WritePolicy::new(MESH, BOOT).expect("valid policy"),
            sink: RecordingDenialSink::new(),
            substrate: Substrate::new(),
        }
    }

    fn apply_at(&self, env: &SignedEnvelope<'_>, now_ms: u64) -> Result<ApplyOutcome, WriteDenied> {
        let ctx = SignedApplyContext {
            registry: self,
            policy: &self.policy,
            now_ms,
            denials: &self.sink,
        };
        self.substrate.apply_signed(env, &ctx)
    }

    fn apply(&self, env: &SignedEnvelope<'_>) -> Result<ApplyOutcome, WriteDenied> {
        self.apply_at(env, NOW)
    }

    fn leaf_inner<'a>(&self, path: &'a str, value: &'a [u8], seq: u64) -> RelayedEnvelope<'a> {
        let fields =
            EnvelopeFields::new(LEAF, stamp(seq), DeltaRef::replace(path, value)).expect("fields");
        RelayedEnvelope::Edge {
            envelope: EdgeEnvelope::sign(fields, &self.leaf),
            key: self.leaf.verifying_key(),
        }
    }

    fn seal<'a>(&self, inner: RelayedEnvelope<'a>, seq: u64) -> SignedEnvelope<'a> {
        RelayEnvelope::seal(RELAY, stamp(seq), inner, &self.relay.ed, &self.relay.ml)
            .expect("seals")
            .into()
    }

    fn denied(&self, env: &SignedEnvelope<'_>) -> WriteDenied {
        let before = self.substrate.snapshot();
        let denial = self.apply(env).expect_err("write must be denied");
        assert_eq!(
            self.sink.take(),
            vec![denial.clone()],
            "sink sees the denial"
        );
        assert_eq!(self.substrate.snapshot(), before, "nothing applied");
        denial
    }
}

fn stamp(seq: u64) -> Stamp {
    Stamp { seq, ts_ms: NOW }
}

fn leaf_path() -> String {
    format!("substrate/{LEAF}/sensor/t")
}

#[test]
fn relayed_edge_write_applies_under_the_leafs_authorship() {
    let fx = Fixture::new();
    let path = leaf_path();
    let env = fx.seal(fx.leaf_inner(&path, b"21.5", 4), 10);
    assert_eq!(fx.apply(&env), Ok(ApplyOutcome::Applied));
    assert_eq!(fx.substrate.get(&path), Some(json!(21.5)));
    assert!(fx.sink.take().is_empty());
}

#[test]
fn relayed_daemon_write_applies() {
    let fx = Fixture::new();
    let path = format!("substrate/{PEER}/ui/x");
    let fields =
        EnvelopeFields::new(PEER, stamp(2), DeltaRef::replace(&path, b"1")).expect("fields");
    let dual = DualEnvelope::sign(fields, &fx.peer.ed, &fx.peer.ml).expect("signs");
    let env = fx.seal(RelayedEnvelope::Dual(dual), 11);
    assert_eq!(fx.apply(&env), Ok(ApplyOutcome::Applied));
    assert_eq!(fx.substrate.get(&path), Some(json!(1)));
}

#[test]
fn tampered_inner_is_refused() {
    let fx = Fixture::new();
    let path = leaf_path();
    let good = fx.seal(fx.leaf_inner(&path, b"1", 4), 10);
    let SignedEnvelope::Relay(seal) = &good else {
        unreachable!()
    };
    let RelayedEnvelope::Edge { envelope, key } = seal.inner().clone() else {
        unreachable!()
    };
    let forged = EnvelopeFields::new(
        LEAF,
        envelope.fields().stamp(),
        DeltaRef::replace(&path, b"999"),
    )
    .expect("fields");
    let tampered: SignedEnvelope<'_> = RelayEnvelope::from_parts(
        RELAY,
        seal.stamp(),
        RelayedEnvelope::Edge {
            envelope: EdgeEnvelope::from_parts(forged, envelope.id(), *envelope.signature()),
            key,
        },
        seal.id(),
        seal.signature().clone(),
    )
    .expect("parts")
    .into();
    let denial = fx.denied(&tampered);
    assert_eq!(
        denial.reason(),
        DenialReason::Relay(RelayVerifyError::Inner(VerifyError::IdMismatch))
    );
    assert_eq!(denial.reason().code(), "relay_inner_failed");
    assert_eq!(denial.reason().verify_code(), Some("id_mismatch"));
    assert!(!denial.identity_proven());
    assert_eq!(denial.relay(), Some((RELAY, seal.id())));
    assert_eq!(denial.chain_payload()["relay"], json!(RELAY));
}

#[test]
fn relay_writing_the_leafs_path_as_itself_is_foreign_prefix() {
    let fx = Fixture::new();
    let path = leaf_path();
    let fields =
        EnvelopeFields::new(RELAY, stamp(10), DeltaRef::replace(&path, b"1")).expect("fields");
    let env: SignedEnvelope<'_> = DualEnvelope::sign(fields, &fx.relay.ed, &fx.relay.ml)
        .expect("signs")
        .into();
    assert_eq!(fx.denied(&env).reason(), DenialReason::ForeignPrefix);
}

#[test]
fn relay_forging_the_leafs_signature_is_refused() {
    let fx = Fixture::new();
    let path = leaf_path();
    let fields =
        EnvelopeFields::new(LEAF, stamp(4), DeltaRef::replace(&path, b"1")).expect("fields");
    let env = fx.seal(
        RelayedEnvelope::Edge {
            envelope: EdgeEnvelope::sign(fields, &fx.relay.ed),
            key: fx.relay.ed.verifying_key(),
        },
        10,
    );
    let denial = fx.denied(&env);
    assert_eq!(
        denial.reason(),
        DenialReason::Relay(RelayVerifyError::Inner(VerifyError::RelayedKeyMismatch))
    );
    assert_eq!(denial.reason().verify_code(), Some("relayed_key_mismatch"));
}

#[test]
fn replayed_relays_are_noops_or_refused() {
    let fx = Fixture::new();
    let path = leaf_path();
    let first = fx.seal(fx.leaf_inner(&path, b"1", 4), 10);
    assert_eq!(fx.apply(&first), Ok(ApplyOutcome::Applied));
    // The same seal again: a no-op, nothing written twice.
    assert_eq!(fx.apply(&first), Ok(ApplyOutcome::AlreadyApplied));
    // The same inner under a fresh seal (a second relay of it): a no-op.
    let again = fx.seal(fx.leaf_inner(&path, b"1", 4), 11);
    assert_eq!(fx.apply(&again), Ok(ApplyOutcome::AlreadyApplied));

    let newer = fx.seal(fx.leaf_inner(&path, b"2", 5), 12);
    assert_eq!(fx.apply(&newer), Ok(ApplyOutcome::Applied));
    // An older leaf write re-wrapped in a fresh seal: the leaf's seq mark
    // refuses it.
    let old = fx.seal(fx.leaf_inner(&path, b"0", 3), 13);
    let denial = fx.denied(&old);
    assert_eq!(
        denial.reason(),
        DenialReason::StaleSeq {
            seq: 3,
            high_water: 5
        }
    );
    // A fresh leaf write under an old relay seq: the relay's mark refuses it.
    let stale_seal = fx.seal(fx.leaf_inner(&path, b"3", 6), 9);
    let denial = fx.denied(&stale_seal);
    assert_eq!(
        denial.reason(),
        DenialReason::RelayStaleSeq {
            seq: 9,
            high_water: 12
        }
    );
    assert_eq!(denial.reason().code(), "relay_stale_seq");
    assert_eq!(fx.substrate.get(&path), Some(json!(2)));
}

#[test]
fn relay_and_inner_stamps_get_the_symmetric_skew_bound() {
    let fx = Fixture::new();
    let path = leaf_path();
    let hour = 60 * 60 * 1000;
    let env = fx.seal(fx.leaf_inner(&path, b"1", 4), 10);
    let denial = fx.apply_at(&env, NOW + hour).expect_err("old seal");
    assert_eq!(
        denial.reason(),
        DenialReason::RelayClockSkew {
            ts_ms: NOW,
            now_ms: NOW + hour
        }
    );
    fx.sink.take();

    // A fresh seal around an hour-old leaf write: refused on the inner
    // stamp (no edge backlog across nodes).
    let fields = EnvelopeFields::new(
        LEAF,
        Stamp {
            seq: 4,
            ts_ms: NOW - hour,
        },
        DeltaRef::replace(&path, b"1"),
    )
    .expect("fields");
    let inner = RelayedEnvelope::Edge {
        envelope: EdgeEnvelope::sign(fields, &fx.leaf),
        key: fx.leaf.verifying_key(),
    };
    let env = fx.seal(inner, 11);
    assert_eq!(
        fx.denied(&env).reason(),
        DenialReason::ClockSkew {
            ts_ms: NOW - hour,
            now_ms: NOW
        }
    );
}

#[test]
fn relayed_write_to_the_mesh_owned_subtree_is_refused() {
    let fx = Fixture::new();
    let path = format!("substrate/{MESH}/acl/x");
    let fields =
        EnvelopeFields::new(PEER, stamp(2), DeltaRef::replace(&path, b"1")).expect("fields");
    let dual = DualEnvelope::sign(fields, &fx.peer.ed, &fx.peer.ml).expect("signs");
    let env = fx.seal(RelayedEnvelope::Dual(dual), 11);
    assert_eq!(
        fx.denied(&env).reason(),
        DenialReason::MeshOwnedRequiresBootstrap
    );
}
