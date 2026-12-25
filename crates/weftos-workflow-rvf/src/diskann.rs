use std::collections::HashMap;

use ruvector_diskann::{DiskAnnConfig, DiskAnnIndex};

/// Live Vamana-graph DiskANN index synced with an `.rvf` container's vector corpus.
///
/// Uses `ruvector-diskann` (Vamana graph + alpha-robust pruning) when the corpus has
/// at least 2 vectors, falling back gracefully to exact normalized cosine scan for
/// tiny 0..=1 vector containers.
pub struct LiveDiskAnnIndex {
    dim: usize,
    vectors: HashMap<u64, Vec<f32>>,
    index: Option<DiskAnnIndex>,
    dirty: bool,
}

impl LiveDiskAnnIndex {
    pub fn new(dim: usize) -> Self {
        Self {
            dim,
            vectors: HashMap::new(),
            index: None,
            dirty: false,
        }
    }

    pub fn upsert(&mut self, vector_id: u64, vector: Vec<f32>) {
        if vector.len() != self.dim {
            return;
        }
        self.vectors.insert(vector_id, vector);
        self.dirty = true;
    }

    pub fn len(&self) -> usize {
        self.vectors.len()
    }

    pub fn is_empty(&self) -> bool {
        self.vectors.is_empty()
    }

    pub fn is_built(&self) -> bool {
        self.index.is_some() && !self.dirty
    }

    pub fn rebuild_if_dirty(&mut self) {
        if !self.dirty && self.index.is_some() {
            return;
        }
        if self.vectors.len() < 2 {
            self.index = None;
            self.dirty = false;
            return;
        }

        let cfg = DiskAnnConfig {
            dim: self.dim,
            max_degree: 32.min(self.vectors.len().saturating_sub(1).max(2)),
            build_beam: 64,
            search_beam: 64,
            alpha: 1.2,
            pq_subspaces: 0,
            pq_iterations: 10,
            storage_path: None,
        };

        let mut idx = DiskAnnIndex::new(cfg);
        let entries: Vec<(String, Vec<f32>)> = self
            .vectors
            .iter()
            .map(|(id, vec)| (id.to_string(), vec.clone()))
            .collect();

        if idx.insert_batch(entries).is_ok() && idx.build().is_ok() {
            self.index = Some(idx);
        } else {
            self.index = None;
        }
        self.dirty = false;
    }

    /// Searches using the Vamana DiskANN graph, returning `(vector_id, cosine_distance)` pairs.
    /// Since all embeddings are L2-normalized, `cosine_distance = l2_squared / 2.0`.
    pub fn search(&mut self, query: &[f32], top_k: usize) -> Vec<(u64, f32)> {
        if self.vectors.is_empty() || query.len() != self.dim {
            return Vec::new();
        }

        self.rebuild_if_dirty();
        let k = top_k.max(1).min(self.vectors.len());

        if let Some(ref idx) = self.index {
            if let Ok(results) = idx.search(query, k) {
                let mut mapped: Vec<(u64, f32)> = results
                    .into_iter()
                    .filter_map(|r| {
                        let id = r.id.parse::<u64>().ok()?;
                        // Convert squared L2 on unit vectors to cosine distance [0, 2]
                        let cos_dist = (r.distance * 0.5).clamp(0.0, 2.0);
                        Some((id, cos_dist))
                    })
                    .collect();
                mapped.sort_by(|a, b| a.1.total_cmp(&b.1));
                return mapped;
            }
        }

        // Exact fallback for 1-vector store or if Vamana build was skipped
        let mut scored: Vec<(u64, f32)> = self
            .vectors
            .iter()
            .map(|(&id, vec)| {
                let dot: f32 = vec.iter().zip(query.iter()).map(|(a, b)| a * b).sum();
                (id, (1.0 - dot).clamp(0.0, 2.0))
            })
            .collect();
        scored.sort_by(|a, b| a.1.total_cmp(&b.1));
        scored.truncate(k);
        scored
    }
}
