//! Branchable, checkpointable memory over `rvf_runtime::RvfStore`.
//!
//! This crate is the Rust port of [agenticow](https://github.com/ruvnet/agenticow)'s
//! ~650-line JS orchestration layer, built directly on the same
//! `rvf-runtime` crate agenticow's native binding (`@ruvector/rvf-node`)
//! wraps -- WeftOS already depends on it (`Cargo.toml:208`). See
//! `.planning/ruv/integration/agenticow-integration-plan.md` for the full
//! rationale (§0) and API mapping (§3); this crate implements that plan's
//! Phase 1: a standalone crate with no kernel wiring yet.
//!
//! # What this gives you
//!
//! [`BranchableMemory`] wraps one COW lineage of `.rvf` files and gives you:
//!
//! - `checkpoint()` / `rollback()` -- O(1) snapshot and cheap discard of a
//!   speculative turn's memory writes.
//! - `promote()` -- commit a turn's learnings into the lineage's durable
//!   `base`.
//! - `branch()` / `fork()` -- independent lineages that share read-only
//!   history but never leak writes back to their source.
//! - `pause()` / `resume()` -- park a lineage in place (freeze `working`
//!   without deriving a fresh child) for AutoPause/AutoResume idle-loop
//!   parking; reads keep working through the chain-walk while parked,
//!   writes fail closed with [`CowMemoryError::Paused`] until `resume()`.
//! - `ingest()` / `delete()` / `query()` -- the read/write surface, with a
//!   manual chain-walk merge on `query()` standing in for the native
//!   cross-COW-boundary read-through that only ships today inside
//!   `@ruvector/rvf-node`'s `linux-x64-gnu` binary (integration plan §6) --
//!   above the published Rust `rvf-runtime` crate this module builds on.
//! - `diff()` / `lineage()` / `status()` -- introspection.
//! - A durable lineage manifest (`crate::manifest`), written on every
//!   topology change, that makes [`BranchableMemory::open`] restore the
//!   *full* lineage (base, checkpoints, inherited chain, tombstones, id
//!   watermarks) rather than the base-only reopen from before -- see that
//!   module's docs for exactly what is and isn't restored.
//!
//! # Not yet in scope (see the integration plan's later phases)
//!
//! - Hermes-loop wiring (`AgentLoop::handle_turn` checkpoint/promote/rollback
//!   bracketing) -- Phase 2.
//! - `ChainManager`/exochain witness coupling -- Phase 3.
//! - Crash recovery for an in-flight (not yet checkpointed/paused) turn --
//!   the manifest closes the *topology* half of this gap (see
//!   `crate::manifest`), but `working`'s uncommitted edits between
//!   checkpoints are still lost on an unclean restart, by design (a
//!   manifest write is not triggered per-`ingest`).
//!
//! # Composition
//!
//! [`ComposedMemory`] stacks immutable, content-named sealed layers (written
//! by [`seal_layer`], named by [`layer_digest`]) under a writable
//! [`BranchableMemory`] tip and answers one query across all of them with a
//! fixed precedence: the topmost layer's vector for an id wins, a tombstone
//! hides everything below it, and ties break by layer then id. Its
//! [`view_name`](ComposedMemory::view_name) is a deterministic SHAKE-256 over
//! the layer names and the tip's committed content. Compaction over any of
//! this is refused ([`CowMemoryError::CompactionBlockedUntilU1`]) until the
//! upstream copy-on-write fix lands. See `crate::compose`.
//!
//! # Embedder discipline
//!
//! A lineage made with [`BranchableMemory::create_with_embedder`] records its
//! `embedder_id` and dimension in its manifest and in every node file, and
//! `open_with_embedder`, `branch`, `fork` and composition fail closed with
//! [`CowMemoryError::EmbedderMismatch`] on any disagreement. A lineage made
//! with plain `create` has no embedder discipline and is never treated as
//! compatible with a stamped one; [`BranchableMemory::adopt_embedder`] is the
//! explicit migration. See `crate::embedder` for the full policy.

mod branchable_memory;
mod chain_walk;
mod compose;
mod compose_query;
mod embedder;
mod error;
mod id_gen;
mod manifest;
mod meta;
mod node;
mod normalize;
mod ops;
mod sealed;
mod shake;
mod tip;
mod types;

pub use branchable_memory::BranchableMemory;
pub use chain_walk::ScoredId;
pub use compose::{ComposedHit, ComposedMemory, LayerInfo, LayerRole, SealedLayerSpec};
pub use embedder::EmbedderSpec;
pub use error::{CowMemoryError, Result};
pub use node::CheckpointId;
pub use sealed::{layer_digest, seal_layer};
pub use types::{
    LineageEntry, MemoryDiff, MemoryStatus, NodeRole, PromoteReport, VectorItem, VectorTags,
};

// Re-exported so callers can build advanced `RvfOptions` (HNSW parameters,
// witness config, security policy) for `BranchableMemory::create_with_options`
// without taking a direct `rvf-runtime` dependency of their own.
pub use rvf_runtime::RvfOptions;
