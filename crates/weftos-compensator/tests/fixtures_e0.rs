//! E0 (venq pack) fixture tests.

use weftos_compensator::fixture::{E0Config, e0, e0_sensor as s};
use weftos_compensator::model::{FaultKind, Fixture, Quantity};

fn truth_value(f: &Fixture, k: usize, q: Quantity) -> f64 {
    f.truth[k]
        .iter()
        .find(|(tq, _, _)| *tq == q)
        .expect("truth for quantity")
        .2[0]
}

fn under_fault(f: &Fixture, sensor: usize, at_ms: i64) -> bool {
    f.faults
        .iter()
        .any(|l| l.sensors.contains(&sensor) && at_ms >= l.start_ms && at_ms <= l.end_ms)
}

/// Standardised residual of a reading against the believed model and the hidden truth.
fn z(f: &Fixture, k: usize, sensor: usize) -> Option<f64> {
    let def = &f.sensors[sensor];
    let y = f.ticks[k].readings[sensor].value.as_ref()?[0];
    let q = truth_value(f, k, def.quantity);
    Some((y - (def.scale[0] * q + def.offset[0])) / def.sigma[0])
}

#[test]
fn same_seed_same_fixture_and_other_seed_differs() {
    let cfg = E0Config::default();
    assert_eq!(e0(7, &cfg), e0(7, &cfg));
    assert_ne!(e0(7, &cfg), e0(8, &cfg));
}

#[test]
fn default_shape_tags_and_calibration() {
    let f = e0(1, &E0Config::default());
    assert_eq!(f.ticks.len(), 1440);
    assert_eq!(f.truth.len(), 1440);
    assert_eq!(f.sensors.len(), s::COUNT);
    assert_eq!(f.ticks[1].at_ms - f.ticks[0].at_ms, 5_000);
    for (i, def) in f.sensors.iter().enumerate() {
        assert_eq!(def.zone, "room", "{}", def.id);
        assert!(
            def.tags.iter().any(|t| t.starts_with("common-cause:")),
            "{} untagged",
            def.id
        );
        assert_eq!(def.scale.len(), def.quantity.dim());
        assert!(def.sigma.iter().all(|s| *s > 0.0));
        assert!(def.evidence_level <= 3);
        assert_eq!(f.ticks[0].readings[i].sensor, i);
    }
    // The venq board hosts radar, mic, SHT35 and DPS368: one rig per quantity.
    let venq = "common-cause:board:venq-01".to_string();
    for i in [s::RADAR, s::MIC, s::SHT35, s::DPS368] {
        assert!(f.sensors[i].tags.contains(&venq), "{}", f.sensors[i].id);
    }
    for i in [
        s::CSI_ROUTER,
        s::CSI_ESP_A,
        s::TEMP_AUX,
        s::TEMP_WALL,
        s::CO2,
    ] {
        assert!(!f.sensors[i].tags.contains(&venq), "{}", f.sensors[i].id);
    }
}

#[test]
fn fault_spans_are_labelled_with_kind_and_sensor() {
    let cfg = E0Config::default();
    let f = e0(1, &cfg);
    assert_eq!(f.faults.len(), cfg.faults.len());
    for kind in [
        FaultKind::Spike,
        FaultKind::StuckAt,
        FaultKind::Offset,
        FaultKind::Drift,
        FaultKind::Lag,
        FaultKind::Dropout,
    ] {
        assert!(f.faults.iter().any(|l| l.kind == kind), "no {kind:?} fault");
    }
    let offset = f
        .faults
        .iter()
        .find(|l| l.kind == FaultKind::Offset && l.sensors == [s::SHT35])
        .unwrap();
    assert_eq!(offset.start_ms, f.ticks[900].at_ms);
    assert_eq!(offset.end_ms, f.ticks[1099].at_ms);
}

#[test]
fn default_faults_never_overlap_on_one_sensor() {
    let f = e0(1, &E0Config::default());
    for (i, a) in f.faults.iter().enumerate() {
        for b in &f.faults[i + 1..] {
            let share = a.sensors.iter().any(|s| b.sensors.contains(s));
            assert!(
                !(share && a.start_ms <= b.end_ms && b.start_ms <= a.end_ms),
                "{a:?} vs {b:?}"
            );
        }
    }
}

#[test]
fn clean_readings_follow_the_believed_model() {
    let f = e0(3, &E0Config::default());
    let (mut sum2, mut n) = (0.0, 0usize);
    for k in 0..f.ticks.len() {
        for sensor in 0..f.sensors.len() {
            if under_fault(&f, sensor, f.ticks[k].at_ms) {
                continue;
            }
            let z = z(&f, k, sensor).expect("no dropouts outside fault spans");
            assert!(z.abs() < 6.0, "tick {k} sensor {sensor} z {z}");
            sum2 += z * z;
            n += 1;
        }
    }
    let mean_z2 = sum2 / n as f64;
    assert!((mean_z2 - 1.0).abs() < 0.1, "mean z^2 = {mean_z2}");
}

