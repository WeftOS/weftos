//! Ineligible readings, dropouts and timing-uncertainty folding.

mod gate_common;

use gate_common::{dropout, gate, known, reading, standard, tick, tick_at, verdict};
use weftos_compensator::gate::Action;
use weftos_compensator::model::ReadingFlags;
use weftos_sensor_health::{IneligibleReason, Verdict};

type Setter = fn(&mut ReadingFlags);

#[test]
fn every_reading_flag_maps_to_its_reason_and_casts_no_judgement() {
    let cases: [(Setter, IneligibleReason); 9] = [
        (
            |f| f.clock_invalid = true,
            IneligibleReason::ClockQualityInvalid,
        ),
        (
            |f| f.timestamp_mismatch = true,
            IneligibleReason::TimestampMismatch,
        ),
        (
            |f| f.no_clock_correction = true,
            IneligibleReason::NoClockCorrection,
        ),
        (
            |f| f.phase_alignment_failed = true,
            IneligibleReason::PhaseAlignmentFailed,
        ),
        (
            |f| f.geometry_insufficient = true,
            IneligibleReason::GeometryInsufficient,
        ),
        (|f| f.lag_transition = true, IneligibleReason::LagTransition),
        (
            |f| f.recalibration_in_flight = true,
            IneligibleReason::RecalibrationInFlight,
        ),
        (|f| f.invalid_frame = true, IneligibleReason::InvalidFrame),
        (
            |f| f.node_moved = true,
            IneligibleReason::NodeMovedUnregistered,
        ),
    ];
    for (set, reason) in cases {
        let mut g = gate(&standard());
        let mut t = tick_at(0, 4, 40.0);
        set(&mut t.readings[0].flags);
        let out = g.step(&t, known).remove(0);
        assert_eq!(
            verdict(&out),
            Verdict::Ineligible(reason.clone()),
            "{reason:?}"
        );
        assert_eq!(out.nis, None, "{reason:?}");
        assert!(out.vote.as_ref().unwrap().stats().is_none(), "{reason:?}");
        assert_eq!(
            out.windowed_reduced_chi2, None,
            "an ineligible tick is not windowed"
        );
    }
}

#[test]
fn invalid_frame_is_rejected_and_other_flags_predict_only() {
    let mut g = gate(&standard());
    let mut t = tick_at(0, 4, 20.0);
    t.readings[0].flags.invalid_frame = true;
    let out = g.step(&t, known).remove(0);
    assert_eq!(out.action, Action::Reject);
    assert_eq!(out.variance_scale, 1.0);

    let mut t = tick_at(1000, 4, 20.0);
    t.readings[0].flags.lag_transition = true;
    let out = g.step(&t, known).remove(0);
    assert_eq!(out.action, Action::PredictOnly);
    assert_eq!(out.variance_scale, 3.0);
}

#[test]
fn flagged_readings_do_not_feed_other_sensors_estimates() {
    let defs = standard();
    let mut g = gate(&defs);
    let mut t = tick_at(0, 4, 20.0);
    // rig1 is flagged and reads garbage; if it were pooled the target would see a big innovation.
    t.readings[1] = reading(1, 500.0);
    t.readings[1].flags.invalid_frame = true;
    let out = g.step(&t, known).remove(0);
    assert_eq!(verdict(&out), Verdict::Supported);
}

#[test]
fn a_flagged_rig_is_not_a_rig() {
    let defs = standard();
    let mut g = gate(&defs);
    let mut t = tick_at(0, 4, 40.0);
    t.readings[2].flags.lag_transition = true;
    t.readings[3].flags.lag_transition = true;
    assert_eq!(
        verdict(&g.step(&t, known).remove(0)),
        Verdict::Uncorroborated
    );
}

#[test]
fn non_finite_or_wrong_length_values_are_invalid_numeric() {
    let mut g = gate(&standard());
    let mut t = tick_at(0, 4, 20.0);
    t.readings[0].value = Some(vec![f64::NAN]);
    let out = g.step(&t, known).remove(0);
    assert_eq!(
        verdict(&out),
        Verdict::Ineligible(IneligibleReason::InvalidNumeric)
    );

    let mut t = tick_at(1000, 4, 20.0);
    t.readings[0].value = Some(vec![1.0, 2.0]);
    let out = g.step(&t, known).remove(0);
    assert_eq!(
        verdict(&out),
        Verdict::Ineligible(IneligibleReason::InvalidNumeric)
    );
}

#[test]
fn a_dropout_produces_no_vote_and_the_others_carry_on() {
    let mut g = gate(&standard());
    let t = tick(
        0,
        vec![
            gate_common::dropout(0),
            reading(1, 20.0),
            reading(2, 20.0),
            reading(3, 20.0),
        ],
    );
    let outs = g.step(&t, known);
    assert_eq!(outs.len(), 4, "one output per sensor");
    assert!(outs[0].vote.is_none());
    assert_eq!(outs[0].nis, None);
    assert!(outs[1].vote.is_some());

    // a sensor missing from the tick altogether is a dropout too
    let t = tick(
        1000,
        vec![reading(1, 20.0), reading(2, 20.0), reading(3, 20.0)],
    );
    assert!(g.step(&t, known)[0].vote.is_none());
    let _ = dropout(0);
}

#[test]
fn timing_uncertainty_is_folded_into_s() {
    let defs = standard()[..3].to_vec();
    // residual 4.5 on S = 2.25 is exactly 9.0.
    let mut g = gate(&defs);
    let plain = g.step(&tick_at(0, 3, 24.5), known).remove(0);
    assert_eq!(plain.reduced_chi2, Some(9.0));

    // sigma_t 1000 ms and dy/dt 0.01 per ms add (1000 * 0.01)^2 = 100 to S.
    let mut defs = standard()[..3].to_vec();
    defs[0].sigma_t_ms = 1000.0;
    let mut g = gate(&defs);
    let mut t = tick_at(0, 3, 24.5);
    t.readings[0].dydt_per_ms = vec![0.01];
    let folded = g.step(&t, known).remove(0);
    let expected = 4.5_f64.powi(2) / (2.25 + 100.0);
    let got = folded.reduced_chi2.unwrap();
    assert!((got - expected).abs() < 1e-12, "got {got}, want {expected}");
    assert!(got < plain.reduced_chi2.unwrap());
    assert_eq!(verdict(&folded), Verdict::Supported);

    // with no dy/dt the timing term is zero and nothing changes
    let mut g = gate(&defs);
    let out = g.step(&tick_at(0, 3, 24.5), known).remove(0);
    assert_eq!(out.reduced_chi2, Some(9.0));
}
