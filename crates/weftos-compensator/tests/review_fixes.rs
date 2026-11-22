//! Regression tests for the C3/C2 rust-review findings (must fix 1-3, should fix 5-7).

mod gate_common;

use gate_common::*;
use weftos_compensator::fixture::{CfoSpec, SpanSpec};
use weftos_compensator::fixture::{
    Co2Event, Co2EventKind, E0Config, E0bConfig, FaultSpec, GhostSpec, e0, e0_sensor, e0b,
};
use weftos_compensator::gate::{Action, Gate, GateConfig};
use weftos_compensator::model::{FaultKind, Fixture};
use weftos_sensor_health::{IneligibleReason, Verdict};

// ---- Must fix 1: non-finite numbers never become Contradicted ----

#[test]
fn infinite_variance_rigs_are_invalid_numeric_and_nothing_is_contradicted() {
    let mut defs = standard();
    for d in &mut defs[1..] {
        d.sigma = vec![1e200];
    }
    let mut g = gate(&defs);
    let outs = g.step(&tick_at(0, 4, 20.0), known);
    for out in &outs[1..] {
        assert_eq!(
            verdict(out),
            Verdict::Ineligible(IneligibleReason::InvalidNumeric)
        );
    }
    assert_ne!(verdict(&outs[0]), Verdict::Contradicted);
}

#[test]
fn underflowing_variance_is_invalid_numeric() {
    let mut defs = standard();
    defs[1].sigma = vec![1e-200];
    let out = g_step(&defs, tick_at(0, 4, 20.0));
    assert_eq!(
        verdict(&out[1]),
        Verdict::Ineligible(IneligibleReason::InvalidNumeric)
    );
}

#[test]
fn overflowing_innovation_is_invalid_numeric_not_contradicted() {
    let defs = standard();
    let mut g = gate(&defs);
    let t = tick(
        0,
        vec![
            reading(0, -1e308),
            reading(1, 1e308),
            reading(2, 1e308),
            reading(3, 1e308),
        ],
    );
    let out = g.step(&t, known).remove(0);
    assert_eq!(
        verdict(&out),
        Verdict::Ineligible(IneligibleReason::InvalidNumeric)
    );
    assert_eq!(out.action, Action::Reject);
    assert_eq!(out.reduced_chi2, None);
    assert_eq!(
        out.windowed_reduced_chi2, None,
        "the window is not poisoned"
    );
}

fn g_step(
    defs: &[weftos_compensator::model::SensorDef],
    t: weftos_compensator::model::Tick,
) -> Vec<weftos_compensator::gate::GateOutput> {
    gate(defs).step(&t, known)
}

// ---- Must fix 2: gaps clear the window and the reject timer ----

/// Five bad ticks, 1 s apart: the sensor is in the Reject state by tick 4.
fn drive_to_reject(g: &mut Gate) {
    for k in 0..5 {
        let out = g.step(&tick_at(k * 1000, 4, 30.0), known).remove(0);
        if k == 4 {
            assert_eq!(out.action, Action::Reject);
        }
    }
}

fn healthy_after_gap(g: &mut Gate, at_ms: i64) -> weftos_compensator::gate::GateOutput {
    g.step(&tick_at(at_ms, 4, 20.0), known).remove(0)
}

#[test]
fn a_long_dropout_clears_the_window_and_the_reject_timer() {
    let mut g = gate(&standard());
    drive_to_reject(&mut g);
    // The target drops out for an hour.
    for k in 0..3 {
        let mut t = tick_at(10_000 + k * 1000, 4, 20.0);
        t.readings[0] = dropout(0);
        assert_eq!(g.step(&t, known)[0].action, Action::Abstain);
    }
    let out = healthy_after_gap(&mut g, 3_601_000);
    assert_eq!(out.windowed_reduced_chi2, Some(out.reduced_chi2.unwrap()));
    assert_eq!(out.action, Action::Accept, "not Recalibrate");
}

#[test]
fn a_long_ineligible_spell_clears_the_window() {
    let mut g = gate(&standard());
    drive_to_reject(&mut g);
    let mut t = tick_at(5000, 4, 20.0);
    t.readings[0].flags.phase_alignment_failed = true;
    g.step(&t, known);
    let out = healthy_after_gap(&mut g, 600_000);
    assert_eq!(out.action, Action::Accept);
    assert!(out.windowed_reduced_chi2.unwrap() < 1.0);
}

