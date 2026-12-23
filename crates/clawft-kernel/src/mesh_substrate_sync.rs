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
//! A relayed **edge** write is also refused unless its author is enrolled
//! (ADR-063 amendment 7). Nothing enrols an edge id yet, so relayed edge
//! writes are off (`relay_inner_failed`, `edge_not_enrolled`); relayed and
//! direct daemon writes are unaffected.
//!
//! Before any decoding or signature work, each admitted peer is held to a
//! frame budget, an in-flight queue and a refusal budget ([`SyncLimits`]):
//! over-limit frames are refused (`rate_limited`, `in_flight_limit`), and a
//! peer that used up its refusal budget is cut off (`peer_throttled`) for
//! the rest of the window. Admitted frames are verified by one worker per
//! peer on the blocking pool, in arrival order, so ML-DSA-65 work never
//! runs on the async runtime. A refusal made before the gate is chained as
//! `substrate.write.denied` once per (peer, code) per window
//! ([`ChainDenialSink::sync_refused`](crate::substrate_signed::ChainDenialSink::sync_refused)).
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
use tokio::sync::mpsc;
use tracing::warn;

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
    Admitted, EnvelopeWire, RelayWire, SignedApplyContext, SignedEnvelope, SyncRefused,
};

mod guard;
mod outcome;
pub use guard::SyncLimits;
use guard::{Guards, Job, PeerGuard, QueueFull};
pub use outcome::{SyncOutcome, SyncRefusal};

/// The written envelope's id, author and path, for the chained refusal.
struct Subject {
    id: EnvelopeId,
    author: String,
    path: String,
}

impl Subject {
    fn of(env: &SignedEnvelope<'_>) -> Self {
        let fields = env.fields();
        Self {
            id: env.id(),
            author: fields.author().to_owned(),
            path: fields.delta().path().to_owned(),
        }
    }
}

/// What the cheap checks decided for a frame.
enum Screen {
    /// Not a write (an answer, or an unknown kind).
    Ignore,
    /// Refused before decoding.
    Refused(SyncRefusal),
    /// Within the peer's limits: decode and verify it.
    Admit(Arc<PeerGuard>),
}

/// The [`SUBSTRATE_SYNC_TOPIC`] sink of one [`MeshRuntime`].
pub struct SubstrateSync {
    rt: Weak<MeshRuntime>,
    me: Weak<SubstrateSync>,
    guards: Guards,
}

impl SubstrateSync {
    /// Build the sink with the default [`SyncLimits`] without installing
    /// it (tests call [`receive`](Self::receive)).
    pub fn new(rt: &Arc<MeshRuntime>) -> Arc<Self> {
        Self::with_limits(rt, SyncLimits::default())
    }

    /// Build the sink with `limits` without installing it.
    pub fn with_limits(rt: &Arc<MeshRuntime>, limits: SyncLimits) -> Arc<Self> {
        Arc::new_cyclic(|me| Self {
            rt: Arc::downgrade(rt),
            me: me.clone(),
            guards: Guards::new(limits),
        })
    }

    /// Build the sink and install it as the [`SUBSTRATE_SYNC_TOPIC`] sink
    /// (first install wins).
    pub fn install(rt: &Arc<MeshRuntime>) -> Arc<Self> {
        let sink = Self::new(rt);
        rt.set_control_sink(SUBSTRATE_SYNC_TOPIC, sink.clone());
        sink
    }

    /// Handle one frame from `ctx` at `now_ms`, verifying on the calling
    /// thread. `None` for a frame that is not a write (an answer, or an
    /// unknown kind): nothing is done or answered.
    ///
    /// The per-peer limits apply as on the mesh path; only the queue and
    /// its worker are skipped.
    pub fn receive(&self, ctx: &PeerCtx, payload: &Value, now_ms: u64) -> Option<SyncOutcome> {
        match self.screen(ctx, payload) {
            Screen::Ignore => None,
            Screen::Refused(refusal) => {
                Some(self.settle(ctx, SyncOutcome::Refused(None, refusal), None))
            }
            Screen::Admit(_) => Some(self.verify(ctx, payload, now_ms)),
        }
    }

    /// The checks that cost nothing: frame kind, admission, the peer's
    /// cut-off and frame budget. No decoding, no signature work.
    fn screen(&self, ctx: &PeerCtx, payload: &Value) -> Screen {
        match payload.get("t").and_then(Value::as_str) {
            Some("env" | "relay") => {}
            _ => return Screen::Ignore,
        }
        if !ctx.node_verified || ctx.class != PeerClass::Node {
            return Screen::Refused(SyncRefusal::PeerNotAdmitted);
        }
        let guard = self.guards.peer(&ctx.peer_id);
        if guard.refusals.exhausted() {
            return Screen::Refused(SyncRefusal::PeerThrottled);
        }
        if guard.frames.take().is_none() {
            return Screen::Refused(SyncRefusal::RateLimited);
        }
        Screen::Admit(guard)
    }

    /// Decode, verify and apply an admitted frame, then settle it.
    fn verify(&self, ctx: &PeerCtx, payload: &Value, now_ms: u64) -> SyncOutcome {
        let (outcome, subject) = self.process(ctx, payload, now_ms);
        self.settle(ctx, outcome, subject.as_ref())
    }

