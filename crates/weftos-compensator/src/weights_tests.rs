use super::*;
use weftos_sensor_health::TrackerConfig;

fn ramp() -> WeightRamp {
    WeightRamp::new(SensorId::new("s").expect("id"), WeightConfig::default()).expect("cfg")
}

fn at(ms: i64, health: ContradictionHealth, fraction: Option<f64>) -> WeightInput {
    WeightInput {
        at: UnixMillis::new(ms),
        health,
        contradicted_fraction: fraction,
        lane_warning: false,
    }
}

fn input(at_s: i64, health: ContradictionHealth, fraction: Option<f64>) -> WeightInput {
    at(at_s * 1000, health, fraction)
}

fn near(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-12
}

#[test]
fn persistent_drops_to_zero_at_once_and_resumes_at_the_floor() {
    let mut r = ramp();
    assert!(near(
        r.update(&input(0, ContradictionHealth::Clear, None)),
        1.0
    ));
    assert!(near(
        r.update(&input(2, ContradictionHealth::Persistent, Some(0.9))),
        0.0
    ));
    assert!(near(
        r.update(&input(4, ContradictionHealth::Probation, None)),
        0.0
    ));
    let w = r.update(&input(6, ContradictionHealth::Clear, None));
    assert!(near(w, 0.25), "{w}");
    let reasons: Vec<_> = r.audit().iter().map(|c| c.reason).collect();
    assert_eq!(
        reasons,
        [WeightReason::Abstains, WeightReason::ResumedAtFloor]
    );
}

#[test]
fn ramp_up_is_slow_and_reaches_one_after_the_window() {
    let mut r = ramp();
    r.update(&input(0, ContradictionHealth::Persistent, None));
    r.update(&input(2, ContradictionHealth::Clear, None));
    let w = r.update(&input(4, ContradictionHealth::Clear, None));
    assert!(w > 0.25 && w < 0.26, "{w}");
    for s in (6..=700).step_by(2) {
        r.update(&input(s, ContradictionHealth::Clear, None));
    }
    assert!(near(r.weight(), 1.0));
    let last = r.audit().last().expect("audit");
    assert!(near(last.to, 1.0), "trail ends at the weight");
}

#[test]
fn watching_penalty_is_proportional_floored_and_never_zero() {
    let mut r = ramp();
    for s in (0..60).step_by(2) {
        r.update(&input(s, ContradictionHealth::Watching, Some(0.4)));
    }
    assert!(near(r.weight(), 0.6));
    for s in (60..120).step_by(2) {
        r.update(&input(s, ContradictionHealth::Watching, Some(1.0)));
    }
    assert!(near(r.weight(), 0.25));
}

#[test]
fn every_config_error_variant_is_reported_and_displays() {
    let d = WeightConfig::default();
    let cases = [
        WeightConfig {
            recover_floor: 0.0,
            ..d
        },
        WeightConfig {
            watch_floor: 1.5,
            ..d
        },
        WeightConfig {
            watch_slope: f64::NAN,
            ..d
        },
        WeightConfig {
            ramp_up_window_ms: 0,
            ..d
        },
        WeightConfig {
            down_rate_per_s: -1.0,
            ..d
        },
        WeightConfig {
            audit_epsilon: 1.0,
            ..d
        },
        WeightConfig {
            max_credit_ms: 0,
            ..d
        },
    ];
    let errs: Vec<_> = cases
        .iter()
        .map(|c| c.validate().expect_err("bad"))
        .collect();
    assert!(matches!(errs[0], WeightConfigError::RecoverFloor(_)));
    assert!(matches!(errs[1], WeightConfigError::WatchFloor(_)));
    assert!(matches!(errs[2], WeightConfigError::WatchSlope(_)));
    assert!(matches!(errs[3], WeightConfigError::RampUpWindow(0)));
    assert!(matches!(errs[4], WeightConfigError::DownRate(_)));
    assert!(matches!(errs[5], WeightConfigError::AuditEpsilon(_)));
    assert!(matches!(errs[6], WeightConfigError::MaxCredit(0)));
    for e in &errs {
        assert!(!e.to_string().is_empty());
    }
    let bad = WeightRamp::new(SensorId::new("s").expect("id"), cases[0]);
    assert!(bad.is_err(), "new runs validate");
    assert!(d.validate().is_ok());
}

