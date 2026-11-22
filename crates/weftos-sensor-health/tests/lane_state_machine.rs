//! Lane state machine: enter, exit, hysteresis, the S1-S10 table, dedupe, rescore, memory bounds.

mod common;

use core::time::Duration;

use common::*;
use rand::rngs::StdRng;
use rand::{Rng, SeedableRng};
use weftos_sensor_health::{
    ContradictionHealth as H, IngestStatus, LaneParams, LaneReason, LaneState, LaneTransition,
    RecalibrationOutcome, SensorId, TrackerConfig, Trigger, UnixMillis,
};

/// Feeds `(at_ms, contradicted)` ticks and returns every transition with its tick index.
fn run(
    lane: &mut LaneState,
    ticks: impl IntoIterator<Item = (i64, bool)>,
) -> Vec<(usize, LaneTransition)> {
    let mut out = Vec::new();
    for (i, (at, c)) in ticks.into_iter().enumerate() {
        if let Some(t) = tick(lane, at, c).transition {
            out.push((i, t));
        }
    }
    out
}

// ---- enter -------------------------------------------------------------------------------

#[test]
fn enter_19_eligible_all_contradicted_stays_watching() {
    let mut l = lane();
    run(&mut l, (0..19).map(|i| (i * 15_000, true)));
    assert_eq!(l.health(), H::Watching);
}

#[test]
fn enter_20_eligible_half_contradicted_across_3_buckets_enters() {
    let mut l = lane();
    let ts = run(&mut l, (0..20).map(|i| (i * 14_000, i % 2 == 0)));
    assert_eq!(l.health(), H::Persistent);
    let (idx, t) = ts.last().expect("a transition");
    assert_eq!(*idx, 19);
    assert!(t.requests_recalibration());
    let ev = t.evidence.as_ref().expect("evidence");
    assert_eq!((ev.eligible, ev.contradicted), (20, 10));
    assert!(ev.buckets_hit >= 3);
    assert_eq!(ev.trigger, Trigger::Entered);
    assert_eq!(ev.rigs.len(), 2);
    assert_eq!(ev.thresholds.min_eligible, 20);
}

#[test]
fn enter_fraction_0_49_does_not_enter_0_50_does() {
    for (k, enters) in [(49, false), (50, true)] {
        let mut l = lane();
        let ts = run(&mut l, (0..100).map(|i| (i * 2_900, spread(i, k))));
        let entered = ts.iter().any(|(_, t)| t.to == H::Persistent);
        assert_eq!(entered, enters, "k={k}");
    }
}

#[test]
fn enter_bucket_rule_one_two_three() {
    for (gap_ms, enters) in [(1_000, false), (5_000, false), (7_000, true)] {
        let mut l = lane();
        run(&mut l, (0..20).map(|i| (i * gap_ms, true)));
        assert_eq!(l.health() == H::Persistent, enters, "gap {gap_ms}");
    }
}

#[test]
fn window_slides_old_contradictions_age_out() {
    // Contradiction still inside the window: stays Watching.
    let mut l = lane();
    tick(&mut l, 0, true);
    run(&mut l, (0..20).map(|i| (100_000 + i * 1_000, false)));
    assert_eq!(l.health(), H::Watching);
    // The same data after the contradicted bucket aged out: S2 clears.
    let mut l = lane();
    tick(&mut l, 0, true);
    let ts = run(&mut l, (0..20).map(|i| (360_000 + i * 1_000, false)));
    assert_eq!(l.health(), H::Clear);
    assert_eq!(ts.last().map(|(_, t)| t.reason.rule_id()), Some("S2"));
}

