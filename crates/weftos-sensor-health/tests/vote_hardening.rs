//! Rust-review fixes: a vote cannot be corroborated by its own target or a rig sharing its cause,
//! vote time is never trusted (tracker clock, future skew), and vote sizes and tracker capacity
//! are bounded.

mod common;

use common::kit::{Kit, THREE, pid, registry, rig_refs, sid, vote};
use core::time::Duration;
use weftos_sensor_health::{
    ConfigError, ContradictionHealth as H, ContradictionTracker, ContradictionVote,
    DowngradeReason, EvidenceLevel, MAX_LANES_PER_SENSOR, MAX_RESIDUALS_PER_VOTE,
    MAX_RIGS_PER_VOTE, MAX_SENSORS, RigResidual, SensorClass, SensorRegistry, SensorSpec, TagTrust,
    TrackerConfig, UnixMillis, Verdict, VoteError, VoteStatus,
};

const AB: [&str; 2] = ["rig-a", "rig-b"];

fn at(ms: i64) -> UnixMillis {
    UnixMillis::new(ms)
}

fn tracker_with_clock(sensors: &[&str], clock_ms: i64) -> ContradictionTracker {
    let mut t = ContradictionTracker::new(TrackerConfig::default(), registry(sensors, &THREE));
    let _ = t.advance(at(clock_ms));
    t
}

// ---- Must 2: the target cannot corroborate itself ----

#[test]
fn a_vote_listing_its_own_target_as_a_rig_is_not_corroborated() {
    let mut kit = Kit::new(&["s"], &THREE);
    let out = kit.ingest(&vote("s", "p1", 1_000, true, &["s", "rig-a"]));
    assert_eq!(
        out.status,
        VoteStatus::Downgraded(DowngradeReason::TooFewRigs),
        "one real rig is not two"
    );
    let ok = kit.ingest(&vote("s", "p1", 2_000, true, &["s", "rig-a", "rig-b"]));
    assert_eq!(ok.status, VoteStatus::Accepted, "two real rigs remain");
}

#[test]
fn the_target_is_never_recorded_as_contradicting_itself() {
    // Limit 2: three distinct contradicted sensors would suspend a rig. The target "s" must not
    // count as a rig of its own vote, so it is never tracked, let alone suspended.
    let mut kit = Kit::new(&["s", "s2", "s3"], &THREE);
    for (i, target) in ["s", "s2", "s3"].into_iter().enumerate() {
        let t = 1_000 + i as i64 * 1_000;
        kit.ingest(&vote(target, "p1", t, true, &[target, "rig-a", "rig-b"]));
    }
    assert!(!kit.tracker.is_rig_suspended(&sid("s")));
    assert!(!kit.tracker.is_rig_suspended(&sid("s2")));
}

fn shared_cause_registry() -> SensorRegistry {
    let mut reg = SensorRegistry::new();
    for (name, tag) in [
        ("t", "common-cause:board:shared"),
        ("rig-a", "common-cause:board:shared"),
        ("rig-b", "common-cause:board:b"),
        ("rig-c", "common-cause:board:c"),
    ] {
        let spec = SensorSpec::new(sid(name), SensorClass::new("x").expect("class"))
            .with_tags(&[tag], TagTrust::Enrolled)
            .expect("tag");
        reg.register_sensor(spec).expect("register");
    }
    reg
}

#[test]
fn a_rig_sharing_a_common_cause_with_the_target_does_not_corroborate_it() {
    // Spec extension (owner to confirm): rig-a is on the target's board, so it is not independent
    // evidence about the target. With it removed, {rig-a, rig-b} leaves one rig.
    let mut t = ContradictionTracker::new(TrackerConfig::default(), shared_cause_registry());
    let _ = t.advance(at(1_000));
    let shared = t
        .ingest(&vote_for("t", 1_000, &["rig-a", "rig-b"]))
        .expect("vote");
    assert_eq!(
        shared.status,
        VoteStatus::Downgraded(DowngradeReason::TooFewRigs)
    );
    let independent = t
        .ingest(&vote_for("t", 2_000, &["rig-b", "rig-c"]))
        .expect("vote");
    assert_eq!(independent.status, VoteStatus::Accepted);
}

fn vote_for(sensor: &str, at_ms: i64, rigs: &[&str]) -> ContradictionVote {
    ContradictionVote::new(
        sid(sensor),
        at(at_ms),
        pid("p1"),
        Verdict::Supported,
        EvidenceLevel::new(1).expect("level"),
    )
    .with_rigs(rig_refs(rigs))
}

// ---- Must 3: vote time is not trusted ----

