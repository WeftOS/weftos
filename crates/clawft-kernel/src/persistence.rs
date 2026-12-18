//! Persistence helper for kernel state.
//!
//! Saves and restores the CausalGraph and HNSW index (plus an optional
//! ExoChain event) to a data directory as JSON — no external database.
//!
//! # ECC segment dual-write (migration step 2)
//!
//! The causal graph can also be written as an ECC `CausalGraphSnap` segment
//! (`0x56`, see [`crate::ecc_segment`]) next to the legacy JSON file. This is
//! opt-in per call through [`CausalGraphWrite::JsonAndEccSegment`]; the plain
//! [`save_causal_graph`] / [`save_all`] entry points keep writing JSON only.
//!
//! - The JSON file stays authoritative and is always written first. A failed
//!   segment write is logged and never fails or rolls back the JSON save.
//! - [`load_causal_graph`] prefers the segment when it is valid and not older
//!   than the JSON file, and otherwise falls back to JSON. If the JSON file is
//!   corrupt but an older valid segment exists, that segment is returned
//!   rather than an error. Freshness is decided by file modification time, so
//!   a filesystem with very coarse timestamps can serve a segment written in
//!   the same tick as a later JSON-only save.
//!
//! **Not wired in.** At d45a9751b nothing outside this file calls
//! `save_all`, `load_all` or `PersistenceConfig`; kernel boot and shutdown do
//! not use it, and there is no `Kernel::boot_with_state`. It is a tested
//! building block until a caller is added.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde::{Deserialize, Serialize};

use crate::causal::CausalGraph;
use crate::ecc_segment::{load_causal_graph_rvf, save_causal_graph_rvf};
use crate::hnsw_service::{HnswService, HnswServiceConfig};

/// Configuration for the persistence coordinator.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PersistenceConfig {
    /// Root directory for all persisted state.
    pub data_dir: PathBuf,
    /// If set, auto-save interval in seconds (for future use with a
    /// background timer).
    pub auto_save_interval_secs: Option<u64>,
}

impl Default for PersistenceConfig {
    fn default() -> Self {
        Self {
            data_dir: PathBuf::from(".weftos/state"),
            auto_save_interval_secs: None,
        }
    }
}

impl PersistenceConfig {
    /// Path for the causal graph snapshot.
    pub fn causal_graph_path(&self) -> PathBuf {
        self.data_dir.join("causal_graph.json")
    }

    /// Path for the ECC `CausalGraphSnap` segment copy of the causal graph.
    pub fn causal_graph_segment_path(&self) -> PathBuf {
        self.data_dir.join("causal_graph.ecc")
    }

    /// Path for the HNSW index snapshot.
    pub fn hnsw_index_path(&self) -> PathBuf {
        self.data_dir.join("hnsw_index.json")
    }

    /// Path for the ExoChain snapshot.
    pub fn chain_path(&self) -> PathBuf {
        self.data_dir.join("exochain.jsonl")
    }
}

/// Which on-disk forms a causal-graph save writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CausalGraphWrite {
    /// Legacy JSON file only. The default, and what [`save_causal_graph`] uses.
    #[default]
    JsonOnly,
    /// JSON file (authoritative, written first) plus an ECC `CausalGraphSnap`
    /// segment copy.
    JsonAndEccSegment,
}

/// Save the causal graph to the configured data directory (JSON only).
pub fn save_causal_graph(
    config: &PersistenceConfig,
    graph: &CausalGraph,
) -> Result<(), std::io::Error> {
    save_causal_graph_with(config, graph, CausalGraphWrite::JsonOnly)
}