#[test]
fn slow_sensor_window_lengthens_to_20x_native_period() {
    let slow = LaneParams::from_config(&cfg(), Some(Duration::from_secs(60)));
    assert_eq!(slow.enter_window_ms(), 1_200_000);
    assert_eq!(slow.recover_window_ms(), 2_400_000);
    let fast = LaneParams::from_config(&cfg(), Some(Duration::from_secs(5)));
    assert_eq!(fast.enter_window_ms(), 300_000);
    assert_eq!(fast.recover_window_ms(), 600_000);
    let mut l = lane_with(&cfg(), Some(Duration::from_secs(60)));
    run(&mut l, (0..20).map(|i| (i * 60_000, true)));
    assert_eq!(l.health(), H::Persistent);
}

#[test]
fn recover_window_is_at_least_twice_enter_window() {
    for secs in [None, Some(1), Some(5), Some(60), Some(3_600)] {
        let p = LaneParams::from_config(&cfg(), secs.map(Duration::from_secs));
        assert!(p.recover_window_ms() >= 2 * p.enter_window_ms(), "{secs:?}");
        assert!(p.enter_window_ms() >= 300_000 && p.recover_window_ms() >= 600_000);
    }
}

// ---- exit and hysteresis -----------------------------------------------------------------

#[test]
fn exit_fraction_0_10_exits_0_11_does_not() {
    for (c, exits) in [(10i64, true), (11, false)] {
        let mut l = restored(H::Persistent, 0);
        let ticks = (0..100).map(|i| {
            if i < c {
                (i * 1_000, true)
            } else {
                (10_000 + (i - c) * 5_000, false)
            }
        });
        let ts = run(&mut l, ticks);
        if exits {
            assert_eq!(ts.len(), 1, "c={c}");
            assert_eq!(ts[0].0, 99, "exit exactly at 10/100");
            assert_eq!(ts[0].1.reason, LaneReason::Recovered);
            assert_eq!(l.health(), H::Clear);
        } else {
            assert!(ts.is_empty(), "c={c}");
            assert_eq!(l.health(), H::Persistent);
        }
    }
}

#[test]
fn exit_needs_3_of_5_supported_buckets() {
    let mut l = restored(H::Persistent, 0);
    let ts = run(&mut l, (0..100).map(|i| (i * 2_000, false)));
    assert!(ts.is_empty(), "two buckets are not enough");
    assert!(tick(&mut l, 240_000, false).transition.is_some());
    assert_eq!(l.health(), H::Clear);
}

#[test]
fn exit_needs_min_eligible_in_recover_window() {
    let mut l = restored(H::Persistent, 0);
    let ts = run(&mut l, (0..20).map(|i| (i * 30_000, false)));
    assert_eq!(ts.len(), 1);
    assert_eq!(
        ts[0].0, 19,
        "the 20th eligible tick exits, the 19th does not"
    );
}

#[test]
fn fraction_between_p_exit_and_p_enter_holds_persistent_no_flapping() {
    let mut l = restored(H::Persistent, 0);
    let ts = run(&mut l, (0..100).map(|i| (i * 5_000, spread(i, 30))));
    assert!(ts.is_empty());
    assert_eq!(l.health(), H::Persistent);
}

// ---- S1-S10 table ------------------------------------------------------------------------

fn last_rule(ts: &[(usize, LaneTransition)]) -> (H, H, &'static str) {
    let t = &ts.last().expect("a transition").1;
    (t.from, t.to, t.reason.rule_id())
}

fn probation_lane() -> (LaneState, i64) {
    let mut l = lane();
    let at = make_persistent(&mut l);
    match l.recalibration_completed(UnixMillis::new(at)) {
        RecalibrationOutcome::MovedToProbation(_) => (l, at),
        other => panic!("expected probation, got {other:?}"),
    }
}

