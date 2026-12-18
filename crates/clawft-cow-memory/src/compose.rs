#![forbid(unsafe_code)]
//! [`ComposedMemory`]: one retrieval view over a stack of sealed layers and a
//! writable tip (ADR-128 T3/T4).
//!
//! ```text
//! index 0     tip            a writable BranchableMemory   (the job's own work)
//! index 1     layers[0]      sealed, content-named          (e.g. the worktree branch)
//! index 2     layers[1]      sealed                         (e.g. the project base)
//! ...                        sealed                         (role packs, environment, ...)
//! ```
//!
//! Layers are listed **top first**; the order is part of the view's identity.
//! A [`LayerRole`] says what a layer is for, and is informational only: it
//! never changes precedence and is not part of any name.
//!
//! # Precedence (the T3 table, vector part)
//!
//! - The view is the union of every layer's vectors **by id**.
//! - For an id several layers hold, the **topmost** layer's vector is the one
//!   used; it shadows the ones below.
//! - A **tombstone** in a layer hides that id in every layer below it. It is a
//!   record like any other: a layer above it can bring the id back.
//! - Hits order by **(squared L2 distance, layer index top first, id)**, so
//!   equal distances break the same way on every machine.
//!
//! # Names
//!
//! Each sealed layer is named by the SHAKE-256 digest of its file (see
//! `crate::sealed`); [`ComposedMemory::open`] refuses a file that does not hash
//! to its name. The view itself is named by [`ComposedMemory::view_name`]:
//!
//! ```text
//! SHAKE256( b"weftos.composed-view.v1\0" || sealed_layer_count (u64 LE)
//!           || each sealed layer name, top first || tip_base_hash )
//! ```
//!
//! `tip_base_hash` is a content hash of the tip lineage's durable part (its
//! base and anything it inherited), so promoting the tip changes the name and
//! a turn's uncommitted edits do not. Nothing path-, time- or
//! ordinal-dependent enters the name: the same layers and the same committed
//! tip content give the same name in any directory, on any machine.
//!
//! # Compaction
//!
//! Refused: [`CowMemoryError::CompactionBlockedUntilU1`].

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use crate::branchable_memory::BranchableMemory;
use crate::embedder::EmbedderSpec;
use crate::error::{CowMemoryError, Result};
use crate::node::CheckpointId;
use crate::sealed::SealedLayer;
use crate::shake::{self, Shake256};
use crate::types::{MemoryDiff, PromoteReport, VectorItem, VectorTags};

/// Domain tag of the view name.
const VIEW_DOMAIN: &[u8] = b"weftos.composed-view.v1\0";

/// What a sealed layer is for. Informational: it does not affect precedence
/// or any name. New roles may be added, so match with a wildcard arm.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum LayerRole {
    /// The project's committed memory.
    ProjectBase,
    /// A worktree or branch overlay on the project.
    WorktreeBranch,
    /// Facts about the machine or deployment.
    Environment,
    /// A reusable role or skill pack.
    RolePack,
    /// The job's own specification.
    JobSpec,
    /// Anything else, named by the caller.
    Custom(String),
}

/// One sealed layer to compose: the name it must hash to, where it lives, and
/// what it is for.
#[derive(Clone, Debug)]
pub struct SealedLayerSpec {
    /// Expected SHAKE-256 name of the file (see
    /// [`layer_digest`](crate::layer_digest) / [`seal_layer`](crate::seal_layer)).
    pub name: [u8; 32],
    /// Path of the sealed `.rvf` file.
    pub path: PathBuf,
    /// What the layer is for.
    pub role: LayerRole,
}

/// A layer as the composition sees it, for [`ComposedMemory::layer_infos`].
#[derive(Clone, Debug)]
pub struct LayerInfo {
    /// The layer's name.
    pub name: [u8; 32],
    /// What it is for.
    pub role: LayerRole,
}

/// One result of [`ComposedMemory::query`].
#[derive(Clone, Debug, PartialEq)]
pub struct ComposedHit {
    /// The vector's id.
    pub id: u64,
    /// Squared L2 distance to the (normalized) query.
    pub distance: f32,
    /// Which layer the hit comes from: `0` is the tip, `1` the topmost sealed
    /// layer, and so on down.
    pub layer: usize,
    /// The vector's text, as the owning layer holds it.
    pub text: Option<String>,
    /// The vector's tags, as the owning layer holds them (empty if none).
    pub tags: VectorTags,
}

/// A retrieval view over sealed layers and a writable tip. See the module
/// docs for the precedence rules and the naming scheme.
pub struct ComposedMemory {
    pub(crate) tip: BranchableMemory,
    pub(crate) layers: Vec<SealedLayer>,
    infos: Vec<LayerInfo>,
    pub(crate) embedder: EmbedderSpec,
    tip_base_hash: [u8; 32],
}

impl std::fmt::Debug for ComposedMemory {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ComposedMemory")
            .field("view_name", &self.view_name_hex())
            .field("sealed_layers", &self.infos.len())
            .field("embedder", &self.embedder)
            .finish_non_exhaustive()
    }
}

