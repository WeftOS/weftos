//! Relay seal (ADR-063 E5): a relay vouches for faithful relay, never for
//! authorship.

#![cfg(feature = "std")]

use std::collections::HashMap;

use weftos_substrate_envelope::ed25519_dalek::{SigningKey, VerifyingKey};
use weftos_substrate_envelope::weftos_pq_sign::MlDsa65SigningKey;
use weftos_substrate_envelope::{
    AuthorKeys, DeltaRef, DualEnvelope, EdgeEnvelope, EnvelopeFields, EnvelopeId, IdentityClass,
    KeyRegistry, RelayEnvelope, RelaySealError, RelayVerifyError, RelayedEnvelope, Stamp,
    VerifyError,
};

const RELAY: &str = "a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1";
const PEER: &str = "c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3c3";
const EDGE: &str = "e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5e5";
const TS: u64 = 1_764_892_800_000;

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

/// Registry with daemons and one accepted relayed edge key per author
/// (standing in for the kernel's node-id derivation).
#[derive(Default)]
struct Registry {
    daemons: HashMap<&'static str, AuthorKeys>,
    edges: HashMap<&'static str, VerifyingKey>,
}

impl KeyRegistry for Registry {
    fn author_keys(&self, author: &str) -> Option<AuthorKeys> {
        self.daemons.get(author).cloned()
    }

    fn relayed_edge_keys(
        &self,
        author: &str,
        key: &VerifyingKey,
    ) -> Result<AuthorKeys, VerifyError> {
        match self.edges.get(author) {
            Some(k) if k == key => Ok(AuthorKeys::new(*key, IdentityClass::ConstrainedEdge)),
            _ => Err(VerifyError::RelayedKeyMismatch),
        }
    }
}

struct World {
    relay: Keys,
    peer: Keys,
    edge: SigningKey,
    reg: Registry,
}

impl World {
    fn new() -> Self {
        let relay = Keys::new(1);
        let peer = Keys::new(3);
        let edge = SigningKey::from_bytes(&[5; 32]);
        let mut reg = Registry::default();
        reg.daemons.insert(RELAY, relay.daemon());
        reg.daemons.insert(PEER, peer.daemon());
        reg.edges.insert(EDGE, edge.verifying_key());
        Self {
            relay,
            peer,
            edge,
            reg,
        }
    }
}

fn edge_path() -> String {
    format!("substrate/{EDGE}/sensor/t")
}

fn edge_inner<'a>(world: &World, path: &'a str, value: &'a [u8]) -> RelayedEnvelope<'a> {
    let fields = EnvelopeFields::new(
        EDGE,
        Stamp { seq: 7, ts_ms: TS },
        DeltaRef::replace(path, value),
    )
    .expect("fields");
    RelayedEnvelope::Edge {
        envelope: EdgeEnvelope::sign(fields, &world.edge),
        key: world.edge.verifying_key(),
    }
}

fn seal<'a>(world: &World, inner: RelayedEnvelope<'a>) -> RelayEnvelope<'a> {
    RelayEnvelope::seal(
        RELAY,
        Stamp { seq: 9, ts_ms: TS },
        inner,
        &world.relay.ed,
        &world.relay.ml,
    )
    .expect("seals")
}

#[test]
fn relayed_edge_and_dual_envelopes_verify() {
    let w = World::new();
    let path = edge_path();
    assert_eq!(seal(&w, edge_inner(&w, &path, b"1")).verify(&w.reg), Ok(()));

    let peer_path = format!("substrate/{PEER}/ui/x");
    let fields = EnvelopeFields::new(
        PEER,
        Stamp { seq: 2, ts_ms: TS },
        DeltaRef::replace(&peer_path, b"2"),
    )
    .expect("fields");
    let dual = DualEnvelope::sign(fields, &w.peer.ed, &w.peer.ml).expect("signs");
    assert_eq!(seal(&w, RelayedEnvelope::Dual(dual)).verify(&w.reg), Ok(()));
}

#[test]
fn tampered_inner_is_refused_by_inner_id_or_seal_id() {
    let w = World::new();
    let path = edge_path();
    let good = seal(&w, edge_inner(&w, &path, b"1"));

    // Change the inner value, keep the inner id: the inner id check fails.
    let RelayedEnvelope::Edge { envelope, key } = good.inner().clone() else {
        unreachable!()
    };
    let forged_fields = EnvelopeFields::new(
        EDGE,
        envelope.fields().stamp(),
        DeltaRef::replace(&path, b"666"),
    )
    .expect("fields");
    let forged = RelayedEnvelope::Edge {
        envelope: EdgeEnvelope::from_parts(forged_fields, envelope.id(), *envelope.signature()),
        key,
    };
    let env = RelayEnvelope::from_parts(
        RELAY,
        good.stamp(),
        forged,
        good.id(),
        good.signature().clone(),
    )
    .expect("parts");
    assert_eq!(
        env.verify(&w.reg),
        Err(RelayVerifyError::Inner(VerifyError::IdMismatch))
    );

    // Also rewrite the inner id to match: now the seal no longer binds it.
    let recomputed = RelayedEnvelope::Edge {
        envelope: EdgeEnvelope::from_parts(
            forged_fields,
            forged_fields.id(weftos_substrate_envelope::EnvelopeSuite::Ed25519),
            *envelope.signature(),
        ),
        key,
    };
    let env = RelayEnvelope::from_parts(
        RELAY,
        good.stamp(),
        recomputed,
        good.id(),
        good.signature().clone(),
    )
    .expect("parts");
    assert_eq!(
        env.verify(&w.reg),
        Err(RelayVerifyError::Seal(VerifyError::IdMismatch))
    );
}