#[test]
fn from_tracker_takes_the_recover_window_and_stays_valid() {
    let t = TrackerConfig::default();
    let cfg = WeightConfig::from_tracker(&t);
    let ms = i64::try_from(t.recover_window().as_millis()).expect("fits");
    assert_eq!(cfg.ramp_up_window_ms, ms.max(1));
    assert!(cfg.validate().is_ok());
}

#[test]
fn extreme_timestamps_do_not_overflow_and_elapsed_is_never_negative() {
    let mut r = ramp();
    r.update(&at(i64::MIN, ContradictionHealth::Clear, None));
    let w = r.update(&at(i64::MAX, ContradictionHealth::Clear, None));
    assert!(near(w, 1.0), "{w}");
    let mut r = ramp();
    r.update(&input(0, ContradictionHealth::Persistent, None));
    r.update(&at(i64::MIN, ContradictionHealth::Clear, None));
    let w = r.update(&at(i64::MAX, ContradictionHealth::Clear, None));
    assert!(w > 0.25 && w <= 0.25 + 0.02, "capped credit, got {w}");
}

#[test]
fn backward_time_counts_as_no_elapsed_time() {
    let mut r = ramp();
    r.update(&input(100, ContradictionHealth::Persistent, None));
    r.update(&input(102, ContradictionHealth::Clear, None));
    let before = r.weight();
    let w = r.update(&input(50, ContradictionHealth::Clear, None));
    assert!(near(w, before), "{w} vs {before}");
    // The high-water mark stays at 102, so the next forward step credits only 2 s.
    let w2 = r.update(&input(104, ContradictionHealth::Clear, None));
    assert!(w2 > before && w2 < before + 0.005, "{w2}");
}

#[test]
fn first_update_has_zero_elapsed() {
    let mut r = ramp();
    let w = r.update(&input(1_000_000, ContradictionHealth::Watching, Some(0.5)));
    assert!(near(w, 1.0), "no time elapsed, no slew: {w}");
}

#[test]
fn a_long_gap_cannot_restore_full_weight_in_one_step() {
    let mut r = ramp();
    r.update(&input(0, ContradictionHealth::Persistent, None));
    r.update(&input(1, ContradictionHealth::Clear, None));
    assert!(near(r.weight(), 0.25));
    let w = r.update(&input(1 + 3600, ContradictionHealth::Clear, None));
    // One update credits at most max_credit_ms (10 s of the 600 s window = 0.01 of weight).
    assert!(near(w, 0.25 + 10.0 / 600.0), "{w}");
    assert!(w < 0.3);
}

#[test]
fn a_long_gap_still_drops_weight_in_one_step() {
    let mut r = ramp();
    r.update(&input(0, ContradictionHealth::Clear, None));
    let w = r.update(&input(3600, ContradictionHealth::Watching, Some(1.0)));
    assert!(near(w, 0.25), "down moves are not capped: {w}");
}

#[test]
fn unknown_and_non_finite_fractions_get_the_watch_floor() {
    for fraction in [
        None,
        Some(f64::NAN),
        Some(f64::INFINITY),
        Some(f64::NEG_INFINITY),
    ] {
        let mut r = ramp();
        r.update(&input(0, ContradictionHealth::Clear, None));
        let w = r.update(&input(3600, ContradictionHealth::Watching, fraction));
        assert!(near(w, 0.25), "{fraction:?} gave {w}");
    }
}

#[test]
fn finite_fractions_are_clamped_to_the_unit_interval() {
    for (fraction, want) in [(-0.5, 1.0), (0.0, 1.0), (2.0, 0.25), (0.4, 0.6)] {
        let mut r = ramp();
        r.update(&input(0, ContradictionHealth::Clear, None));
        let w = r.update(&input(3600, ContradictionHealth::Watching, Some(fraction)));
        assert!(near(w, want), "{fraction} gave {w}");
    }
}

