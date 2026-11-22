//! Tracker end to end: Q1 voting, duplicates, late votes, fan-out with the Q5 rescore, rho
//! demotion, determinism.

mod common;

use common::kit::{Kit, THREE, registry, sid, vote};
use rand::rngs::StdRng;
use rand::{Rng, SeedableRng};
use weftos_sensor_health::{
    ContradictionHealth as H, ContradictionTracker, Disposition, DowngradeReason, Effect,
    LaneReason, RigResidual, TrackerConfig, TransitionLevel, TransitionWhy, UnixMillis, VoteStatus,
};

const AB: [&str; 2] = ["rig-a", "rig-b"];

fn recal_count(kit: &Kit) -> usize {
    kit.count_effects(|e| matches!(e, Effect::RecalibrationRequested { .. }))
}

/// One supported tick from each of p1..p3 so all three lanes exist.
fn open_three_lanes(kit: &mut Kit, at_ms: i64) {
    for p in ["p1", "p2", "p3"] {
        kit.ingest(&vote("s", p, at_ms, false, &AB));
    }
}

#[test]
fn q1_one_producer_persistent_makes_the_sensor_persistent() {
    let mut kit = Kit::new(&["s"], &THREE);
    kit.persist("s", "p1", 0);
    assert_eq!(kit.health("s"), H::Persistent);
    assert_eq!(kit.tracker.disposition(&sid("s")), Disposition::Abstains);
    assert_eq!(recal_count(&kit), 1);
    let rec = kit.tracker.record(&sid("s"));
    assert_eq!(rec.health, H::Persistent);
    assert_eq!(rec.state.as_str(), "degraded");
    assert_eq!(
        rec.cause.as_ref().map(|c| c.as_str()),
        Some("persistent_contradiction")
    );
    assert!(rec.evidence.is_some());
}

#[test]
fn q1_three_independent_producers_one_persistent_warns_and_contributes() {
    let mut kit = Kit::new(&["s"], &THREE);
    open_three_lanes(&mut kit, 0);
    kit.persist("s", "p1", 1_000);
    assert!(
        kit.sensor_transitions("s")
            .iter()
            .all(|t| t.to != H::Persistent)
    );
    assert_ne!(kit.health("s"), H::Persistent);
    assert_eq!(kit.tracker.disposition(&sid("s")), Disposition::Contributes);
    let warning = kit.tracker.warning(&sid("s")).expect("warning");
    assert_eq!(warning.worst, H::Persistent);
    assert_eq!(warning.producers.len(), 1);
    assert_eq!(warning.producers[0].as_str(), "p1");
    let last_raised = kit
        .effects
        .iter()
        .rev()
        .find_map(|e| match e {
            Effect::WarningRaised { warning, .. } => Some(warning.worst),
            _ => None,
        })
        .expect("warning raised");
    assert_eq!(last_raised, H::Persistent);
    assert_eq!(
        kit.count_effects(|e| matches!(e, Effect::WarningCleared { .. })),
        0
    );
    assert_eq!(recal_count(&kit), 0);
    let record = kit.tracker.record(&sid("s"));
    assert!(record.warning.is_some());
    assert_eq!(record.health, kit.health("s"));
}

#[test]
fn q1_two_of_three_is_persistent_with_one_recalibration_request() {
    let mut kit = Kit::new(&["s"], &THREE);
    open_three_lanes(&mut kit, 0);
    kit.persist("s", "p1", 1_000);
    assert_ne!(kit.health("s"), H::Persistent);
    kit.persist("s", "p2", 150_000);
    assert_eq!(kit.health("s"), H::Persistent);
    assert_eq!(recal_count(&kit), 1);
    // More contradictions change nothing and request nothing more.
    kit.persist("s", "p1", 400_000);
    assert_eq!(recal_count(&kit), 1);
    assert!(
        kit.tracker.warning(&sid("s")).is_none()
            || kit.tracker.warning(&sid("s")).map(|w| w.worst) != Some(H::Probation)
    );
}

#[test]
fn q1_common_cause_producers_count_once() {
    // p1 and p2 share a host; p3 and p4 are independent: three groups, two must agree.
    let producers: [(&str, &[&str]); 4] = [
        ("p1", &["common-cause:host:shared"]),
        ("p2", &["common-cause:host:shared"]),
        ("p3", &["common-cause:host:h3"]),
        ("p4", &["common-cause:host:h4"]),
    ];
    let mut kit = Kit::new(&["s"], &producers);
    for p in ["p1", "p2", "p3", "p4"] {
        kit.ingest(&vote("s", p, 0, false, &AB));
    }
    kit.persist("s", "p1", 1_000);
    kit.persist("s", "p2", 150_000);
    let lanes = kit.tracker.lanes(&sid("s"));
    let persistent = lanes.iter().filter(|l| l.health == H::Persistent).count();
    assert_eq!(persistent, 2, "both lanes are Persistent");
    assert_ne!(kit.health("s"), H::Persistent, "but they are one vote");
    let warning = kit.tracker.warning(&sid("s")).expect("warning");
    assert_eq!(warning.producers.len(), 2);
    assert_eq!(recal_count(&kit), 0);
}

