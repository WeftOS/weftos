//! Signed substrate writes (ADR-063): [`Substrate::apply_signed`].
//!
//! A signed write is applied only after every check passes, in this order:
//!
//! 1. The envelope verifies through `weftos-substrate-envelope` against the
//!    caller's trusted [`KeyRegistry`]. The dual form is accepted only when
//!    [`DualEnvelope::verify`] says the ML-DSA-65 half verified. The edge
//!    form is Ed25519-only (classical) and is accepted only from a
//!    registered constrained edge identity (ADR-063 amendment 5).
//! 2. The path is canonical and the author may write it ([`WritePolicy`]):
//!    the mesh-owned subtrees `substrate/<mesh-id>/{acl,cluster}` only from
//!    the mesh bootstrap identity, `substrate/<author>/**` from its owner,
//!    everything else denied by default.
//! 3. An envelope id already applied is a no-op ([`ApplyOutcome::AlreadyApplied`]).
//! 4. `ts_ms` is within [`ReplayConfig::max_clock_skew`] of the caller's
//!    `now_ms`, and `seq` is above the author's high-water mark
//!    (amendment 3).
//! 5. The value bytes parse as JSON into a [`StateDelta`], which is folded
//!    in exactly as [`Substrate::apply`] does.
//!
//! Every refusal is returned as a [`WriteDenied`] and reported to the
//! caller's [`DenialSink`], which the kernel turns into a
//! `substrate.write.denied` ExoChain event (ADR-022).

mod denial;
mod policy;
mod replay;

pub use denial::{DenialReason, DenialSink, NoopDenialSink, RecordingDenialSink, WriteDenied};
pub use policy::{InvalidWritePolicy, WritePolicy};
pub use replay::ReplayConfig;
pub(crate) use replay::ReplayGuard;

use policy::check_write_policy;

use std::fmt;

use weftos_substrate_envelope::{
    DeltaOp, DeltaRef, DualEnvelope, EdgeEnvelope, EnvelopeFields, EnvelopeId, KeyRegistry,
    VerifyError,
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
}

impl<'a> SignedEnvelope<'a> {
    /// The signed fields.
    pub fn fields(&self) -> &EnvelopeFields<'a> {
        match self {
            Self::Edge(env) => env.fields(),
            Self::Dual(env) => env.fields(),
        }
    }

    /// The carried id (checked against the fields by verification).
    pub fn id(&self) -> EnvelopeId {
        match self {
            Self::Edge(env) => env.id(),
            Self::Dual(env) => env.id(),
        }
    }

    fn verify(&self, registry: &dyn KeyRegistry) -> Result<(), VerifyError> {
        match self {
            Self::Edge(env) => env.verify(registry),
            Self::Dual(env) => env.verify(registry),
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
    /// See the [module docs](crate::signed) for the order of checks.
    /// Verification, the path policy and value parsing are pure and run
    /// before the replay lock is taken; the duplicate check, clock and seq
    /// checks, apply and high-water update then run under that one lock, so concurrent calls cannot both pass
    /// the seq check. Unsigned [`Substrate::apply`] is unchanged and
    /// unguarded.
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
        let result = self.try_apply_signed(envelope, ctx);
        if let Err(denial) = &result {
            ctx.denials.denied(denial);
        }
        result
    }

    /// Replace the replay guard's bounds. Shrinking the capacity forgets
    /// the oldest ids; high-water marks are kept.
    pub fn set_replay_config(&self, config: ReplayConfig) {
        self.replay.lock().set_config(config);
    }

    /// Builder form of [`Substrate::set_replay_config`].
    #[must_use]
    pub fn with_replay_config(self, config: ReplayConfig) -> Self {
        self.set_replay_config(config);
        self
    }

    fn try_apply_signed(
        &self,
        envelope: &SignedEnvelope<'_>,
        ctx: &SignedApplyContext<'_>,
    ) -> Result<ApplyOutcome, WriteDenied> {
        let fields = envelope.fields();
        let id = envelope.id();
        let deny = |reason| WriteDenied::new(reason, id, fields);
        let author = fields.author();
        let stamp = fields.stamp();

        envelope
            .verify(ctx.registry)
            .map_err(|err| deny(DenialReason::Verify(err)))?;
        check_write_policy(author, fields.delta().path(), ctx.policy).map_err(deny)?;
        // Parse outside the lock: values can be large (PCM windows).
        let delta = to_state_delta(fields.delta());

        let mut replay = self.replay.lock();
        if replay.is_applied(&id) {
            return Ok(ApplyOutcome::AlreadyApplied);
        }
        replay.check_clock(stamp.ts_ms, ctx.now_ms).map_err(deny)?;
        replay.check_seq(author, stamp.seq).map_err(deny)?;
        self.apply(delta.map_err(deny)?);
        replay.record(id, author, stamp.seq);
        Ok(ApplyOutcome::Applied)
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
    })
}