#[test]
fn node_moved_and_recalibration_start_a_new_baseline_immediately() {
    for moved in [true, false] {
        let mut g = gate(&standard());
        drive_to_reject(&mut g);
        let mut t = tick_at(5000, 4, 20.0);
        if moved {
            t.readings[0].flags.node_moved = true;
        } else {
            t.readings[0].flags.recalibration_in_flight = true;
        }
        let out = g.step(&t, known).remove(0);
        assert_eq!(out.windowed_reduced_chi2, None);
        // The next tick is only 1 s later: far inside the gap bound, yet the window is fresh.
        let out = healthy_after_gap(&mut g, 6000);
        assert_eq!(out.action, Action::Accept, "moved {moved}");
    }
}

#[test]
fn a_short_dropout_keeps_the_window() {
    let mut g = gate(&standard());
    drive_to_reject(&mut g);
    let mut t = tick_at(5000, 4, 20.0);
    t.readings[0] = dropout(0);
    g.step(&t, known);
    let out = healthy_after_gap(&mut g, 6000);
    assert!(
        out.windowed_reduced_chi2.unwrap() > 9.0,
        "stale-but-recent evidence stays"
    );
}

#[test]
fn an_explicit_max_gap_overrides_the_derived_bound() {
    let cfg = GateConfig {
        max_gap_ms: Some(1500),
        ..GateConfig::default()
    };
    let mut g = Gate::new(&standard(), cfg).unwrap();
    drive_to_reject(&mut g);
    let out = healthy_after_gap(&mut g, 4000 + 2000);
    assert_eq!(out.windowed_reduced_chi2, Some(out.reduced_chi2.unwrap()));
}

// ---- Must fix 3: fixtures do not leak hidden truth through dydt ----

fn assert_own_backward_difference(f: &Fixture, period_ms: f64) {
    for i in 0..f.ticks[0].readings.len() {
        for k in 0..f.ticks.len() {
            let here = f.ticks[k].readings[i].value.as_ref();
            let before = k
                .checked_sub(1)
                .and_then(|p| f.ticks[p].readings[i].value.as_ref());
            let got = &f.ticks[k].readings[i].dydt_per_ms;
            match (before, here) {
                (Some(a), Some(b)) => {
                    let want: Vec<f64> =
                        a.iter().zip(b).map(|(a, b)| (b - a) / period_ms).collect();
                    assert_eq!(got, &want, "k {k} sensor {i}");
                }
                _ => assert!(got.iter().all(|d| *d == 0.0), "k {k} sensor {i}"),
            }
        }
    }
}

#[test]
fn e0_derivative_is_zero_after_a_dropout_and_from_own_readings() {
    let cfg = E0Config::default();
    let f = e0(11, &cfg);
    assert_own_backward_difference(&f, cfg.period_ms as f64);
    // The first reading after the ESP-A dropout (460..490) has no previous reading.
    let k = 490;
    assert!(
        f.ticks[k - 1].readings[e0_sensor::CSI_ESP_A]
            .value
            .is_none()
    );
    assert_eq!(
        f.ticks[k].readings[e0_sensor::CSI_ESP_A].dydt_per_ms,
        vec![0.0]
    );
}

#[test]
fn e0_derivative_does_not_see_truth_on_a_stuck_sensor() {
    let cfg = E0Config::default();
    let f = e0(11, &cfg);
    // ESP-B is stuck at 700..880: the frozen value has a zero derivative, whatever truth does.
    for k in 701..880 {
        assert_eq!(
            f.ticks[k].readings[e0_sensor::CSI_ESP_B].dydt_per_ms,
            vec![0.0],
            "k {k}"
        );
    }
}

#[test]
fn e0b_derivative_is_from_own_readings() {
    let cfg = E0bConfig::default();
    let f = e0b(4, &cfg);
    assert_own_backward_difference(&f, cfg_period(&f));
}

fn cfg_period(f: &Fixture) -> f64 {
    (f.ticks[1].at_ms - f.ticks[0].at_ms) as f64
}

// ---- Should fix 6: span arithmetic cannot overflow ----

