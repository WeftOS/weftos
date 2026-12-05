//! Replay guard: applied-id set, per-author seq high-water marks and the
//! clock-skew bound (ADR-063 amendment 3).

use std::collections::{HashMap, HashSet, VecDeque};
use std::num::NonZeroUsize;
use std::time::Duration;

use weftos_substrate_envelope::EnvelopeId;

use super::DenialReason;

/// Bounds for the replay guard.
///
/// Applied envelope ids are remembered per author, so one author's
/// traffic never evicts another's ids. Memory is bounded twice: at most
/// [`seen_per_author`](Self::seen_per_author) ids per author, and at most
/// [`seen_capacity`](Self::seen_capacity) ids in total. Each id costs
/// about 100 bytes (32 in the eviction queue, 32 in the lookup set, plus
/// container overhead), so the defaults hold at most about 400 KiB.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ReplayConfig {
    /// How many applied envelope ids are remembered in total, across
    /// authors. Past it, the author holding the most ids forgets its
    /// oldest first. A replay of a forgotten id is still refused, by the
    /// author's seq high-water mark, but as a denial
    /// ([`DenialReason::StaleSeq`]) rather than a no-op.
    pub seen_capacity: NonZeroUsize,
    /// How many applied envelope ids are remembered per author. Past it,
    /// that author's oldest id is forgotten first.
    pub seen_per_author: NonZeroUsize,
    /// How far `ts_ms` may lie from the caller's `now_ms`, either way.
    pub max_clock_skew: Duration,
    /// How far in the past an edge envelope's `ts_ms` may lie when its seq
    /// is above the author's high-water mark: a constrained edge node
    /// journals writes while its parent is unreachable and delivers them
    /// late. Never less than [`max_clock_skew`](Self::max_clock_skew);
    /// future stamps keep the symmetric skew bound. Dual (daemon)
    /// envelopes do not get it.
    pub max_edge_backlog: Duration,
}

impl ReplayConfig {
    /// Default [`seen_capacity`](Self::seen_capacity): 4096 ids in total.
    pub const DEFAULT_SEEN_CAPACITY: NonZeroUsize = NonZeroUsize::new(4096).expect("4096 > 0");

    /// Default [`seen_per_author`](Self::seen_per_author): 1024 ids, so a
    /// redelivery within an author's last 1024 writes is a no-op.
    pub const DEFAULT_SEEN_PER_AUTHOR: NonZeroUsize = NonZeroUsize::new(1024).expect("1024 > 0");

    /// Default [`max_clock_skew`](Self::max_clock_skew): five minutes, a
    /// bound SNTP-synced edge nodes stay well inside.
    pub const DEFAULT_MAX_CLOCK_SKEW: Duration = Duration::from_secs(300);

    /// Default [`max_edge_backlog`](Self::max_edge_backlog): 24 hours of
    /// offline journal (ADR-063, 2026-12-05 implementation status).
    pub const DEFAULT_MAX_EDGE_BACKLOG: Duration = Duration::from_secs(24 * 60 * 60);

    /// The defaults above.
    pub const fn new() -> Self {
        Self {
            seen_capacity: Self::DEFAULT_SEEN_CAPACITY,
            seen_per_author: Self::DEFAULT_SEEN_PER_AUTHOR,
            max_clock_skew: Self::DEFAULT_MAX_CLOCK_SKEW,
            max_edge_backlog: Self::DEFAULT_MAX_EDGE_BACKLOG,
        }
    }
}

impl Default for ReplayConfig {
    fn default() -> Self {
        Self::new()
    }
}

/// Which clock bound a stamp is checked against.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SkewRule {
    /// `ts_ms` within [`ReplayConfig::max_clock_skew`] either way.
    Symmetric,
    /// A fresh edge envelope: up to [`ReplayConfig::max_edge_backlog`] in
    /// the past, [`ReplayConfig::max_clock_skew`] in the future.
    ///
    /// WLF1-only. The in-memory seq high-water mark is lost on a daemon
    /// restart, so a day-old envelope is safe to accept only because the
    /// leaf's durable replay floor refuses a resent frame across restarts.
    /// Edge envelopes reach the store only through the certified-leaf WLF1
    /// path: the RPC `substrate.publish` resolves authors through the node
    /// registry, which grants the daemon class only, so an edge envelope
    /// sent there fails with `NotEdgeIdentity`.
    EdgeBacklog,
}

/// Where an envelope's seq stands against its author's history.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SeqStatus {
    /// Above the author's high-water mark: a new write.
    Fresh,
    /// At or below the mark, and this exact envelope id was applied and
    /// is still remembered: a redelivery.
    AlreadyApplied,
}

/// Replay state shared by every [`Substrate::apply_signed`] call. Held
/// under one lock from the seq check through the apply.
///
/// [`Substrate::apply_signed`]: crate::Substrate::apply_signed
#[derive(Debug)]
pub(crate) struct ReplayGuard {
    config: ReplayConfig,
    /// One entry per author that ever had a write applied, so bounded by
    /// the registry, not by traffic.
    authors: HashMap<String, AuthorHistory>,
    /// Ids remembered across every author's [`AuthorHistory::seen`].
    seen_total: usize,
}

