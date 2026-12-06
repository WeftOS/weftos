//! Bounded audit of leaf frames wedged at the head of a journal.
//!
//! A non-terminal refusal leaves the frame uncommitted and the leaf retries
//! it on every reconnect, so the same wedge would be logged and chained on
//! each attempt. [`StuckFrames`] chains it once per (leaf, seq) per window,
//! and within a [`RefusalBudget`]: a leaf holds its own key, so a faulty or
//! hostile one could otherwise sign a fresh seq per frame and grow the
//! chain without limit.

use std::num::NonZeroUsize;
use std::time::Duration;

use weftos_leaf_types::link::SignedPublish;

use crate::refusal_budget::RefusalBudget;
use crate::substrate_signed::KeyedDedup;

/// (leaf, seq) pairs remembered; one stuck head per enrolled leaf is the
/// normal case.
const CAPACITY: NonZeroUsize = NonZeroUsize::new(1024).expect("1024 > 0");
/// A frame still stuck after this long is chained again, with the count of
/// retries in between.
const WINDOW: Duration = Duration::from_secs(60 * 60);

/// Decides which stuck frames are chained as `leaf.frame.stuck`.
#[derive(Debug)]
pub struct StuckFrames {
    seen: KeyedDedup<(String, u64)>,
    budget: RefusalBudget,
}

impl Default for StuckFrames {
    fn default() -> Self {
        Self::new(RefusalBudget::default())
    }
}

impl StuckFrames {
    /// Dedup per (leaf, seq) for an hour, chaining within `budget`.
    pub fn new(budget: RefusalBudget) -> Self {
        Self {
            seen: KeyedDedup::new(CAPACITY, WINDOW),
            budget,
        }
    }

    /// The `leaf.frame.stuck` payload for `frame`, stuck for `reason` (a
    /// stable code), or `None` when it must not be chained: chained for
    /// this (leaf, seq) within the window, or over budget. Leaf id, seq,
    /// frame digest (hex) and reason only, never payload bytes or keys.
    /// `repeats` counts retries since the last event for the pair,
    /// `suppressed` stuck frames the budget dropped.
    pub fn note(&self, frame: &SignedPublish, reason: &'static str) -> Option<serde_json::Value> {
        let key = (frame.cert.leaf_id(), frame.seq);
        if self.seen.repeat(&key) {
            return None;
        }
        let suppressed = self.budget.take()?;
        let leaf_id = key.0.clone();
        let repeats = self.seen.mark(key);
        Some(serde_json::json!({
            "leaf_id": leaf_id,
            "seq": frame.seq,
            "frame_digest": hex::encode(frame.digest()),
            "reason": reason,
            "repeats": repeats,
            "suppressed": suppressed,
        }))
    }
}