#[test]
fn huge_span_lengths_clip_instead_of_overflowing() {
    let cfg = E0Config {
        faults: vec![
            FaultSpec {
                sensor: e0_sensor::RADAR,
                kind: FaultKind::Offset,
                start_tick: 10,
                len_ticks: usize::MAX,
                magnitude: 5.0,
            },
            FaultSpec {
                sensor: e0_sensor::MIC,
                kind: FaultKind::Spike,
                start_tick: usize::MAX,
                len_ticks: usize::MAX,
                magnitude: 5.0,
            },
        ],
        co2_events: vec![Co2Event {
            kind: Co2EventKind::Plume,
            start_tick: 5,
            len_ticks: usize::MAX,
        }],
        ..E0Config::default()
    };
    let f = e0(1, &cfg);
    let last = f.ticks.last().unwrap().at_ms;
    assert!(
        f.faults.iter().any(|l| l.end_ms == last),
        "clipped to the last tick"
    );
    assert!(f.events.iter().any(|e| e.end_ms == last));

    let cfg = E0bConfig {
        own_tx: Some(SpanSpec {
            start_tick: 3,
            len_ticks: usize::MAX,
        }),
        cfo: Some(CfoSpec {
            span: SpanSpec {
                start_tick: 7,
                len_ticks: usize::MAX,
            },
            bias_m: [1.0, 0.0],
            flag_phase_failure: true,
        }),
        ghost: Some(GhostSpec {
            start_tick: 9,
            end_tick: Some(usize::MAX),
            bias_m: [1.0, 1.0],
        }),
        ..E0bConfig::default()
    };
    let f = e0b(1, &cfg);
    assert!(!f.faults.is_empty());
}

// ---- Should fix 7: dropout and ineligible actions ----

#[test]
fn a_dropout_abstains_with_unit_variance_and_no_vote() {
    let mut t = tick_at(0, 4, 20.0);
    t.readings[0] = dropout(0);
    let out = gate(&standard()).step(&t, known).remove(0);
    assert_eq!(out.action, Action::Abstain);
    assert_eq!(out.variance_scale, 1.0);
    assert!(out.vote.is_none());
}

#[test]
fn ineligible_reasons_map_to_documented_actions() {
    type Set = fn(&mut weftos_compensator::model::ReadingFlags);
    let cases: [(Set, Action); 6] = [
        (|f| f.invalid_frame = true, Action::Reject),
        (|f| f.phase_alignment_failed = true, Action::Reject),
        (|f| f.geometry_insufficient = true, Action::Reject),
        (|f| f.clock_invalid = true, Action::Reject),
        (|f| f.lag_transition = true, Action::PredictOnly),
        (|f| f.node_moved = true, Action::PredictOnly),
    ];
    for (set, want) in cases {
        let mut t = tick_at(0, 4, 20.0);
        set(&mut t.readings[0].flags);
        let out = gate(&standard()).step(&t, known).remove(0);
        assert_eq!(out.action, want);
        assert_eq!(
            out.variance_scale,
            if want == Action::PredictOnly {
                3.0
            } else {
                1.0
            }
        );
    }
}

// ---- Should fix 5: largest agreeing subset of rigs ----

#[test]
fn one_disagreeing_rig_does_not_block_the_others() {
    let mut defs = standard();
    defs.push(def("rig4", 2.0, &["common-cause:board:r4"], 1));
    let mut g = gate(&defs);
    // Rigs 1..3 read 20, rig 4 reads 40 (a faulty rig). The target reads far from them.
    let t = tick(
        0,
        vec![
            reading(0, 50.0),
            reading(1, 20.0),
            reading(2, 20.0),
            reading(3, 20.0),
            reading(4, 40.0),
        ],
    );
    let out = g.step(&t, known).remove(0);
    assert_eq!(verdict(&out), Verdict::Contradicted);
    let vote = out.vote.as_ref().unwrap();
    let ids: Vec<&str> = vote.rigs().iter().map(|r| r.sensor.as_str()).collect();
    assert_eq!(
        ids,
        ["rig1", "rig2", "rig3"],
        "the faulty rig is not a witness"
    );
    assert!(vote.stats().unwrap().rig_agreement_reduced_chi2 <= 9.0);
}

