//! ADR-302 Amendment 1 section 6, point 5.4 (owner decision): `Watching` and `Probation` lanes are
//! warning-grade in v1. Only `Persistent` groups count toward M, so a sensor whose intermediate
//! lanes do not reach the vote stays `Clear` and `Contributes`, with a lane warning.

#![cfg(feature = "serde")]

mod common;

use common::kit::{Kit, THREE, registry, sid, vote};
use weftos_sensor_health::ContradictionHealth::{Clear, Persistent, Probation, Watching};
use weftos_sensor_health::{
    Disposition, RestoreRecord, SensorHealthRecord, TrackerConfig, UnixMillis, restore,
};

const AB: [&str; 2] = ["rig-a", "rig-b"];
const NOW: i64 = 10_000_000;

/// One supported vote per producer at `at_ms`: opens a Clear lane for each.
fn open_lanes(kit: &mut Kit, producers: &[&str], at_ms: i64) {
    for p in producers {
        kit.ingest(&vote("s", p, at_ms, false, &AB));
    }
}

/// Contradicted ticks, every producer at each tick, so all of them reach Watching together.
fn contradict(kit: &mut Kit, producers: &[&str], from_ms: i64, ticks: i64) -> i64 {
    let mut last = from_ms;
    for i in 0..ticks {
        last = from_ms + i * 7_000;
        for p in producers {
            kit.ingest(&vote("s", p, last, true, &AB));
        }
    }
    last
}

fn lane_health(kit: &Kit, producer: &str) -> weftos_sensor_health::ContradictionHealth {
    kit.tracker
        .lanes(&sid("s"))
        .into_iter()
        .find(|l| l.producer.as_str() == producer)
        .expect("lane exists")
        .health
}

/// Two of three groups Persistent, then recalibrated: both lanes in Probation, p3 Clear.
fn two_lanes_in_probation() -> (Kit, i64) {
    let mut kit = Kit::new(&["s"], &THREE);
    open_lanes(&mut kit, &["p1", "p2", "p3"], 0);
    let mut last = kit.persist("s", "p1", 1_000);
    last = kit.persist("s", "p2", last + 1_000);
    assert_eq!(kit.health("s"), Persistent, "two of three groups");
    let _ = kit
        .tracker
        .recalibration_completed(&sid("s"), UnixMillis::new(last + 1_000));
    (kit, last + 1_000)
}

#[test]
fn two_of_three_groups_watching_leave_the_sensor_clear() {
    let mut kit = Kit::new(&["s"], &THREE);
    open_lanes(&mut kit, &["p1", "p2", "p3"], 0);
    contradict(&mut kit, &["p1", "p2"], 1_000, 3);
    assert_eq!(lane_health(&kit, "p1"), Watching);
    assert_eq!(lane_health(&kit, "p2"), Watching);
    assert_eq!(lane_health(&kit, "p3"), Clear);
    assert_eq!(kit.health("s"), Clear);
    assert_eq!(kit.tracker.disposition(&sid("s")), Disposition::Contributes);
    let warning = kit.tracker.warning(&sid("s")).expect("warning");
    assert_eq!(warning.worst, Watching);
    assert_eq!(warning.producers.len(), 2);
    assert_eq!(kit.tracker.record(&sid("s")).state.as_str(), "known");
}

#[test]
fn two_of_three_groups_in_probation_leave_the_sensor_clear() {
    let (kit, _) = two_lanes_in_probation();
    assert_eq!(lane_health(&kit, "p1"), Probation);
    assert_eq!(lane_health(&kit, "p2"), Probation);
    assert_eq!(kit.health("s"), Clear);
    assert_eq!(kit.tracker.disposition(&sid("s")), Disposition::Contributes);
    assert_eq!(
        kit.tracker.warning(&sid("s")).expect("warning").worst,
        Probation
    );
    assert_eq!(kit.tracker.record(&sid("s")).state.as_str(), "known");
}

