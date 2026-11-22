//! Expiry eligibility of a restored lane (see `ContradictionTracker::advance`).

use super::{LaneState, Origin};
use crate::ids::UnixMillis;
use crate::record::ContradictionHealth;

impl LaneState {
    /// When restore built this lane, if it can still expire: restore created it, no vote has
    /// reached it since (and no recalibration moved it), and it is warning-grade (Watching or
    /// Probation). A restored Persistent lane never expires, so it fails closed.
    pub(crate) fn restored_idle_since(&self) -> Option<UnixMillis> {
        let warning_grade = matches!(
            self.health,
            ContradictionHealth::Watching | ContradictionHealth::Probation
        );
        if self.origin != Origin::Restored || self.touched || !warning_grade {
            return None;
        }
        self.restored_at_ms.map(UnixMillis::new)
    }
}
