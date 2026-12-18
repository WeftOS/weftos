#![forbid(unsafe_code)]
//! The `embedder_id` stamp-and-enforce discipline (ADR-128 B1, plan §3
//! "DESIGN CONSTRAINT").
//!
//! Vectors produced by different embedding models (or the same model at a
//! different dimension) live in unrelated spaces; mixing them in one lineage,
//! or composing layers built from them, silently returns nonsense. So every
//! lineage that opts in records the identity of its embedder in two places
//! and refuses, fail-closed, to open, branch, fork or compose across a
//! disagreement:
//!
//! 1. the lineage `manifest.json` (`embedder_id`, plus the `dimension` it
//!    already carried), and
//! 2. every node's `.rvf` file, as file-level metadata under
//!    [`KEY_EMBEDDER_ID`] and [`KEY_DIMENSION`] (`RvfStore::set_file_metadata`).
//!    The `weftos.` prefix keeps clear of the reserved `rvf.` namespace.
//!
//! # Migration policy for pre-stamp lineages
//!
//! A lineage created by [`BranchableMemory::create`](crate::BranchableMemory::create)
//! (or any lineage written before this discipline existed) has **no**
//! embedder: its manifest names none and its files carry no stamp. Such a
//! lineage keeps working exactly as before, with no check. It is never
//! silently treated as compatible with a stamped one:
//!
//! - [`BranchableMemory::open_with_embedder`](crate::BranchableMemory::open_with_embedder)
//!   on it fails with `EmbedderMismatch { actual: "<none>" }`;
//! - composing it fails the same way;
//! - the explicit, one-way step is
//!   [`BranchableMemory::adopt_embedder`](crate::BranchableMemory::adopt_embedder).
//!   Frozen files cannot be re-stamped, so it records the files that predate
//!   the stamp in the manifest (`unstamped_nodes`) and stamps every node
//!   created afterwards. A stamped lineage rejects any node file that has no
//!   stamp and is not on that list.

use rvf_runtime::{MetadataValue, RvfStore};

use crate::error::{CowMemoryError, Result};

/// File-level metadata key holding the embedder id (a string).
pub(crate) const KEY_EMBEDDER_ID: &str = "weftos.embedder_id";
/// File-level metadata key holding the vector dimension (a `u64`).
pub(crate) const KEY_DIMENSION: &str = "weftos.dimension";
/// Longest accepted `embedder_id`, in bytes.
const MAX_EMBEDDER_ID_LEN: usize = 256;

/// Rendering of "no embedder discipline" in [`CowMemoryError::EmbedderMismatch`].
pub(crate) const NONE_LABEL: &str = "<none>";
/// Rendering of "this node file has no stamp".
pub(crate) const UNSTAMPED_LABEL: &str = "<unstamped>";
/// Rendering of "this node file has a stamp that cannot be read".
pub(crate) const CORRUPT_LABEL: &str = "<corrupt stamp>";

/// Identity of an embedding space: the embedder's id and the vector
/// dimension it produces.
///
/// Displays as `"<embedder_id>@<dimension>"`, the form used in
/// [`CowMemoryError::EmbedderMismatch`].
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct EmbedderSpec {
    id: String,
    dimension: u16,
}

impl EmbedderSpec {
    /// Validate and build a spec.
    ///
    /// # Errors
    ///
    /// [`CowMemoryError::InvalidEmbedderId`] if `id` is empty or longer than
    /// 256 bytes, and [`CowMemoryError::InvalidDimension`] if `dimension`
    /// is zero.
    pub fn new(id: impl Into<String>, dimension: u16) -> Result<Self> {
        let id = id.into();
        if id.is_empty() {
            return Err(CowMemoryError::InvalidEmbedderId {
                reason: "embedder id is empty".into(),
            });
        }
        if id.len() > MAX_EMBEDDER_ID_LEN {
            return Err(CowMemoryError::InvalidEmbedderId {
                reason: format!(
                    "embedder id is {} bytes, limit is {MAX_EMBEDDER_ID_LEN}",
                    id.len()
                ),
            });
        }
        if dimension == 0 {
            return Err(CowMemoryError::InvalidDimension);
        }
        Ok(Self { id, dimension })
    }

    /// The embedder's id.
    pub fn id(&self) -> &str {
        &self.id
    }

    /// The vector dimension.
    pub fn dimension(&self) -> u16 {
        self.dimension
    }
}

impl std::fmt::Display for EmbedderSpec {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}@{}", self.id, self.dimension)
    }
}

pub(crate) fn mismatch(
    expected: impl std::fmt::Display,
    actual: impl std::fmt::Display,
) -> CowMemoryError {
    CowMemoryError::EmbedderMismatch {
        expected: expected.to_string(),
        actual: actual.to_string(),
    }
}

/// Persist `spec` into `store`'s file-level metadata. Always writes (the
/// caller decides whether the node needs it), so the stamp is durable in this
/// node's own file rather than only inherited in memory from its parent.
pub(crate) fn write_stamp(store: &mut RvfStore, spec: &EmbedderSpec) -> Result<()> {
    store.set_file_metadata(
        KEY_EMBEDDER_ID.to_string(),
        MetadataValue::String(spec.id.clone()),
    )?;
    store.set_file_metadata(
        KEY_DIMENSION.to_string(),
        MetadataValue::U64(u64::from(spec.dimension)),
    )?;
    Ok(())
}

