//! Signed substrate writes (ADR-063): [`Substrate::apply_signed`].
//!
//! A signed write is applied only after every check passes, in this order:
//!
//! 1. The envelope verifies through `weftos-substrate-envelope` against the
//!    caller's trusted [`KeyRegistry`]. The dual form is accepted only when
//!    [`DualEnvelope::verify`] accepts the bound v3 dual signature with both
//!    halves verified (post-quantum required). The edge
//!    form is Ed25519-only (classical) and is accepted only from a
//!    registered constrained edge identity (ADR-063 amendment 5).
//! 2. The path is canonical and the author may write it ([`WritePolicy`]):
//!    the mesh-owned subtrees `substrate/<mesh-id>/{acl,cluster}` only from
//!    the mesh bootstrap identity, `substrate/<author>/**` from its owner,
//!    everything else denied by default.
//! 3. `seq` is above the author's high-water mark (amendment 3). At or
//!    below it, an envelope id the author already applied and the guard
//!    still remembers is a no-op ([`ApplyOutcome::AlreadyApplied`]); any
//!    other is refused ([`DenialReason::StaleSeq`]). Ids are remembered
//!    per author within the [`ReplayConfig`] bounds.
//! 4. `ts_ms` is within [`ReplayConfig::max_clock_skew`] of the caller's
//!    `now_ms`. An edge envelope (from a constrained edge identity, whose
//!    seq step 3 found fresh) may instead lie up to
//!    [`ReplayConfig::max_edge_backlog`] in the past: its node journals
//!    writes while offline and delivers them late.
//! 5. The value bytes parse as JSON into a [`StateDelta`], which is folded
//!    in exactly as [`Substrate::apply`] does.
//!
//! A relayed envelope ([`SignedEnvelope::Relay`], ADR-063 E5) is checked
//! twice over. Step 1 verifies the relay's dual seal (post-quantum
//! required, the relay a registered daemon) and then the inner envelope as
//! itself, so the relay can neither forge nor alter the author's write.
//! Steps 2 to 5 apply to the inner author and delta. Before step 3 the
//! relay's own seq is checked against the relay's high-water mark (a seal
//! already applied is a no-op, a lower one is
//! [`DenialReason::RelayStaleSeq`]) and the seal's stamp against the
//! symmetric skew bound. The inner stamp of a relayed envelope, edge or
//! dual, also gets only the symmetric bound: the edge backlog allowance is
//! for the certified-leaf path, whose durable replay floor this node does
//! not hold for another node's leaves.
//!
//! Every refusal is returned as a [`WriteDenied`] and reported to the
//! caller's [`DenialSink`], which the kernel turns into a
//! `substrate.write.denied` ExoChain event (ADR-022).

mod denial;
mod policy;
mod replay;

pub use denial::{
    DenialReason, DenialSink, NoopDenialSink, RecordingDenialSink, WRITE_DENIED_EVENT, WriteDenied,
};
pub use policy::{InvalidWritePolicy, WritePolicy};
pub use replay::ReplayConfig;
/// The envelope crate whose types appear in this API (`SignedEnvelope`,
/// `KeyRegistry`), re-exported so callers name the same version.
pub use weftos_substrate_envelope;

use policy::check_write_policy;
use replay::{ReplayGuard, SeqStatus, SkewRule};

use std::fmt;

use parking_lot::Mutex;

use weftos_substrate_envelope::{
    DeltaOp, DeltaRef, DualEnvelope, EdgeEnvelope, EnvelopeFields, EnvelopeId, KeyRegistry,
    RelayEnvelope,
};

use crate::delta::StateDelta;
use crate::snapshot::Substrate;

/// A signed envelope in either accepted form.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum SignedEnvelope<'a> {
    /// Ed25519-only, from a registered constrained edge identity. This form
    /// has no post-quantum signature (a tracked gap, ADR-063 amendment 5).
    Edge(EdgeEnvelope<'a>),
    /// Ed25519 + ML-DSA-65; the form every daemon authors.
    Dual(DualEnvelope<'a>),
    /// Another author's envelope under a relay's dual seal (ADR-063 E5).
    /// The fields, id and write are the inner envelope's.
    Relay(Box<RelayEnvelope<'a>>),
}

impl<'a> SignedEnvelope<'a> {
    /// The signed fields of the write: for a relay, the inner envelope's.
    pub fn fields(&self) -> &EnvelopeFields<'a> {
        match self {
            Self::Edge(env) => env.fields(),
            Self::Dual(env) => env.fields(),
            Self::Relay(env) => env.inner().fields(),
        }
    }

    /// The carried id of the write (checked against the fields by
    /// verification): for a relay, the inner envelope's.
    pub fn id(&self) -> EnvelopeId {
        match self {
            Self::Edge(env) => env.id(),
            Self::Dual(env) => env.id(),
            Self::Relay(env) => env.inner().id(),
        }
    }

    /// The relay seal, when this envelope was relayed.
    pub fn relay(&self) -> Option<&RelayEnvelope<'a>> {
        match self {
            Self::Relay(env) => Some(env),
            Self::Edge(_) | Self::Dual(_) => None,
        }
    }

    fn verify(&self, registry: &dyn KeyRegistry) -> Result<(), DenialReason> {
        match self {
            Self::Edge(env) => env.verify(registry).map_err(DenialReason::Verify),
            Self::Dual(env) => env.verify(registry).map_err(DenialReason::Verify),
            Self::Relay(env) => env.verify(registry).map_err(DenialReason::Relay),
        }
    }
}

