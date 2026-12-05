//! Replay guard: applied-id set, per-author seq high-water marks and the
//! clock-skew bound (ADR-063 amendment 3).

use std::collections::{HashMap, HashSet, VecDeque};
use std::num::NonZeroUsize;
use std::time::Duration;

use weftos_substrate_envelope::EnvelopeId;

use super::DenialReason;

/// Bounds for the replay guard.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ReplayConfig {
    /// How many applied envelope ids are remembered for the no-op
    /// duplicate check. The oldest id is forgotten first. A replay of a
    /// forgotten id is still refused, by the author's seq high-water mark,
    /// but as a denial ([`DenialReason::StaleSeq`]) rather than a no-op.
    pub seen_capacity: NonZeroUsize,
    /// How far `ts_ms` may lie from the caller's `now_ms`, either way.
    pub max_clock_skew: Duration,
}

impl ReplayConfig {
    /// Default [`seen_capacity`](Self::seen_capacity): 4096 ids, about
    /// 256 KiB with set overhead.
    pub const DEFAULT_SEEN_CAPACITY: NonZeroUsize = NonZeroUsize::new(4096).expect("4096 > 0");

    /// Default [`max_clock_skew`](Self::max_clock_skew): five minutes, a
    /// bound SNTP-synced edge nodes stay well inside.
    pub const DEFAULT_MAX_CLOCK_SKEW: Duration = Duration::from_secs(300);

    /// The defaults above.
    pub const fn new() -> Self {
        Self {
            seen_capacity: Self::DEFAULT_SEEN_CAPACITY,
            max_clock_skew: Self::DEFAULT_MAX_CLOCK_SKEW,
        }
    }
}

impl Default for ReplayConfig {
    fn default() -> Self {
        Self::new()
    }
}

/// Replay state shared by every [`Substrate::apply_signed`] call. Held
/// under one lock from the duplicate check through the apply.
#[derive(Debug)]
pub(crate) struct ReplayGuard {
    config: ReplayConfig,
    seen: SeenIds,
    /// Highest applied seq per author. One entry per author that ever had a
    /// write applied, so it is bounded by the registry, not by traffic.
    high_water: HashMap<String, u64>,
}

impl ReplayGuard {
    pub(crate) fn new(config: ReplayConfig) -> Self {
        Self {
            config,
            seen: SeenIds::default(),
            high_water: HashMap::new(),
        }
    }

    pub(crate) fn set_config(&mut self, config: ReplayConfig) {
        self.config = config;
        self.seen.trim_to(config.seen_capacity);
    }

    /// Whether an envelope with `id` was applied and not yet forgotten.
    pub(super) fn is_applied(&self, id: &EnvelopeId) -> bool {
        self.seen.contains(id)
    }

    pub(super) fn check_clock(&self, ts_ms: u64, now_ms: u64) -> Result<(), DenialReason> {
        let bound = u64::try_from(self.config.max_clock_skew.as_millis()).unwrap_or(u64::MAX);
        if ts_ms.abs_diff(now_ms) > bound {
            return Err(DenialReason::ClockSkew { ts_ms, now_ms });
        }
        Ok(())
    }

    pub(super) fn check_seq(&self, author: &str, seq: u64) -> Result<(), DenialReason> {
        match self.high_water.get(author) {
            Some(&high_water) if seq <= high_water => {
                Err(DenialReason::StaleSeq { seq, high_water })
            }
            _ => Ok(()),
        }
    }

    pub(super) fn record(&mut self, id: EnvelopeId, author: &str, seq: u64) {
        self.seen.insert(id, self.config.seen_capacity);
        match self.high_water.get_mut(author) {
            Some(high_water) => *high_water = seq,
            None => {
                self.high_water.insert(author.to_owned(), seq);
            }
        }
    }
}

/// Applied envelope ids, oldest evicted first once full.
#[derive(Debug, Default)]
struct SeenIds {
    order: VecDeque<EnvelopeId>,
    members: HashSet<EnvelopeId>,
}

impl SeenIds {
    fn contains(&self, id: &EnvelopeId) -> bool {
        self.members.contains(id)
    }

    fn insert(&mut self, id: EnvelopeId, capacity: NonZeroUsize) {
        if self.members.insert(id) {
            self.order.push_back(id);
            self.trim_to(capacity);
        }
    }

    fn trim_to(&mut self, capacity: NonZeroUsize) {
        while self.order.len() > capacity.get() {
            if let Some(oldest) = self.order.pop_front() {
                self.members.remove(&oldest);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seen_ids_evict_oldest_first() {
        let cap = NonZeroUsize::new(2).expect("2 > 0");
        let id = |b| EnvelopeId::from_bytes([b; 32]);
        let mut seen = SeenIds::default();
        for b in 1..=3 {
            seen.insert(id(b), cap);
        }
        assert!(!seen.contains(&id(1)));
        assert!(seen.contains(&id(2)) && seen.contains(&id(3)));
        seen.trim_to(NonZeroUsize::MIN);
        assert!(!seen.contains(&id(2)) && seen.contains(&id(3)));
    }
}