#[test]
fn with_no_agreeing_pair_the_vote_lists_every_rig() {
    let defs = standard();
    let mut g = gate(&defs);
    let t = tick(
        0,
        vec![
            reading(0, 80.0),
            reading(1, 20.0),
            reading(2, 40.0),
            reading(3, 60.0),
        ],
    );
    let out = g.step(&t, known).remove(0);
    assert_eq!(verdict(&out), Verdict::Uncorroborated);
    assert_eq!(out.vote.as_ref().unwrap().rigs().len(), 3);
}

// ---- Should fix 4: the estimate pool is robust to one wild sensor ----

#[test]
fn a_wild_rig_does_not_drag_the_estimate_of_healthy_sensors() {
    // Target (sigma 0.5) plus rigs (sigma 2); rig3 reads +20. The healthy target is not
    // contradicted and is not pushed toward Reject by the outlier.
    let defs = standard();
    let mut g = gate(&defs);
    let mut worst = 0.0_f64;
    for k in 0..10 {
        let t = tick(
            k * 1000,
            vec![
                reading(0, 20.0),
                reading(1, 20.0),
                reading(2, 20.0),
                reading(3, 40.0),
            ],
        );
        let outs = g.step(&t, known);
        worst = worst.max(outs[0].reduced_chi2.unwrap());
        assert_eq!(outs[0].action, Action::Accept, "tick {k}");
        assert_eq!(verdict(&outs[0]), Verdict::Supported);
    }
    assert!(worst < 1.0, "reduced chi2 {worst}");
}

#[test]
fn own_tx_artifact_contradicts_only_the_beam() {
    let cfg = E0bConfig {
        ghost: None,
        cfo: None,
        own_tx: Some(SpanSpec {
            start_tick: 1300,
            len_ticks: 45,
        }),
        ..E0bConfig::default()
    };
    let f = e0b(1, &cfg);
    let mut g = Gate::new(&f.sensors, GateConfig::default()).unwrap();
    for (k, tick) in f.ticks.iter().enumerate() {
        let outs = g.step(tick, known);
        for out in &outs[1..] {
            assert_ne!(
                verdict(out),
                Verdict::Contradicted,
                "honest sensor {} contradicted at tick {k}",
                out.sensor
            );
        }
    }
}

#[test]
fn three_same_clock_sensors_do_not_outvote_two_independent_honest_ones() {
    // The target and two independent rigs read the truth (20). Three sensors on one clock
    // (one cause) agree on a wrong value (40). Counted by sensors the wrong cluster wins (3 v 2);
    // counted by independent causes the honest pool wins (2 v 1).
    let defs = vec![
        def("target", 0.5, &["common-cause:board:t"], 1),
        def("honest1", 2.0, &["common-cause:board:h1"], 1),
        def("honest2", 2.0, &["common-cause:board:h2"], 1),
        def("clock1", 2.0, &["common-cause:clock:x"], 1),
        def("clock2", 2.0, &["common-cause:clock:x"], 1),
        def("clock3", 2.0, &["common-cause:clock:x"], 1),
    ];
    let mut g = gate(&defs);
    let t = tick(
        0,
        vec![
            reading(0, 20.0),
            reading(1, 20.0),
            reading(2, 20.0),
            reading(3, 40.0),
            reading(4, 40.0),
            reading(5, 40.0),
        ],
    );
    let out = g.step(&t, known).remove(0);
    assert_eq!(verdict(&out), Verdict::Supported);
    assert!(out.reduced_chi2.unwrap() < 1.0, "{:?}", out.reduced_chi2);
}

#[test]
fn untagged_sensors_count_as_one_group_when_sizing_the_pool() {
    // Three untagged sensors agree on a wrong value; two tagged honest ones agree with the target.
    let defs = vec![
        def("target", 0.5, &["common-cause:board:t"], 1),
        def("honest1", 2.0, &["common-cause:board:h1"], 1),
        def("honest2", 2.0, &["common-cause:board:h2"], 1),
        def("u1", 2.0, &[], 1),
        def("u2", 2.0, &[], 1),
        def("u3", 2.0, &[], 1),
    ];
    let mut g = gate(&defs);
    let t = tick(
        0,
        (0..6)
            .map(|i| reading(i, if i < 3 { 20.0 } else { 40.0 }))
            .collect(),
    );
    let out = g.step(&t, known).remove(0);
    assert!(out.reduced_chi2.unwrap() < 1.0);
}
