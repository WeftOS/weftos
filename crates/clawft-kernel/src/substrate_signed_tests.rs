//! ADR-063 E3: signed `substrate.publish` through the kernel store.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use clawft_substrate::signed::weftos_substrate_envelope::weftos_pq_sign::{
    MlDsa65SigningKey, MlDsa65VerifyingKey,
};
use clawft_substrate::signed::weftos_substrate_envelope::{
    DeltaRef, Stamp, VerifyError, ed25519_dalek::SigningKey,
};
use clawft_substrate::{Admitted, DenialReason, SignedApplyContext};
use serde_json::json;

use super::*;
use crate::chain::ChainManager;
use crate::substrate_service::{GateDenied, SignedPublishError, SubstrateService};

const NOW: u64 = 1_764_892_800_000;

struct Node {
    sk: SigningKey,
    id: String,
}

impl Node {
    /// What `node.register` does: a daemon-class identity.
    fn daemon(reg: &NodeRegistry, seed: u8) -> Self {
        let sk = SigningKey::from_bytes(&[seed; 32]);
        let id = reg.register(sk.verifying_key().to_bytes(), None).node_id;
        Self { sk, id }
    }

    fn path(&self, suffix: &str) -> String {
        format!("substrate/{}/{suffix}", self.id)
    }

    fn fields<'a>(&'a self, path: &'a str, value: &'a [u8], seq: u64) -> EnvelopeFields<'a> {
        let stamp = Stamp { seq, ts_ms: NOW };
        EnvelopeFields::new(&self.id, stamp, DeltaRef::replace(path, value)).expect("valid fields")
    }

    fn edge_wire(&self, path: &str, value: &[u8], seq: u64) -> EnvelopeWire {
        EnvelopeWire::from_edge(&EdgeEnvelope::sign(self.fields(path, value, seq), &self.sk))
    }

    fn dual_wire(
        &self,
        ml: &MlDsa65SigningKey,
        path: &str,
        value: &[u8],
        seq: u64,
    ) -> EnvelopeWire {
        let env =
            DualEnvelope::sign(self.fields(path, value, seq), &self.sk, ml).expect("dual sign");
        EnvelopeWire::from_dual(&env)
    }
}

/// The node registry plus one ML-DSA-65 binding, standing in for the
/// identity binding card 97fedea2 will add.
struct WithPqKey<'a> {
    nodes: &'a NodeRegistry,
    author: String,
    ml: MlDsa65VerifyingKey,
}

impl KeyRegistry for WithPqKey<'_> {
    fn author_keys(&self, author: &str) -> Option<AuthorKeys> {
        let mut keys = self.nodes.author_keys(author)?;
        if author == self.author {
            keys.ml_dsa65 = Some(self.ml.clone());
        }
        Some(keys)
    }
}

struct Fixture {
    nodes: NodeRegistry,
    /// Node ids enrolled as constrained edge identities. Stands in for
    /// leaf enrollment: the node registry never grants the edge class.
    edges: Mutex<HashSet<String>>,
    svc: SubstrateService,
    chain: Arc<ChainManager>,
    budgets: DenialBudgets,
}

/// The node registry with the fixture's enrolled edges upgraded to
/// [`IdentityClass::ConstrainedEdge`].
impl KeyRegistry for Fixture {
    fn author_keys(&self, author: &str) -> Option<AuthorKeys> {
        let mut keys = self.nodes.author_keys(author)?;
        if self.edges.lock().expect("edges lock").contains(author) {
            keys.class = IdentityClass::ConstrainedEdge;
        }
        Some(keys)
    }
}

impl Fixture {
    fn new() -> Self {
        let nodes = NodeRegistry::new();
        let chain = Arc::new(ChainManager::new(0, 1000));
        let boot = Node::daemon(&nodes, 0xb0);
        let svc = SubstrateService::new();
        svc.set_mesh_bootstrap(boot.id.clone());
        Self {
            svc,
            chain,
            budgets: DenialBudgets::default(),
            nodes,
            edges: Mutex::default(),
        }
    }

    /// A registered node enrolled as a constrained edge identity.
    fn edge(&self, seed: u8) -> Node {
        let node = Node::daemon(&self.nodes, seed);
        self.edges
            .lock()
            .expect("edges lock")
            .insert(node.id.clone());
        node
    }

