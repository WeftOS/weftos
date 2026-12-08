//! Signed substrate writes between admitted daemons (ADR-063 E5).
//!
//! A daemon sends a write to a peer on the [`SUBSTRATE_SYNC_TOPIC`] control
//! topic in one of two forms:
//!
//! - `{"t": "env", "envelope": EnvelopeWire}`: its own dual envelope
//!   (Ed25519 + ML-DSA-65, bound v3 suite), authored by the sending node.
//! - `{"t": "relay", "relay": RelayWire}`: another author's envelope (an
//!   edge envelope from a leaf enrolled at the sender, or another daemon's
//!   dual envelope) under the sender's dual relay seal.
//!
//! The receiver accepts a frame only on a connection whose node id
//! admission verified as a full node, and only when the sender is the
//! envelope's author (`env`) or the seal's relay (`relay`). An Ed25519-only
//! envelope sent directly is refused (`pq_required`): every cross-node
//! envelope carries an ML-DSA-65 signature, the seal's for a relayed edge
//! write. There is no unsigned form. The write then goes through
//! [`SubstrateService::publish_signed`](crate::substrate_service::SubstrateService::publish_signed)
//! on the runtime's substrate store, with the node registry as the key
//! registry (the peer's pinned ML-DSA-65 key, ADR-133), the store's write
//! policy, this node's clock and the runtime's peer
//! [`DenialBudgets`](crate::substrate_signed::DenialBudgets), so every gate
//! denial is chained as `substrate.write.denied` within its budget.
//!
//! The receiver answers a verified peer with `{"t": "result", "id",
//! "outcome"}` or `{"t": "refused", "id"?, "code", "verify_code"?}`, using
//! the stable codes of [`SyncRefusal::code`]. It never answers an answer,
//! and never answers an unverified peer.
//!
//! Which writes are replicated to which peers (ADR-064 anti-entropy) is not
//! decided here: [`send_envelope`] and [`send_relay`] are the primitives.

use std::sync::{Arc, Weak};

use serde::Deserialize as _;
use serde_json::{Value, json};
use tracing::debug;

use clawft_substrate::DenialReason;
use clawft_substrate::signed::weftos_substrate_envelope::{
    DualEnvelope, EnvelopeId, RelayEnvelope,
};

use crate::error::{KernelError, KernelResult};
use crate::ipc::{KernelMessage, MessagePayload, MessageTarget};
use crate::mesh_admit::PeerClass;
use crate::mesh_delivery::PeerCtx;
use crate::mesh_runtime::{MeshRuntime, PeerControlSink, SUBSTRATE_SYNC_TOPIC};
use crate::substrate_service::SignedPublishError;
use crate::substrate_signed::{
    Admitted, EnvelopeWire, RelayWire, SignedApplyContext, SignedEnvelope,
};

/// Why an inbound substrate sync frame wrote nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum SyncRefusal {
    /// The connection is not an admitted full node (unverified, or a leaf).
    PeerNotAdmitted,
    /// The frame does not decode.
    Malformed,
    /// An Ed25519-only (classical) envelope was sent directly across a node
    /// boundary.
    PqRequired,
    /// A direct envelope's author is not the sending node.
    AuthorNotPeer,
    /// A relay seal's relay is not the sending node.
    RelayNotPeer,
    /// This node has no substrate store installed.
    NoStore,
    /// This node has no node registry installed.
    NoRegistry,
    /// This node's write policy (mesh id or bootstrap) is not set.
    NoWritePolicy,
    /// The store takes `replace` deltas only.
    UnsupportedOp,
    /// The signed-write gate refused it (and chained the denial).
    Denied(DenialReason),
}

impl SyncRefusal {
    /// A stable, machine-readable name for the refusal. A gate denial uses
    /// its [`DenialReason::code`].
    #[must_use]
    pub fn code(self) -> &'static str {
        match self {
            Self::PeerNotAdmitted => "peer_not_admitted",
            Self::Malformed => "malformed",
            Self::PqRequired => "pq_required",
            Self::AuthorNotPeer => "author_not_peer",
            Self::RelayNotPeer => "relay_not_peer",
            Self::NoStore => "no_store",
            Self::NoRegistry => "no_registry",
            Self::NoWritePolicy => "no_write_policy",
            Self::UnsupportedOp => "unsupported_op",
            Self::Denied(reason) => reason.code(),
        }
    }

    /// The stable code of the underlying verification error, if any.
    #[must_use]
    pub fn verify_code(self) -> Option<&'static str> {
        match self {
            Self::Denied(reason) => reason.verify_code(),
            _ => None,
        }
    }
}