/// Whether `store` already reports exactly `spec` (possibly inherited from a
/// parent it reads through to).
pub(crate) fn has_stamp(store: &RvfStore, spec: &EmbedderSpec) -> bool {
    matches!(read_stamp(store), Ok(Some(found)) if found == *spec)
}

/// Read the stamp from `store`.
///
/// `Ok(None)` means no stamp at all. A half-written or mistyped stamp is an
/// error, never "absent".
pub(crate) fn read_stamp(store: &RvfStore) -> Result<Option<EmbedderSpec>> {
    let id = store.get_file_metadata(KEY_EMBEDDER_ID);
    let dim = store.get_file_metadata(KEY_DIMENSION);
    match (id, dim) {
        (None, None) => Ok(None),
        (Some(MetadataValue::String(id)), Some(MetadataValue::U64(dim))) => {
            let dimension =
                u16::try_from(*dim).map_err(|_| mismatch("<dimension <= 65535>", CORRUPT_LABEL))?;
            EmbedderSpec::new(id.clone(), dimension)
                .map(Some)
                .map_err(|_| mismatch("<valid embedder id>", CORRUPT_LABEL))
        }
        _ => Err(mismatch("<complete stamp>", CORRUPT_LABEL)),
    }
}

/// Check one node's file stamp against the lineage's embedder.
///
/// - lineage has an embedder: the node must carry exactly that stamp, or no
///   stamp at all if `allow_unstamped` (it predates the stamp and the
///   manifest lists it);
/// - lineage has none: the node must carry no stamp.
pub(crate) fn verify_node(
    lineage: Option<&EmbedderSpec>,
    store: &RvfStore,
    allow_unstamped: bool,
) -> Result<()> {
    let found = match read_stamp(store) {
        Ok(found) => found,
        Err(CowMemoryError::EmbedderMismatch { actual, .. }) => {
            return Err(mismatch(
                lineage.map_or(NONE_LABEL.to_string(), |s| s.to_string()),
                actual,
            ));
        }
        Err(other) => return Err(other),
    };
    match (lineage, found) {
        (Some(want), Some(got)) if *want == got => Ok(()),
        (Some(want), Some(got)) => Err(mismatch(want, got)),
        (Some(_), None) if allow_unstamped => Ok(()),
        (Some(want), None) => Err(mismatch(want, UNSTAMPED_LABEL)),
        (None, None) => Ok(()),
        (None, Some(got)) => Err(mismatch(NONE_LABEL, got)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::BranchableMemory;

    #[test]
    fn spec_validates_and_displays() {
        let s = EmbedderSpec::new("nomic-embed-text-v1.5", 768).expect("valid");
        assert_eq!(s.id(), "nomic-embed-text-v1.5");
        assert_eq!(s.dimension(), 768);
        assert_eq!(s.to_string(), "nomic-embed-text-v1.5@768");
        assert!(matches!(
            EmbedderSpec::new("", 4),
            Err(CowMemoryError::InvalidEmbedderId { .. })
        ));
        assert!(matches!(
            EmbedderSpec::new("x".repeat(257), 4),
            Err(CowMemoryError::InvalidEmbedderId { .. })
        ));
        assert!(matches!(
            EmbedderSpec::new("e", 0),
            Err(CowMemoryError::InvalidDimension)
        ));
    }

    #[test]
    fn branch_and_fork_fail_closed_on_a_foreign_node_in_the_chain() {
        let a_dir = tempfile::tempdir().expect("tempdir");
        let b_dir = tempfile::tempdir().expect("tempdir");
        let mut a = BranchableMemory::create_with_embedder(a_dir.path(), "emb-a", 4).expect("a");
        let b = BranchableMemory::create_with_embedder(b_dir.path(), "emb-b", 4).expect("b");
        let ckpt = a.checkpoint("c1").expect("checkpoint");

        // Healthy chain: both succeed.
        let ok = tempfile::tempdir().expect("tempdir");
        a.branch(ok.path()).expect("branch of a consistent chain");

        // A node stamped by another embedder sneaks into the inherited chain.
        a.inherited
            .push(b.base.open_readonly_snapshot().expect("snapshot"));

        let t1 = tempfile::tempdir().expect("tempdir");
        match a.branch(t1.path()) {
            Err(CowMemoryError::EmbedderMismatch { expected, actual }) => {
                assert_eq!((expected.as_str(), actual.as_str()), ("emb-a@4", "emb-b@4"));
            }
            Err(other) => panic!("expected EmbedderMismatch from branch, got {other:?}"),
            Ok(_) => panic!("branch must fail closed on a foreign node"),
        }
        let t2 = tempfile::tempdir().expect("tempdir");
        assert!(matches!(
            a.fork(ckpt, t2.path()),
            Err(CowMemoryError::EmbedderMismatch { .. })
        ));
        // Nothing was created for the refused fork/branch.
        assert_eq!(std::fs::read_dir(t1.path()).expect("dir").count(), 0);
        assert_eq!(std::fs::read_dir(t2.path()).expect("dir").count(), 0);
    }
}