#[test]
fn no_vote_is_taken_before_the_host_sets_the_clock() {
    let mut t = ContradictionTracker::new(TrackerConfig::default(), registry(&["s"], &THREE));
    let err = t.ingest(&vote("s", "p1", 0, false, &AB)).unwrap_err();
    assert_eq!(err, VoteError::ClockNotSet);
    assert_eq!(t.rejected_votes(), 1);
    assert_eq!(t.clock(), None);
}

#[test]
fn a_far_future_vote_is_rejected_and_never_moves_a_window() {
    let mut t = tracker_with_clock(&["s"], 1_000);
    let err = t
        .ingest(&vote("s", "p1", i64::MAX / 2, true, &AB))
        .unwrap_err();
    assert!(matches!(err, VoteError::FutureTimestamp { .. }), "{err}");
    assert_eq!(t.future_timestamp_votes(), 1);
    assert_eq!(t.rejected_votes(), 1);
    // The lane was not created and its window did not move: the next honest vote is on time.
    let ok = t.ingest(&vote("s", "p1", 1_000, false, &AB)).expect("vote");
    assert_eq!(ok.status, VoteStatus::Accepted);
}

#[test]
fn the_skew_boundary_is_inclusive_one_ms_past_it_is_rejected() {
    let mut t = tracker_with_clock(&["s"], 10_000);
    let skew = i64::try_from(t.config().max_future_skew().as_millis()).expect("fits");
    assert_eq!(skew, 60_000, "default is one enter-window bucket");
    assert!(
        t.ingest(&vote("s", "p1", 10_000 + skew, false, &AB))
            .is_ok()
    );
    let err = t
        .ingest(&vote("s", "p2", 10_000 + skew + 1, false, &AB))
        .unwrap_err();
    assert!(matches!(err, VoteError::FutureTimestamp { .. }));
}

#[test]
fn votes_never_advance_the_clock() {
    let mut t = tracker_with_clock(&["s"], 10_000);
    let _ = t
        .ingest(&vote("s", "p1", 10_000 + 59_000, false, &AB))
        .expect("vote");
    assert_eq!(t.clock(), Some(at(10_000)));
    // 59 s of votes cannot walk the clock forward 59 s at a time.
    let err = t
        .ingest(&vote("s", "p1", 10_000 + 118_000, false, &AB))
        .unwrap_err();
    assert!(matches!(err, VoteError::FutureTimestamp { .. }));
}

#[test]
fn a_future_dated_vote_cannot_unsuspend_a_rig() {
    let mut kit = Kit::new(&["s1", "s2", "s3", "other"], &THREE);
    kit.ingest(&vote("s1", "p1", 1_000, true, &["rig-a", "rig-b"]));
    kit.ingest(&vote("s2", "p1", 2_000, true, &["rig-a", "rig-c"]));
    kit.ingest(&vote("s3", "p1", 3_000, true, &["rig-a", "rig-d"]));
    assert!(kit.tracker.is_rig_suspended(&sid("rig-a")));
    let bogus = vote("other", "p2", i64::MAX / 4, false, &["rig-b", "rig-c"]);
    assert!(kit.tracker.ingest(&bogus).is_err());
    assert!(kit.tracker.is_rig_suspended(&sid("rig-a")));
    // Only the host's clock releases a rig, and only after a full quiet recover window.
    let early = kit.advance(at(3_000 + 100_000));
    assert!(early.effects.is_empty());
    assert!(kit.tracker.is_rig_suspended(&sid("rig-a")));
    let _ = kit.advance(at(3_000 + 700_000));
    assert!(!kit.tracker.is_rig_suspended(&sid("rig-a")));
}

#[test]
fn silence_alone_does_not_release_a_rig_whose_own_lane_is_persistent() {
    // S9 for the latch: the rig's own lane vote must be Clear, which needs fresh data.
    let mut kit = Kit::new(&["s1", "s2", "s3"], &THREE);
    let last = kit.drive("rig-a", "p1", (0, 7_000), 20, true, &["rig-b", "rig-c"]);
    assert_eq!(kit.health("rig-a"), H::Persistent);
    kit.ingest(&vote("s1", "p1", last + 1_000, true, &["rig-a", "rig-b"]));
    kit.ingest(&vote("s2", "p1", last + 2_000, true, &["rig-a", "rig-c"]));
    kit.ingest(&vote("s3", "p1", last + 3_000, true, &["rig-a", "rig-d"]));
    assert!(kit.tracker.is_rig_suspended(&sid("rig-a")));
    let _ = kit.advance(at(last + 30 * 86_400_000));
    assert!(kit.tracker.is_rig_suspended(&sid("rig-a")), "still latched");
    assert_eq!(kit.health("rig-a"), H::Persistent);
}