/// What one inbound `env` or `relay` frame did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SyncOutcome {
    /// The write landed. Carries the written envelope's id (the inner one
    /// for a relay).
    Applied(EnvelopeId),
    /// An envelope with this id was already applied; nothing was written.
    AlreadyApplied(EnvelopeId),
    /// Nothing was written. The id is the written envelope's, when the
    /// frame decoded far enough to name one.
    Refused(Option<EnvelopeId>, SyncRefusal),
}

impl SyncOutcome {
    /// The answer sent back to the peer.
    #[must_use]
    pub fn reply(&self) -> Value {
        match self {
            Self::Applied(id) => json!({"t": "result", "id": id.to_string(), "outcome": "applied"}),
            Self::AlreadyApplied(id) => {
                json!({"t": "result", "id": id.to_string(), "outcome": "already_applied"})
            }
            Self::Refused(id, refusal) => {
                let mut reply = json!({"t": "refused", "code": refusal.code()});
                if let Some(id) = id {
                    reply["id"] = id.to_string().into();
                }
                if let Some(code) = refusal.verify_code() {
                    reply["verify_code"] = code.into();
                }
                reply
            }
        }
    }
}

/// The [`SUBSTRATE_SYNC_TOPIC`] sink of one [`MeshRuntime`].
pub struct SubstrateSync {
    rt: Weak<MeshRuntime>,
}

impl SubstrateSync {
    /// Build the sink without installing it (tests call [`receive`](Self::receive)).
    pub fn new(rt: &Arc<MeshRuntime>) -> Arc<Self> {
        Arc::new(Self {
            rt: Arc::downgrade(rt),
        })
    }

    /// Build the sink and install it as the [`SUBSTRATE_SYNC_TOPIC`] sink
    /// (first install wins).
    pub fn install(rt: &Arc<MeshRuntime>) -> Arc<Self> {
        let sink = Self::new(rt);
        rt.set_control_sink(SUBSTRATE_SYNC_TOPIC, sink.clone());
        sink
    }

    /// Handle one frame from `ctx` at `now_ms`. `None` for a frame that is
    /// not a write (an answer, or an unknown kind): nothing is done or
    /// answered.
    pub fn receive(&self, ctx: &PeerCtx, payload: &Value, now_ms: u64) -> Option<SyncOutcome> {
        let kind = payload.get("t").and_then(Value::as_str)?;
        if kind != "env" && kind != "relay" {
            return None;
        }
        let refused = |r| Some(SyncOutcome::Refused(None, r));
        if !ctx.node_verified || ctx.class != PeerClass::Node {
            return refused(SyncRefusal::PeerNotAdmitted);
        }
        let Some(rt) = self.rt.upgrade() else {
            return refused(SyncRefusal::NoStore);
        };
        let outcome = if kind == "env" {
            let Ok(wire) = payload
                .get("envelope")
                .map_or(Err(SyncRefusal::Malformed), |v| {
                    EnvelopeWire::deserialize(v).map_err(|_| SyncRefusal::Malformed)
                })
            else {
                return refused(SyncRefusal::Malformed);
            };
            wire.open(|env| direct(&rt, ctx, env, now_ms))
                .unwrap_or(SyncOutcome::Refused(None, SyncRefusal::Malformed))
        } else {
            let Ok(wire) = payload
                .get("relay")
                .map_or(Err(SyncRefusal::Malformed), |v| {
                    RelayWire::deserialize(v).map_err(|_| SyncRefusal::Malformed)
                })
            else {
                return refused(SyncRefusal::Malformed);
            };
            wire.open(|env| relayed(&rt, ctx, env, now_ms))
                .unwrap_or(SyncOutcome::Refused(None, SyncRefusal::Malformed))
        };
        Some(outcome)
    }
}

impl PeerControlSink for SubstrateSync {
    fn on_peer_control(&self, ctx: &PeerCtx, _conn: u64, payload: &Value) -> Vec<Value> {
        let Some(outcome) = self.receive(ctx, payload, crate::node_pq::unix_now_ms()) else {
            return Vec::new();
        };
        if let SyncOutcome::Refused(id, refusal) = outcome {
            // Gate denials are already logged and chained, within budget,
            // by the denial sink; this line is debug so a peer cannot
            // flood the log.
            debug!(peer = %ctx.peer_id, id = ?id.map(|i| i.to_string()),
                code = refusal.code(), "substrate sync frame refused");
        }
        if !ctx.node_verified {
            return Vec::new();
        }
        vec![outcome.reply()]
    }
}

