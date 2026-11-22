//! Expiry of the silent-producer floor after an untrusted restore.

use super::ContradictionTracker;
use crate::ids::{ProducerId, SensorId, UnixMillis};
use crate::tracker_types::{Effect, Update};

impl ContradictionTracker {
    /// Drops every restored lane that is warning-grade, has had no vote since restore and is older
    /// than `restored_lane_expiry` (or the sensor's recover window, if longer), then re-derives each affected sensor. The registry is never
    /// touched, so the producer keeps its spec and group, and its next vote makes a fresh lane.
    pub(super) fn expire_restored_lanes(&mut self, now: UnixMillis, out: &mut Update) {
        let expiry_ms =
            i64::try_from(self.cfg.restored_lane_expiry().as_millis()).unwrap_or(i64::MAX);
        let mut due: Vec<(SensorId, Vec<ProducerId>)> = Vec::new();
        for (sensor, state) in &self.sensors {
            // Never sooner than the sensor's own recover window (stretched by a long native
            // period), so a lane can not expire before it could have earned Clear.
            let expiry_ms = expiry_ms.max(self.lane_params(sensor).recover_window_ms());
            let producers: Vec<ProducerId> = state
                .lanes
                .iter()
                .filter(|(_, lane)| {
                    lane.restored_idle_since()
                        .is_some_and(|since| now.get().saturating_sub(since.get()) >= expiry_ms)
                })
                .map(|(producer, _)| producer.clone())
                .collect();
            if !producers.is_empty() {
                due.push((sensor.clone(), producers));
            }
        }
        for (sensor, producers) in due {
            let Some(state) = self.sensors.get_mut(&sensor) else {
                continue;
            };
            let seq_before = state.seq;
            for producer in producers {
                state.lanes.remove(&producer);
                out.effects.push(Effect::RestoredLaneExpired {
                    sensor: sensor.clone(),
                    producer,
                });
            }
            self.reconcile(&sensor, now, &[], None, out);
            if let Some(state) = self.sensors.get_mut(&sensor)
                && state.seq == seq_before
            {
                state.touch(now);
            }
        }
    }
}