impl<'a> From<EdgeEnvelope<'a>> for SignedEnvelope<'a> {
    fn from(env: EdgeEnvelope<'a>) -> Self {
        Self::Edge(env)
    }
}

impl<'a> From<DualEnvelope<'a>> for SignedEnvelope<'a> {
    fn from(env: DualEnvelope<'a>) -> Self {
        Self::Dual(env)
    }
}

impl<'a> From<RelayEnvelope<'a>> for SignedEnvelope<'a> {
    fn from(env: RelayEnvelope<'a>) -> Self {
        Self::Relay(Box::new(env))
    }
}

/// Everything [`Substrate::apply_signed`] needs from the caller.
#[derive(Clone, Copy)]
pub struct SignedApplyContext<'a> {
    /// Trusted author keys. Keys in a message are never trusted.
    pub registry: &'a dyn KeyRegistry,
    /// Mesh-owned subtree rule.
    pub policy: &'a WritePolicy,
    /// The caller's wall clock, milliseconds since the Unix epoch.
    pub now_ms: u64,
    /// Receives every denial.
    pub denials: &'a dyn DenialSink,
}

impl fmt::Debug for SignedApplyContext<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SignedApplyContext")
            .field("policy", self.policy)
            .field("now_ms", &self.now_ms)
            .finish_non_exhaustive()
    }
}

/// What a successful [`Substrate::apply_signed`] did.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ApplyOutcome {
    /// The delta was folded into the state tree.
    Applied,
    /// An envelope with this id was already applied; nothing changed.
    AlreadyApplied,
}

impl Substrate {
    /// Verify a signed envelope, enforce the write policy and replay
    /// guard, and fold its delta into the state tree.
    ///
    /// See the [module docs](crate::signed) for the order of checks and
    /// [`SignedWriteGate::admit`] for the locking. Unsigned
    /// [`Substrate::apply`] is unchanged and unguarded.
    ///
    /// # Errors
    ///
    /// [`WriteDenied`] for any refusal; `ctx.denials` receives the same
    /// value first. Nothing is applied or recorded on a denial.
    pub fn apply_signed(
        &self,
        envelope: &SignedEnvelope<'_>,
        ctx: &SignedApplyContext<'_>,
    ) -> Result<ApplyOutcome, WriteDenied> {
        let admitted = self
            .signed
            .admit(envelope, ctx, |delta| self.apply(delta))?;
        Ok(match admitted {
            Admitted::Applied(()) => ApplyOutcome::Applied,
            Admitted::AlreadyApplied => ApplyOutcome::AlreadyApplied,
        })
    }

    /// Replace the replay guard's bounds. Shrinking the capacity forgets
    /// the oldest ids; high-water marks are kept.
    pub fn set_replay_config(&self, config: ReplayConfig) {
        self.signed.set_replay_config(config);
    }

    /// Forget `author`'s seq high-water mark and remembered envelope ids;
    /// see [`SignedWriteGate::reset_author`].
    pub fn reset_signed_author(&self, author: &str) -> Option<u64> {
        self.signed.reset_author(author)
    }

    /// Builder form of [`Substrate::set_replay_config`].
    #[must_use]
    pub fn with_replay_config(self, config: ReplayConfig) -> Self {
        self.set_replay_config(config);
        self
    }
}

/// What a successful [`SignedWriteGate::admit`] did.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Admitted<T> {
    /// The delta was handed to the store's write; carries its result.
    Applied(T),
    /// An envelope with this id was already applied; nothing was written.
    AlreadyApplied,
}

/// The checks of a signed write, apart from the store it lands in.
///
/// Holds the replay state (applied ids, per-author seq high-water marks).
/// [`Substrate::apply_signed`] uses one. A store with its own state tree,
/// such as the kernel's substrate service, holds one and passes its write
/// to [`SignedWriteGate::admit`].
#[derive(Debug)]
pub struct SignedWriteGate {
    replay: Mutex<ReplayGuard>,
}

impl Default for SignedWriteGate {
    fn default() -> Self {
        Self::new(ReplayConfig::new())
    }
}

impl SignedWriteGate {
    /// A gate with no history, bounded by `config`.
    pub fn new(config: ReplayConfig) -> Self {
        Self {
            replay: Mutex::new(ReplayGuard::new(config)),
        }
    }

    /// Replace the replay bounds. Shrinking the capacity forgets the
    /// oldest ids; high-water marks are kept.
    pub fn set_replay_config(&self, config: ReplayConfig) {
        self.replay.lock().set_config(config);
    }