#[test]
fn duplicate_vote_is_idempotent() {
    let mut kit = Kit::new(&["s"], &THREE);
    let v = vote("s", "p1", 5_000, true, &AB);
    assert_eq!(kit.ingest(&v).status, VoteStatus::Accepted);
    let before = kit.tracker.record(&sid("s"));
    let lanes = kit.tracker.lanes(&sid("s"));
    let again = kit.ingest(&v);
    assert_eq!(again.status, VoteStatus::Duplicate);
    assert!(again.transitions.is_empty() && again.effects.is_empty());
    assert_eq!(kit.tracker.record(&sid("s")), before);
    assert_eq!(kit.tracker.lanes(&sid("s")), lanes);
}

#[test]
fn late_votes_inside_the_ring_count_and_older_ones_are_dropped() {
    let mut kit = Kit::new(&["s"], &THREE);
    kit.ingest(&vote("s", "p1", 200_000, false, &AB));
    let late = kit.ingest(&vote("s", "p1", 130_000, false, &AB));
    assert_eq!(
        late.status,
        VoteStatus::Accepted,
        "one bucket behind is counted"
    );
    let lanes = kit.tracker.lanes(&sid("s"));
    assert_eq!(lanes[0].votes, 2);
    let dropped = kit.ingest(&vote("s", "p1", 0, true, &AB));
    assert_eq!(dropped.status, VoteStatus::Late);
    assert_eq!(kit.tracker.lanes(&sid("s"))[0].contradicted, 0);
}

#[test]
fn two_sensor_zone_never_attributes() {
    // One possible rig: every vote is downgraded, so counters never move.
    let mut kit = Kit::new(&["s"], &THREE);
    for i in 0..1_000 {
        let out = kit.ingest(&vote("s", "p1", i * 1_000, true, &["rig-a"]));
        assert_eq!(
            out.status,
            VoteStatus::Downgraded(DowngradeReason::TooFewRigs)
        );
        assert_ne!(kit.health("s"), H::Persistent);
    }
    assert_eq!(kit.health("s"), H::Clear);
    assert!(kit.transitions.is_empty());
}

/// Three targets contradicted through `rig-a` makes it a fan-out rig (limit 2).
fn fanout_scenario() -> (Kit, i64) {
    let mut kit = Kit::new(&["s1", "s2", "s3"], &THREE);
    let last = kit.persist("s1", "p1", 0);
    assert_eq!(
        kit.health("s1"),
        H::Persistent,
        "entered through rig-a + rig-b"
    );
    kit.ingest(&vote("s2", "p1", last + 7_000, true, &["rig-a", "rig-c"]));
    let out = kit.ingest(&vote("s3", "p1", last + 8_000, true, &["rig-a", "rig-d"]));
    assert!(
        out.effects
            .iter()
            .any(|e| matches!(e, Effect::RigSuspended { rig } if rig.as_str() == "rig-a"))
    );
    (kit, last + 8_000)
}

#[test]
fn fanout_suspends_the_rig_and_q5_unwinds_a_sensor_that_entered_through_it() {
    let (kit, _) = fanout_scenario();
    assert_eq!(
        kit.health("s1"),
        H::Clear,
        "rescored without rig-a: the lane is Watching, which is warning-grade (5.4)"
    );
    assert_eq!(kit.tracker.lanes(&sid("s1"))[0].health, H::Watching);
    assert_eq!(
        kit.tracker.warning(&sid("s1")).expect("warning").worst,
        H::Watching
    );
    assert_eq!(
        kit.tracker.disposition(&sid("s1")),
        Disposition::Contributes
    );
    let lane_tr = kit
        .transitions
        .iter()
        .find(|t| {
            t.sensor == sid("s1")
                && matches!(t.level, TransitionLevel::Lane { .. })
                && t.from == H::Persistent
        })
        .expect("lane unwound");
    assert!(matches!(
        &lane_tr.why,
        TransitionWhy::Lane(LaneReason::RescoredAfterRigSuspension { rig }) if rig.as_str() == "rig-a"
    ));
    let sensor_tr = kit
        .sensor_transitions("s1")
        .into_iter()
        .find(|t| t.from == H::Persistent)
        .expect("sensor-level transition");
    assert_eq!(sensor_tr.to, H::Clear);
    assert!(kit.tracker.is_rig_suspended(&sid("rig-a")));
    assert!(kit.tracker.record(&sid("rig-a")).flags.rig_suspended);
    assert!(!kit.tracker.is_rig_suspended(&sid("rig-b")));
}