#[test]
fn one_of_two_groups_in_probation_is_clear_with_a_warning() {
    // N = 2 gives M = 1 (1ooN): a Persistent lane would trip it, a Probation lane does not.
    let mut kit = Kit::new(&["s"], &THREE);
    open_lanes(&mut kit, &["p1", "p2"], 0);
    let last = kit.persist("s", "p1", 1_000);
    assert_eq!(kit.health("s"), Persistent, "1oo2 with p1 Persistent");
    let _ = kit
        .tracker
        .recalibration_completed(&sid("s"), UnixMillis::new(last + 1_000));
    assert_eq!(lane_health(&kit, "p1"), Probation);
    assert_eq!(lane_health(&kit, "p2"), Clear);
    assert_eq!(kit.health("s"), Clear);
    assert_eq!(kit.tracker.disposition(&sid("s")), Disposition::Contributes);
    let warning = kit.tracker.warning(&sid("s")).expect("warning");
    assert_eq!(warning.worst, Probation);
    assert_eq!(warning.producers.len(), 1);
}

#[test]
fn a_persistent_group_and_a_probation_group_do_not_make_two_of_three() {
    let (mut kit, at) = two_lanes_in_probation();
    // p2 fails probation and is Persistent again; p1 stays in Probation.
    kit.persist("s", "p2", at + 10_000);
    assert_eq!(lane_health(&kit, "p2"), Persistent);
    assert_eq!(lane_health(&kit, "p1"), Probation);
    assert_eq!(kit.health("s"), Clear, "Probation is not the second vote");
    assert_eq!(kit.tracker.disposition(&sid("s")), Disposition::Contributes);
    let warning = kit.tracker.warning(&sid("s")).expect("warning");
    assert_eq!(warning.worst, Persistent);
    assert_eq!(warning.producers.len(), 2, "p1 and p2 are both above Clear");
}

#[test]
fn a_failed_probation_makes_the_sensor_persistent_again() {
    let mut kit = Kit::new(&["s"], &THREE);
    let last = kit.persist("s", "p1", 0);
    let _ = kit
        .tracker
        .recalibration_completed(&sid("s"), UnixMillis::new(last + 1_000));
    assert_eq!(kit.health("s"), Clear);
    assert_eq!(kit.tracker.disposition(&sid("s")), Disposition::Contributes);
    assert_eq!(lane_health(&kit, "p1"), Probation);
    // A full run of contradicted ticks in Probation sends the lane back to Persistent.
    kit.persist("s", "p1", last + 10_000);
    assert_eq!(lane_health(&kit, "p1"), Persistent);
    assert_eq!(kit.health("s"), Persistent);
    assert_eq!(kit.tracker.disposition(&sid("s")), Disposition::Abstains);
}

#[test]
fn restoring_a_probation_record_gives_a_clear_sensor_with_a_warning() {
    let mut original = Kit::new(&["s"], &THREE);
    let last = original.persist("s", "p1", 0);
    let _ = original
        .tracker
        .recalibration_completed(&sid("s"), UnixMillis::new(last + 1_000));
    let record = original.tracker.record(&sid("s"));
    let (tracker, _) = restore(
        TrackerConfig::default(),
        registry(&["s"], &THREE),
        vec![RestoreRecord::from(record)],
        UnixMillis::new(NOW),
    );
    let mut kit = Kit::from_tracker(tracker);
    assert_eq!(kit.health("s"), Clear);
    assert_eq!(kit.tracker.disposition(&sid("s")), Disposition::Contributes);
    assert_eq!(lane_health(&kit, "p1"), Probation);
    assert_eq!(
        kit.tracker.warning(&sid("s")).expect("warning").worst,
        Probation
    );
    // The lane's recover window restarts at NOW: 24 clean ticks in 575 s are not enough.
    kit.drive("s", "p1", (NOW, 25_000), 24, false, &AB);
    assert_eq!(lane_health(&kit, "p1"), Probation);
    kit.drive("s", "p1", (NOW + 600_000, 5_000), 20, false, &AB);
    assert_eq!(lane_health(&kit, "p1"), Clear);
    assert!(kit.tracker.warning(&sid("s")).is_none());
}