    /// Forget `author`'s seq high-water mark and remembered envelope ids,
    /// so its next envelope may carry any seq, starting again at 1.
    /// Returns the forgotten high-water mark, or `None` when the author had
    /// no history.
    ///
    /// For an author whose counter restarted, such as a reflashed edge node
    /// whose leaf replay floor was reset on re-enrollment. Only call it
    /// where something else still refuses the author's old envelopes: for
    /// a leaf, its re-issued certificate makes every frame carrying one
    /// fail before it reaches this gate. Other authors are untouched.
    pub fn reset_author(&self, author: &str) -> Option<u64> {
        self.replay.lock().forget_author(author)
    }

    /// Run every check on `envelope` and, when all pass, hand its delta to
    /// `apply` exactly once.
    ///
    /// Verification, the path policy and value parsing are pure and run
    /// before the replay lock is taken. The seq and duplicate check, the
    /// clock check, `apply` and the high-water update then run under that one
    /// lock, so concurrent calls cannot both pass the seq check. `apply`
    /// therefore must not call back into this gate, and should only write
    /// the value. `ctx.denials` is called after the lock is released.
    ///
    /// # Errors
    ///
    /// [`WriteDenied`] for any refusal; `ctx.denials` receives the same
    /// value first. `apply` is not called and nothing is recorded on a
    /// denial.
    pub fn admit<T>(
        &self,
        envelope: &SignedEnvelope<'_>,
        ctx: &SignedApplyContext<'_>,
        apply: impl FnOnce(StateDelta) -> T,
    ) -> Result<Admitted<T>, WriteDenied> {
        let result = self.try_admit(envelope, ctx, apply);
        if let Err(denial) = &result {
            ctx.denials.denied(denial);
        }
        result
    }

    fn try_admit<T>(
        &self,
        envelope: &SignedEnvelope<'_>,
        ctx: &SignedApplyContext<'_>,
        apply: impl FnOnce(StateDelta) -> T,
    ) -> Result<Admitted<T>, WriteDenied> {
        let fields = envelope.fields();
        let id = envelope.id();
        let deny = |reason| WriteDenied::for_envelope(reason, envelope);
        let author = fields.author();
        let stamp = fields.stamp();

        envelope.verify(ctx.registry).map_err(deny)?;
        check_write_policy(author, fields.delta().path(), ctx.policy).map_err(deny)?;
        // Parse outside the lock: values can be large (PCM windows).
        let delta = to_state_delta(fields.delta());

        let mut replay = self.replay.lock();
        let seal = envelope.relay();
        if let Some(seal) = seal {
            let relay_stamp = seal.stamp();
            match replay.check_seq(seal.relay(), relay_stamp.seq, &seal.id()) {
                Ok(SeqStatus::AlreadyApplied) => return Ok(Admitted::AlreadyApplied),
                Ok(SeqStatus::Fresh) => {}
                Err(DenialReason::StaleSeq { seq, high_water }) => {
                    return Err(deny(DenialReason::RelayStaleSeq { seq, high_water }));
                }
                Err(other) => return Err(deny(other)),
            }
            replay
                .check_clock(relay_stamp.ts_ms, ctx.now_ms, SkewRule::Symmetric)
                .map_err(|reason| match reason {
                    DenialReason::ClockSkew { ts_ms, now_ms } => {
                        deny(DenialReason::RelayClockSkew { ts_ms, now_ms })
                    }
                    other => deny(other),
                })?;
        }
        // A redelivery is a no-op even when its stamp has since left the
        // skew bound, so the seq check (which finds it) comes first.
        if replay.check_seq(author, stamp.seq, &id).map_err(deny)? == SeqStatus::AlreadyApplied {
            // A fresh seal around an envelope already applied (another
            // relay got here first): the seal is remembered, nothing is
            // written.
            if let Some(seal) = seal {
                replay.record(seal.id(), seal.relay(), seal.stamp().seq);
            }
            return Ok(Admitted::AlreadyApplied);
        }
        // Verification passed, so a direct edge envelope is from a
        // constrained edge identity, and its seq is fresh here.
        let rule = match envelope {
            SignedEnvelope::Edge(_) => SkewRule::EdgeBacklog,
            SignedEnvelope::Dual(_) | SignedEnvelope::Relay(_) => SkewRule::Symmetric,
        };
        replay
            .check_clock(stamp.ts_ms, ctx.now_ms, rule)
            .map_err(deny)?;
        let written = apply(delta.map_err(deny)?);
        replay.record(id, author, stamp.seq);
        if let Some(seal) = seal {
            replay.record(seal.id(), seal.relay(), seal.stamp().seq);
        }
        Ok(Admitted::Applied(written))
    }
}

fn to_state_delta(delta: DeltaRef<'_>) -> Result<StateDelta, DenialReason> {
    let path = delta.path().to_owned();
    let value =
        || serde_json::from_slice(delta.value_bytes()).map_err(|_| DenialReason::MalformedValue);
    Ok(match delta.op() {
        DeltaOp::Append => StateDelta::Append {
            path,
            value: value()?,
        },
        DeltaOp::Replace => StateDelta::Replace {
            path,
            value: value()?,
        },
        DeltaOp::Remove => StateDelta::Remove { path },
        _ => return Err(DenialReason::UnsupportedOp),
    })
}
