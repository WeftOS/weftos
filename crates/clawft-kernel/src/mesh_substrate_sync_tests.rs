//! ADR-063 E5: dual envelopes and relay seals from peer daemons.

use std::sync::Arc;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use clawft_substrate::signed::weftos_substrate_envelope::{
    DeltaRef, EdgeEnvelope, EnvelopeFields, EnvelopeSuite, RelayVerifyError, RelayedEnvelope,
    Stamp, VerifyError,
};
use clawft_substrate::{DenialReason, WRITE_DENIED_EVENT};
use ed25519_dalek::SigningKey;

use super::*;
use crate::chain::ChainManager;
use crate::mesh_runtime::RouteTally;
use crate::node_pq::{MlDsa65SigningKey, NodeEnvelopeSigner, VerifiedPqBinding, unix_now_ms};
use crate::node_registry::NodeRegistry;
use crate::substrate_service::SubstrateService;
use crate::substrate_signed::WRITE_DENIED_SOURCE;

/// A daemon with its node keys.
pub(super) struct Daemon {
    ed: SigningKey,
    ml: Arc<MlDsa65SigningKey>,
    pub(super) signer: NodeEnvelopeSigner,
}

impl Daemon {
    fn new(seed: u8) -> Self {
        let ed = SigningKey::from_bytes(&[seed; 32]);
        let ml = Arc::new(MlDsa65SigningKey::from_seed(&[seed; 32]));
        let signer = NodeEnvelopeSigner::new(ed.clone(), Arc::clone(&ml));
        Self { ed, ml, signer }
    }

    pub(super) fn id(&self) -> &str {
        self.signer.node_id()
    }

    pub(super) fn path(&self, suffix: &str) -> String {
        format!("substrate/{}/{suffix}", self.id())
    }

    pub(super) fn ctx(&self) -> PeerCtx {
        PeerCtx {
            node_verified: true,
            class: PeerClass::Node,
            ..PeerCtx::unauthenticated(self.id())
        }
    }
}

/// An edge identity enrolled at relay `a`, unknown to the receiver.
struct Leaf {
    key: SigningKey,
    id: String,
}

impl Leaf {
    fn new(seed: u8) -> Self {
        let key = SigningKey::from_bytes(&[seed; 32]);
        let id = crate::node_id::node_id_from_pubkey(&key.verifying_key().to_bytes());
        Self { key, id }
    }

    fn path(&self) -> String {
        format!("substrate/{}/sensor/t", self.id)
    }

    fn envelope<'a>(&'a self, path: &'a str, value: &'a [u8], seq: u64) -> RelayedEnvelope<'a> {
        self.envelope_at(
            path,
            value,
            Stamp {
                seq,
                ts_ms: unix_now_ms(),
            },
        )
    }

    fn envelope_at<'a>(
        &'a self,
        path: &'a str,
        value: &'a [u8],
        stamp: Stamp,
    ) -> RelayedEnvelope<'a> {
        let fields =
            EnvelopeFields::new(&self.id, stamp, DeltaRef::replace(path, value)).expect("fields");
        RelayedEnvelope::Edge {
            envelope: EdgeEnvelope::sign(fields, &self.key),
            key: self.key.verifying_key(),
        }
    }
}

/// Receiver `b` with peers `a` and `c` admitted and pinned, `d` admitted
/// classical-only, and leaf `l` enrolled at `a`.
pub(super) struct Rig {
    pub(super) rt: Arc<MeshRuntime>,
    store: SubstrateService,
    pub(super) chain: Arc<ChainManager>,
    pub(super) sync: Arc<SubstrateSync>,
    pub(super) a: Daemon,
    pub(super) c: Daemon,
    d: Daemon,
    l: Leaf,
}

