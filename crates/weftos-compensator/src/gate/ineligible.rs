//! Mapping of reading conditions to [`IneligibleReason`].

use weftos_sensor_health::IneligibleReason;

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
