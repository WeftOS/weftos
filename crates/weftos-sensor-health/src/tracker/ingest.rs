//! Votes in: screening, lane routing, fan-out, correlation, Q5 rescoring, rig release.

use std::collections::BTreeSet;

use core::time::Duration;

use super::ContradictionTracker;
use crate::correlation::CorrelationEffect;
use crate::error::VoteError;
use crate::fanout::{FanoutEffect, MIN_INDEPENDENT_RIGS};
use crate::ids::{SensorId, UnixMillis};
use crate::lane_types::{IngestStatus, LaneTransition};
use crate::record::ContradictionHealth;
use crate::tracker_types::{Effect, IngestOutcome, TransitionWhy, Update, VoteStatus};
use crate::vote::{ContradictionVote, ValidVote, Verdict};

impl ContradictionTracker {
    /// Takes one vote from a producer.
    ///
    /// Suspended rigs are stripped from the vote's rig set, and the vote is validated against the
    /// current independence map (declared tags plus demoted rig pairs), so a vote left with fewer
    /// than two independent rigs is downgraded to Uncorroborated. The vote then goes to the
    /// (sensor, producer) lane, which is created on first use. A counted Contradicted vote feeds
    /// the fan-out monitor; a rig that newly crosses the limit is suspended and every lane is
    /// re-scored without it (Q5). Residuals feed the correlation monitor.
    ///
    /// Tags attached with [`ContradictionVote::with_producer_tags`] register the producer when it
    /// is not registered, the tags' trust counts for voting and the vote reached a lane (a
    /// rejected vote registers nothing). Affected sensors are re-derived, so the transitions and
    /// effects of the new grouping come back in the outcome. A registered producer's spec always
    /// wins, and the first accepted tags stick.
    ///
    /// The vote's own timestamp never moves the tracker clock and never releases a rig; see the
    /// module docs.
    ///
    /// # Errors
    /// Returns [`VoteError::InconsistentVerdict`] when the verdict contradicts the producer's own
    /// statistic, [`VoteError::TooManyRigs`] or [`VoteError::TooManyResiduals`] over the bounds,
    /// [`VoteError::ClockNotSet`] before the first [`advance`](Self::advance),
    /// [`VoteError::TooManyTags`] over the tag bound,
    /// [`VoteError::FutureTimestamp`] for a vote ahead of the clock by more than
    /// `max_future_skew`, and [`VoteError::CapacityExceeded`] when a new lane or sensor would
    /// pass the capacity limits. Nothing changes in any of these cases (the rejection is only
    /// counted).
    pub fn ingest(&mut self, vote: &ContradictionVote) -> Result<IngestOutcome, VoteError> {
        let result = self.ingest_checked(vote);
        if result.is_err() {
            self.rejected = self.rejected.saturating_add(1);
        }
        result
    }

    fn ingest_checked(&mut self, vote: &ContradictionVote) -> Result<IngestOutcome, VoteError> {
        self.admit(vote)?;
        let (screened, stripped_rigs) = self.screen(vote);
        let valid = screened.validate(&self.cfg, &self.rig_map)?;
        let at = valid.at();
        let sensor = valid.sensor().clone();
        let ingested = self.lane_ingest(&valid)?;
        let mut out = Update::default();
        let mut lane_trs: Vec<LaneTransition> = ingested.transition.into_iter().collect();
        let mut affected: BTreeSet<SensorId> = BTreeSet::from([sensor.clone()]);
        if matches!(
            ingested.status,
            IngestStatus::Counted | IngestStatus::Uncounted
        ) {
            self.observe_residuals(vote, &mut out.effects);
        }
        let mut newly_suspended: BTreeSet<SensorId> = BTreeSet::new();
        if ingested.status == IngestStatus::Counted && *valid.verdict() == Verdict::Contradicted {
            for rig in self.record_fanout(&valid, &mut out.effects) {
                self.rescore_all(&rig, at, &mut lane_trs, &mut affected, &mut out.effects);
                affected.insert(rig.clone());
                newly_suspended.insert(rig);
            }
        }
        let reached = matches!(
            ingested.status,
            IngestStatus::Counted | IngestStatus::Uncounted
        );
        affected.extend(self.adopt_vote_tags(vote, reached));
        // A pair restore or a vote-tag registration above may have re-grouped fan-out entries
        // and pushed a rig over the limit; it is suspended already and reported here.
        newly_suspended.extend(self.take_pending_suspensions(
            at,
            &mut lane_trs,
            &mut affected,
            &mut out.effects,
        ));
        affected.extend(lane_trs.iter().map(|t| t.sensor.clone()));
        for name in &affected {
            let why = newly_suspended
                .contains(name)
                .then_some(TransitionWhy::FanOutSuspended);
            self.reconcile(name, at, &lane_trs, why, &mut out);
        }
        Ok(IngestOutcome {
            status: status_of(&valid, ingested.status),
            transitions: out.transitions,
            effects: out.effects,
            stripped_rigs,
        })
    }