/// One author's replay history.
#[derive(Debug, Default)]
struct AuthorHistory {
    /// Highest applied seq.
    high_water: u64,
    /// Applied ids, oldest evicted first.
    seen: SeenIds,
}

impl ReplayGuard {
    pub(crate) fn new(config: ReplayConfig) -> Self {
        Self {
            config,
            authors: HashMap::new(),
            seen_total: 0,
        }
    }

    pub(crate) fn set_config(&mut self, config: ReplayConfig) {
        self.config = config;
        for history in self.authors.values_mut() {
            self.seen_total -= history.seen.trim_to(config.seen_per_author);
        }
        self.trim_total();
    }

    /// Check `ts_ms` against the caller's clock under `rule`. Call only
    /// for a seq above the author's high-water mark: the backlog allowance
    /// relies on it.
    pub(super) fn check_clock(
        &self,
        ts_ms: u64,
        now_ms: u64,
        rule: SkewRule,
    ) -> Result<(), DenialReason> {
        let millis = |d: Duration| u64::try_from(d.as_millis()).unwrap_or(u64::MAX);
        let skew = millis(self.config.max_clock_skew);
        let past = match rule {
            SkewRule::Symmetric => skew,
            SkewRule::EdgeBacklog => skew.max(millis(self.config.max_edge_backlog)),
        };
        let bound = if ts_ms > now_ms { skew } else { past };
        if ts_ms.abs_diff(now_ms) > bound {
            return Err(DenialReason::ClockSkew { ts_ms, now_ms });
        }
        Ok(())
    }

    /// Forget `author`'s high-water mark and remembered ids, so its seq may
    /// restart at 1. Returns the forgotten mark, `None` when the author had
    /// no history.
    pub(crate) fn forget_author(&mut self, author: &str) -> Option<u64> {
        let history = self.authors.remove(author)?;
        let forgotten = history.seen.len();
        debug_assert!(
            forgotten <= self.seen_total,
            "author {author} holds {forgotten} ids, more than the total {}",
            self.seen_total
        );
        self.seen_total = self.seen_total.saturating_sub(forgotten);
        Some(history.high_water)
    }

    /// Check `seq` against `author`'s high-water mark. At or below it, the
    /// envelope is a redelivery when its `id` is still remembered and a
    /// stale write otherwise.
    ///
    /// An applied id always has a seq at or below its author's mark, so
    /// the id lookup is needed only there.
    pub(super) fn check_seq(
        &self,
        author: &str,
        seq: u64,
        id: &EnvelopeId,
    ) -> Result<SeqStatus, DenialReason> {
        match self.authors.get(author) {
            Some(history) if seq <= history.high_water => {
                if history.seen.contains(id) {
                    Ok(SeqStatus::AlreadyApplied)
                } else {
                    Err(DenialReason::StaleSeq {
                        seq,
                        high_water: history.high_water,
                    })
                }
            }
            _ => Ok(SeqStatus::Fresh),
        }
    }

    pub(super) fn record(&mut self, id: EnvelopeId, author: &str, seq: u64) {
        let history = self.authors.entry(author.to_owned()).or_default();
        history.high_water = seq;
        if history.seen.insert(id) {
            self.seen_total += 1;
        }
        self.seen_total -= history.seen.trim_to(self.config.seen_per_author);
        self.trim_total();
    }

    /// Forget ids until the total is within [`ReplayConfig::seen_capacity`],
    /// each from the author holding the most, so the authors causing the
    /// pressure pay for it. Linear in the number of authors per id evicted;
    /// the author count is bounded by the registry.
    fn trim_total(&mut self) {
        while self.seen_total > self.config.seen_capacity.get() {
            let Some(largest) = self.authors.values_mut().max_by_key(|h| h.seen.len()) else {
                return;
            };
            if !largest.seen.evict_oldest() {
                return;
            }
            self.seen_total -= 1;
        }
    }
}

/// Applied envelope ids, oldest evicted first.
#[derive(Debug, Default)]
struct SeenIds {
    order: VecDeque<EnvelopeId>,
    members: HashSet<EnvelopeId>,
}

impl SeenIds {
    fn len(&self) -> usize {
        self.order.len()
    }

    fn contains(&self, id: &EnvelopeId) -> bool {
        self.members.contains(id)
    }

    /// Remember `id`; false when it was already remembered.
    fn insert(&mut self, id: EnvelopeId) -> bool {
        let added = self.members.insert(id);
        if added {
            self.order.push_back(id);
        }
        added
    }

    /// Forget the oldest id; false when empty.
    fn evict_oldest(&mut self) -> bool {
        match self.order.pop_front() {
            Some(oldest) => {
                self.members.remove(&oldest);
                true
            }
            None => false,
        }
    }