    fn process(
        &self,
        ctx: &PeerCtx,
        payload: &Value,
        now_ms: u64,
    ) -> (SyncOutcome, Option<Subject>) {
        let malformed = (SyncOutcome::Refused(None, SyncRefusal::Malformed), None);
        let Some(rt) = self.rt.upgrade() else {
            return (SyncOutcome::Refused(None, SyncRefusal::NoStore), None);
        };
        let opened = if payload.get("t").and_then(Value::as_str) == Some("env") {
            let Some(Ok(wire)) = payload.get("envelope").map(EnvelopeWire::deserialize) else {
                return malformed;
            };
            wire.open(|env| (direct(&rt, ctx, env, now_ms), Subject::of(env)))
                .ok()
        } else {
            let Some(Ok(wire)) = payload.get("relay").map(RelayWire::deserialize) else {
                return malformed;
            };
            wire.open(|env| (relayed(&rt, ctx, env, now_ms), Subject::of(env)))
                .ok()
        };
        match opened {
            Some((outcome, subject)) => (outcome, Some(subject)),
            None => malformed,
        }
    }

    /// Chain a refusal made before the gate (once per (peer, code) per
    /// window) and charge any refusal the peer caused to its refusal
    /// budget.
    fn settle(
        &self,
        ctx: &PeerCtx,
        outcome: SyncOutcome,
        subject: Option<&Subject>,
    ) -> SyncOutcome {
        let SyncOutcome::Refused(_, refusal) = outcome else {
            return outcome;
        };
        if refusal.charged() && ctx.node_verified && ctx.class == PeerClass::Node {
            // Over budget is the point: the peer is cut off by `screen`.
            let _ = self.guards.peer(&ctx.peer_id).refusals.take();
        }
        if refusal.before_gate()
            && let Some(rt) = self.rt.upgrade()
        {
            rt.peer_denial_sink().sync_refused(&SyncRefused {
                peer: &ctx.peer_id,
                peer_verified: ctx.node_verified,
                code: refusal.code(),
                envelope: subject.map(|s| (s.id, s.author.as_str(), s.path.as_str())),
            });
        }
        outcome
    }
}

impl PeerControlSink for SubstrateSync {
    /// Screen the frame here; queue an admitted one for the peer's worker,
    /// which verifies it on the blocking pool and sends the answer. Frames
    /// from one peer are verified and applied in arrival order.
    ///
    /// Without a Tokio runtime (never on the mesh path) the frame is
    /// verified here.
    fn on_peer_control(&self, ctx: &PeerCtx, _conn: u64, payload: &Value) -> Vec<Value> {
        let now_ms = crate::node_pq::unix_now_ms();
        let answer = |outcome: SyncOutcome| {
            if ctx.node_verified {
                vec![outcome.reply()]
            } else {
                Vec::new()
            }
        };
        let guard = match self.screen(ctx, payload) {
            Screen::Ignore => return Vec::new(),
            Screen::Refused(refusal) => {
                return answer(self.settle(ctx, SyncOutcome::Refused(None, refusal), None));
            }
            Screen::Admit(guard) => guard,
        };
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return answer(self.verify(ctx, payload, now_ms));
        };
        let job = Job {
            ctx: ctx.clone(),
            payload: payload.clone(),
            now_ms,
        };
        let me = self.me.clone();
        match guard.enqueue(job, self.guards.limits.in_flight, |rx| {
            handle.spawn(drain(me, rx));
        }) {
            Ok(()) => Vec::new(),
            Err(QueueFull) => answer(self.settle(
                ctx,
                SyncOutcome::Refused(None, SyncRefusal::InFlightLimit),
                None,
            )),
        }
    }
}

/// One peer's worker: verify each queued frame on the blocking pool, in
/// order, and send its answer. Ends when the sink is dropped.
async fn drain(sync: Weak<SubstrateSync>, mut rx: mpsc::Receiver<Job>) {
    while let Some(job) = rx.recv().await {
        let Some(this) = sync.upgrade() else {
            return;
        };
        let peer = job.ctx.peer_id.clone();
        let verified = job.ctx.node_verified;
        let worker = Arc::clone(&this);
        let outcome = match tokio::task::spawn_blocking(move || {
            worker.verify(&job.ctx, &job.payload, job.now_ms)
        })
        .await
        {
            Ok(outcome) => outcome,
            Err(e) => {
                warn!(peer = %peer, error = %e, "substrate sync verification task failed");
                continue;
            }
        };
        let Some(rt) = this.rt.upgrade() else {
            return;
        };
        drop(this);
        if !verified {
            continue;
        }
        let message = KernelMessage::new(
            0,
            MessageTarget::Topic(SUBSTRATE_SYNC_TOPIC.to_string()),
            MessagePayload::Json(outcome.reply()),
        );
        if let Err(e) = rt.route_to_remote(&peer, message).await {
            warn!(peer = %peer, error = %e, "substrate sync answer failed");
        }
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

#[cfg(all(test, feature = "exochain"))]
#[path = "mesh_substrate_sync_limits_tests.rs"]
mod limits_tests;