    /// Strips suspended rigs from the vote. Whether two independent rigs remain is decided by
    /// validation, against the same independence map.
    fn screen(&self, vote: &ContradictionVote) -> (ContradictionVote, Vec<SensorId>) {
        let ids: Vec<SensorId> = vote.rigs().iter().map(|r| r.sensor.clone()).collect();
        let screen = self.fanout.screen_rigs(&ids, &self.rig_map);
        if screen.removed.is_empty() {
            return (vote.clone(), Vec::new());
        }
        let kept = vote
            .rigs()
            .iter()
            .filter(|r| !screen.removed.contains(&r.sensor))
            .cloned()
            .collect();
        let mut rebuilt = ContradictionVote::new(
            vote.sensor().clone(),
            vote.at(),
            vote.producer().clone(),
            vote.verdict().clone(),
            vote.target_level(),
        )
        .with_rigs(kept)
        .with_residuals(vote.residuals().to_vec());
        if let Some(tags) = vote.producer_tags() {
            rebuilt = rebuilt.with_producer_tags(tags.clone());
        }
        if let Some(stats) = vote.stats() {
            rebuilt = rebuilt.with_stats(stats);
        }
        (rebuilt, screen.removed)
    }

    fn observe_residuals(&mut self, vote: &ContradictionVote, effects: &mut Vec<Effect>) {
        let produced = self.correlation.observe(vote.residuals());
        if produced.is_empty() {
            return;
        }
        for effect in produced {
            effects.push(match effect {
                CorrelationEffect::PairDemoted { a, b, .. } => Effect::PairDemoted { a, b },
                CorrelationEffect::PairRestored { a, b, .. } => Effect::PairRestored { a, b },
            });
        }
        self.rebuild_maps();
    }

    /// Records the counted contradiction against each rig; returns the rigs newly suspended.
    fn record_fanout(&mut self, valid: &ValidVote, effects: &mut Vec<Effect>) -> Vec<SensorId> {
        let (enter, _) = self.windows(valid.sensor());
        let rigs: BTreeSet<&SensorId> = valid.rigs().iter().map(|r| &r.sensor).collect();
        let group = self.rig_map.group_of(valid.sensor());
        let mut suspended = Vec::new();
        for rig in rigs {
            let effect =
                self.fanout
                    .record_contradiction(rig, valid.sensor(), group, valid.at(), enter);
            match effect {
                Some(FanoutEffect::RigSuspended { rig }) => {
                    effects.push(Effect::RigSuspended { rig: rig.clone() });
                    self.sensors
                        .entry(rig.clone())
                        .or_insert_with(super::SensorState::new)
                        .touch(valid.at());
                    suspended.push(rig);
                }
                Some(FanoutEffect::TableFull { rig }) => {
                    effects.push(Effect::FanoutTableFull { rig });
                }
                _ => {}
            }
        }
        suspended
    }