#[test]
fn suspended_rig_is_stripped_and_a_vote_left_with_one_rig_is_downgraded() {
    let (mut kit, last) = fanout_scenario();
    let out = kit.ingest(&vote("s1", "p1", last + 20_000, true, &["rig-a", "rig-b"]));
    assert_eq!(out.stripped_rigs, [sid("rig-a")]);
    assert_eq!(
        out.status,
        VoteStatus::Downgraded(DowngradeReason::TooFewRigs)
    );
    let ok = kit.ingest(&vote(
        "s1",
        "p1",
        last + 21_000,
        true,
        &["rig-a", "rig-b", "rig-c"],
    ));
    assert_eq!(ok.stripped_rigs, [sid("rig-a")]);
    assert_eq!(
        ok.status,
        VoteStatus::Accepted,
        "rig-b and rig-c remain independent"
    );
}

#[test]
fn quiet_rig_is_released_after_a_recover_window() {
    let (mut kit, last) = fanout_scenario();
    let early = kit.tracker.advance(UnixMillis::new(last + 100_000));
    assert!(early.effects.is_empty(), "too soon");
    let late = kit.tracker.advance(UnixMillis::new(last + 700_000));
    assert!(
        late.effects
            .iter()
            .any(|e| matches!(e, Effect::RigReleased { rig } if rig.as_str() == "rig-a"))
    );
    assert!(!kit.tracker.is_rig_suspended(&sid("rig-a")));
}

fn residual_vote(i: i64, x: f64, y: f64) -> weftos_sensor_health::ContradictionVote {
    vote("s", "p1", i * 1_000, false, &AB).with_residuals(vec![
        RigResidual::new(sid("rig-a"), x),
        RigResidual::new(sid("rig-b"), y),
    ])
}

#[test]
fn rho_demotion_downgrades_votes_that_need_the_pair_as_distinct() {
    let mut kit = Kit::new(&["s"], &THREE);
    let mut demoted_at = None;
    for i in 0..40 {
        let x = f64::from(i32::try_from(i).unwrap()) + 1.0;
        let out = kit.ingest(&residual_vote(i, x, x));
        if out
            .effects
            .iter()
            .any(|e| matches!(e, Effect::PairDemoted { .. }))
        {
            demoted_at.get_or_insert(i);
        }
    }
    let at = demoted_at.expect("pair demoted");
    assert_eq!(at, 29, "30 paired samples are needed");
    let after = kit.ingest(&vote("s", "p1", 100_000, true, &AB));
    assert_eq!(
        after.status,
        VoteStatus::Downgraded(DowngradeReason::RigsNotIndependent)
    );
    let other = kit.ingest(&vote("s", "p1", 101_000, true, &["rig-a", "rig-c"]));
    assert_eq!(
        other.status,
        VoteStatus::Accepted,
        "other pairs are unaffected"
    );
    // Decorrelated residuals fill the ring and restore the pair.
    let mut restored = false;
    for i in 0..400i64 {
        let x = f64::from(u32::try_from((i * 7_919) % 101).unwrap());
        let y = f64::from(u32::try_from((i * 104_729) % 97).unwrap());
        let out = kit.ingest(&residual_vote(200 + i, x, y));
        restored |= out
            .effects
            .iter()
            .any(|e| matches!(e, Effect::PairRestored { .. }));
    }
    assert!(restored);
    let again = kit.ingest(&vote("s", "p1", 700_000, false, &AB));
    assert_eq!(again.status, VoteStatus::Accepted);
}

#[test]
fn recalibration_moves_lanes_to_probation_and_the_sensor_contributes() {
    let mut kit = Kit::new(&["s"], &THREE);
    let last = kit.persist("s", "p1", 0);
    let update = kit
        .tracker
        .recalibration_completed(&sid("s"), UnixMillis::new(last + 1_000));
    // Probation is warning-grade (ADR-302 Am.1 section 6, 5.4): the sensor goes Clear.
    assert_eq!(kit.health("s"), H::Clear);
    assert_eq!(kit.tracker.disposition(&sid("s")), Disposition::Contributes);
    assert_eq!(kit.tracker.lanes(&sid("s"))[0].health, H::Probation);
    assert_eq!(
        kit.tracker.warning(&sid("s")).expect("warning").worst,
        H::Probation
    );
    assert!(
        update
            .transitions
            .iter()
            .any(|t| t.level == TransitionLevel::Sensor
                && t.from == H::Persistent
                && t.to == H::Clear)
    );
    // The sensor-level probation flag belongs to a Probation sensor, which no longer exists.
    assert_eq!(kit.tracker.record(&sid("s")).flags.probation_started, None);
    // On a Clear sensor it is logged only.
    let mut clear = Kit::new(&["c"], &THREE);
    let none = clear
        .tracker
        .recalibration_completed(&sid("c"), UnixMillis::new(0));
    assert!(none.transitions.is_empty());
}