#[test]
fn relay_cannot_forge_the_edge_author() {
    let w = World::new();
    let path = edge_path();
    let fields = EnvelopeFields::new(
        EDGE,
        Stamp { seq: 7, ts_ms: TS },
        DeltaRef::replace(&path, b"1"),
    )
    .expect("fields");
    // Signed with the relay's own Ed25519 key, carried as the edge's key.
    let own_key = RelayedEnvelope::Edge {
        envelope: EdgeEnvelope::sign(fields, &w.relay.ed),
        key: w.relay.ed.verifying_key(),
    };
    assert_eq!(
        seal(&w, own_key).verify(&w.reg),
        Err(RelayVerifyError::Inner(VerifyError::RelayedKeyMismatch))
    );
    // Signed with the relay's key, carrying the edge's real key.
    let real_key = RelayedEnvelope::Edge {
        envelope: EdgeEnvelope::sign(fields, &w.relay.ed),
        key: w.edge.verifying_key(),
    };
    assert_eq!(
        seal(&w, real_key).verify(&w.reg),
        Err(RelayVerifyError::Inner(VerifyError::BadSignature))
    );
}

#[test]
fn relay_claiming_another_nodes_identity_is_refused() {
    let w = World::new();
    let path = edge_path();
    // The seal names PEER as the relay but is signed with RELAY's keys.
    let env = RelayEnvelope::seal(
        PEER,
        Stamp { seq: 9, ts_ms: TS },
        edge_inner(&w, &path, b"1"),
        &w.relay.ed,
        &w.relay.ml,
    )
    .expect("seals");
    assert_eq!(
        env.verify(&w.reg),
        Err(RelayVerifyError::Seal(VerifyError::BadSignature))
    );
}

#[test]
fn relay_seal_signed_with_a_wrong_ml_dsa_key_is_refused() {
    let w = World::new();
    let path = edge_path();
    let stranger = MlDsa65SigningKey::from_seed(&[42; 32]);
    let env = RelayEnvelope::seal(
        RELAY,
        Stamp { seq: 9, ts_ms: TS },
        edge_inner(&w, &path, b"1"),
        &w.relay.ed,
        &stranger,
    )
    .expect("seals");
    assert_eq!(
        env.verify(&w.reg),
        Err(RelayVerifyError::Seal(VerifyError::BadPostQuantumSignature))
    );
}

#[test]
fn self_relay_and_edge_relays_are_refused() {
    let w = World::new();
    let path = format!("substrate/{RELAY}/ui/x");
    let fields = EnvelopeFields::new(
        RELAY,
        Stamp { seq: 2, ts_ms: TS },
        DeltaRef::replace(&path, b"2"),
    )
    .expect("fields");
    let own = DualEnvelope::sign(fields, &w.relay.ed, &w.relay.ml).expect("signs");
    assert!(matches!(
        RelayEnvelope::seal(
            RELAY,
            Stamp { seq: 9, ts_ms: TS },
            RelayedEnvelope::Dual(own.clone()),
            &w.relay.ed,
            &w.relay.ml
        ),
        Err(RelaySealError::SelfRelay)
    ));
    let parts = RelayEnvelope::from_parts(
        RELAY,
        Stamp { seq: 9, ts_ms: TS },
        RelayedEnvelope::Dual(own),
        EnvelopeId::from_bytes([0; 32]),
        seal(&w, edge_inner(&w, &edge_path(), b"1"))
            .signature()
            .clone(),
    )
    .expect("parts");
    assert_eq!(parts.verify(&w.reg), Err(RelayVerifyError::SelfRelay));

    // A relay registered as a constrained edge identity may not relay.
    let mut reg = Registry::default();
    reg.daemons.insert(
        RELAY,
        AuthorKeys::new(w.relay.ed.verifying_key(), IdentityClass::ConstrainedEdge)
            .with_ml_dsa65(w.relay.ml.verifying_key().clone()),
    );
    reg.edges.insert(EDGE, w.edge.verifying_key());
    let edge_path = edge_path();
    assert_eq!(
        seal(&w, edge_inner(&w, &edge_path, b"1")).verify(&reg),
        Err(RelayVerifyError::RelayNotDaemon)
    );
}

#[test]
fn registry_without_relayed_edge_support_fails_closed() {
    struct Plain(AuthorKeys);
    impl KeyRegistry for Plain {
        fn author_keys(&self, author: &str) -> Option<AuthorKeys> {
            (author == RELAY).then(|| self.0.clone())
        }
    }
    let w = World::new();
    let path = edge_path();
    assert_eq!(
        seal(&w, edge_inner(&w, &path, b"1")).verify(&Plain(w.relay.daemon())),
        Err(RelayVerifyError::Inner(VerifyError::UnknownAuthor))
    );
}

#[test]
fn seal_signature_is_not_an_envelope_signature() {
    // The seal and the envelope use different contexts: a seal's signature
    // over its bytes cannot verify as a dual envelope signature.
    let w = World::new();
    let path = edge_path();
    let env = seal(&w, edge_inner(&w, &path, b"1"));
    assert!(
        env.signature()
            .verify_pq_required(
                &env.seal_bytes(),
                weftos_substrate_envelope::PQ_CONTEXT,
                &w.relay.ed.verifying_key(),
                w.relay.ml.verifying_key(),
            )
            .is_err()
    );
    assert_eq!(
        VerifyError::RelayedKeyMismatch.code(),
        "relayed_key_mismatch"
    );
    assert_eq!(
        RelayVerifyError::Inner(VerifyError::IdMismatch).code(),
        "relay_inner_failed"
    );
}
