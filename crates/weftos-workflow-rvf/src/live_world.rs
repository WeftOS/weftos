//! The live world: one `.rvf` file, one writer.
//!
//! Every mutation is applied to a `Draft`, committed to the file and only then
//! adopted in memory. The `live_store` module describes the layout.

use std::path::{Path, PathBuf};

use ed25519_dalek::SigningKey;
use rvf_crypto::WITNESS_ENTRY_SIZE;
use rvf_runtime::options::DistanceMetric;
use rvf_runtime::{RvfOptions, RvfStore};

use crate::diskann::LiveDiskAnnIndex;
use crate::embedder::{LocalHashEmbedder, TextEmbedder, DEFAULT_EMBEDDING_DIM};
use crate::error::{BridgeError, Result};
use crate::live_store::{self, MAX_SNAPSHOT_BYTES};
use crate::live_transition::Draft;
use crate::live_types::*;
use crate::live_verify::verify_store;

/// A file smaller than this is never compacted.
const COMPACTION_FLOOR_BYTES: u64 = 32 * 1024 * 1024;
/// How many times its last compacted size a file may reach before the next one.
const COMPACTION_GROWTH: u64 = 4;

/// Live Vercel Workflow World backed directly by a single `.rvf` Cognitive Container
/// (`rvf-runtime` HNSW + RaBitQ + COW branching + `ruvector-diskann` Vamana graph +
/// `rvf-crypto` SHAKE-256 witness chain).
///
/// Zero Postgres. Zero SQLite. Every event, step, hook, wait, stream chunk, vector,
/// and cryptographic witness entry lives natively inside the `.rvf` file.
pub struct LiveRvfWorld {
    path: PathBuf,
    store: RvfStore,
    state: LiveWorldState,
    witness_chain: Vec<u8>,
    witness_root: [u8; 32],
    /// Slot holding the committed head's chunks.
    slot: u8,
    /// Above every vector id in the store, so a failed commit's ids are not reused.
    next_free_vector_id: u64,
    store_is_signed: bool,
    snapshot_limit: usize,
    compaction_floor: u64,
    /// File size after the last compaction by this process; 0 before the first.
    compacted_size: u64,
    /// Why the store takes no more writes, after a failed compaction.
    compaction_error: Option<String>,
    diskann: LiveDiskAnnIndex,
    signing_key: Option<SigningKey>,
}