impl ComposedMemory {
    /// Compose `layers` (top first) under a writable tip at `tip_dir`, all for
    /// the embedder `embedder_id` at `dimension`.
    ///
    /// Every sealed layer is checked before the tip is touched: its file must
    /// hash to its `name`, carry the same embedder stamp and dimension, and be
    /// a well-formed standalone layer (see `crate::sealed`); a name may appear
    /// only once. The tip is then opened if `tip_dir` holds a lineage, or
    /// created if it is empty or absent, and must carry the same embedder.
    ///
    /// # Errors
    ///
    /// [`CowMemoryError::LayerDigestMismatch`], [`CowMemoryError::LayerInvalid`]
    /// and [`CowMemoryError::EmbedderMismatch`] for the checks above;
    /// [`CowMemoryError::InvalidEmbedderId`] / [`CowMemoryError::InvalidDimension`]
    /// for an unusable embedder; and the usual I/O and RVF errors. On error no
    /// tip is created.
    pub fn open(
        tip_dir: impl AsRef<Path>,
        layers: &[SealedLayerSpec],
        embedder_id: impl Into<String>,
        dimension: u16,
    ) -> Result<Self> {
        let embedder = EmbedderSpec::new(embedder_id, dimension)?;
        let mut seen: HashSet<[u8; 32]> = HashSet::with_capacity(layers.len());
        let mut sealed = Vec::with_capacity(layers.len());
        let mut infos = Vec::with_capacity(layers.len());
        for (index, spec) in layers.iter().enumerate() {
            if !seen.insert(spec.name) {
                return Err(CowMemoryError::LayerInvalid {
                    index,
                    reason: format!("layer {} is listed twice", shake::hex32(&spec.name)),
                });
            }
            sealed.push(SealedLayer::open(index, &spec.path, &spec.name, &embedder)?);
            infos.push(LayerInfo {
                name: spec.name,
                role: spec.role.clone(),
            });
        }

        let tip_dir = tip_dir.as_ref();
        let has_lineage = tip_dir.join("manifest.json").is_file()
            || std::fs::read_dir(tip_dir).is_ok_and(|mut d| d.next().is_some());
        let tip = if has_lineage {
            BranchableMemory::open_with_embedder(tip_dir, embedder.id(), dimension)?
        } else {
            BranchableMemory::create_with_embedder(tip_dir, embedder.id(), dimension)?
        };
        let tip_base_hash = tip.durable_content_hash();
        Ok(Self {
            tip,
            layers: sealed,
            infos,
            embedder,
            tip_base_hash,
        })
    }

    /// The embedder every layer and the tip share.
    #[must_use]
    pub fn embedder(&self) -> &EmbedderSpec {
        &self.embedder
    }

    /// The sealed layers, top first: name and role.
    #[must_use]
    pub fn layer_infos(&self) -> &[LayerInfo] {
        &self.infos
    }

    /// Read access to the writable tip (lineage, status, text and tags). All
    /// writes go through this type so the view name stays in step.
    pub fn tip(&self) -> &BranchableMemory {
        &self.tip
    }

    /// The deterministic name of this view; see the module docs.
    #[must_use]
    pub fn view_name(&self) -> [u8; 32] {
        let mut h = Shake256::new();
        h.update(VIEW_DOMAIN);
        h.update_u64(self.infos.len() as u64);
        for info in &self.infos {
            h.update(&info.name);
        }
        h.update(&self.tip_base_hash);
        h.finalize()
    }

    /// [`view_name`](Self::view_name) as 64 lowercase hex characters.
    #[must_use]
    pub fn view_name_hex(&self) -> String {
        shake::hex32(&self.view_name())
    }

    /// Ingest into the tip. A vector with the id of one in a sealed layer
    /// shadows it. See [`BranchableMemory::ingest`].
    pub fn ingest(&mut self, items: &[VectorItem]) -> Result<Vec<u64>> {
        self.tip.ingest(items)
    }

    /// Hide `ids` in the tip, and so in every sealed layer below it. See
    /// [`BranchableMemory::delete`].
    pub fn delete(&mut self, ids: &[u64]) -> Result<()> {
        self.tip.delete(ids)
    }

    /// See [`BranchableMemory::checkpoint`].
    pub fn checkpoint(&mut self, label: impl Into<String>) -> Result<CheckpointId> {
        self.tip.checkpoint(label)
    }

    /// See [`BranchableMemory::rollback`].
    pub fn rollback(&mut self, to: Option<CheckpointId>) -> Result<()> {
        self.tip.rollback(to)
    }

    /// Promote the tip's work into its base. This changes the tip's durable
    /// content, so it changes [`view_name`](Self::view_name). See
    /// [`BranchableMemory::promote`].
    pub fn promote_tip(&mut self) -> Result<PromoteReport> {
        let report = self.tip.promote()?;
        self.tip_base_hash = self.tip.durable_content_hash();
        Ok(report)
    }

    /// What the tip's working node has added and deleted. See
    /// [`BranchableMemory::diff`].
    pub fn diff_tip(&self) -> MemoryDiff {
        self.tip.diff()
    }

    /// See [`BranchableMemory::pause`].
    pub fn pause(&mut self, label: impl Into<String>) -> Result<()> {
        self.tip.pause(label)
    }

    /// See [`BranchableMemory::resume`].
    pub fn resume(&mut self) -> Result<()> {
        self.tip.resume()
    }

    /// Always [`CowMemoryError::CompactionBlockedUntilU1`]: composed layers
    /// are copy-on-write. Nothing on disk is touched.
    ///
    /// # Errors
    ///
    /// Always [`CowMemoryError::CompactionBlockedUntilU1`].
    pub fn compact(&mut self) -> Result<()> {
        Err(CowMemoryError::CompactionBlockedUntilU1)
    }
}