/// A direct envelope: dual only, authored by the sending node.
fn direct(rt: &MeshRuntime, ctx: &PeerCtx, env: &SignedEnvelope<'_>, now_ms: u64) -> SyncOutcome {
    let id = env.id();
    let refused = |r| SyncOutcome::Refused(Some(id), r);
    match env {
        SignedEnvelope::Dual(_) => {}
        SignedEnvelope::Edge(_) => return refused(SyncRefusal::PqRequired),
        _ => return refused(SyncRefusal::Malformed),
    }
    if env.fields().author() != ctx.peer_id {
        return refused(SyncRefusal::AuthorNotPeer);
    }
    apply(rt, env, now_ms)
}

/// A relay seal: relayed by the sending node.
fn relayed(rt: &MeshRuntime, ctx: &PeerCtx, env: &SignedEnvelope<'_>, now_ms: u64) -> SyncOutcome {
    let Some(seal) = env.relay() else {
        return SyncOutcome::Refused(Some(env.id()), SyncRefusal::Malformed);
    };
    if seal.relay() != ctx.peer_id {
        return SyncOutcome::Refused(Some(env.id()), SyncRefusal::RelayNotPeer);
    }
    apply(rt, env, now_ms)
}

/// Run the signed-write gate on the runtime's store.
fn apply(rt: &MeshRuntime, env: &SignedEnvelope<'_>, now_ms: u64) -> SyncOutcome {
    let id = env.id();
    let refused = |r| SyncOutcome::Refused(Some(id), r);
    let Some(store) = rt.leaf_substrate() else {
        return refused(SyncRefusal::NoStore);
    };
    let Some(registry) = rt.node_registry() else {
        return refused(SyncRefusal::NoRegistry);
    };
    let Ok(policy) = store.write_policy() else {
        return refused(SyncRefusal::NoWritePolicy);
    };
    let sink = rt.peer_denial_sink();
    let ctx = SignedApplyContext {
        registry,
        policy: &policy,
        now_ms,
        denials: &sink,
    };
    match store.publish_signed(env, &ctx) {
        Ok(Admitted::Applied(_)) => SyncOutcome::Applied(id),
        Ok(Admitted::AlreadyApplied) => SyncOutcome::AlreadyApplied(id),
        Err(SignedPublishError::UnsupportedOp(_)) => refused(SyncRefusal::UnsupportedOp),
        Err(SignedPublishError::Denied(denial)) => refused(SyncRefusal::Denied(denial.reason())),
    }
}

/// Send this node's own dual envelope to `peer`.
///
/// # Errors
///
/// [`KernelError::Mesh`] when `peer` is not routed through a verified
/// full-node connection (a write never goes to an unadmitted peer), or the
/// send fails.
pub async fn send_envelope(
    rt: &MeshRuntime,
    peer: &str,
    envelope: &DualEnvelope<'_>,
) -> KernelResult<()> {
    let payload = json!({"t": "env", "envelope": EnvelopeWire::from_dual(envelope)});
    send(rt, peer, payload).await
}

/// Send a relay seal (made with
/// [`NodeEnvelopeSigner::seal_relay`](crate::node_pq::NodeEnvelopeSigner::seal_relay))
/// to `peer`.
///
/// # Errors
///
/// As [`send_envelope`], and [`KernelError::Mesh`] for an inner envelope
/// form the wire does not carry.
pub async fn send_relay(
    rt: &MeshRuntime,
    peer: &str,
    seal: &RelayEnvelope<'_>,
) -> KernelResult<()> {
    let wire = RelayWire::from_relay(seal).map_err(|e| KernelError::Mesh(e.to_string()))?;
    send(rt, peer, json!({"t": "relay", "relay": wire})).await
}

async fn send(rt: &MeshRuntime, peer: &str, payload: Value) -> KernelResult<()> {
    if !rt.peer_licensed(peer) {
        return Err(KernelError::Mesh(format!(
            "substrate sync: {peer} is not an admitted full-node peer"
        )));
    }
    let message = KernelMessage::new(
        0,
        MessageTarget::Topic(SUBSTRATE_SYNC_TOPIC.to_string()),
        MessagePayload::Json(payload),
    );
    rt.route_to_remote(peer, message).await
}

#[cfg(all(test, feature = "exochain"))]
#[path = "mesh_substrate_sync_tests.rs"]
mod tests;
