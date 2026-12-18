#![forbid(unsafe_code)]
//! [`ComposedMemory::query`]: the T3 precedence rules, evaluated exactly.
//!
//! # Why it widens
//!
//! Each layer answers "my nearest `m`". A hit is only visible if no layer
//! above claims its id (a vector there shadows it, a tombstone hides it), so
//! hidden hits eat into `m`, and a layer cut off at `m` might still hold a
//! nearer visible vector than the one that ranks `k`-th. Rather than guess an
//! overscan, the query widens until it can prove the answer:
//!
//! - a layer that returned fewer than `m` hits (or whose size is `<= m`) is
//!   *complete*: it has nothing more to give;
//! - a layer cut off at `m` has a *frontier*, the distance of its farthest
//!   returned hit; everything it did not return is at least that far;
//! - the merged top `k` is final when it has `k` entries and its `k`-th
//!   distance is **strictly** below every frontier (strictly, so an unreturned
//!   tie cannot outrank it by layer or id), or when every layer is complete.
//!
//! Otherwise `m` doubles. The tip's candidate pool is made complete up front
//! (see [`BranchableMemory::candidate_bound`]) because its own per-node
//! overscan is not something this layer can see into.
//!
//! The result is exact relative to what each store's own `query` returns. A
//! store above the HNSW threshold (1,024 vectors) answers approximately; this
//! layer adds no loss on top of that.

use crate::compose::{ComposedHit, ComposedMemory};
use crate::error::{CowMemoryError, Result};
use crate::normalize::l2_normalize;

/// A visible candidate before ranking: `(distance, layer, id)`.
struct Candidate {
    distance: f32,
    layer: usize,
    id: u64,
}

impl ComposedMemory {
    /// The `k` nearest visible vectors to `vector`, under the precedence and
    /// ordering rules in the module docs of [`crate::compose`].
    ///
    /// # Errors
    ///
    /// [`CowMemoryError::DimensionMismatch`] if `vector` has the wrong length,
    /// plus RVF errors from the underlying stores.
    pub fn query(&self, vector: &[f32], k: usize) -> Result<Vec<ComposedHit>> {
        let dim = usize::from(self.embedder.dimension());
        if vector.len() != dim {
            return Err(CowMemoryError::DimensionMismatch {
                expected: dim,
                got: vector.len(),
            });
        }
        if k == 0 {
            return Ok(Vec::new());
        }
        let normalized = l2_normalize(vector);
        let tip_claims = self.tip.claimed_ids();
        let tip_bound = self.tip.candidate_bound();
        let largest_sealed = self.layers.iter().map(|l| l.vector_count()).max();
        let widest = tip_bound.max(largest_sealed.unwrap_or(0));

        let mut m = k.saturating_mul(4).max(8);
        loop {
            let (mut candidates, frontiers) =
                self.gather(vector, &normalized, m, &tip_claims, tip_bound)?;
            candidates.sort_by(|a, b| {
                a.distance
                    .total_cmp(&b.distance)
                    .then(a.layer.cmp(&b.layer))
                    .then(a.id.cmp(&b.id))
            });
            let settled = match candidates.get(k - 1) {
                Some(kth) => frontiers.iter().all(|f| kth.distance < *f),
                None => frontiers.is_empty(),
            };
            if settled || m >= widest.saturating_mul(2).max(8) {
                candidates.truncate(k);
                return Ok(candidates.into_iter().map(|c| self.hit(c)).collect());
            }
            m = m.saturating_mul(2);
        }
    }

    /// Every layer's visible hits at width `m`, plus the frontier distance of
    /// each layer that was cut off.
    fn gather(
        &self,
        raw: &[f32],
        normalized: &[f32],
        m: usize,
        tip_claims: &std::collections::HashSet<u64>,
        tip_bound: usize,
    ) -> Result<(Vec<Candidate>, Vec<f32>)> {
        let mut candidates = Vec::new();
        let mut frontiers = Vec::new();

        // Tip (layer 0): its pool is complete at this width, and everything it
        // returns is visible by definition.
        let m_tip = m.max(tip_bound.div_ceil(4));
        let tip_hits = self.tip.query(raw, m_tip)?;
        if tip_hits.len() >= m_tip
            && m_tip < tip_bound
            && let Some(last) = tip_hits.last()
        {
            frontiers.push(last.distance);
        }
        candidates.extend(tip_hits.iter().map(|h| Candidate {
            distance: h.distance,
            layer: 0,
            id: h.id,
        }));

        for (i, layer) in self.layers.iter().enumerate() {
            let hits = layer.nearest(normalized, m)?;
            let farthest = hits.iter().map(|(_, d)| *d).max_by(|a, b| a.total_cmp(b));
            if hits.len() >= m
                && m < layer.vector_count()
                && let Some(farthest) = farthest
            {
                frontiers.push(farthest);
            }
            for (id, distance) in hits {
                if tip_claims.contains(&id) || self.layers[..i].iter().any(|above| above.claims(id))
                {
                    continue;
                }
                candidates.push(Candidate {
                    distance,
                    layer: i + 1,
                    id,
                });
            }
        }
        Ok((candidates, frontiers))
    }

    fn hit(&self, c: Candidate) -> ComposedHit {
        let (text, tags) = match c.layer.checked_sub(1) {
            None => (
                self.tip.text(c.id).map(str::to_owned),
                self.tip.tags(c.id).cloned(),
            ),
            Some(i) => (
                self.layers[i].text(c.id).map(str::to_owned),
                self.layers[i].tags(c.id).cloned(),
            ),
        };
        ComposedHit {
            id: c.id,
            distance: c.distance,
            layer: c.layer,
            text,
            tags: tags.unwrap_or_default(),
        }
    }
}
