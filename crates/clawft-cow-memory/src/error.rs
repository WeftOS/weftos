//! Error type for `clawft-cow-memory`.
//!
//! `rvf_types::RvfError` does not implement `std::error::Error` (the crate
//! is `no_std`-compatible), so we cannot use thiserror's `#[from]`/`#[source]`
//! chaining on it directly -- that attribute requires the wrapped field to
//! implement the standard `Error` trait so `.source()` can be generated.
//! We wrap it with a plain variant + a hand-written `From` impl instead,
//! which only needs `Display` (which `RvfError` does implement).

use crate::node::CheckpointId;

/// Errors produced by `clawft-cow-memory`.
#[derive(Debug, thiserror::Error)]
pub enum CowMemoryError {
    /// A lower-level `rvf-runtime` operation failed.
    #[error("rvf-runtime error: {0}")]
    Rvf(rvf_types::RvfError),

    /// A filesystem operation (create dir, remove file, ...) failed.
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),

    /// A query or ingest vector did not match the store's configured
    /// dimension.
    #[error("dimension mismatch: expected {expected}, got {got}")]
    DimensionMismatch { expected: usize, got: usize },

    /// `rollback`/`fork`/`diff` referenced a `CheckpointId` that is not on
    /// this lineage's ancestor chain (already rolled back, promoted away,
    /// or from a different `BranchableMemory`).
    #[error("checkpoint not found in this lineage: {0:?}")]
    CheckpointNotFound(CheckpointId),

    /// `BranchableMemory::create` was called with `dimension == 0`.
    #[error("vector dimension must be non-zero")]
    InvalidDimension,

    /// `ingest` was called with mismatched parallel-array lengths.
    #[error("ingest item count mismatch: {vectors} vectors vs {ids} ids")]
    IngestArityMismatch { vectors: usize, ids: usize },

    /// A write (`ingest`/`delete`/`checkpoint`/`rollback`/`promote`) or a
    /// `working`-dependent fork (`branch`) was attempted while the lineage
    /// is parked via `BranchableMemory::pause`. Call `resume()` first.
    #[error("BranchableMemory is paused; call resume() before writing")]
    Paused,

    /// The lineage manifest at `path` exists but could not be trusted --
    /// unparseable JSON or an unsupported `schema_version` (a node file it
    /// names being missing/unreadable instead surfaces as the underlying
    /// `Rvf`/`Io` variant). Never a silent partial restore -- see
    /// `crate::manifest`.
    #[error("lineage manifest at {path} is corrupt: {reason}")]
    ManifestCorrupt {
        path: std::path::PathBuf,
        reason: String,
    },

    /// Two embedder identities that must agree do not: a lineage opened
    /// under a different `embedder_id`/`dimension` than the caller expects,
    /// a layer in a branch/fork/compose stack stamped differently from the
    /// rest, or a stamp that is missing or unreadable where one is required.
    /// Both sides are rendered `"<embedder_id>@<dimension>"`, or `"<none>"`
    /// (a lineage with no embedder discipline), `"<unstamped>"` (a node file
    /// with no stamp) or `"<corrupt stamp>"`. Vectors from different
    /// embedders are not comparable, so this always fails closed -- see
    /// `crate::embedder`.
    #[error("embedder mismatch: expected {expected}, found {actual}")]
    EmbedderMismatch { expected: String, actual: String },

    /// A per-vector metadata record (text or tags) in a `.rvf` file is
    /// present but unreadable: a wrong value type, or tags that are not a
    /// JSON object of strings. A file with *no* such records (written before
    /// metadata was durable) is not an error -- see `crate::meta`.
    #[error("metadata record for vector {id} is corrupt: {reason}")]
    MetadataCorrupt { id: u64, reason: String },

    /// An `embedder_id` that cannot be stamped: empty, or longer than the
    /// 256-byte limit.
    #[error("invalid embedder id: {reason}")]
    InvalidEmbedderId { reason: String },

    /// A sealed layer's file does not hash to the name it was given. The
    /// layer is not opened. `index` is its position in the layer list handed
    /// to `ComposedMemory::open`; `expected` and `actual` are the 32-byte
    /// SHAKE-256 digests in lowercase hex. See `crate::compose`.
    #[error("sealed layer {index} digest mismatch: expected {expected}, found {actual}")]
    LayerDigestMismatch {
        index: usize,
        expected: String,
        actual: String,
    },

    /// A sealed layer (or the layer list) is unusable even though its digest
    /// matched: not a standalone RVF file, wrong metric, vectors that are not
    /// unit length, a malformed tombstone set, a vector that is also
    /// tombstoned, or the same layer named twice.
    #[error("sealed layer {index} is invalid: {reason}")]
    LayerInvalid { index: usize, reason: String },

    /// `compact()` was called on a lineage or composed view. Compaction
    /// rewrites a node's file in place, which would corrupt the view while other nodes
    /// read through it copy-on-write (ADR-128 upstream item U1), so it is
    /// refused until that lands. Nothing on disk is touched.
    #[error("compaction is blocked over copy-on-write layers until upstream U1 lands")]
    CompactionBlockedUntilU1,
}

impl From<rvf_types::RvfError> for CowMemoryError {
    fn from(e: rvf_types::RvfError) -> Self {
        CowMemoryError::Rvf(e)
    }
}

pub type Result<T> = std::result::Result<T, CowMemoryError>;