#[test]
fn transition_table_s1_to_s10() {
    let mut l = lane();
    assert_eq!(
        last_rule(&run(&mut l, [(0, true)])),
        (H::Clear, H::Watching, "S1")
    );

    let mut l = lane();
    tick(&mut l, 0, true);
    let ts = run(&mut l, (0..20).map(|i| (360_000 + i * 1_000, false)));
    assert_eq!(last_rule(&ts), (H::Watching, H::Clear, "S2"));

    let mut l = lane();
    let ts = run(&mut l, (0..20).map(|i| (i * 7_000, true)));
    assert_eq!(last_rule(&ts), (H::Watching, H::Persistent, "S3"));
    let mut l = lane();
    let ts = run(&mut l, (0..20).map(|i| (i * 7_000, i != 0)));
    assert_eq!(ts.last().map(|(_, t)| t.to), Some(H::Persistent));

    // S4: counters update, no transition, state held.
    let mut l = lane();
    let end = make_persistent(&mut l);
    let r = tick(&mut l, end + 7_000, true);
    assert_eq!((r.status, r.transition), (IngestStatus::Counted, None));
    assert_eq!(l.health(), H::Persistent);

    let mut l = restored(H::Persistent, 0);
    let ts = run(&mut l, (0..20).map(|i| (i * 30_000, false)));
    assert_eq!(last_rule(&ts), (H::Persistent, H::Clear, "S5"));

    let (l, _) = probation_lane();
    assert_eq!(l.health(), H::Probation); // S6 (rule id checked in silence_probation.rs)

    let (mut l, at) = probation_lane();
    let ts = run(&mut l, (1..=120).map(|i| (at + i * 5_000, false)));
    assert_eq!(last_rule(&ts), (H::Probation, H::Clear, "S7"));

    let (mut l, at) = probation_lane();
    let ts = run(&mut l, (1..=20).map(|i| (at + i * 1_000, true)));
    assert_eq!(last_rule(&ts), (H::Probation, H::Persistent, "S8"));

    // S9: silence never moves a lane (see silence_probation.rs for the long runs).
    let (mut l, at) = probation_lane();
    l.advance(UnixMillis::new(at + 86_400_000));
    assert_eq!(l.health(), H::Probation);

    // S10: recalibration on Clear or Watching is logged only.
    for mut l in [lane(), {
        let mut w = lane();
        tick(&mut w, 0, true);
        w
    }] {
        let before = l.health();
        let out = l.recalibration_completed(UnixMillis::new(1));
        assert_eq!(out, RecalibrationOutcome::LoggedOnly { health: before });
        assert_eq!(l.health(), before);
        assert_eq!(l.audit().recalibrations_logged, 1);
    }
}

// ---- idempotence and late votes ----------------------------------------------------------

#[test]
fn duplicate_vote_same_slot_is_idempotent() {
    let mut l = lane_with(&cfg(), Some(Duration::from_secs(10)));
    assert_eq!(tick(&mut l, 1_000, true).status, IngestStatus::Counted);
    assert_eq!(tick(&mut l, 5_000, true).status, IngestStatus::Duplicate);
    assert_eq!(tick(&mut l, 11_000, true).status, IngestStatus::Counted);
    assert_eq!((l.audit().eligible, l.audit().duplicate), (2, 1));
}

#[test]
fn late_vote_dropped_and_counted_and_out_of_order_within_ring_accepted() {
    let mut l = lane();
    assert_eq!(tick(&mut l, 600_000, false).status, IngestStatus::Counted);
    assert_eq!(tick(&mut l, 545_000, false).status, IngestStatus::Counted);
    assert_eq!(tick(&mut l, 480_000, false).status, IngestStatus::Late);
    assert_eq!(tick(&mut l, 100_000, false).status, IngestStatus::Late);
    assert_eq!(l.audit().late, 2);
    assert_eq!(l.audit().eligible, 2);
}

// ---- rescore (Q5) ------------------------------------------------------------------------

fn persistent_with_rigs(lane: &mut LaneState, rigs: &[&str]) -> i64 {
    let mut last = 0;
    for i in 0..20 {
        last = i * 7_000;
        lane.ingest(&vote_with(last, true, rigs));
    }
    assert_eq!(lane.health(), H::Persistent);
    last
}

fn two_rigs_needed(rest: &[SensorId]) -> bool {
    rest.len() >= 2
}

