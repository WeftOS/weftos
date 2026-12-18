#![forbid(unsafe_code)]
//! Sealed layers: immutable, content-named RVF files that
//! [`ComposedMemory`](crate::ComposedMemory) stacks under a writable tip.
//!
//! A sealed layer is a **standalone** RVF file (no parent, no copy-on-write
//! state) written once by [`seal_layer`]. Its name is the SHAKE-256 digest of
//! its bytes under a domain tag:
//!
//! ```text
//! name = SHAKE256( b"weft-layer-v1\0" || file bytes )   (32 bytes)
//! ```
//!
//! Because the digest covers every byte, it covers the vectors, the per-vector
//! text and tags (`crate::meta`), the embedder stamp (`crate::embedder`) and
//! the layer's tombstones. Nothing the layer means lives outside the file.
//!
//! # Tombstones
//!
//! A layer hides ids from the layers below it. The set is stored as file-level
//! metadata under [`KEY_TOMBSTONES`]: strictly ascending `u64` values, 8 bytes
//! each, little endian. A layer that both holds a vector for an id and
//! tombstones it is invalid (the precedence would be ambiguous), and is
//! refused when opened.
//!
//! # What opening checks, in order
//!
//! 1. the file's digest equals the name it was given
//!    ([`CowMemoryError::LayerDigestMismatch`]); the file is hashed before it
//!    is opened and nothing is trusted until then;
//! 2. the embedder stamp and dimension equal the composition's
//!    ([`CowMemoryError::EmbedderMismatch`]);
//! 3. the file is standalone, uses the L2 metric, has a well-formed tombstone
//!    set disjoint from its vectors, and every vector has unit length (or is
//!    all zero, as the crate's normalizer leaves a zero vector)
//!    ([`CowMemoryError::LayerInvalid`]);
//! 4. its text and tags decode ([`CowMemoryError::MetadataCorrupt`]).
//!
//! The hash is taken and then the file is opened by path, so a file swapped
//! between the two steps is not caught; layer directories must not be
//! writable by anything untrusted.

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::Read;
use std::path::Path;

use rvf_runtime::options::DistanceMetric;
use rvf_runtime::{MetadataValue, QueryOptions, RvfOptions, RvfStore};

use crate::embedder::{self, EmbedderSpec};
use crate::error::{CowMemoryError, Result};
use crate::id_gen::next_vector_id;
use crate::meta;
use crate::normalize::l2_normalize;
use crate::shake::Shake256;
use crate::types::{VectorItem, VectorTags};

/// Domain tag prepended to a layer's bytes before hashing.
const LAYER_DOMAIN: &[u8] = b"weft-layer-v1\0";
/// File-level metadata key holding a layer's tombstones.
pub(crate) const KEY_TOMBSTONES: &str = "weftos.tombstones";
/// How far from 1.0 a sealed vector's length may be.
const UNIT_TOLERANCE: f32 = 1e-3;

/// Name of the layer file at `path`: SHAKE-256 over the layer domain tag and
/// the file's bytes, streamed in 64 KiB chunks.
///
/// # Errors
///
/// [`CowMemoryError::Io`] if the file cannot be read.
pub fn layer_digest(path: impl AsRef<Path>) -> Result<[u8; 32]> {
    let mut file = File::open(path.as_ref())?;
    let mut hasher = Shake256::new();
    hasher.update(LAYER_DOMAIN);
    let mut chunk = vec![0u8; 64 * 1024];
    loop {
        let n = file.read(&mut chunk)?;
        if n == 0 {
            break;
        }
        hasher.update(&chunk[..n]);
    }
    Ok(hasher.finalize())
}

/// Write `items` and `tombstones` as a sealed layer at `path` and return its
/// name (see [`layer_digest`]).
///
/// Vectors are L2-normalized; an item with no `id` gets one from the
/// process-wide counter. The file is stamped with `embedder`, so a composition
/// can verify it. `path` must not exist.
///
/// # Errors
///
/// [`CowMemoryError::DimensionMismatch`] for a vector of the wrong length,
/// [`CowMemoryError::LayerInvalid`] (index 0) for a duplicate id, or an id that
/// is both ingested and tombstoned, plus I/O and RVF errors.
pub fn seal_layer(
    path: impl AsRef<Path>,
    embedder: &EmbedderSpec,
    items: &[VectorItem],
    tombstones: &[u64],
) -> Result<[u8; 32]> {
    let path = path.as_ref();
    let dim = usize::from(embedder.dimension());
    let mut ids = Vec::with_capacity(items.len());
    let mut vectors = Vec::with_capacity(items.len());
    let mut records = Vec::with_capacity(items.len());
    let mut seen = HashSet::with_capacity(items.len());
    for item in items {
        if item.vector.len() != dim {
            return Err(CowMemoryError::DimensionMismatch {
                expected: dim,
                got: item.vector.len(),
            });
        }
        let id = item.id.unwrap_or_else(next_vector_id);
        if !seen.insert(id) {
            return Err(invalid(0, format!("id {id} is ingested twice")));
        }
        ids.push(id);
        vectors.push(l2_normalize(&item.vector));
        records.push(meta::record_for(id, item.text.as_deref(), &item.tags)?);
    }
    let mut hidden: Vec<u64> = tombstones.to_vec();
    hidden.sort_unstable();
    hidden.dedup();
    if let Some(id) = hidden.iter().find(|id| seen.contains(id)) {
        return Err(invalid(
            0,
            format!("id {id} is both ingested and tombstoned"),
        ));
    }

    let opts = RvfOptions {
        dimension: embedder.dimension(),
        metric: DistanceMetric::L2,
        ..Default::default()
    };
    let mut store = RvfStore::create(path, opts)?;
    embedder::write_stamp(&mut store, embedder)?;
    if !hidden.is_empty() {
        let packed: Vec<u8> = hidden.iter().flat_map(|id| id.to_le_bytes()).collect();
        store.set_file_metadata(KEY_TOMBSTONES.to_string(), MetadataValue::Bytes(packed))?;
    }
    if !ids.is_empty() {
        let refs: Vec<&[f32]> = vectors.iter().map(Vec::as_slice).collect();
        store.ingest_batch_with_metadata(&refs, &ids, &records)?;
    }
    store.close()?;
    layer_digest(path)
}

