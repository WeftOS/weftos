//! Per-lane bounded windowing state: bucket rings, tick history and the slot dedupe set.
//!
//! Everything here is O(1) in memory per lane regardless of vote rate. No registry or provenance
//! types appear (graft seam); time is only ever an `i64` millisecond argument.

use std::collections::{BTreeSet, VecDeque};

use crate::ids::SensorId;

/// What an eligible tick contributes to a bucket.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum TickKind {
    Supported,
    Contradicted { innovation_chi2: Option<f64> },
}

/// Whether a ring took a tick.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RingStatus {
    Counted,
    Late,
}

#[derive(Debug, Clone)]
struct Bucket {
    /// Absolute bucket index held, or `None` when empty.
    index: Option<i64>,
    eligible: u32,
    contradicted: u32,
    supported: u32,
    chi2: Vec<f64>,
    chi2_next: usize,
}

impl Bucket {
    fn empty() -> Self {
        Self {
            index: None,
            eligible: 0,
            contradicted: 0,
            supported: 0,
            chi2: Vec::new(),
            chi2_next: 0,
        }
    }

    fn reset(&mut self, index: i64) {
        self.index = Some(index);
        self.eligible = 0;
        self.contradicted = 0;
        self.supported = 0;
        self.chi2.clear();
        self.chi2_next = 0;
    }

    fn push_chi2(&mut self, value: f64, cap: usize) {
        if self.chi2.len() < cap {
            self.chi2.push(value);
        } else if let Some(slot) = self.chi2.get_mut(self.chi2_next) {
            *slot = value;
            self.chi2_next = (self.chi2_next + 1) % cap;
        }
    }
}

/// Sums over the buckets currently in the window.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct WindowTotals {
    pub eligible: u32,
    pub contradicted: u32,
    pub supported: u32,
    pub buckets_contradicted: u32,
    pub buckets_supported: u32,
}

impl WindowTotals {
    /// Contradicted fraction, `None` with no eligible ticks.
    pub(crate) fn fraction(&self) -> Option<f64> {
        (self.eligible > 0).then(|| f64::from(self.contradicted) / f64::from(self.eligible))
    }
}

/// A ring of absolute-time-aligned buckets. Bucket index is `floor(t / width)`; the window is
/// the newest `n` bucket indices, so a quiet stretch ages data out without any clock.
#[derive(Debug, Clone)]
pub(crate) struct BucketRing {
    width_ms: i64,
    buckets: Vec<Bucket>,
    head: Option<i64>,
    max_late: i64,
    chi2_cap: usize,
}

impl BucketRing {
    /// `window_ms` is split into `n_buckets` (at least 1) buckets of at least 1 ms.
    pub(crate) fn new(
        window_ms: i64,
        n_buckets: u32,
        max_late_buckets: u32,
        chi2_cap: u32,
    ) -> Self {
        let n = n_buckets.max(1) as usize;
        Self {
            width_ms: (window_ms / i64::try_from(n).unwrap_or(1)).max(1),
            buckets: vec![Bucket::empty(); n],
            head: None,
            max_late: i64::from(max_late_buckets),
            chi2_cap: chi2_cap.max(1) as usize,
        }
    }

    pub(crate) fn width_ms(&self) -> i64 {
        self.width_ms
    }

    fn n(&self) -> i64 {
        i64::try_from(self.buckets.len()).unwrap_or(i64::MAX)
    }

    fn index_of(&self, at_ms: i64) -> i64 {
        at_ms.div_euclid(self.width_ms)
    }

    /// Start of the oldest bucket in the window, once any time has been seen.
    pub(crate) fn start_ms(&self) -> Option<i64> {
        let head = self.head?;
        Some(
            head.saturating_sub(self.n() - 1)
                .saturating_mul(self.width_ms),
        )
    }

    /// Moves the head forward to the bucket containing `at_ms`; never backward.
    pub(crate) fn advance_to(&mut self, at_ms: i64) {
        let idx = self.index_of(at_ms);
        if self.head.is_none_or(|h| idx > h) {
            self.head = Some(idx);
        }
    }

    /// True when a vote at `at_ms` is not too late: no more than `max_late` buckets behind the
    /// head and inside the ring.
    pub(crate) fn admits(&self, at_ms: i64) -> bool {
        let Some(head) = self.head else { return true };
        let limit = self.max_late.min(self.n() - 1);
        self.index_of(at_ms) >= head.saturating_sub(limit)
    }

