//! Re-deriving a sensor's health from its lanes and turning changes into transitions and effects.

use super::tags::tags_from;
use super::{ContradictionTracker, SensorState};
use crate::ids::{ProducerId, SensorId, UnixMillis};
use crate::lane::LaneState;
use crate::lane_types::LaneTransition;
use crate::record::{
    ContradictionHealth, MAX_EVIDENCE_PAIRS, MAX_EVIDENCE_RIGS, PersistentContradictionEvidence,
    ProducerShare, Trigger,
};
use crate::tracker_types::{
    Effect, LaneSummary, Transition, TransitionLevel, TransitionWhy, Update, Urgency,
};
use crate::voting::{LaneHealth, SensorVerdict, derive_health};

/// Truncates `items` to `max` and returns how many were dropped.
fn cap<T>(items: &mut Vec<T>, max: usize) -> u32 {
    let dropped = items.len().saturating_sub(max);
    items.truncate(max);
    u32::try_from(dropped).unwrap_or(u32::MAX)
}

impl ContradictionTracker {
    /// One summary per lane of `state`, sorted by producer.
    pub(super) fn summaries(&self, state: &SensorState) -> Vec<LaneSummary> {
        state
            .lanes
            .values()
            .map(|lane| {
                let (votes, contradicted) = lane.window_counts();
                LaneSummary {
                    producer: lane.producer().clone(),
                    group: self.producer_map.group_of(lane.producer()),
                    group_label: self.producer_map.label_of(lane.producer()),
                    health: lane.health(),
                    votes,
                    contradicted,
                }
            })
            .collect()
    }

    pub(super) fn verdict_of(&self, sensor: &SensorId, state: &SensorState) -> SensorVerdict {
        let lanes: Vec<LaneHealth> = state
            .lanes
            .values()
            .filter(|lane| lane.counts_toward_n())
            .map(|lane| {
                LaneHealth::new(
                    lane.producer().clone(),
                    self.producer_map.group_of(lane.producer()),
                    lane.health(),
                )
            })
            .collect();
        let policy = match self.registry.sensor(sensor) {
            Some(spec) => self.cfg.policy_for(spec.class()),
            None => self.cfg.default_policy(),
        };
        derive_health(&lanes, policy)
    }

    /// The sensor's derived health: the lane vote, raised to at least Persistent while the sensor
    /// is suspended as a rig (the fan-out latch, S11). The latch is a structural finding about the
    /// sensor as a rig, not a producer vote, so it sits outside the M-of-N count.
    pub(super) fn derived_of(&self, sensor: &SensorId, state: &SensorState) -> ContradictionHealth {
        let lanes = self.lane_derived_of(sensor, state);
        if self.fanout.is_suspended(sensor) {
            lanes.max(ContradictionHealth::Persistent)
        } else {
            lanes
        }
    }

    /// The lane vote alone, without the fan-out latch. A sensor with no lane yet holds what it
    /// inherited at restore. Rig release is judged on this value.
    pub(super) fn lane_derived_of(
        &self,
        sensor: &SensorId,
        state: &SensorState,
    ) -> ContradictionHealth {
        if !state.lanes.values().any(LaneState::counts_toward_n) {
            state
                .inherit
                .map_or(ContradictionHealth::Clear, |inherit| inherit.health())
        } else {
            self.verdict_of(sensor, state).health
        }
    }

    pub(super) fn fill_evidence(
        &self,
        evidence: &mut PersistentContradictionEvidence,
        summaries: &[LaneSummary],
    ) {
        evidence.producers = summaries
            .iter()
            .map(|lane| {
                ProducerShare::new(
                    lane.producer.clone(),
                    lane.group_label.clone(),
                    lane.votes,
                    lane.contradicted,
                )
            })
            .collect();
        let mut suspended = self.fanout.suspended_rigs();
        evidence.suspended_rigs_truncated = cap(&mut suspended, MAX_EVIDENCE_RIGS);
        evidence.suspended_rigs = suspended;
        let mut pairs = self.correlation.demoted_pairs();
        evidence.demoted_pairs_truncated = cap(&mut pairs, MAX_EVIDENCE_PAIRS);
        evidence.demoted_pairs = pairs;
    }

    /// Evidence for a fan-out latch entry. The counts are zero: the fact is the suspension, listed
    /// in `suspended_rigs` (filled with the other tracker-wide fields).
    fn fanout_evidence(
        &self,
        sensor: &SensorId,
        at: UnixMillis,
    ) -> PersistentContradictionEvidence {
        let params = self.lane_params(sensor);
        PersistentContradictionEvidence {
            sensor: sensor.clone(),
            window_start_ms: at.get().saturating_sub(params.enter_window_ms()),
            window_end_ms: at.get(),
            eligible: 0,
            contradicted: 0,
            buckets_hit: 0,
            rigs: Vec::new(),
            median_innovation_reduced_chi2: None,
            thresholds: params.thresholds(),
            trigger: Trigger::FanOut,
            producers: Vec::new(),
            suspended_rigs: Vec::new(),
            demoted_pairs: Vec::new(),
            rigs_truncated: 0,
            suspended_rigs_truncated: 0,
            demoted_pairs_truncated: 0,
            soft_causes: Vec::new(),
        }
    }

