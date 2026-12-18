#![forbid(unsafe_code)]
//! What a composed view needs to know about its writable tip, and the
//! `compact` guard. These are `BranchableMemory` internals split out of
//! `branchable_memory.rs` to keep that file from growing further.

use std::collections::HashSet;

use crate::branchable_memory::BranchableMemory;
use crate::error::{CowMemoryError, Result};
use crate::shake::Shake256;

/// Domain tag of the tip-base hash.
const TIP_BASE_DOMAIN: &[u8] = b"weftos.tip-base.v1\0";

impl BranchableMemory {
    /// Compaction is refused.
    ///
    /// `RvfStore::compact` rewrites a file in place. Every node in this
    /// lineage is, or is read by, a copy-on-write child of another node's
    /// file, and the upstream runtime does not yet make that safe (ADR-128
    /// upstream item U1; `delete` explains the related sticky-bitmap hazard).
    /// So this always returns [`CowMemoryError::CompactionBlockedUntilU1`] and
    /// touches nothing on disk. Reclaim space by promoting and starting a new
    /// lineage instead.
    ///
    /// # Errors
    ///
    /// Always [`CowMemoryError::CompactionBlockedUntilU1`].
    pub fn compact(&mut self) -> Result<()> {
        Err(CowMemoryError::CompactionBlockedUntilU1)
    }

    /// Every id this lineage decides for the layers beneath it: ids it holds a
    /// vector for in any node, plus ids any node tombstones.
    pub(crate) fn claimed_ids(&self) -> HashSet<u64> {
        let mut claimed = HashSet::new();
        for node in self.chain_priority_order() {
            claimed.extend(node.tombstones.iter().copied());
            claimed.extend(node.store.iter_vectors().map(|(id, _)| id));
        }
        claimed
    }

    /// An upper bound on how many vectors one query over this lineage can
    /// have to consider: the sum of every node's live vector count.
    pub(crate) fn candidate_bound(&self) -> usize {
        self.chain_priority_order()
            .iter()
            .map(|n| usize::try_from(n.store.status().total_vectors).unwrap_or(usize::MAX))
            .fold(0usize, usize::saturating_add)
    }

    /// Hash of this lineage's durable content: its `base` node and every
    /// inherited node, in order. The working node and checkpoints are the
    /// mutable tip and are deliberately left out, so the hash changes when
    /// the committed base changes (`promote`) and not on a turn's edits.
    ///
    /// Covers each node's live vectors (id and exact bits), text, tags and
    /// tombstones, sorted so it does not depend on iteration order, file
    /// paths, timestamps or checkpoint ordinals.
    pub(crate) fn durable_content_hash(&self) -> [u8; 32] {
        let mut h = Shake256::new();
        h.update(TIP_BASE_DOMAIN);
        h.update_u64(u64::from(self.opts.dimension));
        let durable = std::iter::once(&self.base).chain(self.inherited.iter());
        for node in durable {
            let mut vectors: Vec<(u64, &[f32])> = node.store.iter_vectors().collect();
            vectors.sort_unstable_by_key(|(id, _)| *id);
            h.update_u64(vectors.len() as u64);
            for (id, vector) in vectors {
                h.update_u64(id);
                for x in vector {
                    h.update(&x.to_bits().to_le_bytes());
                }
                let live = !node.tombstones.contains(&id);
                match node.texts.get(&id).filter(|_| live) {
                    Some(text) => {
                        h.update(&[1]);
                        h.update_u64(text.len() as u64);
                        h.update(text.as_bytes());
                    }
                    None => h.update(&[0]),
                }
                let mut tags: Vec<(&String, &String)> = node
                    .tags
                    .get(&id)
                    .filter(|_| live)
                    .map(|t| t.iter().collect())
                    .unwrap_or_default();
                tags.sort_unstable();
                h.update_u64(tags.len() as u64);
                for (key, value) in tags {
                    h.update_u64(key.len() as u64);
                    h.update(key.as_bytes());
                    h.update_u64(value.len() as u64);
                    h.update(value.as_bytes());
                }
            }
            let mut dead: Vec<u64> = node.tombstones.iter().copied().collect();
            dead.sort_unstable();
            h.update_u64(dead.len() as u64);
            for id in dead {
                h.update_u64(id);
            }
        }
        h.finalize()
    }
}
