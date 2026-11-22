//! Wire slugs of every known `IneligibleReason`, including the ADR-137 CSI reasons.

use weftos_sensor_health::IneligibleReason;

#[test]
fn csi_reasons_have_stable_slugs() {
    assert_eq!(
        IneligibleReason::PhaseAlignmentFailed.as_str(),
        "phase_alignment_failed"
    );
    assert_eq!(
        IneligibleReason::GeometryInsufficient.as_str(),
        "geometry_insufficient"
    );
}

#[test]
fn every_known_reason_round_trips_through_its_slug() {
    let all = [
        IneligibleReason::ClockQualityInvalid,
        IneligibleReason::TimestampMismatch,
        IneligibleReason::NoClockCorrection,
        IneligibleReason::LagTransition,
        IneligibleReason::RecalibrationInFlight,
        IneligibleReason::InvalidFrame,
        IneligibleReason::NodeMovedUnregistered,
        IneligibleReason::PhaseAlignmentFailed,
        IneligibleReason::GeometryInsufficient,
        IneligibleReason::InvalidNumeric,
    ];
    for reason in all {
        assert_eq!(
            IneligibleReason::from_slug(reason.as_str()),
            reason,
            "slug {}",
            reason.as_str()
        );
    }
}

#[test]
fn unknown_slug_is_kept_as_unrecognised() {
    let odd = IneligibleReason::from_slug("phase_alignment_failed_v2");
    assert!(matches!(odd, IneligibleReason::Unrecognised(_)));
    assert_eq!(odd.as_str(), "phase_alignment_failed_v2");
}