    /// Re-derives `sensor`, appending the lane transitions that belong to it, a sensor-level
    /// transition when the derived health changed, and warning and recalibration effects.
    /// `why` overrides the reason of the sensor-level transition.
    pub(super) fn reconcile(
        &mut self,
        sensor: &SensorId,
        at: UnixMillis,
        lane_trs: &[LaneTransition],
        why: Option<TransitionWhy>,
        out: &mut Update,
    ) {
        let Some(state) = self.sensors.get(sensor) else {
            return;
        };
        let verdict = self.verdict_of(sensor, state);
        let new_health = self.derived_of(sensor, state);
        let summaries = self.summaries(state);
        let untagged: Vec<ProducerId> = state
            .lanes
            .values()
            .filter(|lane| lane.counts_toward_n())
            .filter(|lane| self.producer_map.group_of(lane.producer()).is_untagged())
            .map(|lane| lane.producer().clone())
            .collect();
        let own: Vec<&LaneTransition> = lane_trs.iter().filter(|t| &t.sensor == sensor).collect();
        for lt in &own {
            out.transitions.push(Transition {
                sensor: lt.sensor.clone(),
                level: TransitionLevel::Lane {
                    producer: lt.producer.clone(),
                },
                from: lt.from,
                to: lt.to,
                at: lt.at,
                why: TransitionWhy::Lane(lt.reason.clone()),
                evidence: lt.evidence.clone(),
            });
        }
        let cause = own
            .iter()
            .find(|t| t.to == new_health)
            .or(own.first())
            .map(|t| TransitionWhy::Lane(t.reason.clone()));
        let entry_evidence = own
            .iter()
            .find(|t| t.to == ContradictionHealth::Persistent)
            .and_then(|t| t.evidence.clone())
            .or_else(|| {
                (why == Some(TransitionWhy::FanOutSuspended))
                    .then(|| self.fanout_evidence(sensor, at))
            });
        let mut evidence = entry_evidence;
        if let Some(ev) = evidence.as_mut() {
            self.fill_evidence(ev, &summaries);
        }
        let below_floor = verdict.below_group_floor;
        let suspended = self.fanout.is_suspended(sensor);
        let Some(state) = self.sensors.get_mut(sensor) else {
            return;
        };
        let mut changed = false;
        if new_health != state.derived {
            let from = state.derived;
            let to_persistent = new_health == ContradictionHealth::Persistent;
            let sensor_evidence = if to_persistent {
                evidence.or_else(|| state.last_evidence.clone())
            } else {
                None
            };
            match new_health {
                ContradictionHealth::Persistent => {
                    state.last_evidence.clone_from(&sensor_evidence);
                }
                ContradictionHealth::Probation => state.probation_started = Some(at),
                ContradictionHealth::Clear => {
                    state.rescore_incomplete = false;
                    state.last_evidence = None;
                    state.probation_started = None;
                }
                ContradictionHealth::Watching => {}
            }
            out.transitions.push(Transition {
                sensor: sensor.clone(),
                level: TransitionLevel::Sensor,
                from,
                to: new_health,
                at,
                why: why.or(cause).unwrap_or(TransitionWhy::GroupsChanged),
                evidence: sensor_evidence,
            });
            if to_persistent {
                out.effects.push(Effect::RecalibrationRequested {
                    sensor: sensor.clone(),
                    urgency: Urgency::Recommended,
                });
            }
            state.derived = new_health;
            changed = true;
        }
        // Restored state (the inherited floor and a carried unrecognised cause or state) is
        // released only once the sensor is Clear with no lane above Clear. Watching and Probation
        // lanes are warning-grade (5.4) and leave the vote Clear, so releasing on the vote alone
        // would let an untrusted record read as healthy after one vote.
        let settled = new_health == ContradictionHealth::Clear
            && verdict.warning.is_none()
            && verdict.n_groups > 0;
        if settled && (state.inherit.is_some() || state.carried.is_some()) {
            state.inherit = None;
            state.carried = None;
            changed = true;
        }
        if verdict.warning != state.warning {
            out.effects.push(match &verdict.warning {
                Some(warning) => Effect::WarningRaised {
                    sensor: sensor.clone(),
                    warning: warning.clone(),
                },
                None => Effect::WarningCleared {
                    sensor: sensor.clone(),
                },
            });
            state.warning = verdict.warning;
            changed = true;
        }
        let tags = tags_from(state, below_floor, suspended);
        if tags != state.tags {
            state.tags = tags;
            changed = true;
        }
        if untagged.len() >= 2 && !state.untagged_notice {
            out.effects.push(Effect::UntaggedProducersCollapsed {
                sensor: sensor.clone(),
                untagged_producers: untagged,
            });
            state.untagged_notice = true;
            changed = true;
        }
        if changed {
            state.touch(at);
        }
    }
}
