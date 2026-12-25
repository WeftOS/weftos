//! Copy-on-write branching of a live world.

use std::fs;
use std::path::{Path, PathBuf};

use chrono::Utc;
use rvf_runtime::RvfStore;
use serde_json::json;

use crate::live_store::write_snapshot;
use crate::live_types::{CowBranchReport, LiveResult, LiveWorldError};
use crate::live_verify::WITNESS_TYPE_COW_BRANCH;
use crate::live_world::LiveRvfWorld;

/// Room kept for the branch record when checking the size limit up front.
const BRANCH_RECORD_BYTES: usize = 4096;

fn internal(e: std::io::Error) -> LiveWorldError {
    LiveWorldError::Internal(e.to_string())
}

fn directory_of(path: &Path) -> &Path {
    path.parent()
        .filter(|d| !d.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
}

impl LiveRvfWorld {
    /// Accepts only a new `.rvf` file directly inside the live store's directory.
    ///
    /// `child_path` can come from an HTTP request, so it is never deleted,
    /// overwritten or allowed to reach outside that directory.
    fn checked_child_path(&self, child_path: &Path) -> LiveResult<PathBuf> {
        let bad = |reason: &str| LiveWorldError::BadRequest(format!("childPath {reason}"));
        if child_path.extension().is_none_or(|e| e != "rvf") {
            return Err(bad("must name a .rvf file"));
        }
        let name = child_path
            .file_name()
            .ok_or_else(|| bad("must name a .rvf file"))?;
        let live_dir = fs::canonicalize(directory_of(self.path())).map_err(internal)?;
        let child_dir = fs::canonicalize(directory_of(child_path))
            .map_err(|_| bad("is in a directory that does not exist"))?;
        if child_dir != live_dir {
            return Err(bad("must be in the same directory as the live store"));
        }
        let target = live_dir.join(name);
        // `symlink_metadata` also sees a dangling symlink.
        if target.symlink_metadata().is_ok() {
            return Err(LiveWorldError::EntityConflict(format!(
                "childPath already exists, refusing to overwrite: {}",
                child_path.display()
            )));
        }
        Ok(target)
    }

    /// Creates a COW child `.rvf` next to the live file, sharing the parent's
    /// vector clusters and carrying its complete state and witness chain.
    ///
    /// Depth is capped at 1 until `rvf-runtime` supports depth-2 COW branches.
    ///
    /// # Errors
    ///
    /// Refuses a `child_path` that exists, is not a `.rvf` file, or is outside
    /// the live store's directory; a branch of a branch; and a signed store
    /// opened without its signing key.
    pub fn branch_cow(&mut self, child_path: &Path) -> LiveResult<CowBranchReport> {
        if self.store().lineage_depth() >= 1 {
            return Err(LiveWorldError::BadRequest(
                "COW branching from a depth-1 COW child is guarded until upstream rvf-runtime U5a lands; branch from the root .rvf container instead".into(),
            ));
        }
        self.ensure_writable()?;
        let target = self.checked_child_path(child_path)?;
        let mut draft = self.draft();
        self.check_size(
            serde_json::to_vec(&draft.state)?.len()
                + draft.witness_chain.len()
                + BRANCH_RECORD_BYTES,
        )?;

        // Branch from an immutable checkpoint, not the live file: `rvf-runtime`
        // checks the parent's manifest hash when it opens a child, and the live
        // parent keeps changing.
        let base_dir = directory_of(self.path()).join(".rvf-bases");
        fs::create_dir_all(&base_dir).map_err(internal)?;
        let base_name = format!(
            "base_{}_{}",
            &hex::encode(self.store().file_id())[..16],
            &hex::encode(draft.witness_root)[..16]
        );
        let base_path = base_dir.join(format!("{base_name}.rvf"));
        if !base_path.exists() {
            let tmp = base_dir.join(format!("{base_name}.rvf.tmp.{}", std::process::id()));
            fs::copy(self.path(), &tmp).map_err(internal)?;
            fs::rename(&tmp, &base_path).map_err(internal)?;
        }

        let base_store = RvfStore::open_readonly(&base_path)?;
        let parent_file_id = *base_store.file_id();
        // Creates the file with `create_new`, so it cannot replace anything.
        let mut child_store = base_store.branch(&target)?;
        let _ = base_store.close();

        let now = Utc::now();
        let record = json!({
            "type": "cow_branch",
            "parentFileId": hex::encode(parent_file_id),
            "childFileId": hex::encode(child_store.file_id()),
            "lineageDepth": child_store.lineage_depth(),
            "branchedAt": now,
        });
        draft.append_witness(&serde_json::to_vec(&record)?, WITNESS_TYPE_COW_BRANCH, now);
        draft.state.branches.push(record);

        let written = serde_json::to_vec(&draft.state)
            .map_err(LiveWorldError::from)
            .and_then(|state| {
                write_snapshot(
                    &mut child_store,
                    0,
                    &state,
                    &draft.witness_chain,
                    self.signing_key(),
                )
                .map_err(LiveWorldError::from)
            });
        if let Err(e) = written {
            drop(child_store);
            // Only the file this call just created.
            let _ = fs::remove_file(&target);
            return Err(e);
        }

        let child_file_id = *child_store.file_id();
        let lineage_depth = child_store.lineage_depth();
        let is_cow_child = child_store.is_cow_child();
        let cow_stats = child_store.cow_stats();
        child_store.close()?;

        let stats = self.stats();
        Ok(CowBranchReport {
            parent_path: self.path().display().to_string(),
            child_path: child_path.display().to_string(),
            parent_file_id_hex: hex::encode(parent_file_id),
            child_file_id_hex: hex::encode(child_file_id),
            lineage_depth,
            is_cow_child,
            inherited_runs: stats.run_count,
            inherited_events: stats.event_count,
            inherited_vectors: stats.vector_count,
            witness_root_hex: hex::encode(draft.witness_root),
            cow_cluster_count: cow_stats.as_ref().map(|c| c.cluster_count).unwrap_or(0),
            cow_local_clusters: cow_stats
                .as_ref()
                .map(|c| c.local_cluster_count)
                .unwrap_or(0),
        })
    }
}