fn clear_record_with_lane() -> SensorHealthRecord {
    let mut kit = Kit::new(&["s"], &THREE);
    kit.ingest(&vote("s", "p1", 0, true, &AB));
    kit.drive("s", "p1", (400_000, 7_000), 25, false, &AB);
    assert_eq!(lane_health(&kit, "p1"), Clear);
    kit.tracker.record(&sid("s"))
}

#[test]
fn an_unknown_state_record_stays_degraded_until_its_lanes_are_clear() {
    let odd: SensorHealthRecord = {
        let mut value = serde_json::to_value(clear_record_with_lane()).expect("serialise");
        let obj = value.as_object_mut().expect("object");
        obj.insert("state".into(), serde_json::json!("quarantined"));
        obj.insert("cause".into(), serde_json::json!("future_cause"));
        serde_json::from_value(value).expect("deserialise")
    };
    let (tracker, _) = restore(
        TrackerConfig::default(),
        registry(&["s"], &THREE),
        vec![RestoreRecord::from(odd)],
        UnixMillis::new(NOW),
    );
    let mut kit = Kit::from_tracker(tracker);
    assert_eq!(kit.health("s"), Clear);
    assert_eq!(lane_health(&kit, "p1"), Watching, "raised to the floor");
    // One clean vote does not release the floor.
    kit.ingest(&vote("s", "p1", NOW + 1_000, false, &AB));
    let record = kit.tracker.record(&sid("s"));
    assert_eq!(record.state.as_str(), "degraded");
    assert_eq!(
        record.cause.as_ref().map(|c| c.as_str().to_owned()),
        Some("future_cause".to_owned())
    );
    assert!(kit.tracker.warning(&sid("s")).is_some());
    // Clean lanes release it.
    kit.drive("s", "p1", (NOW + 400_000, 7_000), 25, false, &AB);
    assert_eq!(lane_health(&kit, "p1"), Clear);
    let record = kit.tracker.record(&sid("s"));
    assert_eq!(record.state.as_str(), "known");
    assert!(record.cause.is_none());
    assert!(kit.tracker.warning(&sid("s")).is_none());
}

#[test]
fn a_sensor_with_no_persisted_state_keeps_its_warning_until_the_first_lane_clears() {
    let (tracker, _) = restore(
        TrackerConfig::default(),
        registry(&["s"], &THREE),
        Vec::<RestoreRecord>::new(),
        UnixMillis::new(NOW),
    );
    let mut kit = Kit::from_tracker(tracker);
    assert_eq!(kit.health("s"), Watching, "held with no lane yet");
    kit.ingest(&vote("s", "p1", NOW, false, &AB));
    // The new lane starts in Watching: warning-grade, so the sensor reads Clear with a warning.
    assert_eq!(lane_health(&kit, "p1"), Watching);
    assert_eq!(kit.health("s"), Clear);
    assert_eq!(
        kit.tracker.warning(&sid("s")).expect("warning").worst,
        Watching
    );
    kit.drive("s", "p1", (NOW + 7_000, 7_000), 3, false, &AB);
    assert_eq!(lane_health(&kit, "p1"), Watching, "not settled yet");
    assert!(kit.tracker.warning(&sid("s")).is_some());
    kit.drive("s", "p1", (NOW + 400_000, 7_000), 25, false, &AB);
    assert_eq!(lane_health(&kit, "p1"), Clear);
    assert!(kit.tracker.warning(&sid("s")).is_none());
}

