//! Installing restored state into a fresh tracker (used by [`restore`](crate::restore())).

use std::collections::BTreeMap;

use super::{Carried, ContradictionTracker, Inherit, SensorState};
use crate::cause::DomainStateKind;
use crate::fanout::TableFull;
use crate::ids::{ProducerId, SensorId, UnixMillis};
use crate::lane::LaneState;
use crate::record::{ContradictionHealth, SensorHealthRecord};
use crate::restore::RestoreKind;

impl ContradictionTracker {
    /// Installs the stored record of one sensor. `floor_watching` is set when a newer record for
    /// the sensor was unreadable, so the sensor can not come back as Clear.
    ///
    /// Lanes: a record with a lane vector rebuilds every lane at its recorded state, so N, M, the
    /// derived health and the lone-dissent warning come back exactly (a Persistent record is a
    /// floor: if the rebuilt lanes derive lower, every lane is raised to it). A record without
    /// one (older writers) is rebuilt conservatively: one lane per producer in its evidence or
    /// warning (a lane named by the warning at the warning's severity, the others at the record's
    /// health). A record that names no producers installs none: the sensor holds the record's
    /// health as inherited state, and every lane created later starts from it until Clear.
    pub(crate) fn install_restored(
        &mut self,
        rec: &SensorHealthRecord,
        floor_watching: bool,
        now: UnixMillis,
    ) -> Vec<RestoreKind> {
        let sensor = &rec.sensor;
        let mut kinds = Vec::new();
        if let DomainStateKind::Unrecognised(raw) = &rec.state {
            kinds.push(RestoreKind::UnrecognisedState { raw: raw.clone() });
        }
        let odd_cause = rec.cause.as_ref().filter(|c| c.is_unrecognised());
        if let Some(cause) = odd_cause {
            kinds.push(RestoreKind::UnrecognisedCause {
                raw: cause.as_str().to_owned(),
            });
        }
        let not_known = rec.effective_state() != DomainStateKind::Known;
        let mut health = rec.health;
        if health == ContradictionHealth::Clear && (not_known || floor_watching) {
            health = ContradictionHealth::Watching;
            kinds.push(RestoreKind::FlooredToWatching);
        }
        let params = self.lane_params(sensor);
        let mut state = SensorState::new();
        state.inherit = (health != ContradictionHealth::Clear).then_some(Inherit::Restored(health));
        let named = Self::restored_lane_vector(rec, health);
        let build = |floor: ContradictionHealth| -> BTreeMap<ProducerId, LaneState> {
            named
                .iter()
                .map(|(producer, lane_health)| {
                    let lane = LaneState::restored(
                        sensor.clone(),
                        producer.clone(),
                        params.clone(),
                        (*lane_health).max(floor),
                        now,
                    );
                    (producer.clone(), lane)
                })
                .collect()
        };
        state.lanes = build(ContradictionHealth::Clear);
        // Untrusted: a newer record was unreadable, the record was floored above, its cause is
        // unrecognised, or its state is neither known nor degraded. A plain `degraded` record (every Persistent one) is trusted.
        let untrusted = floor_watching
            || kinds.contains(&RestoreKind::FlooredToWatching)
            || odd_cause.is_some()
            || matches!(
                rec.state,
                DomainStateKind::Unknown | DomainStateKind::Unrecognised(_)
            );
        let below_persistent = health == ContradictionHealth::Persistent
            && self.verdict_of(sensor, &state).health < health;
        if !rec.lanes.is_empty() {
            // A Persistent record whose lanes derive lower (a policy or tag change since it was
            // written) is held by raising every lane to it, never lower. An untrusted record
            // raises every lane to at least Watching, so the floor survives as a lane warning
            // until the lanes earn Clear. Otherwise Watching and Probation are warning-grade
            // (ADR-302 Am.1 section 6, 5.4): the lanes come back at their recorded states and the
            // vote decides.
            if below_persistent {
                state.lanes = build(health);
            } else if untrusted {
                state.lanes = build(ContradictionHealth::Watching);
            }
        }
        state.carried = (not_known || odd_cause.is_some()).then(|| Carried {
            cause: odd_cause.cloned(),
        });
        state.seq = rec.seq.saturating_add(1);
        state.touched_ms = now.get();
        state.restored_flag = true;
        let verdict = self.verdict_of(sensor, &state);
        // With counting lanes the vote decides (raised above for a Persistent record). With none,
        // `derived_of` holds the inherited record health.
        state.derived = self.derived_of(sensor, &state);
        // Evidence and the probation clock describe the sensor-level state, so they come back only
        // when the sensor derives one: a Probation record whose lanes vote Clear keeps its trial
        // on the lanes (each restarts its recover window at `now`), not on the sensor.
        let in_trial = matches!(
            state.derived,
            ContradictionHealth::Persistent | ContradictionHealth::Probation
        );
        state.last_evidence = rec.evidence.clone().filter(|_| in_trial);
        state.probation_started = (state.derived == ContradictionHealth::Probation).then_some(now);
        state.warning = verdict.warning;
        if rec.flags.rig_suspended {
            match self.fanout.suspend(sensor, now) {
                Ok(true) => kinds.push(RestoreKind::RigSuspensionRestored),
                Ok(false) => {}
                Err(TableFull) => kinds.push(RestoreKind::RigSuspensionLost),
            }
        }
        state.tags = super::tags::tags_from(
            &state,
            verdict.below_group_floor,
            self.fanout.is_suspended(sensor),
        );
        state.rescore_incomplete = rec.flags.rescore_incomplete;
        state.untagged_notice = rec.flags.untagged_notice_emitted;
        kinds.insert(
            0,
            RestoreKind::Restored {
                health: state.derived,
            },
        );
        self.sensors.insert(sensor.clone(), state);
        kinds
    }

    /// Producer to lane health for the record: the lane vector when present, else the legacy rule.
    fn restored_lane_vector(
        rec: &SensorHealthRecord,
        health: ContradictionHealth,
    ) -> BTreeMap<ProducerId, ContradictionHealth> {
        let mut producers = BTreeMap::new();
        if !rec.lanes.is_empty() {
            for lane in &rec.lanes {
                producers.insert(lane.producer.clone(), lane.health);
            }
            return producers;
        }
        for share in rec.evidence.iter().flat_map(|e| e.producers.iter()) {
            producers.insert(share.producer.clone(), health);
        }
        for producer in rec.warning.iter().flat_map(|w| w.producers.iter()) {
            let worst = rec.warning.as_ref().map_or(health, |w| w.worst.max(health));
            producers.insert(producer.clone(), worst);
        }
        producers
    }

    /// A sensor with no usable record starts in `Watching` and says so.
    pub(crate) fn install_no_state(&mut self, sensor: &SensorId, now: UnixMillis) {
        let mut state = SensorState::new();
        state.inherit = Some(Inherit::NoPersistedState);
        state.derived = ContradictionHealth::Watching;
        state.seq = 1;
        state.touched_ms = now.get();
        state.no_state_flag = true;
        state.tags = super::tags::tags_from(&state, false, self.fanout.is_suspended(sensor));
        self.sensors.insert(sensor.clone(), state);
    }
}
