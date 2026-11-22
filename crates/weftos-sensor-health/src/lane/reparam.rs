//! Re-parameterising a live lane when its sensor is registered after the first vote.

use super::LaneState;
use crate::lane_types::LaneParams;
use crate::window::SlotSet;

impl LaneState {
    /// Replaces the lane's settings (window, bucket, slot period) and rebuilds the rings and the
    /// slot dedupe set from the tick history under them. Health is unchanged: it only moves on
    /// an eligible tick. The history is bounded, so ticks older than it are not re-counted.
    pub fn reparam(&mut self, params: LaneParams) {
        self.params = params;
        self.slots = SlotSet::new(self.params.history_cap);
        let slots: Vec<i64> = self
            .history
            .iter()
            .map(|t| self.params.slot_of(t.at_ms))
            .collect();
        for slot in slots {
            self.slots.insert(slot);
        }
        self.rebuild();
    }
}