/// Restores `record` into a fresh tracker at `NOW`.
fn restored(record: SensorHealthRecord) -> Kit {
    let (tracker, _) = restore(
        TrackerConfig::default(),
        registry(&["s"], &THREE),
        vec![RestoreRecord::from(record)],
        UnixMillis::new(NOW),
    );
    Kit::from_tracker(tracker)
}

/// A Persistent record edited through JSON: `change` mutates its object form.
fn persistent_record_with(
    change: impl FnOnce(&mut serde_json::Map<String, serde_json::Value>),
) -> SensorHealthRecord {
    let mut kit = Kit::new(&["s"], &THREE);
    kit.persist("s", "p1", 0);
    let mut value = serde_json::to_value(kit.tracker.record(&sid("s"))).expect("serialise");
    change(value.as_object_mut().expect("object"));
    serde_json::from_value(value).expect("deserialise")
}

#[test]
fn recalibration_retires_an_inherited_persistent_even_with_lanes() {
    // A record naming no producer: the sensor holds Persistent and new lanes start from it.
    let mut kit = restored(persistent_record_with(|o| {
        o.insert("evidence".into(), serde_json::Value::Null);
        o.remove("lanes");
    }));
    kit.ingest(&vote("s", "p2", NOW, false, &AB));
    assert_eq!(
        lane_health(&kit, "p2"),
        Persistent,
        "starts from the inherit"
    );
    let _ = kit
        .tracker
        .recalibration_completed(&sid("s"), UnixMillis::new(NOW + 1));
    // A producer seen only after the recalibration must not start from the retired Persistent.
    kit.ingest(&vote("s", "p3", NOW + 7_000, false, &AB));
    assert_eq!(lane_health(&kit, "p3"), Probation);
    assert_eq!(kit.health("s"), Clear);
    assert_eq!(kit.tracker.disposition(&sid("s")), Disposition::Contributes);
    assert_eq!(
        kit.tracker.warning(&sid("s")).expect("warning").worst,
        Probation
    );
}

#[test]
fn an_inherited_probation_with_no_lane_abstains_until_a_lane_counts() {
    let mut kit = restored(persistent_record_with(|o| {
        o.insert("evidence".into(), serde_json::Value::Null);
        o.remove("lanes");
    }));
    let _ = kit
        .tracker
        .recalibration_completed(&sid("s"), UnixMillis::new(NOW + 1));
    assert_eq!(kit.health("s"), Probation, "held with no lane");
    assert_eq!(kit.tracker.disposition(&sid("s")), Disposition::Abstains);
    assert_eq!(kit.tracker.record(&sid("s")).state.as_str(), "degraded");
    kit.ingest(&vote("s", "p1", NOW + 7_000, false, &AB));
    assert_eq!(lane_health(&kit, "p1"), Probation);
    assert_eq!(kit.health("s"), Clear, "the lane vote decides (5.4)");
    assert_eq!(kit.tracker.disposition(&sid("s")), Disposition::Contributes);
}

#[test]
fn a_legacy_probation_record_restores_its_named_lanes_in_probation() {
    // No lane vector (an older writer); the evidence names p1.
    let mut kit = restored(persistent_record_with(|o| {
        o.insert("health".into(), serde_json::json!("probation"));
        o.remove("lanes");
    }));
    assert_eq!(lane_health(&kit, "p1"), Probation);
    assert_eq!(kit.health("s"), Clear);
    assert_eq!(kit.tracker.disposition(&sid("s")), Disposition::Contributes);
    let record = kit.tracker.record(&sid("s"));
    assert_eq!(
        record.flags.probation_started, None,
        "the trial is on the lane"
    );
    assert!(
        record.evidence.is_none(),
        "a Clear sensor carries no entry evidence"
    );
    kit.drive("s", "p1", (NOW, 25_000), 24, false, &AB);
    kit.drive("s", "p1", (NOW + 600_000, 5_000), 20, false, &AB);
    assert_eq!(lane_health(&kit, "p1"), Clear);
    assert!(kit.tracker.warning(&sid("s")).is_none());
}