#[test]
fn a_clear_source_with_a_lane_warning_is_capped_by_its_fraction() {
    let mut r = ramp();
    r.update(&input(0, ContradictionHealth::Clear, None));
    let warned = |s: i64, f| WeightInput {
        lane_warning: true,
        ..input(s, ContradictionHealth::Clear, f)
    };
    for s in (2..200).step_by(2) {
        r.update(&warned(s, Some(0.5)));
    }
    assert!(near(r.weight(), 0.5), "{}", r.weight());
    let w = r.update(&warned(202, None));
    assert!(
        w < 0.5 && w > 0.25,
        "unknown fraction heads to the floor: {w}"
    );
    for s in (204..400).step_by(2) {
        r.update(&warned(s, None));
    }
    assert!(near(r.weight(), 0.25));
}

#[test]
fn resuming_into_watching_restarts_at_the_lower_of_floor_and_target() {
    let cfg = WeightConfig {
        recover_floor: 0.5,
        watch_floor: 0.1,
        ..WeightConfig::default()
    };
    let mut r = WeightRamp::new(SensorId::new("s").expect("id"), cfg).expect("cfg");
    r.update(&input(0, ContradictionHealth::Persistent, None));
    let w = r.update(&input(2, ContradictionHealth::Watching, Some(0.8)));
    assert!(
        near(w, 0.2_f64.max(0.1)),
        "target 0.2 is below the 0.5 floor: {w}"
    );
    let mut r = WeightRamp::new(SensorId::new("s").expect("id"), cfg).expect("cfg");
    r.update(&input(0, ContradictionHealth::Persistent, None));
    let w = r.update(&input(2, ContradictionHealth::Watching, Some(0.2)));
    assert!(near(w, 0.5), "target 0.8 is above the floor: {w}");
}

#[test]
fn penalised_source_recovering_to_clear_is_audited_as_recovering() {
    let mut r = ramp();
    r.update(&input(0, ContradictionHealth::Clear, None));
    for s in (2..60).step_by(2) {
        r.update(&input(s, ContradictionHealth::Watching, Some(0.6)));
    }
    for s in (60..1000).step_by(2) {
        r.update(&input(s, ContradictionHealth::Clear, None));
    }
    assert!(near(r.weight(), 1.0));
    let trail = r.audit();
    assert!(trail.iter().any(|c| c.reason == WeightReason::Penalised));
    let last = trail.last().expect("audit");
    assert_eq!(last.reason, WeightReason::Recovering);
    assert!(near(last.to, 1.0));
}

#[test]
fn the_audit_trail_is_bounded_and_counts_what_it_drops() {
    let mut r = ramp();
    let flaps = MAX_AUDIT_ENTRIES + 100;
    for i in 0..flaps {
        let health = if i % 2 == 0 {
            ContradictionHealth::Persistent
        } else {
            ContradictionHealth::Clear
        };
        r.update(&input(i64::try_from(i).expect("small") * 2, health, None));
    }
    assert_eq!(r.audit().len(), MAX_AUDIT_ENTRIES);
    assert!(r.audit_dropped() > 0);
    let kept = u64::try_from(r.audit().len()).expect("small");
    let total = r.audit_dropped() + kept;
    assert!(total >= u64::try_from(flaps).expect("small"));
    let drained = r.drain_audit();
    assert_eq!(drained.len(), MAX_AUDIT_ENTRIES);
    assert!(r.audit().is_empty());
    assert!(r.audit_dropped() > 0, "counter survives a drain");
    assert!(
        drained.windows(2).all(|p| p[0].to == p[1].from),
        "the kept window is still chained"
    );
}

#[test]
fn lane_warning_input_is_read_from_the_tracker() {
    use weftos_sensor_health::{ContradictionTracker, SensorRegistry};
    let tracker = ContradictionTracker::new(TrackerConfig::default(), SensorRegistry::new());
    let id = SensorId::new("unseen").expect("id");
    let i = WeightInput::from_tracker(&tracker, &id, UnixMillis::new(7));
    assert_eq!(i.at, UnixMillis::new(7));
    assert!(!i.lane_warning);
    assert_eq!(i.health, tracker.health(&id));
}