impl Rig {
    pub(super) fn new() -> Self {
        let b = Daemon::new(0xb0);
        let a = Daemon::new(0xa1);
        let c = Daemon::new(0xc3);
        let d = Daemon::new(0xd4);
        let registry = NodeRegistry::new();
        for node in [&b, &a, &c] {
            registry.register_local(&VerifiedPqBinding::local(&node.ed, &node.ml), None);
        }
        registry.register(d.ed.verifying_key().to_bytes(), None);
        let rt = Arc::new(MeshRuntime::new(b.id().to_owned()));
        let chain = Arc::new(ChainManager::new(0, 1000));
        rt.set_chain_manager(Arc::clone(&chain));
        assert!(
            rt.set_node_registry(registry).is_ok(),
            "registry is set once"
        );
        let store = SubstrateService::new();
        store.set_mesh_bootstrap(b.id().to_owned());
        assert!(
            rt.set_leaf_substrate(store.clone()).is_ok(),
            "store is set once"
        );
        let sync = SubstrateSync::install(&rt);
        Self {
            rt,
            store,
            chain,
            sync,
            a,
            c,
            d,
            l: Leaf::new(0x1e),
        }
    }

    /// Test-only enrolment of leaf `l`. A new rig has nothing enrolled, as
    /// in production.
    fn enrol_leaf(&self) {
        let registry = self.rt.node_registry().expect("registry set");
        registry.enrol_edge_for_test(&self.l.id);
    }

    pub(super) fn receive(&self, from: &Daemon, payload: &Value) -> SyncOutcome {
        self.sync
            .receive(&from.ctx(), payload, unix_now_ms())
            .expect("a write frame")
    }

    pub(super) fn read(&self, author: &str, path: &str) -> Option<Value> {
        self.store
            .read(Some(&format!("node:{author}")), path)
            .ok()?
            .value
    }

    pub(super) fn denial_codes(&self) -> Vec<(String, Option<String>)> {
        self.chain
            .tail(0)
            .into_iter()
            .filter(|e| e.source == WRITE_DENIED_SOURCE && e.kind == WRITE_DENIED_EVENT)
            .filter_map(|e| e.payload)
            .map(|p| {
                let s = |k: &str| p.get(k).and_then(Value::as_str).map(str::to_owned);
                (s("code").unwrap_or_default(), s("verify_code"))
            })
            .collect()
    }
}

pub(super) fn env_payload(env: &DualEnvelope<'_>) -> Value {
    json!({"t": "env", "envelope": EnvelopeWire::from_dual(env)})
}

pub(super) fn relay_payload(seal: &RelayEnvelope<'_>) -> Value {
    json!({"t": "relay", "relay": RelayWire::from_relay(seal).expect("wire")})
}

pub(super) fn refusal(outcome: SyncOutcome) -> SyncRefusal {
    match outcome {
        SyncOutcome::Refused(_, refusal) => refusal,
        other => panic!("expected a refusal, got {other:?}"),
    }
}

#[test]
fn valid_remote_dual_envelope_applies() {
    let rig = Rig::new();
    let path = rig.a.path("ui/x");
    let env = rig
        .a
        .signer
        .seal_replace(&path, b"42", unix_now_ms())
        .expect("seal");
    let outcome = rig.receive(&rig.a, &env_payload(&env));
    assert_eq!(outcome, SyncOutcome::Applied(env.id()));
    assert_eq!(outcome.reply()["outcome"], json!("applied"));
    assert_eq!(rig.read(rig.a.id(), &path), Some(json!(42)));
    // Delivered twice: a no-op.
    assert_eq!(
        rig.receive(&rig.a, &env_payload(&env)),
        SyncOutcome::AlreadyApplied(env.id())
    );
    assert!(rig.denial_codes().is_empty());
}