    /// Forget the oldest ids until at most `capacity` remain; returns how
    /// many were forgotten.
    fn trim_to(&mut self, capacity: NonZeroUsize) -> usize {
        let mut evicted = 0;
        while self.order.len() > capacity.get() && self.evict_oldest() {
            evicted += 1;
        }
        evicted
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(b: u8) -> EnvelopeId {
        EnvelopeId::from_bytes([b; 32])
    }

    #[test]
    fn seen_ids_evict_oldest_first() {
        let cap = NonZeroUsize::new(2).expect("2 > 0");
        let mut seen = SeenIds::default();
        for b in 1..=3 {
            seen.insert(id(b));
        }
        assert_eq!(seen.trim_to(cap), 1);
        assert!(!seen.contains(&id(1)));
        assert!(seen.contains(&id(2)) && seen.contains(&id(3)));
        assert_eq!(seen.trim_to(NonZeroUsize::MIN), 1);
        assert!(!seen.contains(&id(2)) && seen.contains(&id(3)));
    }

    #[test]
    fn edge_backlog_extends_only_the_past_bound() {
        let guard = ReplayGuard::new(ReplayConfig::new());
        let now = 100 * 24 * 60 * 60 * 1000;
        let skew = 5 * 60 * 1000;
        let day = 24 * 60 * 60 * 1000;
        let check = |ts, rule| guard.check_clock(ts, now, rule);
        // Within the skew bound, both rules accept either way.
        for rule in [SkewRule::Symmetric, SkewRule::EdgeBacklog] {
            assert_eq!(check(now - skew, rule), Ok(()));
            assert_eq!(check(now + skew, rule), Ok(()));
            assert!(check(now + skew + 1, rule).is_err(), "future stamps keep the skew bound");
        }
        // An hour-old backlog entry: an edge envelope only.
        assert!(check(now - 60 * 60 * 1000, SkewRule::Symmetric).is_err());
        assert_eq!(check(now - 60 * 60 * 1000, SkewRule::EdgeBacklog), Ok(()));
        // The backlog bound itself, and a pre-SNTP stamp near the epoch.
        assert_eq!(check(now - day, SkewRule::EdgeBacklog), Ok(()));
        assert_eq!(
            check(now - day - 1, SkewRule::EdgeBacklog),
            Err(DenialReason::ClockSkew { ts_ms: now - day - 1, now_ms: now })
        );
        assert!(check(0, SkewRule::EdgeBacklog).is_err());
    }

    #[test]
    fn backlog_never_narrows_the_skew_bound() {
        let guard = ReplayGuard::new(ReplayConfig {
            max_edge_backlog: Duration::ZERO,
            ..ReplayConfig::new()
        });
        assert_eq!(guard.check_clock(1_000, 1_000 + 300_000, SkewRule::EdgeBacklog), Ok(()));
    }

    #[test]
    fn forgetting_an_author_resets_its_mark_and_ids_only() {
        let mut guard = ReplayGuard::new(ReplayConfig::new());
        for seq in 1..=3 {
            guard.record(id(seq), "leaf", u64::from(seq));
        }
        guard.record(id(9), "other", 7);
        assert_eq!(guard.seen_total, 4);
        assert!(guard.check_seq("leaf", 1, &id(50)).is_err(), "stale before the reset");

        assert_eq!(guard.forget_author("leaf"), Some(3));
        assert_eq!(guard.seen_total, 1, "only the other author's id remains");
        assert_eq!(guard.check_seq("leaf", 1, &id(50)), Ok(SeqStatus::Fresh));
        assert_eq!(guard.check_seq("leaf", 1, &id(1)), Ok(SeqStatus::Fresh), "its ids are forgotten too");
        assert_eq!(guard.check_seq("other", 7, &id(9)), Ok(SeqStatus::AlreadyApplied));
        assert_eq!(guard.forget_author("leaf"), None, "nothing left to forget");
    }

    #[test]
    fn total_bound_evicts_from_the_largest_author() {
        let config = ReplayConfig {
            seen_capacity: NonZeroUsize::new(4).expect("4 > 0"),
            seen_per_author: NonZeroUsize::new(3).expect("3 > 0"),
            ..ReplayConfig::new()
        };
        let mut guard = ReplayGuard::new(config);
        guard.record(id(1), "a", 1);
        for (seq, b) in (1..).zip(10..20) {
            guard.record(id(b), "b", seq);
        }
        assert_eq!(guard.seen_total, 4);
        assert_eq!(
            guard.check_seq("a", 1, &id(1)),
            Ok(SeqStatus::AlreadyApplied)
        );
        assert_eq!(guard.authors["b"].seen.len(), 3);

        guard.record(id(2), "a", 2);
        guard.record(id(3), "a", 3);
        assert_eq!(guard.seen_total, 4, "total bound holds");
        assert_eq!(guard.authors["a"].seen.len(), 2);
        assert_eq!(guard.authors["b"].seen.len(), 2, "b held the most");
    }
}
