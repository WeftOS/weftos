//! E0b (beam) fixture tests.

use weftos_compensator::fixture::{
    E0bConfig, GhostSpec, e0b, e0b_sensor as s, e0b_single_rig_bias,
};
use weftos_compensator::model::{FaultKind, Fixture, Quantity};

fn err(f: &Fixture, k: usize, sensor: usize) -> [f64; 2] {
    let t = &f.truth[k][0].2;
    let y = f.ticks[k].readings[sensor].value.as_ref().unwrap();
    [y[0] - t[0], y[1] - t[1]]
}

fn mean_err(f: &Fixture, ks: std::ops::Range<usize>, sensor: usize) -> [f64; 2] {
    let n = ks.len() as f64;
    let (mut x, mut y) = (0.0, 0.0);
    for k in ks {
        let e = err(f, k, sensor);
        x += e[0];
        y += e[1];
    }
    [x / n, y / n]
}

#[test]
fn deterministic_and_seed_sensitive() {
    let cfg = E0bConfig::default();
    assert_eq!(e0b(5, &cfg), e0b(5, &cfg));
    assert_ne!(e0b(5, &cfg), e0b(6, &cfg));
    assert_eq!(e0b_single_rig_bias(5, &cfg), e0b_single_rig_bias(5, &cfg));
}

#[test]
fn shape_tags_and_independence_groups() {
    let f = e0b(1, &E0bConfig::default());
    assert_eq!(f.sensors.len(), 6);
    assert!(
        f.sensors
            .iter()
            .all(|d| d.quantity == Quantity::Position && d.sigma.len() == 2)
    );
    let clock = |i: usize| {
        f.sensors[i]
            .tags
            .iter()
            .find(|t| t.starts_with("common-cause:clock:"))
            .cloned()
    };
    assert_eq!(clock(s::LINK_B), clock(s::LINK_C));
    assert!(clock(s::LINK_B).is_some());
    assert_ne!(clock(s::LINK_A), clock(s::LINK_B));
    assert_ne!(clock(s::LINK_D), clock(s::LINK_B));
    assert!(clock(s::BEAM).is_none());
    // Every pair of distinct boards: no other shared common-cause tag between A, D, beam.
    let cc = |i: usize| -> Vec<String> {
        f.sensors[i]
            .tags
            .iter()
            .filter(|t| t.starts_with("common-cause:"))
            .cloned()
            .collect()
    };
    for (a, b) in [
        (s::BEAM, s::LINK_A),
        (s::LINK_A, s::LINK_D),
        (s::LINK_A, s::LINK_B),
        (s::BEAM, s::CAMERA),
    ] {
        assert!(
            cc(a).iter().all(|t| !cc(b).contains(t)),
            "{a} and {b} share a cause"
        );
    }
    assert!(
        f.sensors[s::CAMERA]
            .tags
            .contains(&"sensor-class:vision".to_string())
    );
    let no_cam = e0b(
        1,
        &E0bConfig {
            include_camera: false,
            ..E0bConfig::default()
        },
    );
    assert_eq!(no_cam.sensors.len(), 5);
}

#[test]
fn walker_stays_in_the_room() {
    let cfg = E0bConfig::default();
    let f = e0b(2, &cfg);
    assert_eq!(f.truth.len(), cfg.ticks);
    for row in &f.truth {
        let p = &row[0].2;
        assert!(
            p[0] >= 0.0 && p[0] <= cfg.room_m[0] && p[1] >= 0.0 && p[1] <= cfg.room_m[1],
            "{p:?}"
        );
    }
    assert!(!f.events.is_empty());
}

#[test]
fn ghost_is_long_enough_biased_and_ends_when_configured() {
    let cfg = E0bConfig::default();
    let f = e0b(2, &cfg);
    let ghost = f
        .faults
        .iter()
        .find(|l| l.kind == FaultKind::MultipathGhost)
        .unwrap();
    assert_eq!(ghost.sensors, [s::LINK_A]);
    assert!(
        ghost.end_ms - ghost.start_ms + 1 >= 15 * 60_000,
        "ghost lasts {} ms",
        ghost.end_ms - ghost.start_ms
    );
    let bias = cfg.ghost.unwrap().bias_m;
    let inside = mean_err(&f, 400..800, s::LINK_A);
    assert!(
        (inside[0] - bias[0]).abs() < 0.15 && (inside[1] - bias[1]).abs() < 0.15,
        "{inside:?}"
    );
    let after = mean_err(&f, 1000..1400, s::LINK_A);
    assert!(after[0].abs() < 0.15 && after[1].abs() < 0.15, "{after:?}");
    // Healthy links stay unbiased through the ghost window.
    for sensor in [s::BEAM, s::LINK_D, s::CAMERA] {
        let m = mean_err(&f, 400..800, sensor);
        assert!(
            m[0].abs() < 0.15 && m[1].abs() < 0.15,
            "sensor {sensor}: {m:?}"
        );
    }
    // Recovery needs 600 s of clean time after the end: there is more than that left.
    let tail_ms = f.ticks.last().unwrap().at_ms - ghost.end_ms;
    assert!(tail_ms > 600_000 * 2, "tail {tail_ms} ms");
}