/// Save the causal graph in the forms selected by `mode`.
///
/// The JSON file is written first and its error is returned as before. With
/// [`CausalGraphWrite::JsonAndEccSegment`] the segment copy is then written
/// best effort: a failure there is logged and the call still returns `Ok`,
/// because the authoritative JSON is already on disk. A segment left over from
/// an earlier save is ignored by [`load_causal_graph`] once the JSON file is
/// newer than it.
///
/// # Errors
///
/// Returns the JSON write error; segment write errors are not returned.
pub fn save_causal_graph_with(
    config: &PersistenceConfig,
    graph: &CausalGraph,
    mode: CausalGraphWrite,
) -> Result<(), std::io::Error> {
    graph.save_to_file(&config.causal_graph_path())?;
    if mode == CausalGraphWrite::JsonAndEccSegment {
        let path = config.causal_graph_segment_path();
        if let Err(e) = save_causal_graph_rvf(graph, &path) {
            tracing::warn!(
                path = %path.display(),
                error = %e,
                "ECC segment dual-write failed; the JSON snapshot was saved"
            );
        }
    }
    Ok(())
}

/// Modification time of `path`, or `None` when it cannot be read.
fn modified(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

/// Whether the legacy JSON file was written after the segment copy.
fn json_is_newer(json: &Path, segment: &Path) -> bool {
    matches!((modified(json), modified(segment)), (Some(j), Some(s)) if j > s)
}

/// Load a causal graph from the configured data directory.
///
/// Prefers the ECC segment copy when it is valid and not older than the JSON
/// file; falls back to JSON when the segment is missing, corrupt or stale.
/// When the JSON file is itself unreadable but a valid (older) segment exists,
/// the segment is returned. Returns a new empty graph if neither file exists.
///
/// # Errors
///
/// Returns an error only when no usable copy exists: the JSON file is corrupt
/// (or missing while a corrupt segment exists) and there is no valid segment.
pub fn load_causal_graph(config: &PersistenceConfig) -> Result<CausalGraph, std::io::Error> {
    let json_path = config.causal_graph_path();
    let segment_path = config.causal_graph_segment_path();

    let mut stale_segment = None;
    let mut segment_error = None;
    match load_causal_graph_rvf(&segment_path) {
        Ok(Some(graph)) if !json_is_newer(&json_path, &segment_path) => return Ok(graph),
        Ok(Some(graph)) => stale_segment = Some(graph),
        Ok(None) => {}
        Err(e) => {
            tracing::warn!(
                path = %segment_path.display(),
                error = %e,
                "ECC causal graph segment unreadable; falling back to JSON"
            );
            segment_error = Some(e);
        }
    }

    if !json_path.exists() {
        // A segment that exists but is unreadable is lost state, not "no state".
        return match segment_error {
            Some(e) => Err(e),
            None => Ok(CausalGraph::new()),
        };
    }
    match CausalGraph::load_from_file(&json_path) {
        Ok(graph) => Ok(graph),
        Err(e) => match stale_segment {
            Some(graph) => {
                tracing::warn!(
                    path = %json_path.display(),
                    error = %e,
                    "causal graph JSON unreadable; recovered from the older ECC segment"
                );
                Ok(graph)
            }
            None => Err(e),
        },
    }
}

/// Save the HNSW service state to the configured data directory.
pub fn save_hnsw(config: &PersistenceConfig, service: &HnswService) -> Result<(), std::io::Error> {
    service.save_to_file(&config.hnsw_index_path())
}

/// Load an HNSW service from the configured data directory.
///
/// Returns a new empty service if the file does not exist.
pub fn load_hnsw(config: &PersistenceConfig) -> Result<HnswService, std::io::Error> {
    let path = config.hnsw_index_path();
    if !path.exists() {
        return Ok(HnswService::new(HnswServiceConfig::default()));
    }
    HnswService::load_from_file(&path)
}

/// Save all kernel state to the configured data directory (JSON only).
pub fn save_all(
    config: &PersistenceConfig,
    graph: &CausalGraph,
    hnsw: &HnswService,
) -> Result<(), std::io::Error> {
    save_all_with(config, graph, hnsw, CausalGraphWrite::JsonOnly)
}

/// Save all kernel state, writing the causal graph in the forms selected by `mode`.
pub fn save_all_with(
    config: &PersistenceConfig,
    graph: &CausalGraph,
    hnsw: &HnswService,
    mode: CausalGraphWrite,
) -> Result<(), std::io::Error> {
    std::fs::create_dir_all(&config.data_dir)?;
    save_causal_graph_with(config, graph, mode)?;
    save_hnsw(config, hnsw)?;
    Ok(())
}

/// Save all kernel state, logging the event to the exochain.
#[cfg(feature = "exochain")]
pub fn save_all_with_chain(
    config: &PersistenceConfig,
    graph: &CausalGraph,
    hnsw: &HnswService,
    cm: &crate::chain::ChainManager,
) -> Result<(), std::io::Error> {
    cm.append(
        "persistence",
        crate::chain::EVENT_KIND_KERNEL_SAVE,
        Some(serde_json::json!({
            "data_dir": config.data_dir.display().to_string(),
            "node_count": graph.node_count(),
            "hnsw_count": hnsw.len(),
        })),
    );
    save_all(config, graph, hnsw)
}

/// Restore all kernel state from the configured data directory.
///
/// Components that have no saved state are returned as fresh instances.
pub fn load_all(config: &PersistenceConfig) -> Result<(CausalGraph, HnswService), std::io::Error> {
    let graph = load_causal_graph(config)?;
    let hnsw = load_hnsw(config)?;
    Ok((graph, hnsw))
}

/// Restore all kernel state, logging the event to the exochain.
#[cfg(feature = "exochain")]
pub fn load_all_with_chain(
    config: &PersistenceConfig,
    cm: &crate::chain::ChainManager,
) -> Result<(CausalGraph, HnswService), std::io::Error> {
    let result = load_all(config)?;
    cm.append(
        "persistence",
        crate::chain::EVENT_KIND_KERNEL_LOAD,
        Some(serde_json::json!({
            "data_dir": config.data_dir.display().to_string(),
            "node_count": result.0.node_count(),
            "hnsw_count": result.1.len(),
        })),
    );
    Ok(result)
}

// ── Tests ────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp_config() -> PersistenceConfig {
        // A unique, not-yet-existing data dir inside a fresh temp dir. A
        // timestamp name collided under parallel nextest on macOS, whose
        // clock is microsecond-grained.
        let dir = tempfile::tempdir()
            .expect("temp dir")
            .keep()
            .join("weftos_persist_test");
        PersistenceConfig {
            data_dir: dir,
            auto_save_interval_secs: None,
        }
    }

    #[test]
    fn config_paths() {
        let cfg = PersistenceConfig {
            data_dir: PathBuf::from("/tmp/test"),
            auto_save_interval_secs: None,
        };
        assert_eq!(
            cfg.causal_graph_path(),
            PathBuf::from("/tmp/test/causal_graph.json")
        );
        assert_eq!(
            cfg.hnsw_index_path(),
            PathBuf::from("/tmp/test/hnsw_index.json")
        );
        assert_eq!(cfg.chain_path(), PathBuf::from("/tmp/test/exochain.jsonl"));
    }

    #[test]
    fn load_missing_returns_defaults() {
        let cfg = tmp_config();
        let graph = load_causal_graph(&cfg).unwrap();
        assert_eq!(graph.node_count(), 0);
        let hnsw = load_hnsw(&cfg).unwrap();
        assert!(hnsw.is_empty());
    }

    #[test]
    fn save_and_load_all_roundtrip() {
        let cfg = tmp_config();

        let graph = CausalGraph::new();
        let a = graph.add_node("A".into(), serde_json::json!({"x": 1}));
        let b = graph.add_node("B".into(), serde_json::json!({}));
        graph.link(a, b, crate::causal::CausalEdgeType::Causes, 0.9, 100, 1);

        let hnsw = HnswService::new(HnswServiceConfig::default());
        hnsw.insert(
            "v1".into(),
            vec![1.0, 0.0, 0.0],
            serde_json::json!({"tag": "first"}),
        );

        save_all(&cfg, &graph, &hnsw).unwrap();

        let (loaded_graph, loaded_hnsw) = load_all(&cfg).unwrap();
        assert_eq!(loaded_graph.node_count(), 2);
        assert_eq!(loaded_graph.edge_count(), 1);
        assert_eq!(loaded_hnsw.len(), 1);

        // Cleanup.
        let _ = std::fs::remove_dir_all(&cfg.data_dir);
    }

    // ── ECC segment dual-write (migration step 2) ────────────────────

    fn dual_config(dir: &tempfile::TempDir) -> PersistenceConfig {
        PersistenceConfig {
            data_dir: dir.path().join("state"),
            auto_save_interval_secs: None,
        }
    }

    fn graph_with(labels: &[&str]) -> CausalGraph {
        let graph = CausalGraph::new();
        let mut prev = None;
        for label in labels {
            let id = graph.add_node((*label).into(), serde_json::json!({"l": label}));
            if let Some(p) = prev {
                graph.link(p, id, crate::causal::CausalEdgeType::Causes, 0.9, 1, 1);
            }
            prev = Some(id);
        }
        graph
    }

    fn set_mtime(path: &Path, when: SystemTime) {
        std::fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(when)
            .unwrap();
    }

    fn save_dual(cfg: &PersistenceConfig, graph: &CausalGraph) {
        save_causal_graph_with(cfg, graph, CausalGraphWrite::JsonAndEccSegment).unwrap();
    }

    #[test]
    fn default_save_writes_json_only() {
        let dir = tempfile::TempDir::new().unwrap();
        let cfg = dual_config(&dir);
        save_causal_graph(&cfg, &graph_with(&["A", "B"])).unwrap();
        assert!(cfg.causal_graph_path().exists());
        assert!(!cfg.causal_graph_segment_path().exists());
        assert_eq!(CausalGraphWrite::default(), CausalGraphWrite::JsonOnly);
        assert_eq!(load_causal_graph(&cfg).unwrap().node_count(), 2);
    }

    #[test]
    fn dual_write_roundtrip_writes_both_and_loads_the_same_graph() {
        let dir = tempfile::TempDir::new().unwrap();
        let cfg = dual_config(&dir);
        let graph = graph_with(&["A", "B", "C"]);
        let hnsw = HnswService::new(HnswServiceConfig::default());
        save_all_with(&cfg, &graph, &hnsw, CausalGraphWrite::JsonAndEccSegment).unwrap();
        assert!(cfg.causal_graph_path().exists());
        assert!(cfg.causal_graph_segment_path().exists());

        let (loaded, _) = load_all(&cfg).unwrap();
        assert_eq!(loaded.node_count(), 3);
        assert_eq!(loaded.edge_count(), 2);
        // The JSON copy alone is also complete (legacy readers keep working).
        let json_only = CausalGraph::load_from_file(&cfg.causal_graph_path()).unwrap();
        assert_eq!(json_only.node_count(), 3);
    }

    #[test]
    fn valid_segment_is_preferred_over_json() {
        let dir = tempfile::TempDir::new().unwrap();
        let cfg = dual_config(&dir);
        save_dual(&cfg, &graph_with(&["A", "B", "C"]));

        // Replace the JSON with a different, valid, single-node graph and mark
        // it older than the segment: the segment must win.
        graph_with(&["only"])
            .save_to_file(&cfg.causal_graph_path())
            .unwrap();
        let seg_time = modified(&cfg.causal_graph_segment_path()).unwrap();
        set_mtime(
            &cfg.causal_graph_path(),
            seg_time - std::time::Duration::from_secs(10),
        );
        assert_eq!(load_causal_graph(&cfg).unwrap().node_count(), 3);
    }

    #[test]
    fn stale_segment_is_ignored_after_a_json_only_save() {
        let dir = tempfile::TempDir::new().unwrap();
        let cfg = dual_config(&dir);
        save_dual(&cfg, &graph_with(&["A", "B"]));
        let seg_time = modified(&cfg.causal_graph_segment_path()).unwrap();

        // Later JSON-only save of a bigger graph; do not touch the segment.
        save_causal_graph(&cfg, &graph_with(&["A", "B", "C", "D"])).unwrap();
        set_mtime(
            &cfg.causal_graph_path(),
            seg_time + std::time::Duration::from_secs(10),
        );
        assert_eq!(load_causal_graph(&cfg).unwrap().node_count(), 4);
    }

    #[test]
    fn missing_segment_falls_back_to_json() {
        let dir = tempfile::TempDir::new().unwrap();
        let cfg = dual_config(&dir);
        save_dual(&cfg, &graph_with(&["A", "B"]));
        std::fs::remove_file(cfg.causal_graph_segment_path()).unwrap();
        assert_eq!(load_causal_graph(&cfg).unwrap().node_count(), 2);
    }

    #[test]
    fn corrupt_segment_falls_back_to_json() {
        let dir = tempfile::TempDir::new().unwrap();
        let cfg = dual_config(&dir);
        save_dual(&cfg, &graph_with(&["A", "B"]));
        let good = std::fs::read(cfg.causal_graph_segment_path()).unwrap();

        let mut flipped = good.clone();
        let last = flipped.len() - 2;
        flipped[last] ^= 0x01;
        let cases: [(&str, Vec<u8>); 4] = [
            ("garbage", b"{{{{not a segment".to_vec()),
            ("empty", Vec::new()),
            ("truncated", good[..good.len() / 2].to_vec()),
            ("flipped byte", flipped),
        ];
        for (name, bytes) in cases {
            std::fs::write(cfg.causal_graph_segment_path(), &bytes).unwrap();
            // Keep the segment newer than the JSON so only validity is under test.
            let json_time = modified(&cfg.causal_graph_path()).unwrap();
            set_mtime(
                &cfg.causal_graph_segment_path(),
                json_time + std::time::Duration::from_secs(10),
            );
            let loaded = load_causal_graph(&cfg).unwrap_or_else(|e| panic!("{name}: {e}"));
            assert_eq!(loaded.node_count(), 2, "{name}");
        }
    }

    #[test]
    fn corrupt_json_recovers_from_the_older_segment() {
        let dir = tempfile::TempDir::new().unwrap();
        let cfg = dual_config(&dir);
        save_dual(&cfg, &graph_with(&["A", "B", "C"]));
        // A truncated JSON rewrite is newer than the segment and unreadable.
        std::fs::write(cfg.causal_graph_path(), b"{\"next_node_id\":5,\"nodes\":").unwrap();
        let seg_time = modified(&cfg.causal_graph_segment_path()).unwrap();
        set_mtime(
            &cfg.causal_graph_path(),
            seg_time + std::time::Duration::from_secs(10),
        );
        assert_eq!(load_causal_graph(&cfg).unwrap().node_count(), 3);
    }

    #[test]
    fn both_copies_corrupt_is_an_error_not_a_panic() {
        let dir = tempfile::TempDir::new().unwrap();
        let cfg = dual_config(&dir);
        save_dual(&cfg, &graph_with(&["A"]));
        std::fs::write(cfg.causal_graph_path(), b"{{{{").unwrap();
        std::fs::write(cfg.causal_graph_segment_path(), b"WEFTECC1junk").unwrap();
        let err = load_causal_graph(&cfg).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
    }

    #[test]
    fn corrupt_segment_with_no_json_is_an_error_not_an_empty_graph() {
        let dir = tempfile::TempDir::new().unwrap();
        let cfg = dual_config(&dir);
        std::fs::create_dir_all(&cfg.data_dir).unwrap();
        std::fs::write(cfg.causal_graph_segment_path(), b"not a segment").unwrap();
        let err = load_causal_graph(&cfg).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
    }

    #[test]
    fn failed_segment_write_never_loses_the_json_snapshot() {
        let dir = tempfile::TempDir::new().unwrap();
        let cfg = dual_config(&dir);
        std::fs::create_dir_all(&cfg.data_dir).unwrap();
        // A directory where the segment file belongs makes the rename fail.
        std::fs::create_dir(cfg.causal_graph_segment_path()).unwrap();

        save_dual(&cfg, &graph_with(&["A", "B", "C"]));
        let json_only = CausalGraph::load_from_file(&cfg.causal_graph_path()).unwrap();
        assert_eq!(json_only.node_count(), 3);
        // The unreadable segment path is skipped and the load falls back to JSON.
        assert_eq!(load_causal_graph(&cfg).unwrap().node_count(), 3);
    }

    // ── Corrupt file recovery ───────────────────────────────────────

    #[test]
    fn corrupt_causal_graph_file_returns_error() {
        let cfg = tmp_config();
        std::fs::create_dir_all(&cfg.data_dir).unwrap();

        // Write garbage bytes to the causal graph file.
        std::fs::write(cfg.causal_graph_path(), b"{{{{not json at all!").unwrap();

        let result = load_causal_graph(&cfg);
        assert!(result.is_err(), "loading corrupt causal graph should fail");
        let err = result.unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);

        let _ = std::fs::remove_dir_all(&cfg.data_dir);
    }

    #[test]
    fn corrupt_hnsw_file_returns_error() {
        let cfg = tmp_config();
        std::fs::create_dir_all(&cfg.data_dir).unwrap();

        // Write garbage bytes to the HNSW file.
        std::fs::write(cfg.hnsw_index_path(), b"\x00\x01\x02binary garbage").unwrap();

        let result = load_hnsw(&cfg);
        assert!(result.is_err(), "loading corrupt HNSW index should fail");
        let err = result.unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);

        let _ = std::fs::remove_dir_all(&cfg.data_dir);
    }

    #[test]
    fn truncated_json_returns_error() {
        let cfg = tmp_config();
        std::fs::create_dir_all(&cfg.data_dir).unwrap();

        // Write truncated but plausible JSON.
        std::fs::write(cfg.causal_graph_path(), b"{\"next_node_id\":5,\"nodes\":").unwrap();

        let result = load_causal_graph(&cfg);
        assert!(result.is_err(), "loading truncated JSON should fail");

        let _ = std::fs::remove_dir_all(&cfg.data_dir);
    }

    #[test]
    fn empty_file_returns_error() {
        let cfg = tmp_config();
        std::fs::create_dir_all(&cfg.data_dir).unwrap();

        // Write zero-length file.
        std::fs::write(cfg.causal_graph_path(), b"").unwrap();

        let result = load_causal_graph(&cfg);
        assert!(result.is_err(), "loading empty file should fail");

        let _ = std::fs::remove_dir_all(&cfg.data_dir);
    }

    // ── Concurrent write handling ───────────────────────────────────

    #[test]
    fn concurrent_saves_do_not_corrupt() {
        let cfg = tmp_config();
        std::fs::create_dir_all(&cfg.data_dir).unwrap();

        let graph = CausalGraph::new();
        for i in 0..100 {
            graph.add_node(format!("node-{i}"), serde_json::json!({"i": i}));
        }
        let hnsw = HnswService::new(HnswServiceConfig::default());
        for i in 0..50 {
            hnsw.insert(
                format!("v{i}"),
                vec![i as f32, 0.0, 0.0],
                serde_json::json!({}),
            );
        }

        // Save from two threads simultaneously.
        let cfg1 = cfg.clone();
        let cfg2 = cfg.clone();
        let graph_ref = &graph;
        let hnsw_ref = &hnsw;

        std::thread::scope(|s| {
            let h1 = s.spawn(|| save_all(&cfg1, graph_ref, hnsw_ref));
            let h2 = s.spawn(|| save_all(&cfg2, graph_ref, hnsw_ref));

            // Both saves should succeed (last-writer-wins on file I/O).
            h1.join().unwrap().unwrap();
            h2.join().unwrap().unwrap();
        });

        // The resulting files should be loadable.
        let (loaded_graph, loaded_hnsw) = load_all(&cfg).unwrap();
        assert_eq!(loaded_graph.node_count(), 100);
        assert_eq!(loaded_hnsw.len(), 50);

        let _ = std::fs::remove_dir_all(&cfg.data_dir);
    }

    // ── Disk-full / read-only simulation ────────────────────────────

    #[test]
    fn save_to_nonexistent_deep_path_creates_dirs() {
        let cfg = PersistenceConfig {
            data_dir: std::env::temp_dir()
                .join(format!(
                    "weftos_deep_{}",
                    std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .unwrap()
                        .as_nanos()
                ))
                .join("a")
                .join("b")
                .join("c"),
            auto_save_interval_secs: None,
        };

        let graph = CausalGraph::new();
        let hnsw = HnswService::new(HnswServiceConfig::default());

        // save_all creates intermediate directories.
        save_all(&cfg, &graph, &hnsw).unwrap();
        assert!(cfg.causal_graph_path().exists());

        let _ = std::fs::remove_dir_all(
            cfg.data_dir
                .parent()
                .unwrap()
                .parent()
                .unwrap()
                .parent()
                .unwrap(),
        );
    }

    #[test]
    fn save_to_readonly_dir_fails() {
        // Create a directory, then make it read-only.
        let base = std::env::temp_dir().join(format!(
            "weftos_ro_{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&base).unwrap();

        // Set directory permissions to read-only.
        let mut perms = std::fs::metadata(&base).unwrap().permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        perms.set_readonly(true);
        std::fs::set_permissions(&base, perms.clone()).unwrap();

        let cfg = PersistenceConfig {
            data_dir: base.join("state"),
            auto_save_interval_secs: None,
        };

        let graph = CausalGraph::new();
        let hnsw = HnswService::new(HnswServiceConfig::default());

        let result = save_all(&cfg, &graph, &hnsw);
        assert!(result.is_err(), "saving to read-only dir should fail");

        // Restore permissions for cleanup (test teardown only — we must make the
        // temp dir writable again to delete it).
        #[allow(clippy::permissions_set_readonly_false)]
        perms.set_readonly(false);
        let _ = std::fs::set_permissions(&base, perms);
        let _ = std::fs::remove_dir_all(&base);
    }

    // ── Large data roundtrip ────────────────────────────────────────

    #[test]
    fn save_load_roundtrip_large_graph() {
        let cfg = tmp_config();

        let graph = CausalGraph::new();
        let mut node_ids = Vec::with_capacity(1000);
        for i in 0..1000 {
            let nid = graph.add_node(
                format!("node-{i}"),
                serde_json::json!({"index": i, "data": "x".repeat(50)}),
            );
            node_ids.push(nid);
        }

        // Create edges between consecutive nodes.
        for window in node_ids.windows(2) {
            graph.link(
                window[0],
                window[1],
                crate::causal::CausalEdgeType::Follows,
                0.8,
                window[0],
                0,
            );
        }

        let hnsw = HnswService::new(HnswServiceConfig::default());
        for i in 0..1000 {
            hnsw.insert(
                format!("vec-{i}"),
                vec![i as f32, (i * 2) as f32, (i * 3) as f32],
                serde_json::json!({"i": i}),
            );
        }

        save_all(&cfg, &graph, &hnsw).unwrap();

        let (loaded_graph, loaded_hnsw) = load_all(&cfg).unwrap();
        assert_eq!(loaded_graph.node_count(), 1000);
        assert_eq!(loaded_graph.edge_count(), 999);
        assert_eq!(loaded_hnsw.len(), 1000);

        let _ = std::fs::remove_dir_all(&cfg.data_dir);
    }

    #[test]
    fn save_load_roundtrip_preserves_node_data() {
        let cfg = tmp_config();

        let graph = CausalGraph::new();
        let nid = graph.add_node(
            "important-node".into(),
            serde_json::json!({"key": "value", "nested": {"a": [1,2,3]}}),
        );

        let hnsw = HnswService::new(HnswServiceConfig::default());

        save_all(&cfg, &graph, &hnsw).unwrap();

        let (loaded_graph, _) = load_all(&cfg).unwrap();
        assert_eq!(loaded_graph.node_count(), 1);
        // Verify the node data is intact by checking we can retrieve by ID.
        let nodes = loaded_graph.get_node(nid);
        assert!(
            nodes.is_some(),
            "loaded graph should contain the saved node"
        );
        assert_eq!(nodes.unwrap().label, "important-node");

        let _ = std::fs::remove_dir_all(&cfg.data_dir);
    }

    #[test]
    fn double_save_load_is_idempotent() {
        let cfg = tmp_config();

        let graph = CausalGraph::new();
        graph.add_node("A".into(), serde_json::json!({}));
        let hnsw = HnswService::new(HnswServiceConfig::default());

        save_all(&cfg, &graph, &hnsw).unwrap();
        save_all(&cfg, &graph, &hnsw).unwrap();

        let (loaded, _) = load_all(&cfg).unwrap();
        assert_eq!(loaded.node_count(), 1);

        let _ = std::fs::remove_dir_all(&cfg.data_dir);
    }
}