    fn publish_with(
        &self,
        registry: &dyn KeyRegistry,
        wire: &EnvelopeWire,
    ) -> Result<Admitted<u64>, SignedPublishError> {
        self.publish_under(registry, &self.budgets, wire)
    }

    fn publish_under(
        &self,
        registry: &dyn KeyRegistry,
        budgets: &DenialBudgets,
        wire: &EnvelopeWire,
    ) -> Result<Admitted<u64>, SignedPublishError> {
        let policy = self.svc.write_policy().expect("valid policy");
        let sink = ChainDenialSink::with_chain(&self.chain, budgets);
        let ctx = SignedApplyContext {
            registry,
            policy: &policy,
            now_ms: NOW,
            denials: &sink,
        };
        wire.open(|env| self.svc.publish_signed(env, &ctx))
            .expect("wire decodes")
    }

    /// Publish against the node registry plus the enrolled edges.
    fn publish(&self, wire: &EnvelopeWire) -> Result<Admitted<u64>, SignedPublishError> {
        self.publish_with(self, wire)
    }

    fn denial_events(&self) -> Vec<serde_json::Value> {
        self.chain
            .tail(0)
            .into_iter()
            .filter(|e| e.source == WRITE_DENIED_SOURCE && e.kind == WRITE_DENIED_EVENT)
            .filter_map(|e| e.payload)
            .collect()
    }

    fn read(&self, node: &Node, path: &str) -> Option<serde_json::Value> {
        let caller = format!("node:{}", node.id);
        self.svc.read(Some(&caller), path).ok()?.value
    }
}

fn denied_reason(result: Result<Admitted<u64>, SignedPublishError>) -> DenialReason {
    match result {
        Err(SignedPublishError::Denied(denial)) => denial.reason(),
        other => panic!("expected a denial, got {other:?}"),
    }
}

#[test]
fn signed_edge_publish_lands() {
    let fx = Fixture::new();
    let node = fx.edge(1);
    let path = node.path("sensor/mic/summary");
    let got = fx.publish(&node.edge_wire(&path, br#"{"rms":0.5}"#, 1));
    assert!(matches!(got, Ok(Admitted::Applied(_))), "{got:?}");
    assert_eq!(fx.read(&node, &path), Some(json!({"rms": 0.5})));
    assert!(fx.denial_events().is_empty());
}

#[test]
fn foreign_prefix_is_denied_with_exactly_one_chain_event() {
    let fx = Fixture::new();
    let me = fx.edge(1);
    let other = fx.edge(2);
    let path = other.path("sensor/mic/summary");
    let reason = denied_reason(fx.publish(&me.edge_wire(&path, b"1", 1)));
    assert_eq!(reason, DenialReason::Verify(VerifyError::PathNotOwned));
    assert_eq!(fx.read(&other, &path), None);

    let events = fx.denial_events();
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0]["path"], path);
    assert_eq!(events[0]["author"], me.id);
    assert_eq!(events[0]["code"], "verify_failed");
    assert_eq!(
        events[0]["identity"], "verified",
        "signature checked before path"
    );
    assert!(events[0].get("value").is_none());
}

#[test]
fn dual_foreign_prefix_is_denied_by_policy_with_one_chain_event() {
    let fx = Fixture::new();
    let me = Node::daemon(&fx.nodes, 3);
    let other = fx.edge(4);
    let ml = MlDsa65SigningKey::from_seed(&[3; 32]);
    let reg = WithPqKey {
        nodes: &fx.nodes,
        author: me.id.clone(),
        ml: ml.verifying_key().clone(),
    };
    let path = other.path("x");
    let reason = denied_reason(fx.publish_with(&reg, &me.dual_wire(&ml, &path, b"1", 1)));
    assert_eq!(reason, DenialReason::ForeignPrefix);
    let events = fx.denial_events();
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0]["code"], "foreign_prefix");

    // The same dual envelope shape to its own prefix lands.
    let own = me.path("agents/roster");
    let got = fx.publish_with(&reg, &me.dual_wire(&ml, &own, b"[]", 2));
    assert!(matches!(got, Ok(Admitted::Applied(_))), "{got:?}");
}