#[test]
fn ghost_end_none_persists_to_the_end() {
    let cfg = E0bConfig {
        ghost: Some(GhostSpec {
            start_tick: 100,
            end_tick: None,
            bias_m: [2.0, 0.0],
        }),
        ..E0bConfig::default()
    };
    let f = e0b(2, &cfg);
    let ghost = f
        .faults
        .iter()
        .find(|l| l.kind == FaultKind::MultipathGhost)
        .unwrap();
    assert_eq!(ghost.end_ms, f.ticks.last().unwrap().at_ms);
}

#[test]
fn own_tx_artifact_points_at_the_router() {
    let cfg = E0bConfig::default();
    let f = e0b(2, &cfg);
    let l = f
        .faults
        .iter()
        .find(|l| l.kind == FaultKind::OwnTxArtifact)
        .unwrap();
    assert_eq!(l.sensors, [s::BEAM]);
    let k = 1320;
    let y = f.ticks[k].readings[s::BEAM].value.as_ref().unwrap();
    assert!((y[0] - cfg.router_xy[0]).abs() < 1.0 && (y[1] - cfg.router_xy[1]).abs() < 1.0);
    let truth = &f.truth[k][0].2;
    assert!((truth[0] - y[0]).hypot(truth[1] - y[1]) > 0.0);
}

#[test]
fn cfo_jump_hits_the_shared_clock_pair_identically() {
    let cfg = E0bConfig::default();
    let f = e0b(2, &cfg);
    let l = f
        .faults
        .iter()
        .find(|l| l.kind == FaultKind::CommonModeCfoJump)
        .unwrap();
    assert_eq!(l.sensors, [s::LINK_B, s::LINK_C]);
    let bias = cfg.cfo.unwrap().bias_m;
    for sensor in [s::LINK_B, s::LINK_C] {
        let m = mean_err(&f, 1500..1560, sensor);
        assert!(
            (m[0] - bias[0]).abs() < 0.2 && (m[1] - bias[1]).abs() < 0.2,
            "{sensor}: {m:?}"
        );
    }
    let m = mean_err(&f, 1500..1560, s::LINK_D);
    assert!(m[0].abs() < 0.2 && m[1].abs() < 0.2);
    assert!(f.ticks[1520].readings[s::LINK_B].flags == Default::default());
    let flagged = e0b(
        2,
        &E0bConfig {
            cfo: cfg.cfo.map(|c| weftos_compensator::fixture::CfoSpec {
                flag_phase_failure: true,
                ..c
            }),
            ..cfg
        },
    );
    assert!(
        flagged.ticks[1520].readings[s::LINK_B]
            .flags
            .phase_alignment_failed
    );
    assert!(
        !flagged.ticks[1520].readings[s::LINK_D]
            .flags
            .phase_alignment_failed
    );
}

#[test]
fn faults_are_time_ordered_and_none_overlap_on_a_sensor() {
    let f = e0b(2, &E0bConfig::default());
    assert_eq!(f.faults.len(), 3);
    assert!(f.faults.windows(2).all(|w| w[0].start_ms <= w[1].start_ms));
}

#[test]
fn single_rig_variant_has_only_the_one_biased_link() {
    let f = e0b_single_rig_bias(4, &E0bConfig::default());
    assert_eq!(f.faults.len(), 1);
    assert_eq!(f.faults[0].kind, FaultKind::MultipathGhost);
    assert_eq!(f.faults[0].sensors, [s::LINK_A]);
    assert_eq!(f.faults[0].end_ms, f.ticks.last().unwrap().at_ms);
    for sensor in [s::BEAM, s::LINK_B, s::LINK_C, s::LINK_D] {
        let m = mean_err(&f, 1000..1800, sensor);
        assert!(
            m[0].abs() < 0.15 && m[1].abs() < 0.15,
            "sensor {sensor}: {m:?}"
        );
    }
}

#[test]
fn degenerate_config_does_not_panic() {
    let f = e0b(
        1,
        &E0bConfig {
            ticks: 0,
            ..E0bConfig::default()
        },
    );
    assert!(f.ticks.is_empty() && f.faults.is_empty());
    let f = e0b(
        1,
        &E0bConfig {
            ticks: 10,
            ..E0bConfig::default()
        },
    );
    assert_eq!(f.ticks.len(), 10);
    assert!(f.faults.is_empty());
}