#[test]
fn forged_author_is_refused() {
    let rig = Rig::new();
    let path = rig.c.path("ui/x");
    let fields = EnvelopeFields::new(
        rig.c.id(),
        Stamp {
            seq: 1,
            ts_ms: unix_now_ms(),
        },
        DeltaRef::replace(&path, b"1"),
    )
    .expect("fields");
    // Claims c, signed with a's keys.
    let forged = DualEnvelope::sign(fields, &rig.a.ed, &rig.a.ml).expect("signs");
    let payload = env_payload(&forged);
    assert_eq!(
        refusal(rig.receive(&rig.a, &payload)),
        SyncRefusal::AuthorNotPeer
    );
    let denied = refusal(rig.receive(&rig.c, &payload));
    assert_eq!(
        denied,
        SyncRefusal::Denied(DenialReason::Verify(VerifyError::BadSignature))
    );
    assert_eq!(
        (denied.code(), denied.verify_code()),
        ("verify_failed", Some("bad_signature"))
    );
    assert_eq!(rig.read(rig.c.id(), &path), None);
    // The refusal before the gate is chained too, as claimed.
    assert_eq!(
        rig.denial_codes(),
        vec![
            ("author_not_peer".into(), None),
            ("verify_failed".into(), Some("bad_signature".into()))
        ]
    );
}

#[test]
fn wrong_node_ml_dsa_key_is_refused() {
    let rig = Rig::new();
    let path = rig.a.path("ui/x");
    let fields = EnvelopeFields::new(
        rig.a.id(),
        Stamp {
            seq: 1,
            ts_ms: unix_now_ms(),
        },
        DeltaRef::replace(&path, b"1"),
    )
    .expect("fields");
    let other = MlDsa65SigningKey::from_seed(&[0x77; 32]);
    let env = DualEnvelope::sign(fields, &rig.a.ed, &other).expect("signs");
    let denied = refusal(rig.receive(&rig.a, &env_payload(&env)));
    assert_eq!(
        denied,
        SyncRefusal::Denied(DenialReason::Verify(VerifyError::BadPostQuantumSignature))
    );
    assert_eq!(denied.verify_code(), Some("bad_pq_signature"));
}

#[test]
fn downgraded_classical_remote_envelopes_are_refused() {
    let rig = Rig::new();
    // An Ed25519-only envelope sent directly across the node boundary.
    let path = rig.a.path("ui/x");
    let fields = EnvelopeFields::new(
        rig.a.id(),
        Stamp {
            seq: 1,
            ts_ms: unix_now_ms(),
        },
        DeltaRef::replace(&path, b"1"),
    )
    .expect("fields");
    let edge = EdgeEnvelope::sign(fields, &rig.a.ed);
    let payload = json!({"t": "env", "envelope": EnvelopeWire::from_edge(&edge)});
    let refused = refusal(rig.receive(&rig.a, &payload));
    assert_eq!(
        (refused, refused.code()),
        (SyncRefusal::PqRequired, "pq_required")
    );
    // A dual envelope from a daemon with no pinned ML-DSA-65 key.
    let path = rig.d.path("ui/x");
    let env = rig
        .d
        .signer
        .seal_replace(&path, b"1", unix_now_ms())
        .expect("seal");
    let denied = refusal(rig.receive(&rig.d, &env_payload(&env)));
    assert_eq!(
        denied,
        SyncRefusal::Denied(DenialReason::Verify(VerifyError::PqKeyMissing))
    );
    assert_eq!(rig.read(rig.a.id(), &rig.a.path("ui/x")), None);
}

#[test]
fn relayed_edge_write_applies_under_the_leafs_authorship() {
    let rig = Rig::new();
    rig.enrol_leaf();
    let path = rig.l.path();
    let seal = rig
        .a
        .signer
        .seal_relay(rig.l.envelope(&path, b"21.5", 1), unix_now_ms())
        .expect("seal");
    assert_eq!(
        rig.receive(&rig.a, &relay_payload(&seal)),
        SyncOutcome::Applied(seal.inner().id())
    );
    assert_eq!(rig.read(&rig.l.id, &path), Some(json!(21.5)));
}