#[test]
fn traversal_path_is_denied() {
    let fx = Fixture::new();
    let me = Node::daemon(&fx.nodes, 3);
    let ml = MlDsa65SigningKey::from_seed(&[3; 32]);
    let reg = WithPqKey {
        nodes: &fx.nodes,
        author: me.id.clone(),
        ml: ml.verifying_key().clone(),
    };
    let mesh = fx.svc.mesh_id().expect("seeded mesh id");
    let sneaky = me.path(&format!("../{mesh}/acl/x"));
    let reason = denied_reason(fx.publish_with(&reg, &me.dual_wire(&ml, &sneaky, b"1", 1)));
    assert_eq!(reason, DenialReason::NonCanonicalPath);

    let edge = fx.edge(5);
    let sneaky = edge.path("../other/x");
    let reason = denied_reason(fx.publish(&edge.edge_wire(&sneaky, b"1", 1)));
    assert_eq!(reason, DenialReason::Verify(VerifyError::PathNotOwned));
    assert_eq!(fx.denial_events().len(), 2);

    // The legacy gate refuses it too.
    let err = fx
        .svc
        .publish_gated(Some(&edge.id), &sneaky, json!(1))
        .expect_err("traversal refused");
    assert!(
        matches!(err, GateDenied::NonCanonicalPath { .. }),
        "{err:?}"
    );
}

#[test]
fn replayed_envelope_is_a_noop() {
    let fx = Fixture::new();
    let node = fx.edge(1);
    let path = node.path("sensor/mic/summary");
    let wire = node.edge_wire(&path, b"7", 1);
    let Ok(Admitted::Applied(tick)) = fx.publish(&wire) else {
        panic!("first publish applies");
    };
    assert_eq!(fx.publish(&wire), Ok(Admitted::AlreadyApplied));
    let caller = format!("node:{}", node.id);
    let snap = fx.svc.read(Some(&caller), &path).expect("owner reads");
    assert_eq!(snap.tick, tick, "the replay wrote nothing");
    assert!(fx.denial_events().is_empty(), "a duplicate is not a denial");

    // A new id with a stale seq is a denial, not a no-op.
    let reason = denied_reason(fx.publish(&node.edge_wire(&path, b"8", 1)));
    assert!(
        matches!(reason, DenialReason::StaleSeq { .. }),
        "{reason:?}"
    );
}

#[test]
fn rpc_registered_node_is_not_an_edge_identity() {
    // `node.register` proves key possession only. An edge envelope from
    // such a node is refused even to its own prefix, and the dual form
    // fails closed until the registry binds an ML-DSA-65 key (97fedea2).
    let fx = Fixture::new();
    let node = Node::daemon(&fx.nodes, 7);
    let path = node.path("sensor/mic/summary");
    let reason = denied_reason(fx.publish_with(&fx.nodes, &node.edge_wire(&path, b"1", 1)));
    assert_eq!(reason, DenialReason::Verify(VerifyError::NotEdgeIdentity));
    let ml = MlDsa65SigningKey::from_seed(&[7; 32]);
    let reason = denied_reason(fx.publish_with(&fx.nodes, &node.dual_wire(&ml, &path, b"1", 2)));
    assert_eq!(reason, DenialReason::Verify(VerifyError::PqKeyMissing));
    assert_eq!(fx.read(&node, &path), None);
    assert_eq!(
        fx.nodes.author_keys(&node.id).map(|k| k.class),
        Some(IdentityClass::Daemon)
    );
}

#[test]
fn non_edge_author_without_pq_key_is_denied() {
    let fx = Fixture::new();
    let daemon = Node::daemon(&fx.nodes, 6);
    let ml = MlDsa65SigningKey::from_seed(&[6; 32]);
    let path = daemon.path("x");
    // The node registry binds no ML-DSA-65 key (card 97fedea2).
    let reason = denied_reason(fx.publish(&daemon.dual_wire(&ml, &path, b"1", 1)));
    assert_eq!(reason, DenialReason::Verify(VerifyError::PqKeyMissing));
    // And it may not fall back to the Ed25519-only form.
    let reason = denied_reason(fx.publish(&daemon.edge_wire(&path, b"1", 2)));
    assert_eq!(reason, DenialReason::Verify(VerifyError::NotEdgeIdentity));

    let events = fx.denial_events();
    assert_eq!(events.len(), 2);
    assert!(events.iter().all(|e| e["identity"] == "claimed"));
}