fn invalid(index: usize, reason: impl Into<String>) -> CowMemoryError {
    CowMemoryError::LayerInvalid {
        index,
        reason: reason.into(),
    }
}

/// An opened, verified sealed layer. Read-only; opening takes no writer lock,
/// so several compositions can share one layer file.
pub(crate) struct SealedLayer {
    store: RvfStore,
    /// Ids this layer holds a vector for.
    ids: HashSet<u64>,
    /// Ids this layer hides from the layers below it.
    tombstones: HashSet<u64>,
    texts: HashMap<u64, String>,
    tags: HashMap<u64, VectorTags>,
}

impl SealedLayer {
    /// Verify and open the layer at `path` against `name` and `embedder`.
    /// `index` is only used to label errors.
    pub(crate) fn open(
        index: usize,
        path: &Path,
        name: &[u8; 32],
        embedder: &EmbedderSpec,
    ) -> Result<Self> {
        let actual = layer_digest(path)?;
        if actual != *name {
            return Err(CowMemoryError::LayerDigestMismatch {
                index,
                expected: crate::shake::hex32(name),
                actual: crate::shake::hex32(&actual),
            });
        }
        let store = RvfStore::open_readonly(path)?;
        embedder::verify_node(Some(embedder), &store, false)?;
        if store.dimension() != embedder.dimension() {
            return Err(embedder::mismatch(
                embedder,
                format!("{}@{}", embedder.id(), store.dimension()),
            ));
        }
        if store.metric() != DistanceMetric::L2 {
            return Err(invalid(index, "layer does not use the L2 metric"));
        }
        if store.is_cow_child() || store.lineage_depth() != 0 {
            return Err(invalid(
                index,
                "layer is not a standalone file (it has a parent); flatten it first",
            ));
        }
        let tombstones = read_tombstones(index, &store)?;
        let mut ids = HashSet::new();
        for (id, vector) in store.iter_vectors() {
            if tombstones.contains(&id) {
                return Err(invalid(
                    index,
                    format!("id {id} is both held and tombstoned"),
                ));
            }
            check_unit(index, id, vector)?;
            ids.insert(id);
        }
        let (texts, tags) = meta::load(&store, &HashSet::new())?;
        Ok(Self {
            store,
            ids,
            tombstones,
            texts,
            tags,
        })
    }

    /// Whether this layer decides `id` for everything below it: it holds a
    /// vector for it or tombstones it.
    pub(crate) fn claims(&self, id: u64) -> bool {
        self.ids.contains(&id) || self.tombstones.contains(&id)
    }

    /// Number of vectors the layer holds.
    pub(crate) fn vector_count(&self) -> usize {
        self.ids.len()
    }

    /// Nearest `m` vectors to the already-normalized `query`, ascending.
    pub(crate) fn nearest(&self, query: &[f32], m: usize) -> Result<Vec<(u64, f32)>> {
        let hits = self.store.query(query, m, &QueryOptions::default())?;
        Ok(hits.into_iter().map(|h| (h.id, h.distance)).collect())
    }

    pub(crate) fn text(&self, id: u64) -> Option<&str> {
        self.texts.get(&id).map(String::as_str)
    }

    pub(crate) fn tags(&self, id: u64) -> Option<&VectorTags> {
        self.tags.get(&id)
    }
}

fn read_tombstones(index: usize, store: &RvfStore) -> Result<HashSet<u64>> {
    let packed = match store.get_file_metadata(KEY_TOMBSTONES) {
        None => return Ok(HashSet::new()),
        Some(MetadataValue::Bytes(bytes)) => bytes,
        Some(_) => return Err(invalid(index, "tombstone set has the wrong value type")),
    };
    if packed.len() % 8 != 0 {
        return Err(invalid(index, "tombstone set is not a whole number of ids"));
    }
    let mut out = HashSet::with_capacity(packed.len() / 8);
    let mut previous: Option<u64> = None;
    for chunk in packed.chunks_exact(8) {
        let mut word = [0u8; 8];
        word.copy_from_slice(chunk);
        let id = u64::from_le_bytes(word);
        if previous.is_some_and(|p| p >= id) {
            return Err(invalid(index, "tombstone ids are not strictly ascending"));
        }
        previous = Some(id);
        out.insert(id);
    }
    Ok(out)
}

fn check_unit(index: usize, id: u64, vector: &[f32]) -> Result<()> {
    let norm_sq: f32 = vector.iter().map(|x| x * x).sum();
    if !norm_sq.is_finite() {
        return Err(invalid(index, format!("vector {id} is not finite")));
    }
    let norm = norm_sq.sqrt();
    if norm != 0.0 && (norm - 1.0).abs() > UNIT_TOLERANCE {
        return Err(invalid(
            index,
            format!("vector {id} has length {norm}, expected 1"),
        ));
    }
    Ok(())
}