#[test]
fn relay_reseal_with_tampered_inner_is_refused() {
    let rig = Rig::new();
    rig.enrol_leaf();
    let path = rig.l.path();
    let seal = rig
        .a
        .signer
        .seal_relay(rig.l.envelope(&path, b"1", 1), unix_now_ms())
        .expect("seal");
    let mut wire = RelayWire::from_relay(&seal).expect("wire");
    let RelayedEnvelope::Edge { envelope, .. } = seal.inner() else {
        unreachable!()
    };
    let tampered = EnvelopeFields::new(
        &rig.l.id,
        envelope.fields().stamp(),
        DeltaRef::replace(&path, b"999"),
    )
    .expect("fields");
    wire.inner.signing_bytes = BASE64.encode(tampered.to_signing_bytes(EnvelopeSuite::Ed25519));
    let denied = refusal(rig.receive(&rig.a, &json!({"t": "relay", "relay": wire})));
    assert_eq!(
        denied,
        SyncRefusal::Denied(DenialReason::Relay(RelayVerifyError::Inner(
            VerifyError::IdMismatch
        )))
    );
    assert_eq!(
        (denied.code(), denied.verify_code()),
        ("relay_inner_failed", Some("id_mismatch"))
    );
    assert_eq!(rig.read(&rig.l.id, &path), None);
}

#[test]
fn replay_of_a_relayed_envelope_is_refused_or_a_noop() {
    let rig = Rig::new();
    rig.enrol_leaf();
    let path = rig.l.path();
    let t0 = unix_now_ms();
    let at = |seq| Stamp { seq, ts_ms: t0 };
    let old = rig
        .a
        .signer
        .seal_relay(rig.l.envelope_at(&path, b"1", at(1)), t0)
        .expect("seal");
    let new = rig
        .a
        .signer
        .seal_relay(rig.l.envelope_at(&path, b"2", at(2)), t0)
        .expect("seal");
    assert!(matches!(
        rig.receive(&rig.a, &relay_payload(&old)),
        SyncOutcome::Applied(_)
    ));
    assert!(matches!(
        rig.receive(&rig.a, &relay_payload(&new)),
        SyncOutcome::Applied(_)
    ));
    // The first seal again, byte for byte: remembered, a no-op.
    assert!(matches!(
        rig.receive(&rig.a, &relay_payload(&old)),
        SyncOutcome::AlreadyApplied(_)
    ));
    // The same leaf write relayed again by another daemon in a fresh
    // seal: the leaf envelope is remembered, a no-op.
    let again = rig
        .c
        .signer
        .seal_relay(rig.l.envelope_at(&path, b"1", at(1)), t0)
        .expect("seal");
    assert!(matches!(
        rig.receive(&rig.c, &relay_payload(&again)),
        SyncOutcome::AlreadyApplied(_)
    ));
    // A leaf write under a seq at or below the leaf's mark that was never
    // applied: refused, whoever relays it.
    let older = rig
        .c
        .signer
        .seal_relay(rig.l.envelope_at(&path, b"0", at(1)), t0)
        .expect("seal");
    let denied = refusal(rig.receive(&rig.c, &relay_payload(&older)));
    assert_eq!(
        denied,
        SyncRefusal::Denied(DenialReason::StaleSeq {
            seq: 1,
            high_water: 2
        })
    );
    assert_eq!(denied.code(), "stale_seq");
    assert_eq!(rig.read(&rig.l.id, &path), Some(json!(2)));
    assert_eq!(rig.denial_codes(), vec![("stale_seq".into(), None)]);
}

#[test]
fn relay_claiming_another_nodes_authorship_is_refused() {
    let rig = Rig::new();
    rig.enrol_leaf();
    let path = rig.l.path();
    // The seal names c as the relay, signed with a's keys.
    let claims_c = RelayEnvelope::seal(
        rig.c.id(),
        rig.a.signer.next_stamp(unix_now_ms()),
        rig.l.envelope(&path, b"1", 1),
        &rig.a.ed,
        &rig.a.ml,
    )
    .expect("seal");
    let payload = relay_payload(&claims_c);
    assert_eq!(
        refusal(rig.receive(&rig.a, &payload)),
        SyncRefusal::RelayNotPeer
    );
    let denied = refusal(rig.receive(&rig.c, &payload));
    assert_eq!(
        denied,
        SyncRefusal::Denied(DenialReason::Relay(RelayVerifyError::Seal(
            VerifyError::BadSignature
        )))
    );
    assert_eq!(denied.code(), "relay_seal_failed");

    // a writes the leaf's path as itself.
    let own = rig
        .a
        .signer
        .seal_replace(&path, b"1", unix_now_ms())
        .expect("seal");
    assert_eq!(
        refusal(rig.receive(&rig.a, &env_payload(&own))).code(),
        "foreign_prefix"
    );

    // a signs as the leaf with its own key.
    let fields = EnvelopeFields::new(
        &rig.l.id,
        Stamp {
            seq: 1,
            ts_ms: unix_now_ms(),
        },
        DeltaRef::replace(&path, b"1"),
    )
    .expect("fields");
    let forged = RelayedEnvelope::Edge {
        envelope: EdgeEnvelope::sign(fields, &rig.a.ed),
        key: rig.a.ed.verifying_key(),
    };
    let seal = rig
        .a
        .signer
        .seal_relay(forged, unix_now_ms())
        .expect("seal");
    let denied = refusal(rig.receive(&rig.a, &relay_payload(&seal)));
    assert_eq!(
        (denied.code(), denied.verify_code()),
        ("relay_inner_failed", Some("relayed_key_mismatch"))
    );
    assert_eq!(rig.read(&rig.l.id, &path), None);
}