    /// Counts a tick. Returns `Late` when it falls before the ring start.
    pub(crate) fn add(&mut self, at_ms: i64, kind: TickKind) -> RingStatus {
        self.advance_to(at_ms);
        let idx = self.index_of(at_ms);
        let head = self.head.unwrap_or(idx);
        if idx <= head.saturating_sub(self.n()) {
            return RingStatus::Late;
        }
        let slot = usize::try_from(idx.rem_euclid(self.n())).unwrap_or(0);
        let cap = self.chi2_cap;
        let Some(bucket) = self.buckets.get_mut(slot) else {
            return RingStatus::Late;
        };
        if bucket.index != Some(idx) {
            bucket.reset(idx);
        }
        bucket.eligible = bucket.eligible.saturating_add(1);
        match kind {
            TickKind::Supported => bucket.supported = bucket.supported.saturating_add(1),
            TickKind::Contradicted { innovation_chi2 } => {
                bucket.contradicted = bucket.contradicted.saturating_add(1);
                if let Some(v) = innovation_chi2 {
                    bucket.push_chi2(v, cap);
                }
            }
        }
        RingStatus::Counted
    }

    fn live(&self) -> impl Iterator<Item = &Bucket> {
        let head = self.head;
        let n = self.n();
        self.buckets.iter().filter(move |b| match (b.index, head) {
            (Some(i), Some(h)) => i > h.saturating_sub(n) && i <= h,
            _ => false,
        })
    }

    pub(crate) fn totals(&self) -> WindowTotals {
        let mut t = WindowTotals::default();
        for b in self.live() {
            t.eligible = t.eligible.saturating_add(b.eligible);
            t.contradicted = t.contradicted.saturating_add(b.contradicted);
            t.supported = t.supported.saturating_add(b.supported);
            t.buckets_contradicted += u32::from(b.contradicted > 0);
            t.buckets_supported += u32::from(b.supported > 0);
        }
        t
    }

    /// Median innovation chi2 of the contradicted ticks still stored in the window.
    pub(crate) fn median_contradicted_chi2(&self) -> Option<f64> {
        let mut all: Vec<f64> = self.live().flat_map(|b| b.chi2.iter().copied()).collect();
        if all.is_empty() {
            return None;
        }
        all.sort_by(f64::total_cmp);
        let mid = all.len() / 2;
        if all.len() % 2 == 1 {
            all.get(mid).copied()
        } else {
            Some((all.get(mid - 1).copied()? + all.get(mid).copied()?) / 2.0)
        }
    }

    /// `(buckets, stored chi2 values)`, for the memory-bound check.
    pub(crate) fn stored(&self) -> (usize, usize) {
        (
            self.buckets.len(),
            self.buckets.iter().map(|b| b.chi2.len()).sum(),
        )
    }
}

/// A tick's standing in the history.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TickVerdict {
    Supported,
    Contradicted,
    /// Rescored to Uncorroborated after a rig was suspended.
    Downgraded,
}

/// One eligible tick kept for rescoring.
#[derive(Debug, Clone)]
pub(crate) struct TickRecord {
    pub at_ms: i64,
    pub verdict: TickVerdict,
    pub chi2: Option<f64>,
    pub rigs: Vec<SensorId>,
}

impl TickRecord {
    pub(crate) fn kind(&self) -> Option<TickKind> {
        match self.verdict {
            TickVerdict::Supported => Some(TickKind::Supported),
            TickVerdict::Contradicted => Some(TickKind::Contradicted {
                innovation_chi2: self.chi2,
            }),
            TickVerdict::Downgraded => None,
        }
    }
}

/// Bounded history of eligible ticks in the current span. Oldest entries leave first, by age or by
/// the cap; the newest dropped time is remembered so a rescore can tell when it is incomplete.
#[derive(Debug, Clone)]
pub(crate) struct TickHistory {
    cap: usize,
    ticks: VecDeque<TickRecord>,
    dropped_through_ms: Option<i64>,
}

impl TickHistory {
    pub(crate) fn new(cap: u32) -> Self {
        Self {
            cap: cap.max(1) as usize,
            ticks: VecDeque::new(),
            dropped_through_ms: None,
        }
    }

    fn note_dropped(&mut self, at_ms: i64) {
        self.dropped_through_ms = Some(self.dropped_through_ms.map_or(at_ms, |d| d.max(at_ms)));
    }

    /// Adds a tick, then drops entries older than `span_ms` behind `latest_ms` and any beyond the cap.
    pub(crate) fn push(&mut self, tick: TickRecord, span_ms: i64, latest_ms: i64) {
        self.ticks.push_back(tick);
        let floor = latest_ms.saturating_sub(span_ms);
        while let Some(front) = self.ticks.front() {
            if front.at_ms < floor || self.ticks.len() > self.cap {
                let at = front.at_ms;
                self.ticks.pop_front();
                self.note_dropped(at);
            } else {
                break;
            }
        }
    }

