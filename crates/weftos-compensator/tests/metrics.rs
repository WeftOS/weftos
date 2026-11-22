//! Metric tests: edge cases on hand-built data, plus the baseline on the E0 fixture.

use weftos_compensator::fixture::{E0Config, e0, e0_sensor};
use weftos_compensator::metrics::baseline::{ZConfig, zscore};
use weftos_compensator::metrics::{
    Judgements, Label, auc, false_flag_rate, fixture_auc, localisation_rms, position_truth,
    rejection, time_to_detect, uncorroborated_share,
};
use weftos_compensator::model::{
    FaultKind, FaultLabel, Fixture, Quantity, Reading, ReadingFlags, SensorDef, Tick, TrueEvent,
};

#[test]
fn auc_perfect_inverted_random_and_ties() {
    assert_eq!(
        auc(&[(0.1, false), (0.2, false), (0.8, true), (0.9, true)]),
        Some(1.0)
    );
    assert_eq!(
        auc(&[(0.1, true), (0.2, true), (0.8, false), (0.9, false)]),
        Some(0.0)
    );
    assert_eq!(auc(&[(0.5, true), (0.5, false)]), Some(0.5));
    // All tied across classes: exactly one half whatever the counts.
    assert_eq!(
        auc(&[
            (1.0, true),
            (1.0, true),
            (1.0, false),
            (1.0, false),
            (1.0, false)
        ]),
        Some(0.5)
    );
    // One positive tied with one of two negatives and above the other: (1 + 0.5) / 2.
    assert_eq!(auc(&[(1.0, true), (1.0, false), (0.0, false)]), Some(0.75));
}

#[test]
fn auc_needs_both_classes_and_ignores_nan() {
    assert_eq!(auc(&[]), None);
    assert_eq!(auc(&[(1.0, true), (2.0, true)]), None);
    assert_eq!(auc(&[(1.0, false)]), None);
    assert_eq!(auc(&[(f64::NAN, true), (0.0, false)]), None);
    assert_eq!(
        auc(&[(f64::NAN, true), (1.0, true), (0.0, false)]),
        Some(1.0)
    );
}

fn tiny_fixture() -> Fixture {
    let def = |id: &str| SensorDef {
        id: id.into(),
        quantity: Quantity::Presence,
        zone: "z".into(),
        tags: vec![],
        scale: vec![1.0],
        offset: vec![0.0],
        sigma: vec![1.0],
        sigma_t_ms: 0.0,
        native_period_ms: 1000,
        evidence_level: 1,
        synthetic: false,
    };
    let ticks = (0..10)
        .map(|k| Tick {
            at_ms: k * 1000,
            readings: (0..2)
                .map(|s| Reading {
                    sensor: s,
                    value: Some(vec![0.0]),
                    dydt_per_ms: vec![0.0],
                    flags: ReadingFlags::default(),
                })
                .collect(),
        })
        .collect();
    Fixture {
        sensors: vec![def("a"), def("b")],
        ticks,
        truth: vec![vec![]; 10],
        // Sensor 0 faulty on ticks 2..=5. A multi-sensor event on ticks 6..=7 and a
        // single-sensor event on sensor 1 over ticks 8..=9.
        faults: vec![FaultLabel {
            sensors: vec![0],
            kind: FaultKind::Offset,
            start_ms: 2000,
            end_ms: 5000,
        }],
        events: vec![
            TrueEvent {
                seen_by: vec![0, 1],
                start_ms: 6000,
                end_ms: 7000,
            },
            TrueEvent {
                seen_by: vec![1],
                start_ms: 8000,
                end_ms: 9000,
            },
        ],
        seed: 0,
    }
}

fn judgements(f: impl Fn(usize, usize) -> (f64, Label)) -> Judgements {
    let mut j = Judgements::default();
    for k in 0..10 {
        let row: Vec<(f64, Label)> = (0..2).map(|s| f(k, s)).collect();
        j.scores.push(row.iter().map(|r| r.0).collect());
        j.labels.push(row.iter().map(|r| r.1).collect());
    }
    j
}

#[test]
fn time_to_detect_first_flag_minus_start_and_none_when_missed() {
    let fx = tiny_fixture();
    let j = judgements(|k, s| {
        if s == 0 && k >= 4 {
            (9.0, Label::Contradicted)
        } else {
            (0.0, Label::Supported)
        }
    });
    let d = time_to_detect(&fx, &j);
    assert_eq!(d.len(), 1);
    assert_eq!(d[0].time_to_detect_ms, Some(2000));
    // A flag before the span or after it does not count.
    let j = judgements(|k, s| {
        if s == 0 && (k == 1 || k == 6) {
            (9.0, Label::Contradicted)
        } else {
            (0.0, Label::Supported)
        }
    });
    assert_eq!(time_to_detect(&fx, &j)[0].time_to_detect_ms, None);
    // A flag on the first faulty tick is zero latency.
    let j = judgements(|k, s| {
        if s == 0 && k == 2 {
            (9.0, Label::Contradicted)
        } else {
            (0.0, Label::Supported)
        }
    });
    assert_eq!(time_to_detect(&fx, &j)[0].time_to_detect_ms, Some(0));
}

#[test]
fn fixture_auc_uses_fault_cells_as_positives() {
    let fx = tiny_fixture();
    let good = judgements(|k, s| {
        (
            if s == 0 && (2..=5).contains(&k) {
                5.0
            } else {
                0.1
            },
            Label::Supported,
        )
    });
    assert_eq!(fixture_auc(&fx, &good), Some(1.0));
    let blind = judgements(|_, _| (1.0, Label::Supported));
    assert_eq!(fixture_auc(&fx, &blind), Some(0.5));
    // Ineligible cells are dropped, so with all ineligible there is nothing to rank.
    let none = judgements(|_, _| (1.0, Label::Ineligible));
    assert_eq!(fixture_auc(&fx, &none), None);
}