#[test]
fn unadmitted_peers_get_no_write_and_no_answer() {
    let rig = Rig::new();
    let path = rig.a.path("ui/x");
    let env = rig
        .a
        .signer
        .seal_replace(&path, b"1", unix_now_ms())
        .expect("seal");
    let ctx = PeerCtx::unauthenticated(rig.a.id());
    assert_eq!(
        rig.sync.receive(&ctx, &env_payload(&env), unix_now_ms()),
        Some(SyncOutcome::Refused(None, SyncRefusal::PeerNotAdmitted))
    );
    assert!(
        rig.sync
            .on_peer_control(&ctx, 0, &env_payload(&env))
            .is_empty()
    );
    let leaf = PeerCtx {
        class: PeerClass::Leaf,
        ..rig.a.ctx()
    };
    assert_eq!(
        refusal(
            rig.sync
                .receive(&leaf, &env_payload(&env), unix_now_ms())
                .expect("frame")
        ),
        SyncRefusal::PeerNotAdmitted
    );
    // Answers are never answered.
    assert_eq!(
        rig.sync.receive(
            &rig.a.ctx(),
            &json!({"t": "refused", "code": "x"}),
            unix_now_ms()
        ),
        None
    );
    assert_eq!(rig.read(rig.a.id(), &path), None);
}

#[tokio::test]
async fn an_envelope_sent_over_the_mesh_lands_on_the_peer() {
    let rig = Rig::new();
    // a's runtime, with b routed as a verified full node.
    let sender = MeshRuntime::new(rig.a.id().to_owned());
    let (tx, mut rx) = tokio::sync::mpsc::channel(4);
    let b_id = rig.rt.node_id().to_owned();
    assert!(sender.register_authenticated_as(
        b_id.clone(),
        tx,
        true,
        PeerClass::Node,
        &RouteTally::default()
    ));
    let path = rig.a.path("health/up");
    let env = rig
        .a
        .signer
        .seal_replace(&path, b"true", unix_now_ms())
        .expect("seal");
    send_envelope(&sender, &b_id, &env).await.expect("sent");
    // Not to an unadmitted route.
    assert!(send_envelope(&sender, "unknown", &env).await.is_err());

    let frame = rx.recv().await.expect("frame");
    let (back_tx, mut back_rx) = tokio::sync::mpsc::channel(4);
    rig.rt
        .handle_incoming_tallied(&frame, back_tx, Some(&rig.a.ctx()), None)
        .await
        .expect("handled");
    // Verified off the runtime by a's worker; the answer follows the write.
    let reply: Value = serde_json::from_slice(&back_rx.recv().await.expect("reply")).expect("json");
    assert_eq!(
        reply["message"]["payload"]["Json"]["outcome"],
        json!("applied")
    );
    assert_eq!(rig.read(rig.a.id(), &path), Some(json!(true)));
}

#[path = "mesh_substrate_sync_exploit_tests.rs"]
mod exploit;

#[path = "mesh_substrate_sync_enrolment_tests.rs"]
mod enrolment;