impl LiveRvfWorld {
    /// Opens an existing live `.rvf` workflow container or creates a new one at `path`.
    ///
    /// # Errors
    ///
    /// Fails for an existing file that is incomplete, damaged or altered, or
    /// that was signed by a key other than `signing_key`.
    pub fn open_or_create(path: &Path, signing_key: Option<SigningKey>) -> Result<Self> {
        if path.exists() {
            return Self::open(path, signing_key);
        }
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent)?;
        }
        let options = RvfOptions {
            dimension: DEFAULT_EMBEDDING_DIM as u16,
            metric: DistanceMetric::Cosine,
            ..Default::default()
        };
        let mut store = RvfStore::create(path, options)?;
        let state = LiveWorldState {
            next_vector_id: 1,
            ..Default::default()
        };
        live_store::write_snapshot(
            &mut store,
            0,
            &serde_json::to_vec(&state)?,
            &[],
            signing_key.as_ref(),
        )?;
        Self::from_store(path, store, signing_key)
    }

    /// Opens an existing live world; never creates one.
    ///
    /// # Errors
    ///
    /// As [`open_or_create`](Self::open_or_create), and if `path` does not exist.
    pub fn open(path: &Path, signing_key: Option<SigningKey>) -> Result<Self> {
        if !path.exists() {
            return Err(BridgeError::InvalidArgument(format!(
                "no live world at {}",
                path.display()
            )));
        }
        let store = RvfStore::open(path)?;
        Self::from_store(path, store, signing_key)
    }

    fn from_store(path: &Path, store: RvfStore, signing_key: Option<SigningKey>) -> Result<Self> {
        let loaded = live_store::load(&store)?;
        if let (Some(signer), Some(key)) = (loaded.signer, &signing_key) {
            if signer != key.verifying_key().to_bytes() {
                return Err(BridgeError::VerificationFailed(
                    "live world is signed by a different key than the one supplied".into(),
                ));
            }
        }

        // Index the tracked vectors: local VEC segments plus, for a COW child,
        // the inherited ones recomputed from their text.
        let mut diskann = LiveDiskAnnIndex::new(DEFAULT_EMBEDDING_DIM);
        let mut next_free_vector_id = loaded.state.next_vector_id.max(1);
        let mut local = std::collections::HashSet::new();
        for (id, vector) in store.read_all_vectors() {
            next_free_vector_id = next_free_vector_id.max(id.saturating_add(1));
            if loaded.state.vector_meta.contains_key(&id) {
                local.insert(id);
                diskann.upsert(id, vector);
            }
        }
        if store.is_cow_child() {
            let embedder = LocalHashEmbedder::default();
            for (&id, meta) in &loaded.state.vector_meta {
                if !local.contains(&id) {
                    diskann.upsert(id, embedder.embed(&meta.content_text));
                }
            }
        }

        Ok(Self {
            path: path.to_path_buf(),
            store,
            state: loaded.state,
            witness_chain: loaded.witness_chain,
            witness_root: loaded.witness_root,
            slot: loaded.slot,
            next_free_vector_id,
            store_is_signed: loaded.signer.is_some(),
            snapshot_limit: MAX_SNAPSHOT_BYTES,
            compaction_floor: COMPACTION_FLOOR_BYTES,
            compacted_size: 0,
            compaction_error: None,
            diskann,
            signing_key,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Lowers the limit on serialized state plus witness chain. Values above
    /// [`MAX_SNAPSHOT_BYTES`] are capped to it.
    pub fn set_snapshot_limit(&mut self, bytes: usize) {
        self.snapshot_limit = bytes.min(MAX_SNAPSHOT_BYTES);
    }

    /// Changes the size below which the file is never compacted.
    pub fn set_compaction_floor(&mut self, bytes: u64) {
        self.compaction_floor = bytes;
    }

    pub(crate) fn store(&self) -> &RvfStore {
        &self.store
    }

    pub(crate) fn state(&self) -> &LiveWorldState {
        &self.state
    }

    pub(crate) fn signing_key(&self) -> Option<&SigningKey> {
        self.signing_key.as_ref()
    }

    pub(crate) fn diskann_mut(&mut self) -> &mut LiveDiskAnnIndex {
        &mut self.diskann
    }

    /// Writing a signed store without the key would silently drop the signature.
    pub(crate) fn ensure_writable(&self) -> LiveResult<()> {
        if self.store_is_signed && self.signing_key.is_none() {
            return Err(LiveWorldError::BadRequest(
                "this live world is signed; its signing key is required to change it".into(),
            ));
        }
        if let Some(reason) = &self.compaction_error {
            return Err(LiveWorldError::Internal(format!(
                "compacting the store failed ({reason}); restart the store server"
            )));
        }
        Ok(())
    }

    pub(crate) fn check_size(&self, bytes: usize) -> LiveResult<()> {
        if bytes > self.snapshot_limit {
            return Err(LiveWorldError::BadRequest(format!(
                "write refused: state and witness chain would be {bytes} bytes, limit is {}",
                self.snapshot_limit
            )));
        }
        Ok(())
    }

    pub(crate) fn draft(&self) -> Draft {
        let mut state = self.state.clone();
        state.next_vector_id = state.next_vector_id.max(self.next_free_vector_id);
        Draft {
            state,
            witness_chain: self.witness_chain.clone(),
            witness_root: self.witness_root,
            vectors: Vec::new(),
        }
    }

    /// Makes `draft` durable and then adopts it. On error the world, both in
    /// memory and as a reopen would see it, is unchanged.
    fn commit(&mut self, draft: Draft) -> LiveResult<()> {
        self.ensure_writable()?;
        let state_bytes = serde_json::to_vec(&draft.state)?;
        self.check_size(state_bytes.len() + draft.witness_chain.len())?;

        let mut ids = Vec::with_capacity(draft.vectors.len());
        let mut vectors = Vec::with_capacity(draft.vectors.len());
        let mut metadata = Vec::with_capacity(draft.vectors.len());
        for pending in draft.vectors {
            ids.push(pending.id);
            vectors.push(pending.vector);
            metadata.push(pending.metadata);
        }
        if !ids.is_empty() {
            let slices: Vec<&[f32]> = vectors.iter().map(Vec::as_slice).collect();
            self.store
                .ingest_batch_with_metadata(&slices, &ids, &metadata)?;
            self.next_free_vector_id = draft.state.next_vector_id;
        }

        let slot = 1 - self.slot;
        live_store::write_snapshot(
            &mut self.store,
            slot,
            &state_bytes,
            &draft.witness_chain,
            self.signing_key.as_ref(),
        )?;

        self.slot = slot;
        self.state = draft.state;
        self.witness_chain = draft.witness_chain;
        self.witness_root = draft.witness_root;
        self.store_is_signed = self.signing_key.is_some();
        for (id, vector) in ids.into_iter().zip(vectors) {
            self.diskann.upsert(id, vector);
        }
        self.compact_if_bloated();
        Ok(())
    }

    /// Rewrites the file once superseded snapshots are most of it.
    ///
    /// Every commit appends a whole copy of the world, so without this the file
    /// grows with the square of history. The commit that got here is already
    /// durable, so a failure is not that write's failure. It does stop later
    /// writes: the handle may no longer point at the file on disk.
    fn compact_if_bloated(&mut self) {
        // A COW child is left alone: its cluster maps are not rewritten here.
        if self.store.is_cow_child() {
            return;
        }
        let limit = self
            .compaction_floor
            .max(self.compacted_size.saturating_mul(COMPACTION_GROWTH));
        let size = |path: &Path| std::fs::metadata(path).map_or(0, |m| m.len());
        if size(&self.path) <= limit {
            return;
        }
        match self.store.compact() {
            Ok(_) => self.compacted_size = size(&self.path),
            Err(e) => {
                tracing::error!(path = %self.path.display(), error = %e, "compaction failed");
                self.compaction_error = Some(e.to_string());
            }
        }
    }

    /// Atomic Vercel Workflow v5 `events.create()` state transition persisted into `.rvf`.
    pub fn create_event(&mut self, input: CreateEventInput) -> LiveResult<CreateEventOutput> {
        let mut draft = self.draft();
        let output = draft.create_event(input)?;
        // `Some(0)` is a repeated resume: nothing was appended.
        if output.allocated != Some(0) {
            self.commit(draft)?;
        }
        Ok(output)
    }

    pub fn stream_write(
        &mut self,
        run_id: &str,
        name: &str,
        data_b64: String,
    ) -> LiveResult<usize> {
        let mut draft = self.draft();
        let (index, changed) = draft.stream_write(run_id, name, data_b64)?;
        if changed {
            self.commit(draft)?;
        }
        Ok(index)
    }

    pub fn stream_close(&mut self, run_id: &str, name: &str) -> LiveResult<()> {
        let mut draft = self.draft();
        if draft.stream_close(run_id, name)? {
            self.commit(draft)?;
        }
        Ok(())
    }

    /// Verifies what is on disk: digest, chain, root, signature, every record
    /// against the chain, and every vector against its text.
    pub fn verify_live(&self) -> LiveResult<LiveVerifyReport> {
        let expected = self.signing_key.as_ref().map(SigningKey::verifying_key);
        let on_disk = RvfStore::open_readonly(&self.path)?;
        let report = verify_store(&on_disk, &self.path, expected.as_ref())?;
        if report.witness_root_hex != hex::encode(self.witness_root) {
            return Err(LiveWorldError::Internal(
                "file on disk does not hold the world this server committed".into(),
            ));
        }
        Ok(report)
    }

    pub fn stats(&self) -> LiveWorldStats {
        let cow_stats = self.store.cow_stats();
        let file_size_bytes = std::fs::metadata(&self.path).map(|m| m.len()).unwrap_or(0);
        let event_count: usize = self.state.events_by_run.values().map(Vec::len).sum();
        let step_count: usize = self.state.steps_by_run.values().map(|m| m.len()).sum();

        LiveWorldStats {
            rvf_path: self.path.display().to_string(),
            file_id_hex: hex::encode(self.store.file_id()),
            parent_id_hex: hex::encode(self.store.parent_id()),
            lineage_depth: self.store.lineage_depth(),
            is_cow_child: self.store.is_cow_child(),
            cow_cluster_count: cow_stats.as_ref().map(|c| c.cluster_count).unwrap_or(0),
            cow_local_clusters: cow_stats
                .as_ref()
                .map(|c| c.local_cluster_count)
                .unwrap_or(0),
            run_count: self.state.runs.len(),
            event_count,
            step_count,
            hook_count: self.state.hooks.len(),
            stream_count: self.state.streams.len(),
            vector_count: self.state.vector_meta.len(),
            diskann_count: self.diskann.len(),
            diskann_built: self.diskann.is_built(),
            witness_entries: self.witness_chain.len() / WITNESS_ENTRY_SIZE,
            witness_root_hex: hex::encode(self.witness_root),
            file_size_bytes,
        }
    }

    pub fn close(self) -> Result<()> {
        self.store.close()?;
        Ok(())
    }
}