#[test]
fn injected_faults_show_in_the_data() {
    let f = e0(3, &E0Config::default());
    // Offset on SHT35: +10 sigma through the span.
    let zs: Vec<f64> = (900..1100).filter_map(|k| z(&f, k, s::SHT35)).collect();
    let mean = zs.iter().sum::<f64>() / zs.len() as f64;
    assert!((mean - 10.0).abs() < 1.0, "mean z {mean}");
    // Dropout on DPS368: no reading at all for 20 ticks.
    assert!((600..620).all(|k| f.ticks[k].readings[s::DPS368].value.is_none()));
    assert!(f.ticks[620].readings[s::DPS368].value.is_some());
    // Stuck-at on ESP-B: one frozen value, and it is wrong somewhere because truth moves.
    let vals: Vec<f64> = (700..880)
        .map(|k| f.ticks[k].readings[s::CSI_ESP_B].value.as_ref().unwrap()[0])
        .collect();
    assert!(vals.windows(2).all(|w| w[0] == w[1]));
    assert!((700..880).any(|k| z(&f, k, s::CSI_ESP_B).unwrap().abs() > 4.0));
    // Spike on the radar: two ticks, 15 sigma.
    assert!(z(&f, 100, s::RADAR).unwrap() > 8.0 && z(&f, 101, s::RADAR).unwrap() > 8.0);
    // Lag on the router CSI: residual is large right after an occupancy change inside the span.
    assert!((1300..1400).any(|k| z(&f, k, s::CSI_ROUTER).unwrap().abs() > 4.0));
}

#[test]
fn true_events_are_not_faults_and_all_sensors_agree_on_them() {
    let f = e0(3, &E0Config::default());
    let multi: Vec<_> = f.events.iter().filter(|e| e.seen_by.len() > 1).collect();
    let single: Vec<_> = f.events.iter().filter(|e| e.seen_by.len() == 1).collect();
    assert!(multi.len() >= 10, "{} occupancy changes", multi.len());
    assert_eq!(single.len(), 2);
    assert!(single.iter().all(|e| e.seen_by == [s::CO2]));
    for e in &f.events {
        for (k, tick) in f.ticks.iter().enumerate() {
            if tick.at_ms < e.start_ms || tick.at_ms > e.end_ms {
                continue;
            }
            for &sensor in &e.seen_by {
                // Occupancy changes can coincide with a fault on one sensor; the metrics skip those
                // cells. Everywhere else the readings still match the truth: the event is real.
                if under_fault(&f, sensor, tick.at_ms) {
                    assert!(e.seen_by.len() > 1, "single-sensor event overlaps a fault");
                    continue;
                }
                assert!(
                    z(&f, k, sensor).unwrap().abs() < 6.0,
                    "sensor {sensor} tick {k}"
                );
            }
        }
    }
}

#[test]
fn co2_events_move_the_truth_and_lag_flag_is_co2_only() {
    let f = e0(3, &E0Config::default());
    let before = truth_value(&f, 799, Quantity::Co2);
    let after = truth_value(&f, 806, Quantity::Co2);
    assert!(
        after - before > 20.0,
        "plume raised CO2 by {}",
        after - before
    );
    for tick in &f.ticks {
        for r in &tick.readings {
            if r.sensor != s::CO2 {
                assert!(!r.flags.lag_transition);
            }
        }
    }
    let flagged = f
        .ticks
        .iter()
        .filter(|t| t.readings[s::CO2].flags.lag_transition)
        .count();
    assert!(flagged > 100, "only {flagged} lag-transition ticks");
    assert!(!f.ticks[0].readings[s::CO2].flags.lag_transition);
}

#[test]
fn derivative_is_the_backward_difference_of_the_sensors_own_readings() {
    let cfg = E0Config::default();
    let f = e0(3, &cfg);
    let period = cfg.period_ms as f64;
    for i in 0..f.ticks[0].readings.len() {
        assert_eq!(f.ticks[0].readings[i].dydt_per_ms, vec![0.0]);
        for k in 1..f.ticks.len() {
            let now = f.ticks[k].readings[i].value.as_ref().map(|v| v[0]);
            let before = f.ticks[k - 1].readings[i].value.as_ref().map(|v| v[0]);
            let want = match (before, now) {
                (Some(a), Some(b)) => (b - a) / period,
                _ => 0.0,
            };
            assert_eq!(
                f.ticks[k].readings[i].dydt_per_ms,
                vec![want],
                "k {k} i {i}"
            );
        }
    }
}

#[test]
fn degenerate_configs_do_not_panic() {
    let cfg = E0Config {
        ticks: 0,
        ..E0Config::default()
    };
    let f = e0(1, &cfg);
    assert!(f.ticks.is_empty() && f.faults.is_empty() && f.events.is_empty());
    let mut cfg = E0Config {
        ticks: 50,
        ..E0Config::default()
    };
    cfg.faults.push(weftos_compensator::fixture::FaultSpec {
        sensor: 99,
        kind: FaultKind::Spike,
        start_tick: 1,
        len_ticks: 1,
        magnitude: 1.0,
    });
    let f = e0(1, &cfg);
    assert_eq!(f.ticks.len(), 50);
    assert!(f.faults.iter().all(|l| l.sensors[0] < s::COUNT));
}
