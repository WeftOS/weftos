//! Votes in: screening, lane routing, fan-out, correlation, Q5 rescoring, rig release.

use std::collections::BTreeSet;

use super::ContradictionTracker;
use crate::correlation::CorrelationEffect;
use crate::error::VoteError;
use crate::fanout::{FanoutEffect, MIN_INDEPENDENT_RIGS};
use crate::ids::{SensorId, UnixMillis};
use crate::lane_types::{IngestStatus, LaneTransition};
use crate::record::ContradictionHealth;
use crate::tracker_types::{Effect, IngestOutcome, Update, VoteStatus};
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
    /// # Errors
    /// Returns [`VoteError::InconsistentVerdict`] when the verdict contradicts the producer's own
    /// statistic. Nothing changes in that case (the rejection is only counted).
    pub fn ingest(&mut self, vote: &ContradictionVote) -> Result<IngestOutcome, VoteError> {
        let (screened, stripped_rigs) = self.screen(vote);
        let valid = match screened.validate(&self.cfg, &self.rig_map) {
            Ok(valid) => valid,
            Err(err) => {
                self.rejected = self.rejected.saturating_add(1);
                return Err(err);
            }
        };
        let at = valid.at();
        self.latest_ms = self.latest_ms.max(at.get());
        let sensor = valid.sensor().clone();
        self.ensure_lane(&sensor, valid.producer(), at);
        let ingested = match self
            .sensors
            .get_mut(&sensor)
            .and_then(|state| state.lanes.get_mut(valid.producer()))
        {
            Some(lane) => lane.ingest(&valid),
            None => return Ok(Self::empty_outcome(VoteStatus::Uncounted, stripped_rigs)),
        };
        let mut out = Update::default();
        let mut lane_trs: Vec<LaneTransition> = ingested.transition.into_iter().collect();
        let mut affected: BTreeSet<SensorId> = BTreeSet::from([sensor.clone()]);
        if matches!(
            ingested.status,
            IngestStatus::Counted | IngestStatus::Uncounted
        ) {
            self.observe_residuals(vote, &mut out.effects);
        }
        if ingested.status == IngestStatus::Counted && *valid.verdict() == Verdict::Contradicted {
            for rig in self.record_fanout(&valid, &mut out.effects) {
                self.rescore_all(&rig, at, &mut lane_trs, &mut affected);
            }
        }
        affected.extend(lane_trs.iter().map(|t| t.sensor.clone()));
        for name in &affected {
            self.reconcile(name, at, &lane_trs, None, &mut out);
        }
        self.release_rigs(at, &mut out.effects);
        Ok(IngestOutcome {
            status: status_of(&valid, ingested.status),
            transitions: out.transitions,
            effects: out.effects,
            stripped_rigs,
        })
    }

    fn empty_outcome(status: VoteStatus, stripped_rigs: Vec<SensorId>) -> IngestOutcome {
        IngestOutcome {
            status,
            transitions: Vec::new(),
            effects: Vec::new(),
            stripped_rigs,
        }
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
        let mut suspended = Vec::new();
        for rig in rigs {
            let effect = self
                .fanout
                .record_contradiction(rig, valid.sensor(), valid.at(), enter);
            if let Some(FanoutEffect::RigSuspended { rig }) = effect {
                effects.push(Effect::RigSuspended { rig: rig.clone() });
                self.sensors
                    .entry(rig.clone())
                    .or_insert_with(super::SensorState::new)
                    .touch(valid.at());
                suspended.push(rig);
            }
        }
        suspended
    }

    /// Q5: re-scores every lane without `rig`. A tick that listed `rig` stays valid only if the
    /// remaining rigs still come from at least two independent groups under the current map.
    fn rescore_all(
        &mut self,
        rig: &SensorId,
        now: UnixMillis,
        lane_trs: &mut Vec<LaneTransition>,
        affected: &mut BTreeSet<SensorId>,
    ) {
        let map = &self.rig_map;
        for (sensor, state) in &mut self.sensors {
            for lane in state.lanes.values_mut() {
                let outcome = lane.rescore_without_rig(
                    rig,
                    |rest| map.distinct_groups_of(rest) >= MIN_INDEPENDENT_RIGS,
                    now,
                );
                if outcome.downgraded_ticks > 0 {
                    affected.insert(sensor.clone());
                }
                lane_trs.extend(outcome.transition);
            }
        }
    }

    /// Releases suspended rigs that are Clear and have been quiet for a full recover window.
    pub(super) fn release_rigs(&mut self, now: UnixMillis, effects: &mut Vec<Effect>) {
        for rig in self.fanout.suspended_rigs() {
            let clear = self.health(&rig) == ContradictionHealth::Clear;
            let (enter, recover) = self.windows(&rig);
            let released = self.fanout.try_release(&rig, clear, now, enter, recover);
            if let Some(FanoutEffect::RigReleased { rig }) = released {
                effects.push(Effect::RigReleased { rig: rig.clone() });
                self.sensors
                    .entry(rig)
                    .or_insert_with(super::SensorState::new)
                    .touch(now);
            }
        }
    }

    /// Rolls every lane's windows forward to `now` and releases quiet rigs. Silence never
    /// changes health: it only ages windows, so it can never recover a Persistent lane.
    pub fn advance(&mut self, now: UnixMillis) -> Update {
        self.latest_ms = self.latest_ms.max(now.get());
        for state in self.sensors.values_mut() {
            for lane in state.lanes.values_mut() {
                lane.advance(now);
            }
        }
        let mut out = Update::default();
        self.release_rigs(now, &mut out.effects);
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