    /// True when nothing at or after `need_from_ms` has ever been dropped.
    pub(crate) fn complete_since(&self, need_from_ms: i64) -> bool {
        self.dropped_through_ms.is_none_or(|d| d < need_from_ms)
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = &TickRecord> {
        self.ticks.iter()
    }

    pub(crate) fn iter_mut(&mut self) -> impl Iterator<Item = &mut TickRecord> {
        self.ticks.iter_mut()
    }

    pub(crate) fn len(&self) -> usize {
        self.ticks.len()
    }

    pub(crate) fn cap(&self) -> usize {
        self.cap
    }
}

/// Bounded set of recently seen slots, for idempotent ingest. When full the oldest slot is
/// forgotten, so a duplicate older than the cap is only caught by the ring's late check.
#[derive(Debug, Clone)]
pub(crate) struct SlotSet {
    cap: usize,
    slots: BTreeSet<i64>,
}

impl SlotSet {
    pub(crate) fn new(cap: u32) -> Self {
        Self {
            cap: cap.max(1) as usize,
            slots: BTreeSet::new(),
        }
    }

    /// True when the slot was new.
    pub(crate) fn insert(&mut self, slot: i64) -> bool {
        let fresh = self.slots.insert(slot);
        while self.slots.len() > self.cap {
            self.slots.pop_first();
        }
        fresh
    }

    pub(crate) fn len(&self) -> usize {
        self.slots.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const C: TickKind = TickKind::Contradicted {
        innovation_chi2: Some(10.0),
    };

    #[test]
    fn buckets_align_to_absolute_time_and_age_out() {
        let mut r = BucketRing::new(500, 5, 1, 8);
        assert_eq!(r.width_ms(), 100);
        r.add(50, C);
        r.add(150, TickKind::Supported);
        assert_eq!(r.totals().eligible, 2);
        // Head moves to bucket 5 (t=500): bucket 0 falls out of the newest-5 window.
        r.add(500, TickKind::Supported);
        let t = r.totals();
        assert_eq!((t.eligible, t.contradicted), (2, 0));
    }

    #[test]
    fn negative_times_use_floor_alignment() {
        let mut r = BucketRing::new(500, 5, 1, 8);
        r.add(-1, C);
        r.add(-100, C);
        r.add(-101, C);
        assert_eq!(r.totals().buckets_contradicted, 2);
    }

    #[test]
    fn late_votes_beyond_max_late_are_refused() {
        let mut r = BucketRing::new(500, 5, 1, 8);
        r.add(450, TickKind::Supported); // bucket 4
        assert!(r.admits(350)); // bucket 3: one behind
        assert!(!r.admits(250)); // bucket 2: two behind
        r.add(1000, TickKind::Supported); // bucket 10; ring covers 6..=10
        assert_eq!(r.add(100, TickKind::Supported), RingStatus::Late);
    }

    #[test]
    fn chi2_ring_is_capped_and_median_works() {
        let mut r = BucketRing::new(500, 5, 1, 3);
        for v in [1.0, 2.0, 3.0, 4.0, 5.0] {
            r.add(
                10,
                TickKind::Contradicted {
                    innovation_chi2: Some(v),
                },
            );
        }
        let (_, stored) = r.stored();
        assert_eq!(stored, 3);
        // Ring kept the last three overwritten values {4, 5, 3}: median 4.
        assert_eq!(r.median_contradicted_chi2(), Some(4.0));
    }

    #[test]
    fn history_drops_by_age_and_cap_and_tracks_completeness() {
        let mut h = TickHistory::new(3);
        let tick = |at| TickRecord {
            at_ms: at,
            verdict: TickVerdict::Supported,
            chi2: None,
            rigs: Vec::new(),
        };
        for at in [0, 10, 20, 30] {
            h.push(tick(at), 1_000, at);
        }
        assert_eq!(h.len(), 3);
        assert!(!h.complete_since(0));
        assert!(h.complete_since(1));
        h.push(tick(5_000), 1_000, 5_000);
        assert_eq!(h.len(), 1);
    }

    #[test]
    fn slot_set_is_bounded() {
        let mut s = SlotSet::new(2);
        assert!(s.insert(1));
        assert!(!s.insert(1));
        s.insert(2);
        s.insert(3);
        assert_eq!(s.len(), 2);
    }
}
