//! Q5 rescoring: replay the tick history after a rig is suspended for fan-out.

use std::collections::BTreeSet;

use super::{LaneState, ProbationCounters};
use crate::ids::{SensorId, UnixMillis};
use crate::lane_types::{LaneReason, LaneTransition, RescoreOutcome};
use crate::record::{ContradictionHealth, Trigger};
use crate::window::{TickKind, TickVerdict};

impl LaneState {
    /// Re-scores the history after `rig` was suspended (Q5). A tick that listed `rig` and whose
    /// remaining rigs no longer satisfy `still_valid` becomes Uncorroborated; counters are
    /// rebuilt from the history. A lane in `Persistent` through `Entered` or `FailedProbation`
    /// whose entry condition no longer holds on its original window moves to `Watching`.
    ///
    /// If the history dropped any tick inside the span (cap overflow), nothing is unwound and
    /// the outcome says so: a missing tick might be one that needed the rig.
    pub fn rescore_without_rig(
        &mut self,
        rig: &SensorId,
        still_valid: impl Fn(&[SensorId]) -> bool,
        now: UnixMillis,
    ) -> RescoreOutcome {
        let span_from = now.get().saturating_sub(self.params.recover_window_ms);
        let need_from = self.entry.map_or(span_from, |e| span_from.min(e.start_ms));
        if !self.history.complete_since(need_from) {
            return RescoreOutcome {
                downgraded_ticks: 0,
                history_overflowed: true,
                transition: None,
            };
        }
        let mut downgraded = 0u32;
        for tick in self.history.iter_mut() {
            if tick.verdict == TickVerdict::Downgraded || !tick.rigs.contains(rig) {
                continue;
            }
            let rest: Vec<SensorId> = tick.rigs.iter().filter(|r| *r != rig).cloned().collect();
            if !still_valid(&rest) {
                tick.verdict = TickVerdict::Downgraded;
                downgraded += 1;
            }
        }
        if downgraded == 0 {
            return RescoreOutcome {
                downgraded_ticks: 0,
                history_overflowed: false,
                transition: None,
            };
        }
        self.rebuild();
        let transition = self.recheck_entry(rig, now);
        RescoreOutcome {
            downgraded_ticks: downgraded,
            history_overflowed: false,
            transition,
        }
    }

    pub(super) fn rebuild(&mut self) {
        self.enter = self.params.enter_ring();
        self.recover = self.params.recover_ring();
        self.probation = ProbationCounters::default();
        if let Some(latest) = self.latest_ms {
            self.enter.advance_to(latest);
            self.recover.advance_to(latest);
        }
        let ticks: Vec<(i64, TickKind)> = self
            .history
            .iter()
            .filter_map(|t| t.kind().map(|k| (t.at_ms, k)))
            .collect();
        for (at, kind) in ticks {
            self.count(at, kind);
        }
    }

    fn recheck_entry(&mut self, rig: &SensorId, now: UnixMillis) -> Option<LaneTransition> {
        let entry = self.entry?;
        if self.health != ContradictionHealth::Persistent {
            return None;
        }
        let width = self.enter.width_ms();
        let (mut eligible, mut contradicted) = (0u32, 0u32);
        let mut hit = BTreeSet::new();
        for t in self.history.iter() {
            if t.at_ms < entry.start_ms || t.at_ms > entry.end_ms {
                continue;
            }
            match t.verdict {
                TickVerdict::Supported => eligible += 1,
                TickVerdict::Contradicted => {
                    eligible += 1;
                    contradicted += 1;
                    hit.insert(t.at_ms.div_euclid(width));
                }
                TickVerdict::Downgraded => {}
            }
        }
        let frac = (eligible > 0).then(|| f64::from(contradicted) / f64::from(eligible));
        let holds = match entry.trigger {
            Trigger::Entered => {
                eligible >= self.params.min_eligible
                    && frac.is_some_and(|f| f >= self.params.p_enter)
                    && u32::try_from(hit.len()).unwrap_or(u32::MAX) >= self.params.min_buckets
            }
            Trigger::FailedProbation => {
                eligible >= self.params.probation_min_eligible
                    && frac.is_some_and(|f| f >= self.params.p_enter)
            }
            _ => true,
        };
        if holds {
            return None;
        }
        self.entry = None;
        Some(self.go(
            ContradictionHealth::Watching,
            now,
            LaneReason::RescoredAfterRigSuspension { rig: rig.clone() },
            None,
        ))
    }
}
