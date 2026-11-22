//! Silence never recovers a lane; probation rules (S6 to S10).

mod common;

use common::*;
use rand::rngs::StdRng;
use rand::{Rng, SeedableRng};
use weftos_sensor_health::{
    ContradictionHealth as H, LaneReason, LaneState, RecalibrationOutcome, Trigger, UnixMillis,
};

const DAY_MS: i64 = 86_400_000;
const SEEDS: [u64; 8] = [1, 2, 3, 5, 8, 13, 21, 34];

fn persistent() -> (LaneState, i64) {
    let mut l = lane();
    let at = make_persistent(&mut l);
    (l, at)
}

fn in_probation() -> (LaneState, i64) {
    let (mut l, at) = persistent();
    let out = l.recalibration_completed(UnixMillis::new(at));
    assert!(matches!(out, RecalibrationOutcome::MovedToProbation(_)));
    (l, at)
}

#[test]
fn persistent_survives_24h_of_no_votes() {
    let (mut l, at) = persistent();
    l.advance(UnixMillis::new(at + DAY_MS));
    assert_eq!(l.health(), H::Persistent);
}

#[test]
fn persistent_survives_only_uncorroborated_votes() {
    let (mut l, at) = persistent();
    for i in 1..=500 {
        assert!(
            l.ingest(&uncorroborated(at + i * 60_000))
                .transition
                .is_none()
        );
    }
    assert_eq!(l.health(), H::Persistent);
    assert_eq!(l.audit().uncorroborated, 500);
}

#[test]
fn persistent_survives_only_ineligible_votes() {
    let (mut l, at) = persistent();
    for i in 1..=500 {
        assert!(l.ingest(&ineligible(at + i * 60_000)).transition.is_none());
    }
    assert_eq!(l.health(), H::Persistent);
    assert_eq!(l.audit().ineligible, 500);
}

#[test]
fn probation_survives_silence() {
    let (mut l, at) = in_probation();
    l.advance(UnixMillis::new(at + DAY_MS));
    for i in 1..=100 {
        l.ingest(&uncorroborated(at + DAY_MS + i * 1_000));
    }
    assert_eq!(l.health(), H::Probation);
}

#[test]
fn advance_by_7_days_does_not_clear() {
    for mut l in [persistent().0, in_probation().0] {
        let before = l.health();
        l.advance(UnixMillis::new(7 * DAY_MS));
        assert_eq!(l.health(), before);
        assert!(l.abstains());
    }
}

#[test]
fn silence_never_reduces_severity() {
    for seed in SEEDS {
        for start in [persistent().0, in_probation().0] {
            let mut l = start;
            let floor = l.health();
            let mut rng = StdRng::seed_from_u64(seed);
            let mut now = 200_000i64;
            for step in 0..400 {
                now += rng.gen_range(1..4 * 3_600_000);
                match rng.gen_range(0..3) {
                    0 => l.advance(UnixMillis::new(now)),
                    1 => {
                        l.ingest(&uncorroborated(now));
                    }
                    _ => {
                        l.ingest(&ineligible(now));
                    }
                }
                assert!(
                    l.health() >= floor,
                    "seed {seed} step {step}: {:?}",
                    l.health()
                );
            }
        }
    }
}

#[test]
fn recalibration_moves_persistent_to_probation_and_stays_degraded_abstaining() {
    let (mut l, at) = persistent();
    let RecalibrationOutcome::MovedToProbation(t) = l.recalibration_completed(UnixMillis::new(at))
    else {
        panic!("expected probation");
    };
    assert_eq!((t.from, t.to), (H::Persistent, H::Probation));
    assert_eq!(t.reason, LaneReason::RecalibrationCompleted);
    assert_eq!(t.reason.rule_id(), "S6");
    assert!(l.abstains());
    assert_eq!(l.probation_started(), Some(UnixMillis::new(at)));
}

#[test]
fn recalibration_on_clear_or_watching_is_logged_only() {
    let mut l = lane();
    assert_eq!(
        l.recalibration_completed(UnixMillis::new(5)),
        RecalibrationOutcome::LoggedOnly { health: H::Clear }
    );
    tick(&mut l, 0, true);
    assert_eq!(
        l.recalibration_completed(UnixMillis::new(6)),
        RecalibrationOutcome::LoggedOnly {
            health: H::Watching
        }
    );
    assert!(!l.abstains());
}

#[test]
fn clean_probation_clears_only_after_full_recover_window() {
    let (mut l, at) = in_probation();
    // Supported ticks every 5 s: the recover rule holds long before 600 s has elapsed.
    for i in 1..120 {
        let r = tick(&mut l, at + i * 5_000, false);
        assert!(r.transition.is_none(), "tick {i} cleared early");
    }
    assert_eq!(l.health(), H::Probation);
    let r = tick(&mut l, at + 600_000, false);
    let t = r.transition.expect("cleared at the full window");
    assert_eq!(
        (t.from, t.to, t.reason.rule_id()),
        (H::Probation, H::Clear, "S7")
    );
}

#[test]
fn failed_probation_returns_to_persistent_immediately_without_bucket_or_time_rule() {
    let (mut l, at) = in_probation();
    // 19 contradicted ticks in one bucket within 19 s: not enough eligible ticks yet.
    for i in 1..20 {
        assert!(tick(&mut l, at + i * 1_000, true).transition.is_none());
    }
    let t = tick(&mut l, at + 20_000, true)
        .transition
        .expect("fails on the 20th");
    assert_eq!(
        (t.from, t.to, t.reason.rule_id()),
        (H::Probation, H::Persistent, "S8")
    );
    let ev = t.evidence.expect("new evidence record");
    assert_eq!(ev.trigger, Trigger::FailedProbation);
    assert_eq!((ev.eligible, ev.contradicted), (20, 20));
    assert_eq!(l.health(), H::Persistent);
}

#[test]
fn failed_probation_needs_p_enter_fraction() {
    let (mut l, at) = in_probation();
    // 20 eligible ticks with 9 contradicted (0.45) do not fail.
    for i in 1..=20 {
        assert!(tick(&mut l, at + i * 1_000, i <= 9).transition.is_none());
    }
    assert_eq!(l.health(), H::Probation);
}

#[test]
fn restored_probation_restarts_the_full_recover_window() {
    let mut l = restored(H::Probation, 1_000_000);
    assert!(l.is_restored());
    assert_eq!(l.probation_started(), Some(UnixMillis::new(1_000_000)));
    for i in 1..120 {
        assert!(
            tick(&mut l, 1_000_000 + i * 5_000, false)
                .transition
                .is_none()
        );
    }
    let t = tick(&mut l, 1_600_000, false)
        .transition
        .expect("clear after 600 s");
    assert_eq!(t.to, H::Clear);
}

#[test]
fn restored_and_unrecorded_lanes_start_cautious() {
    let l = restored(H::Persistent, 10);
    assert_eq!(l.health(), H::Persistent);
    assert!(l.abstains());
    let l = LaneState::without_persisted_state(
        sensor(),
        producer(),
        weftos_sensor_health::LaneParams::from_config(&cfg(), None),
    );
    assert_eq!(l.health(), H::Watching);
    assert!(l.no_persisted_state());
}