#[test]
fn rescore_undoes_an_entry_that_depended_on_the_rig() {
    let mut l = lane();
    let end = persistent_with_rigs(&mut l, &["rig-a", "rig-b"]);
    let rig = SensorId::new("rig-a").expect("id");
    let out = l.rescore_without_rig(&rig, two_rigs_needed, UnixMillis::new(end));
    assert_eq!(out.downgraded_ticks, 20);
    assert!(!out.history_overflowed);
    let t = out.transition.expect("left Persistent");
    assert_eq!((t.from, t.to), (H::Persistent, H::Watching));
    assert_eq!(t.reason, LaneReason::RescoredAfterRigSuspension { rig });
    assert_eq!(l.health(), H::Watching);
    assert_eq!(
        l.contradicted_fraction(),
        None,
        "downgraded ticks left the counters"
    );
}

#[test]
fn rescore_keeps_an_entry_that_had_other_independent_rigs() {
    let mut l = lane();
    let end = persistent_with_rigs(&mut l, &["rig-a", "rig-b", "rig-c"]);
    let rig = SensorId::new("rig-a").expect("id");
    let out = l.rescore_without_rig(&rig, two_rigs_needed, UnixMillis::new(end));
    assert_eq!(out.downgraded_ticks, 0);
    assert!(out.transition.is_none());
    assert_eq!(l.health(), H::Persistent);
}

#[test]
fn rescore_history_overflow_is_conservative() {
    let small = TrackerConfig::builder()
        .per_tick_history_cap(10)
        .build()
        .expect("valid config");
    let mut l = lane_with(&small, None);
    let end = persistent_with_rigs(&mut l, &["rig-a", "rig-b"]);
    let rig = SensorId::new("rig-a").expect("id");
    let out = l.rescore_without_rig(&rig, two_rigs_needed, UnixMillis::new(end));
    assert!(out.history_overflowed);
    assert_eq!(out.downgraded_ticks, 0);
    assert!(out.transition.is_none());
    assert_eq!(l.health(), H::Persistent);
}

// ---- memory ------------------------------------------------------------------------------

#[test]
fn memory_bounded_after_1e6_votes() {
    let small_cap = 512;
    let cfg = TrackerConfig::builder()
        .per_tick_history_cap(small_cap)
        .build()
        .expect("valid config");
    let mut l = lane_with(&cfg, None);
    let mut rng = StdRng::seed_from_u64(7);
    for i in 0..1_000_000i64 {
        let _ = l.ingest(&vote_stats(i * 50, rng.gen_bool(0.3)));
    }
    let s = l.storage();
    assert_eq!(s.ring_buckets, 10);
    assert!(s.ring_chi2_values <= 10 * 256, "{s:?}");
    assert!(s.history_len <= small_cap as usize, "{s:?}");
    assert!(s.dedupe_len <= small_cap as usize, "{s:?}");
    assert_eq!(l.audit().eligible, 1_000_000);
}

#[test]
fn a_rescore_out_of_persistent_clears_the_stale_probation_clock() {
    let mut l = lane();
    let last = make_persistent(&mut l);
    let _ = l.recalibration_completed(UnixMillis::new(last + 1_000));
    assert_eq!(l.health(), H::Probation);
    assert!(l.probation_started().is_some());
    // Twenty contradicted ticks naming rig-a fail probation and re-enter Persistent.
    let mut at = last + 2_000;
    for _ in 0..20 {
        at += 7_000;
        let _ = tick(&mut l, at, true);
    }
    assert_eq!(l.health(), H::Persistent);
    let rig = SensorId::new("rig-a").expect("id");
    let out = l.rescore_without_rig(&rig, |_| false, UnixMillis::new(at));
    assert!(out.transition.is_some(), "the entry no longer holds");
    assert_eq!(l.health(), H::Watching);
    assert_eq!(
        l.probation_started(),
        None,
        "a later Persistent entry must not inherit the old probation gate"
    );
}