#[test]
fn false_flag_rate_counts_only_multi_sensor_event_cells() {
    let fx = tiny_fixture();
    // Multi event: ticks 6,7 x sensors 0,1 = 4 cells. Flag 1 of 4; one ineligible is excluded.
    let j = judgements(|k, s| match (k, s) {
        (6, 0) => (9.0, Label::Contradicted),
        (7, 1) => (0.0, Label::Ineligible),
        _ => (0.0, Label::Supported),
    });
    assert_eq!(false_flag_rate(&fx, &j), Some(1.0 / 3.0));
    // Flags in the single-sensor event or on faulty cells do not leak in.
    let j = judgements(|k, s| {
        if k >= 8 || (s == 0 && k <= 5) {
            (9.0, Label::Contradicted)
        } else {
            (0.0, Label::Supported)
        }
    });
    assert_eq!(false_flag_rate(&fx, &j), Some(0.0));
    assert_eq!(
        false_flag_rate(
            &Fixture {
                events: vec![],
                ..tiny_fixture()
            },
            &j
        ),
        None
    );
}

#[test]
fn uncorroborated_share_on_single_sensor_events() {
    let fx = tiny_fixture();
    // Single event: ticks 8,9 on sensor 1 = 2 cells. One uncorroborated, one supported.
    let j = judgements(|k, s| {
        if s == 1 && k == 8 {
            (0.0, Label::Uncorroborated)
        } else {
            (0.0, Label::Supported)
        }
    });
    assert_eq!(uncorroborated_share(&fx, &j), Some(0.5));
    let all = judgements(|_, _| (0.0, Label::Uncorroborated));
    assert_eq!(uncorroborated_share(&fx, &all), Some(1.0));
}

#[test]
fn rms_error_skips_missing_ticks_and_handles_empty() {
    let est = vec![Some(vec![3.0, 4.0]), None, Some(vec![0.0, 0.0])];
    let truth = vec![
        Some(vec![0.0, 0.0]),
        Some(vec![1.0, 1.0]),
        Some(vec![0.0, 0.0]),
    ];
    // Errors 5 and 0 over two ticks: sqrt(25 / 2).
    assert_eq!(localisation_rms(&est, &truth), Some((12.5_f64).sqrt()));
    assert_eq!(localisation_rms(&[None], &truth), None);
    assert_eq!(localisation_rms(&[], &[]), None);
}

#[test]
fn rejection_counts_by_kind() {
    let mut fx = tiny_fixture();
    fx.faults.push(FaultLabel {
        sensors: vec![1],
        kind: FaultKind::MultipathGhost,
        start_ms: 0,
        end_ms: 3000,
    });
    let j = judgements(|k, s| match (k, s) {
        (1, 1) | (2, 1) => (9.0, Label::Contradicted),
        (3, 1) => (0.0, Label::Ineligible),
        _ => (0.0, Label::Supported),
    });
    let r = rejection(&fx, &j, FaultKind::MultipathGhost);
    assert_eq!((r.faulty, r.rejected), (3, 2));
    assert_eq!(r.ratio(), Some(2.0 / 3.0));
    assert_eq!(rejection(&fx, &j, FaultKind::Drift).ratio(), None);
}

#[test]
fn position_truth_reads_the_position_entry() {
    let mut fx = tiny_fixture();
    fx.truth[0] = vec![(Quantity::Position, "z".into(), vec![1.0, 2.0])];
    let t = position_truth(&fx);
    assert_eq!(t[0], Some(vec![1.0, 2.0]));
    assert_eq!(t[1], None);
}

#[test]
fn baseline_zscore_has_the_judgement_shape_and_never_corroborates() {
    let f = e0(3, &E0Config::default());
    let j = zscore(&f, &ZConfig::default());
    assert_eq!(j.labels.len(), f.ticks.len());
    assert_eq!(j.scores.len(), f.ticks.len());
    assert!(j.labels.iter().all(|row| row.len() == f.sensors.len()));
    assert!(
        j.labels
            .iter()
            .flatten()
            .all(|l| *l != Label::Uncorroborated)
    );
    // Warm-up is ineligible; a dropout cell is ineligible.
    assert_eq!(j.labels[0][e0_sensor::RADAR], Label::Ineligible);
    assert_eq!(j.labels[610][e0_sensor::DPS368], Label::Ineligible);
    assert_eq!(uncorroborated_share(&f, &j), Some(0.0));
}

#[test]
fn baseline_detects_big_faults_but_flags_true_events() {
    let f = e0(3, &E0Config::default());
    let j = zscore(&f, &ZConfig::default());
    let auc = fixture_auc(&f, &j).unwrap();
    // With no rig, slow faults are absorbed by the rolling window and every occupancy step looks
    // anomalous, so the baseline sits near chance. That is the bar the gate has to clear.
    assert!(auc > 0.3 && auc < 0.8, "baseline AUC {auc}");
    // The radar spike is 15 sigma on a quiet history: caught on its first tick.
    let d = time_to_detect(&f, &j);
    let spike = f
        .faults
        .iter()
        .position(|l| l.kind == FaultKind::Spike && l.sensors == [e0_sensor::RADAR])
        .unwrap();
    assert_eq!(d[spike].time_to_detect_ms, Some(0));
    // No rigs, so a real occupancy step looks like an anomaly: the false-flag rate is positive.
    let ff = false_flag_rate(&f, &j).unwrap();
    assert!(ff > 0.0, "false-flag rate {ff}");
}
