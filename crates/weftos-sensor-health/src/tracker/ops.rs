//! Recalibration inputs: the only way a Persistent sensor moves to Probation.

use super::ContradictionTracker;
use super::Inherit::Restored;
use crate::ids::{SensorId, UnixMillis};
use crate::lane_types::{LaneReason, LaneTransition, RecalibrationOutcome};
use crate::record::ContradictionHealth;
use crate::tracker_types::{TransitionWhy, Update};

impl ContradictionTracker {
    /// A recalibration of `sensor` finished (ADR-301 cert, ADR-135 baseline, or similar).
    ///
    /// Every Persistent lane of the sensor moves to Probation; other lanes only log it. A
    /// restored sensor's inherited Persistent (what later lanes start from) moves to Probation. Never
    /// clears anything by itself. An unknown sensor is ignored.
    pub fn recalibration_completed(&mut self, sensor: &SensorId, at: UnixMillis) -> Update {
        self.recalibrate(
            sensor,
            at,
            TransitionWhy::Lane(LaneReason::RecalibrationCompleted),
        )
    }

    /// A space certificate was replaced: every listed sensor goes through
    /// [`Self::recalibration_completed`], and the sensor-level transitions say
    /// [`TransitionWhy::ProbationAll`].
    pub fn probation_all(&mut self, sensors: &[SensorId], at: UnixMillis) -> Update {
        let mut out = Update::default();
        for sensor in sensors {
            let part = self.recalibrate(sensor, at, TransitionWhy::ProbationAll);
            out.transitions.extend(part.transitions);
            out.effects.extend(part.effects);
        }
        out
    }

    fn recalibrate(&mut self, sensor: &SensorId, at: UnixMillis, why: TransitionWhy) -> Update {
        let mut out = Update::default();
        let Some(state) = self.sensors.get_mut(sensor) else {
            return out;
        };
        let mut lane_trs: Vec<LaneTransition> = Vec::new();
        for lane in state.lanes.values_mut() {
            if let RecalibrationOutcome::MovedToProbation(transition) =
                lane.recalibration_completed(at)
            {
                lane_trs.push(*transition);
            }
        }
        // An inherited Persistent moves to Probation whether or not lanes exist, so a lane
        // created later starts from Probation, not from a Persistent the recalibration retired.
        if state.inherit == Some(Restored(ContradictionHealth::Persistent)) {
            state.inherit = Some(Restored(ContradictionHealth::Probation));
        }
        self.reconcile(sensor, at, &lane_trs, Some(why), &mut out);
        out
    }
}