#[test]
fn config_validates_the_skew_and_the_correlation_ring() {
    let mut b = TrackerConfig::builder();
    b.max_future_skew(Duration::ZERO);
    assert_eq!(
        b.build().unwrap_err(),
        ConfigError::Zero {
            field: "max_future_skew"
        }
    );
    let mut b = TrackerConfig::builder();
    b.rho_min_pairs(300).residual_ring(256);
    assert_eq!(
        b.build().unwrap_err(),
        ConfigError::RhoMinPairsExceedRing {
            rho_min_pairs: 300,
            residual_ring: 256
        }
    );
    let mut b = TrackerConfig::builder();
    b.max_future_skew(Duration::from_secs(5));
    assert_eq!(
        b.build().expect("valid").max_future_skew(),
        Duration::from_secs(5)
    );
}

// ---- Should 4: bounded vote sizes and capacity ----

fn many_rigs(n: usize) -> Vec<String> {
    (0..n).map(|i| format!("rig-{i}")).collect()
}

#[test]
fn a_vote_over_the_rig_bound_is_rejected_at_the_boundary() {
    let mut t = tracker_with_clock(&["s"], 1_000);
    let names = many_rigs(MAX_RIGS_PER_VOTE + 1);
    let refs: Vec<&str> = names.iter().map(String::as_str).collect();
    let err = t.ingest(&vote("s", "p1", 1_000, false, &refs)).unwrap_err();
    assert!(matches!(err, VoteError::TooManyRigs { len, max, .. } if len == 33 && max == 32));
    assert_eq!(t.rejected_votes(), 1);
    assert!(t.lanes(&sid("s")).is_empty(), "nothing was allocated");
    let ok_names = many_rigs(MAX_RIGS_PER_VOTE);
    let ok: Vec<&str> = ok_names.iter().map(String::as_str).collect();
    assert!(t.ingest(&vote("s", "p1", 1_000, false, &ok)).is_ok());
}

#[test]
fn a_vote_over_the_residual_bound_is_rejected() {
    let mut t = tracker_with_clock(&["s"], 1_000);
    let residuals = |n: usize| -> Vec<RigResidual> {
        (0..n)
            .map(|i| RigResidual::new(sid(&format!("rig-{i}")), 0.1))
            .collect()
    };
    let over =
        vote("s", "p1", 1_000, false, &AB).with_residuals(residuals(MAX_RESIDUALS_PER_VOTE + 1));
    let err = t.ingest(&over).unwrap_err();
    assert!(matches!(err, VoteError::TooManyResiduals { .. }));
    let at_cap =
        vote("s", "p1", 1_000, false, &AB).with_residuals(residuals(MAX_RESIDUALS_PER_VOTE));
    assert!(t.ingest(&at_cap).is_ok());
}

#[test]
fn lanes_per_sensor_are_capped_and_the_overflow_is_rejected() {
    let mut t = tracker_with_clock(&["s"], 1_000);
    for i in 0..MAX_LANES_PER_SENSOR {
        let p = format!("prod-{i}");
        let _ = t
            .ingest(&vote("s", &p, 1_000, false, &AB))
            .expect("within cap");
    }
    let err = t
        .ingest(&vote("s", "one-too-many", 1_000, false, &AB))
        .unwrap_err();
    assert!(
        matches!(&err, VoteError::CapacityExceeded { what: "lanes per sensor", max, .. } if *max == MAX_LANES_PER_SENSOR),
        "{err}"
    );
    assert_eq!(t.lanes(&sid("s")).len(), MAX_LANES_PER_SENSOR);
    // An existing lane keeps working.
    assert!(t.ingest(&vote("s", "prod-0", 1_100, false, &AB)).is_ok());
}

#[test]
fn sensors_are_capped_and_a_rejected_vote_creates_no_state() {
    let mut t = ContradictionTracker::new(TrackerConfig::default(), registry(&[], &THREE));
    let _ = t.advance(at(1_000));
    for i in 0..MAX_SENSORS {
        let name = format!("sensor-{i}");
        let _ = t
            .ingest(&vote(&name, "p1", 1_000, false, &AB))
            .expect("within cap");
    }
    let before = t.sensors().count();
    let err = t
        .ingest(&vote("overflow", "p1", 1_000, false, &AB))
        .unwrap_err();
    assert!(matches!(
        err,
        VoteError::CapacityExceeded {
            what: "sensors",
            ..
        }
    ));
    assert_eq!(t.sensors().count(), before);
}

#[test]
fn a_late_or_duplicate_vote_does_not_create_a_lane() {
    let mut t = tracker_with_clock(&["s"], 1_000);
    let _ = t.ingest(&vote("s", "p1", 1_000, false, &AB)).expect("vote");
    let dup = t.ingest(&vote("s", "p1", 1_000, false, &AB)).expect("vote");
    assert_eq!(dup.status, VoteStatus::Duplicate);
    assert_eq!(t.lanes(&sid("s")).len(), 1);
}
