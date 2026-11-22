//! Fan-out suspensions caused by a re-grouping rather than by a new contradiction.
//!
//! A map rebuild (a sensor or producer registration, a pair demotion or restore) re-groups the
//! fan-out entries. When that raises a rig over the limit, [`FanoutMonitor::relabel`] suspends it
//! at once (fail closed) and the tracker queues it here. The queue is reported by the operation
//! that caused the rebuild, or at the latest by the next `advance`, with the same effect,
//! re-score and latch as a suspension from a vote.
//!
//! [`FanoutMonitor::relabel`]: crate::FanoutMonitor::relabel

use std::collections::BTreeSet;

use super::ContradictionTracker;
use crate::ids::{SensorId, UnixMillis};
use crate::lane_types::LaneTransition;
use crate::tracker_types::{Effect, TransitionWhy, Update};

impl ContradictionTracker {
    /// Takes the queued suspensions: emits `RigSuspended` for each, touches the rig's record and
    /// re-scores every lane without it. Returns the rigs, for the caller to reconcile with
    /// [`TransitionWhy::FanOutSuspended`].
    pub(super) fn take_pending_suspensions(
        &mut self,
        at: UnixMillis,
        lane_trs: &mut Vec<LaneTransition>,
        affected: &mut BTreeSet<SensorId>,
        effects: &mut Vec<Effect>,
    ) -> Vec<SensorId> {
        let rigs: Vec<SensorId> = std::mem::take(&mut self.pending_suspended)
            .into_iter()
            .collect();
        for rig in &rigs {
            effects.push(Effect::RigSuspended { rig: rig.clone() });
            self.sensors
                .entry(rig.clone())
                .or_insert_with(super::SensorState::new)
                .touch(at);
            self.rescore_all(rig, at, lane_trs, affected, effects);
            affected.insert(rig.clone());
        }
        rigs
    }

    /// Reports the queued suspensions into `out` and re-derives every affected sensor, at the
    /// tracker clock (or time 0 before any clock).
    pub(super) fn report_pending_suspensions(&mut self, out: &mut Update) {
        if self.pending_suspended.is_empty() {
            return;
        }
        let at = UnixMillis::new(self.clock_ms.unwrap_or(0));
        let mut lane_trs = Vec::new();
        let mut affected = BTreeSet::new();
        let rigs =
            self.take_pending_suspensions(at, &mut lane_trs, &mut affected, &mut out.effects);
        affected.extend(lane_trs.iter().map(|t| t.sensor.clone()));
        for name in &affected {
            let why = rigs
                .contains(name)
                .then_some(TransitionWhy::FanOutSuspended);
            self.reconcile(name, at, &lane_trs, why, out);
        }
    }
}
