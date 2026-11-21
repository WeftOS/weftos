//! Per-source latches driven by leave-one-out chi-square votes.
//!
//! Ported from RuView local branch `live/app-runtime-fusion` (commits
//! 38044fba and eb2afdb2, unpushed as of 2026-11-20): the per-source latch
//! table and "vote each reading once, at its own timestamp" rule of
//! `FusionState::update_votes` in
//! `v2/crates/wifi-densepose-sensing-server/src/source_fusion.rs`. RuView is
//! MIT-licensed (Copyright (c) 2024 rUv); its crates declare
//! `MIT OR Apache-2.0`, the same terms as WeftOS. Adapted: no HTTP, no
//! ADR-424 types; the inputs are [`GuardInput`]s and the result is a report
//! the host uses to hold sources out of its own aggregate.
//!
//! The guard never assigns an evidence grade and never raises one. It only
//! decides which sources WeftOS leaves out of its own derived data, and says
//! why. Latch state is in memory; a restart starts every source clear.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::latch::{ContradictionLatch, LatchConfig, LatchTransition};
use crate::vote::{DEFAULT_CHI2_THRESHOLD, GuardInput, VoteRecord, leave_one_out_votes};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct SourceLatch {
    latch: ContradictionLatch,
    /// Timestamp of the latest reading already voted, so a reading seen again
    /// (a re-aggregate, a poll) is never counted twice.
    last_voted_ms: Option<i64>,
}

/// What one [`FusionGuard::observe`] call did.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct GuardReport {
    /// Every vote, including abstentions and re-seen readings (which are
    /// reported but not counted).
    pub votes: Vec<VoteRecord>,
    /// Latch changes this call, by source.
    pub transitions: Vec<(String, LatchTransition)>,
    /// Sources held out after this call, sorted.
    pub held_out: Vec<String>,
}

/// One latch per source, fed by leave-one-out reduced chi-square votes.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FusionGuard {
    config: LatchConfig,
    threshold: f64,
    latches: BTreeMap<String, SourceLatch>,
}

impl Default for FusionGuard {
    fn default() -> Self {
        Self::new(LatchConfig::default(), DEFAULT_CHI2_THRESHOLD)
    }
}

impl FusionGuard {
    /// A guard with the given latch config and chi-square line (a bad line
    /// falls back to [`DEFAULT_CHI2_THRESHOLD`] when votes are computed).
    #[must_use]
    pub fn new(config: LatchConfig, threshold: f64) -> Self {
        Self {
            config,
            threshold,
            latches: BTreeMap::new(),
        }
    }

    /// The latch config in use.
    #[must_use]
    pub fn config(&self) -> LatchConfig {
        self.config
    }

    /// The chi-square line in use.
    #[must_use]
    pub fn threshold(&self) -> f64 {
        self.threshold
    }

    /// Sources currently held out.
    #[must_use]
    pub fn held_out(&self) -> BTreeSet<String> {
        self.latches
            .iter()
            .filter(|(_, l)| l.latch.is_latched())
            .map(|(s, _)| s.clone())
            .collect()
    }

    /// `true` while `source` is latched.
    #[must_use]
    pub fn is_held_out(&self, source: &str) -> bool {
        self.latches
            .get(source)
            .is_some_and(|l| l.latch.is_latched())
    }

    /// The latch of `source`, if it has ever been voted on.
    #[must_use]
    pub fn latch(&self, source: &str) -> Option<ContradictionLatch> {
        self.latches.get(source).map(|l| l.latch)
    }

    /// Vote on one set of concurrent readings and update the latches. Each
    /// reading is counted at most once (by its `t_ms`) and at its own sample
    /// time. Abstentions never move a latch.
    pub fn observe(&mut self, inputs: &[GuardInput]) -> GuardReport {
        let latched = self.held_out();
        let votes = leave_one_out_votes(inputs, &latched, self.threshold);
        let mut transitions = Vec::new();
        for (input, vote) in inputs.iter().zip(&votes) {
            let slot = self.latches.entry(input.source.clone()).or_default();
            if slot.last_voted_ms.is_some_and(|t| input.t_ms <= t) {
                continue;
            }
            slot.last_voted_ms = Some(input.t_ms);
            let t = slot.latch.record(vote.vote, input.t_ms, self.config);
            if t != LatchTransition::Unchanged {
                transitions.push((input.source.clone(), t));
            }
        }
        GuardReport {
            votes,
            transitions,
            held_out: self.held_out().into_iter().collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::latch::ContradictionVote;
    use crate::vote::tests::scene;

    fn at(mut s: Vec<GuardInput>, t_ms: i64) -> Vec<GuardInput> {
        for i in &mut s {
            i.t_ms = t_ms;
        }
        s
    }

    #[test]
    fn a_stuck_source_enters_at_120_s_is_held_out_and_drains_in_20_votes() {
        let mut g = FusionGuard::default();
        let mut t = 0;
        let mut entered_at = None;
        while entered_at.is_none() {
            let r = g.observe(&at(scene(0.0), t));
            if r.transitions
                .contains(&("csi-1".into(), LatchTransition::Entered))
            {
                entered_at = Some(t);
            }
            assert!(t <= 120_000, "not latched after {t} ms");
            t += 1_000;
        }
        assert_eq!(entered_at, Some(120_000));
        assert!(g.is_held_out("csi-1"));
        assert_eq!(g.latch("csi-1").unwrap().count(), 20);
        // Recovery: supported votes drain the capped count of 20.
        let mut cleared_after = None;
        for n in 1..=20 {
            t += 1_000;
            let r = g.observe(&at(scene(0.88), t));
            if r.transitions
                .contains(&("csi-1".into(), LatchTransition::Cleared))
            {
                cleared_after = Some(n);
            }
        }
        assert_eq!(cleared_after, Some(20));
        assert!(!g.is_held_out("csi-1"));
    }

    #[test]
    fn a_reading_is_counted_once_however_often_it_is_seen() {
        let mut g = FusionGuard::default();
        let s = at(scene(0.0), 5_000);
        for _ in 0..50 {
            let r = g.observe(&s);
            assert_eq!(r.votes[0].vote, ContradictionVote::Contradicted);
        }
        assert_eq!(g.latch("csi-1").unwrap().count(), 1);
        // An older reading arriving late is not counted either.
        g.observe(&at(scene(0.0), 4_000));
        assert_eq!(g.latch("csi-1").unwrap().count(), 1);
    }

    #[test]
    fn silence_and_abstentions_never_clear_a_latch() {
        let mut g = FusionGuard::default();
        for i in 0..=120 {
            g.observe(&at(scene(0.0), i * 1_000));
        }
        assert!(g.is_held_out("csi-1"));
        // Only two sources left: every vote abstains, for an hour of readings.
        for i in 0..3_600 {
            let mut s = at(scene(0.88), 200_000 + i * 1_000);
            s.pop();
            g.observe(&s);
        }
        assert!(g.is_held_out("csi-1"));
        // An empty observation is a no-op.
        assert_eq!(g.observe(&[]).held_out, vec!["csi-1".to_string()]);
    }

    #[test]
    fn report_lists_held_out_sources() {
        let mut g = FusionGuard::default();
        let mut last = GuardReport::default();
        for i in 0..=120 {
            last = g.observe(&at(scene(0.0), i * 1_000));
        }
        assert_eq!(last.held_out, vec!["csi-1".to_string()]);
    }
}
