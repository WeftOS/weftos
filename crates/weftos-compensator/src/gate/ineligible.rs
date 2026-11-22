//! Mapping of reading conditions to [`IneligibleReason`].

use weftos_sensor_health::IneligibleReason;

use super::config::Action;
use crate::model::ReadingFlags;

/// The first ineligibility the flags imply, in a fixed priority order, or `None`.
///
/// Priority: invalid frame, clock quality, timestamp mismatch, no clock correction, phase
/// alignment, geometry, lag transition, recalibration in flight, node moved.
pub(super) fn reason_for(flags: &ReadingFlags) -> Option<IneligibleReason> {
    let table = [
        (flags.invalid_frame, IneligibleReason::InvalidFrame),
        (flags.clock_invalid, IneligibleReason::ClockQualityInvalid),
        (
            flags.timestamp_mismatch,
            IneligibleReason::TimestampMismatch,
        ),
        (
            flags.no_clock_correction,
            IneligibleReason::NoClockCorrection,
        ),
        (
            flags.phase_alignment_failed,
            IneligibleReason::PhaseAlignmentFailed,
        ),
        (
            flags.geometry_insufficient,
            IneligibleReason::GeometryInsufficient,
        ),
        (flags.lag_transition, IneligibleReason::LagTransition),
        (
            flags.recalibration_in_flight,
            IneligibleReason::RecalibrationInFlight,
        ),
        (flags.node_moved, IneligibleReason::NodeMovedUnregistered),
    ];
    table
        .into_iter()
        .find_map(|(set, reason)| set.then_some(reason))
}

/// The action for a reading the gate could not score.
///
/// The reading exists but cannot be compared, so the gate does not judge it. Readings whose
/// content or time or geometry cannot be trusted (invalid frame or number, clock problems, failed
/// phase alignment, insufficient geometry) are `Reject`: fusing them would inject unknown error.
/// A lag transition, a recalibration in flight and an unregistered move are `PredictOnly`: the
/// reading is real but the model of it is temporarily wrong, so it is fused at inflated variance.
/// A dropout (no reading at all) is `Abstain`, handled by the caller.
pub(super) fn action_for(reason: &IneligibleReason) -> Action {
    match reason {
        IneligibleReason::LagTransition
        | IneligibleReason::RecalibrationInFlight
        | IneligibleReason::NodeMovedUnregistered => Action::PredictOnly,
        _ => Action::Reject,
    }
}