#[test]
fn probation_all_covers_every_listed_sensor() {
    let mut kit = Kit::new(&["s1", "s2"], &THREE);
    kit.persist("s1", "p1", 0);
    kit.persist("s2", "p1", 0);
    let update = kit
        .tracker
        .probation_all(&[sid("s1"), sid("s2")], UnixMillis::new(500_000));
    for s in ["s1", "s2"] {
        assert_eq!(kit.health(s), H::Clear, "Probation is warning-grade (5.4)");
        assert_eq!(kit.tracker.lanes(&sid(s))[0].health, H::Probation);
        assert_eq!(
            kit.tracker.warning(&sid(s)).expect("warning").worst,
            H::Probation
        );
    }
    assert!(
        update
            .transitions
            .iter()
            .filter(|t| t.level == TransitionLevel::Sensor)
            .all(|t| t.why == TransitionWhy::ProbationAll)
    );
}

#[test]
fn silence_never_recovers_a_persistent_sensor() {
    let mut kit = Kit::new(&["s"], &THREE);
    let last = kit.persist("s", "p1", 0);
    let _ = kit.tracker.advance(UnixMillis::new(last + 30 * 86_400_000));
    assert_eq!(kit.health("s"), H::Persistent);
}

#[test]
fn record_seq_is_monotonic_and_stable_without_change() {
    let mut kit = Kit::new(&["s"], &THREE);
    let mut last_seq = 0;
    for i in 0..30 {
        kit.ingest(&vote("s", "p1", i * 7_000, true, &AB));
        let rec = kit.tracker.record(&sid("s"));
        assert!(rec.seq >= last_seq);
        last_seq = rec.seq;
    }
    assert!(last_seq >= 2, "Watching then Persistent");
    assert_eq!(kit.tracker.record(&sid("s")), kit.tracker.record(&sid("s")));
}

#[test]
fn contradicted_fraction_is_the_worst_lane_not_a_sum() {
    let mut kit = Kit::new(&["s"], &THREE);
    kit.drive("s", "p1", (0, 7_000), 10, true, &AB);
    kit.drive("s", "p2", (1_000, 7_000), 10, false, &AB);
    let fraction = kit
        .tracker
        .contradicted_fraction(&sid("s"))
        .expect("fraction");
    assert!((fraction - 1.0).abs() < 1e-9);
    assert_eq!(kit.tracker.contradicted_fraction(&sid("nobody")), None);
}

fn stream(
    rigs: [&str; 2],
    sensor: &str,
    seed: u64,
) -> Vec<weftos_sensor_health::ContradictionVote> {
    let mut rng = StdRng::seed_from_u64(seed);
    (0..80)
        .map(|i| vote(sensor, "p1", i * 7_000, rng.gen_bool(0.6), &rigs))
        .collect()
}

#[test]
fn determinism_across_cross_sensor_interleavings() {
    let sensors = ["s1", "s2"];
    let streams = [
        stream(["rig-a", "rig-b"], "s1", 11),
        stream(["rig-c", "rig-d"], "s2", 12),
    ];
    let run = |order: &[usize]| {
        let mut tracker =
            ContradictionTracker::new(TrackerConfig::default(), registry(&sensors, &THREE));
        let mut next = [0usize; 2];
        // The host's clock is ahead of every vote, so no vote is future-dated and no lane rolls
        // before it has data: the result depends only on each lane's own order.
        let last = streams
            .iter()
            .flatten()
            .map(|v| v.at())
            .max()
            .expect("votes");
        let _ = tracker.advance(last);
        for &which in order {
            let _ = tracker.ingest(&streams[which][next[which]]).expect("vote");
            next[which] += 1;
        }
        tracker.records()
    };
    let serial: Vec<usize> = (0..80).map(|_| 0).chain((0..80).map(|_| 1)).collect();
    let baseline = run(&serial);
    assert!(baseline.iter().any(|r| r.health != H::Clear));
    for seed in 0..20u64 {
        let mut rng = StdRng::seed_from_u64(seed);
        let mut order = serial.clone();
        for i in (1..order.len()).rev() {
            order.swap(i, rng.gen_range(0..=i));
        }
        assert_eq!(run(&order), baseline, "interleaving seed {seed}");
    }
}