    /// Q5: re-scores every lane without `rig`. A tick that listed `rig` stays valid only if the
    /// remaining rigs still come from at least two independent groups under the current map. A
    /// lane whose history cannot cover the span is left as it was; the sensor gets one
    /// [`Effect::RescoreIncomplete`] per suspension and the `rescore_incomplete` record flag.
    pub(super) fn rescore_all(
        &mut self,
        rig: &SensorId,
        now: UnixMillis,
        lane_trs: &mut Vec<LaneTransition>,
        affected: &mut BTreeSet<SensorId>,
        effects: &mut Vec<Effect>,
    ) {
        let map = &self.rig_map;
        for (sensor, state) in &mut self.sensors {
            let mut incomplete = false;
            for lane in state.lanes.values_mut() {
                let outcome = lane.rescore_without_rig(
                    rig,
                    |rest| map.distinct_groups_of(rest) >= MIN_INDEPENDENT_RIGS,
                    now,
                );
                if outcome.downgraded_ticks > 0 {
                    affected.insert(sensor.clone());
                }
                incomplete |= outcome.history_overflowed;
                lane_trs.extend(outcome.transition);
            }
            if incomplete {
                state.rescore_incomplete = true;
                state.touch(now);
                effects.push(Effect::RescoreIncomplete {
                    sensor: sensor.clone(),
                    rig: rig.clone(),
                });
            }
        }
    }

    /// Releases suspended rigs whose own lane vote is Clear and that have been quiet for a full
    /// recover window, judged at the tracker clock. Called only from [`Self::advance`]: a vote's
    /// own time is never trusted to release a rig. The latch itself is excluded from the Clear
    /// check, otherwise it could never release; the rig's own lanes must have recovered through
    /// fresh data (S9), so silence alone cannot release a rig whose lane is Persistent. The
    /// released rig is re-derived, so it leaves Persistent through a sensor-level transition
    /// ([`TransitionWhy::FanOutReleased`]).
    fn release_rigs(&mut self, now: UnixMillis, out: &mut Update) {
        for rig in self.fanout.suspended_rigs() {
            let clear = self.sensors.get(&rig).is_none_or(|state| {
                self.lane_derived_of(&rig, state) == ContradictionHealth::Clear
            });
            let (_, recover) = self.windows(&rig);
            let released = self
                .fanout
                .try_release(&rig, clear, now, Duration::ZERO, recover);
            if let Some(FanoutEffect::RigReleased { rig }) = released {
                out.effects.push(Effect::RigReleased { rig: rig.clone() });
                self.sensors
                    .entry(rig.clone())
                    .or_insert_with(super::SensorState::new)
                    .touch(now);
                self.reconcile(&rig, now, &[], Some(TransitionWhy::FanOutReleased), out);
            }
        }
    }

    /// Moves the tracker clock to `now` (it never goes back), rolls every lane's windows forward
    /// and releases quiet rigs. The host calls this before the first vote and regularly after:
    /// it is the only source of the tracker's time. Silence never changes health: it only ages
    /// windows, so it can never recover a Persistent lane. It also expires restored lanes that
    /// stayed silent for `restored_lane_expiry` (see [`Effect::RestoredLaneExpired`]).
    #[must_use = "the update holds transitions and effects the host must persist"]
    pub fn advance(&mut self, now: UnixMillis) -> Update {
        let clock = self.clock_ms.map_or(now.get(), |c| c.max(now.get()));
        self.clock_ms = Some(clock);
        let now = UnixMillis::new(clock);
        for state in self.sensors.values_mut() {
            for lane in state.lanes.values_mut() {
                lane.advance(now);
            }
        }
        let mut out = Update::default();
        self.report_pending_suspensions(&mut out);
        self.expire_restored_lanes(now, &mut out);
        self.release_rigs(now, &mut out);
        out
    }
}

fn status_of(valid: &ValidVote, status: IngestStatus) -> VoteStatus {
    match status {
        IngestStatus::Counted => VoteStatus::Accepted,
        IngestStatus::Late => VoteStatus::Late,
        IngestStatus::Duplicate => VoteStatus::Duplicate,
        _ => valid
            .downgrade()
            .map_or(VoteStatus::Uncounted, VoteStatus::Downgraded),
    }
}