#[test]
#[expect(
    deprecated,
    reason = "the legacy payload stays verifiable for rc.1 peers"
)]
fn legacy_payload_is_still_accepted() {
    use envelope::ed25519_dalek::{Signer, Verifier};

    let fx = Fixture::new();
    let node = fx.edge(1);
    let path = node.path("sensor/mic/summary");
    let value = json!({"rms": 0.25});
    let value_str = serde_json::to_string(&value).expect("json");
    let payload = crate::node_registry::node_publish_payload(&path, &value_str, NOW, &node.id);
    let sig = node.sk.sign(&payload);
    // What the RPC handler does for a legacy publish.
    let registered = fx.nodes.get(&node.id).expect("registered");
    let vk = VerifyingKey::from_bytes(&registered.pubkey).expect("valid key");
    vk.verify(&payload, &sig)
        .expect("legacy signature verifies");
    fx.svc
        .publish_gated(Some(&node.id), &path, value.clone())
        .expect("legacy gate accepts own prefix");
    assert_eq!(fx.read(&node, &path), Some(value));
}

#[test]
fn append_is_refused_before_any_check() {
    let fx = Fixture::new();
    let node = fx.edge(1);
    let path = node.path("x");
    let stamp = Stamp { seq: 1, ts_ms: NOW };
    let fields =
        EnvelopeFields::new(&node.id, stamp, DeltaRef::append(&path, b"1")).expect("fields");
    let wire = EnvelopeWire::from_edge(&EdgeEnvelope::sign(fields, &node.sk));
    assert!(matches!(
        fx.publish(&wire),
        Err(SignedPublishError::UnsupportedOp(_))
    ));
    assert!(fx.denial_events().is_empty());
}

#[test]
fn unproven_denials_are_budgeted() {
    let fx = Fixture::new();
    let budgets = DenialBudgets::new(
        RefusalBudget::new(1, std::time::Duration::from_secs(3600)),
        RefusalBudget::default(),
    );
    let sink = ChainDenialSink::with_chain(&fx.chain, &budgets);
    let stranger = SigningKey::from_bytes(&[9; 32]);
    let id = crate::node_id::node_id_from_pubkey(&stranger.verifying_key().to_bytes());
    let node = Node { sk: stranger, id };
    let policy = fx.svc.write_policy().expect("policy");
    let ctx = SignedApplyContext {
        registry: &fx.nodes,
        policy: &policy,
        now_ms: NOW,
        denials: &sink,
    };
    for seq in 1..=3 {
        let wire = node.edge_wire(&node.path("x"), b"1", seq);
        let got = wire
            .open(|env| fx.svc.publish_signed(env, &ctx))
            .expect("decodes");
        assert_eq!(
            denied_reason(got),
            DenialReason::Verify(VerifyError::UnknownAuthor)
        );
    }
    assert_eq!(fx.denial_events().len(), 1, "two suppressed");
}

#[test]
fn verified_replay_denials_are_budgeted() {
    let fx = Fixture::new();
    let window = std::time::Duration::from_millis(200);
    let budgets = DenialBudgets::new(RefusalBudget::default(), RefusalBudget::new(1, window));
    let node = fx.edge(1);
    let path = node.path("x");
    let first = node.edge_wire(&path, b"1", 5);
    assert!(matches!(
        fx.publish_under(&fx, &budgets, &first),
        Ok(Admitted::Applied(_))
    ));

    // A verified envelope anyone can resend: stale seqs and skewed stamps.
    let stale = |value: &[u8]| node.edge_wire(&path, value, 4);
    for value in [b"2", b"3", b"4"] {
        let reason = denied_reason(fx.publish_under(&fx, &budgets, &stale(value)));
        assert!(
            matches!(reason, DenialReason::StaleSeq { .. }),
            "{reason:?}"
        );
    }
    let skewed = {
        let stamp = Stamp { seq: 9, ts_ms: 0 };
        let fields =
            EnvelopeFields::new(&node.id, stamp, DeltaRef::replace(&path, b"5")).expect("fields");
        EnvelopeWire::from_edge(&EdgeEnvelope::sign(fields, &node.sk))
    };
    let reason = denied_reason(fx.publish_under(&fx, &budgets, &skewed));
    assert!(
        matches!(reason, DenialReason::ClockSkew { .. }),
        "{reason:?}"
    );
    let events = fx.denial_events();
    assert_eq!(events.len(), 1, "one chained per window: {events:?}");
    assert_eq!(events[0]["code"], "stale_seq");
    assert_eq!(events[0]["identity"], "verified");
    assert_eq!(events[0]["suppressed"], 0);

    std::thread::sleep(window + std::time::Duration::from_millis(50));
    denied_reason(fx.publish_under(&fx, &budgets, &stale(b"6")));
    let events = fx.denial_events();
    assert_eq!(events.len(), 2, "{events:?}");
    assert_eq!(events[1]["suppressed"], 3, "two stale and one skewed");

    // Other verified denials are always chained.
    let foreign = fx.edge(2).path("x");
    for seq in [10, 11] {
        let reason =
            denied_reason(fx.publish_under(&fx, &budgets, &node.edge_wire(&foreign, b"1", seq)));
        assert_eq!(reason, DenialReason::Verify(VerifyError::PathNotOwned));
    }
    assert_eq!(fx.denial_events().len(), 4);
}

