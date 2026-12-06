//! ADR-063 signed writes into the kernel's substrate store.
//!
//! [`SubstrateService::publish_signed`] runs the same checks as
//! `clawft_substrate::Substrate::apply_signed` (one
//! [`clawft_substrate::SignedWriteGate`]), then writes into this service's
//! own path map and fans out to subscribers exactly like
//! [`SubstrateService::publish_gated`].

use std::fmt;

use clawft_substrate::signed::weftos_substrate_envelope::{DeltaOp, EdgeEnvelope};
use clawft_substrate::{
    Admitted, InvalidWritePolicy, SignedApplyContext, SignedEnvelope, StateDelta, WriteDenied,
    WritePolicy,
};

use super::SubstrateService;

/// Why [`SubstrateService::publish_signed`] wrote nothing.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum SignedPublishError {
    /// The kernel store takes `replace` deltas only. Refused before any
    /// check, so it is not a [`WriteDenied`] and is not chained.
    UnsupportedOp(DeltaOp),
    /// The envelope failed a check. The context's denial sink has already
    /// received it.
    Denied(WriteDenied),
}

impl fmt::Display for SignedPublishError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedOp(op) => {
                write!(f, "substrate.publish takes replace deltas only, got {op:?}")
            }
            Self::Denied(denial) => fmt::Display::fmt(denial, f),
        }
    }
}

impl std::error::Error for SignedPublishError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::UnsupportedOp(_) => None,
            Self::Denied(denial) => Some(denial),
        }
    }
}

impl SubstrateService {
    /// The mesh id the ADR-057 ACL defaults were seeded for (`"local"`
    /// until the daemon learns the real mesh id).
    pub fn mesh_id(&self) -> Option<String> {
        self.inner
            .acl
            .lock()
            .expect("acl mutex poisoned")
            .mesh_id()
            .map(str::to_string)
    }

    /// Record `node_id` as the mesh bootstrap identity: the only author
    /// that may write `substrate/<mesh-id>/{acl,cluster}`. The daemon sets
    /// its own node id at boot.
    pub fn set_mesh_bootstrap(&self, node_id: impl Into<String>) {
        *self
            .inner
            .mesh_bootstrap
            .lock()
            .expect("mesh_bootstrap mutex poisoned") = Some(node_id.into());
    }

    /// The mesh bootstrap node id, once set.
    pub fn mesh_bootstrap(&self) -> Option<String> {
        self.inner
            .mesh_bootstrap
            .lock()
            .expect("mesh_bootstrap mutex poisoned")
            .clone()
    }

    /// The ADR-063 write policy: this service's mesh id and its mesh
    /// bootstrap identity.
    ///
    /// # Errors
    ///
    /// [`InvalidWritePolicy`] when no mesh id or bootstrap is set, or the
    /// bootstrap is not a full node id. Signed writes are then refused.
    pub fn write_policy(&self) -> Result<WritePolicy, InvalidWritePolicy> {
        WritePolicy::new(
            self.mesh_id().unwrap_or_default(),
            self.mesh_bootstrap().unwrap_or_default(),
        )
    }

    /// Verify a signed envelope, enforce the write policy and replay
    /// guard, and Replace its path's value.
    ///
    /// Returns [`Admitted::Applied`] with the new tick, or
    /// [`Admitted::AlreadyApplied`] when this envelope id was applied
    /// before (nothing written, no fan-out).
    ///
    /// # Errors
    ///
    /// [`SignedPublishError::UnsupportedOp`] for an `append` or `remove`
    /// delta; [`SignedPublishError::Denied`] for any refused check, after
    /// `ctx.denials` received it.
    pub fn publish_signed(
        &self,
        envelope: &SignedEnvelope<'_>,
        ctx: &SignedApplyContext<'_>,
    ) -> Result<Admitted<u64>, SignedPublishError> {
        let op = envelope.fields().delta().op();
        if op != DeltaOp::Replace {
            return Err(SignedPublishError::UnsupportedOp(op));
        }
        let author = envelope.fields().author();
        self.inner
            .signed
            .admit(envelope, ctx, |delta| {
                let StateDelta::Replace { path, value } = delta else {
                    unreachable!("op was checked to be replace before admission");
                };
                self.publish_after_gate(author, &path, value)
            })
            .map_err(SignedPublishError::Denied)
    }

    /// Forget `author`'s signed-write seq high-water mark and remembered
    /// envelope ids, so its seq may restart at 1. Returns the forgotten
    /// mark, `None` when the author had no history.
    ///
    /// See [`clawft_substrate::SignedWriteGate::reset_author`]; the leaf
    /// replay-floor reset calls it through
    /// [`MeshRuntime::reset_leaf_floor`](crate::mesh_runtime::MeshRuntime::reset_leaf_floor).
    pub fn reset_signed_author(&self, author: &str) -> Option<u64> {
        self.inner.signed.reset_author(author)
    }

    /// Entry point for leaf publishes in the Ed25519-only edge form.
    ///
    /// ADR-063 E4 seam: the compact ESP32 wire form decodes to an
    /// [`EdgeEnvelope`] and hands it here. The registry decides whether the
    /// author is a constrained edge identity; the form is classical-only
    /// (a tracked post-quantum gap, amendment 5).
    ///
    /// # Errors
    ///
    /// As [`Self::publish_signed`].
    pub fn publish_edge(
        &self,
        envelope: EdgeEnvelope<'_>,
        ctx: &SignedApplyContext<'_>,
    ) -> Result<Admitted<u64>, SignedPublishError> {
        self.publish_signed(&SignedEnvelope::Edge(envelope), ctx)
    }
}