#[test]
fn a_repeated_verified_denial_is_chained_once_per_window() {
    let fx = Fixture::new();
    let window = std::time::Duration::from_millis(200);
    let dedup = DenialDedup::new(std::num::NonZeroUsize::new(16).expect("16 > 0"), window);
    let budgets = DenialBudgets::with_dedup(RefusalBudget::default(), RefusalBudget::default(), dedup);
    let me = fx.edge(1);
    let foreign = fx.edge(2).path("x");
    // A leaf retrying the head of its journal sends the same envelope.
    let wire = me.edge_wire(&foreign, b"1", 1);
    for _ in 0..5 {
        let reason = denied_reason(fx.publish_under(&fx, &budgets, &wire));
        assert_eq!(reason, DenialReason::Verify(VerifyError::PathNotOwned));
    }
    let events = fx.denial_events();
    assert_eq!(events.len(), 1, "one per (author, envelope id): {events:?}");
    assert!(events[0].get("repeats").is_none());

    // Another envelope is its own pair.
    denied_reason(fx.publish_under(&fx, &budgets, &me.edge_wire(&foreign, b"2", 2)));
    assert_eq!(fx.denial_events().len(), 2);

    std::thread::sleep(window + std::time::Duration::from_millis(50));
    denied_reason(fx.publish_under(&fx, &budgets, &wire));
    let events = fx.denial_events();
    assert_eq!(events.len(), 3, "{events:?}");
    assert_eq!(events[2]["repeats"], 4, "the suppressed repeats ride on the next one");
}

#[test]
fn a_budget_suppressed_denial_is_not_deduplicated() {
    let fx = Fixture::new();
    let window = std::time::Duration::from_millis(200);
    let budgets = DenialBudgets::new(RefusalBudget::default(), RefusalBudget::new(1, window));
    let node = fx.edge(1);
    let path = node.path("x");
    assert!(matches!(
        fx.publish_under(&fx, &budgets, &node.edge_wire(&path, b"1", 5)),
        Ok(Admitted::Applied(_))
    ));
    // The first stale envelope takes the replay budget; the second is
    // suppressed by it, so it was never chained.
    let first = node.edge_wire(&path, b"2", 4);
    let second = node.edge_wire(&path, b"3", 4);
    denied_reason(fx.publish_under(&fx, &budgets, &first));
    denied_reason(fx.publish_under(&fx, &budgets, &second));
    assert_eq!(fx.denial_events().len(), 1);

    // Next budget window: the suppressed one is chained when it comes back,
    // not skipped as a repeat of a chain event that never happened.
    std::thread::sleep(window + std::time::Duration::from_millis(50));
    denied_reason(fx.publish_under(&fx, &budgets, &second));
    let events = fx.denial_events();
    assert_eq!(events.len(), 2, "{events:?}");
    assert_eq!(events[1]["suppressed"], 1);
    assert!(events[1].get("repeats").is_none(), "it was never chained before");
}

#[test]
fn wire_signature_must_match_suite() {
    let fx = Fixture::new();
    let node = fx.edge(1);
    let mut wire = node.edge_wire(&node.path("x"), b"1", 1);
    let ml = MlDsa65SigningKey::from_seed(&[1; 32]);
    let WireSignature::Dual(dual) = node.dual_wire(&ml, &node.path("x"), b"1", 1).signature else {
        panic!("dual wire carries a dual signature");
    };
    wire.signature = WireSignature::Dual(dual);
    assert_eq!(wire.open(|_| ()), Err(EnvelopeWireError::SuiteMismatch));
    let json = serde_json::to_value(&wire).expect("serialize");
    assert!(json["signature"]["dual"].is_object());
}
