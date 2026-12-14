//! ADR-302 Am.1 section 6, owner call (2026-11-22): the 5.4 side effects and other caveats are
//! visible as `sensor-health:` tags on the reading and on the health record.

#![cfg(feature = "serde")]

mod common;

use common::kit::{Kit, THREE, registry, sid, vote};
use weftos_sensor_health::ContradictionHealth::{Clear, Persistent, Probation};
use weftos_sensor_health::{
    ReadingTag, RestoreRecord, SensorHealthRecord, TrackerConfig, UnixMillis, restore,
};

const AB: [&str; 2] = ["rig-a", "rig-b"];
const NOW: i64 = 10_000_000;

fn tags(kit: &Kit, sensor: &str) -> Vec<ReadingTag> {
    kit.tracker.reading_tags(&sid(sensor))
}

fn restored(record: SensorHealthRecord) -> Kit {
    let (tracker, _) = restore(
        TrackerConfig::default(),
        registry(&["s"], &THREE),
        vec![RestoreRecord::from(record)],
        UnixMillis::new(NOW),
    );
    Kit::from_tracker(tracker)
}

fn clear_record_with_lane() -> SensorHealthRecord {
    let mut kit = Kit::new(&["s"], &THREE);
    kit.ingest(&vote("s", "p1", 0, true, &AB));
    kit.drive("s", "p1", (400_000, 7_000), 25, false, &AB);
    kit.tracker.record(&sid("s"))
}

fn unknown_state_record() -> SensorHealthRecord {
    let mut value = serde_json::to_value(clear_record_with_lane()).expect("serialise");
    let obj = value.as_object_mut().expect("object");
    obj.insert("state".into(), serde_json::json!("quarantined"));
    obj.insert("cause".into(), serde_json::json!("future_cause"));
    serde_json::from_value(value).expect("deserialise")
}

#[test]
fn a_healthy_sensor_and_an_unknown_one_carry_no_tags() {
    let mut kit = Kit::new(&["s"], &THREE);
    assert!(tags(&kit, "never-seen").is_empty());
    kit.ingest(&vote("s", "p1", 0, false, &AB));
    assert!(tags(&kit, "s").is_empty());
    assert!(kit.tracker.record(&sid("s")).tags.is_empty());
}

#[test]
fn a_recalibrated_lane_tags_probation_and_the_lane_warning() {
    let mut kit = Kit::new(&["s"], &THREE);
    kit.ingest(&vote("s", "p2", 0, false, &AB));
    let last = kit.persist("s", "p1", 1_000);
    assert_eq!(kit.health("s"), Persistent);
    assert!(
        tags(&kit, "s").is_empty(),
        "a Persistent lane that trips the vote is the health"
    );
    let _ = kit
        .tracker
        .recalibration_completed(&sid("s"), UnixMillis::new(last + 1_000));
    assert_eq!(kit.health("s"), Clear, "5.4: the sensor feeds fusion");
    assert_eq!(
        tags(&kit, "s"),
        [ReadingTag::LaneWarning, ReadingTag::Probation],
        "sorted, deduplicated"
    );
    let record = kit.tracker.record(&sid("s"));
    assert_eq!(
        record.tags,
        ["sensor-health:lane-warning", "sensor-health:probation"]
    );
    // Clean ticks end probation and the tags go with it.
    kit.drive("s", "p1", (last + 700_000, 5_000), 60, false, &AB);
    assert!(tags(&kit, "s").is_empty(), "{:?}", tags(&kit, "s"));
}

#[test]
fn restored_unverified_state_is_tagged_until_it_settles() {
    let mut kit = restored(unknown_state_record());
    assert_eq!(
        tags(&kit, "s"),
        [ReadingTag::LaneWarning, ReadingTag::RestoredUnverified]
    );
    // The restored record reads "known" until the vote moves it; the tag is the marker.
    kit.ingest(&vote("s", "p1", NOW + 1_000, false, &AB));
    assert!(tags(&kit, "s").contains(&ReadingTag::RestoredUnverified));
    kit.drive("s", "p1", (NOW + 400_000, 7_000), 25, false, &AB);
    assert!(tags(&kit, "s").is_empty(), "{:?}", tags(&kit, "s"));
    assert!(kit.tracker.record(&sid("s")).tags.is_empty());
}

#[test]
fn an_inherited_restored_floor_is_tagged() {
    let mut value = serde_json::to_value({
        let mut kit = Kit::new(&["s"], &THREE);
        kit.persist("s", "p1", 0);
        kit.tracker.record(&sid("s"))
    })
    .expect("serialise");
    let obj = value.as_object_mut().expect("object");
    obj.insert("evidence".into(), serde_json::Value::Null);
    obj.remove("lanes");
    let kit = restored(serde_json::from_value(value).expect("deserialise"));
    assert_eq!(kit.health("s"), Persistent);
    assert_eq!(tags(&kit, "s"), [ReadingTag::RestoredUnverified]);
}

#[test]
fn no_persisted_state_is_tagged_until_the_first_lane_clears() {
    let (tracker, _) = restore(
        TrackerConfig::default(),
        registry(&["s"], &THREE),
        Vec::<RestoreRecord>::new(),
        UnixMillis::new(NOW),
    );
    let mut kit = Kit::from_tracker(tracker);
    assert_eq!(tags(&kit, "s"), [ReadingTag::NoPersistedState]);
    kit.ingest(&vote("s", "p1", NOW, false, &AB));
    assert_eq!(
        tags(&kit, "s"),
        [ReadingTag::LaneWarning, ReadingTag::NoPersistedState]
    );
    kit.drive("s", "p1", (NOW + 400_000, 7_000), 25, false, &AB);
    assert!(tags(&kit, "s").is_empty(), "{:?}", tags(&kit, "s"));
}

#[test]
fn a_suspended_rig_is_tagged() {
    let mut kit = Kit::new(&["s1", "s2", "s3"], &THREE);
    let last = 140_000;
    kit.ingest(&vote("s1", "p1", last, true, &["rig-a", "rig-b"]));
    kit.ingest(&vote("s2", "p1", last + 1_000, true, &["rig-a", "rig-c"]));
    kit.ingest(&vote("s3", "p1", last + 2_000, true, &["rig-a", "rig-d"]));
    assert!(kit.tracker.is_rig_suspended(&sid("rig-a")));
    assert_eq!(tags(&kit, "rig-a"), [ReadingTag::RigSuspended]);
    assert_eq!(
        kit.tracker.record(&sid("rig-a")).tags,
        ["sensor-health:rig-suspended"]
    );
    assert!(tags(&kit, "rig-b").is_empty());
}

#[test]
fn tags_are_derived_so_restore_ignores_them() {
    let mut value = serde_json::to_value(clear_record_with_lane()).expect("serialise");
    value.as_object_mut().expect("object").insert(
        "tags".into(),
        serde_json::json!(["sensor-health:probation"]),
    );
    let record: SensorHealthRecord = serde_json::from_value(value).expect("deserialise");
    assert_eq!(record.tags, ["sensor-health:probation"]);
    let kit = restored(record);
    assert_eq!(kit.health("s"), Clear);
    assert!(
        tags(&kit, "s").is_empty(),
        "the stored tags were not trusted"
    );
}

#[test]
fn the_record_shape_is_compatible_both_ways() {
    let empty = serde_json::to_value(clear_record_with_lane()).expect("serialise");
    let obj = empty.as_object().expect("object");
    assert!(!obj.contains_key("tags"), "omitted while empty");
    assert!(
        !obj["flags"]
            .as_object()
            .expect("flags")
            .contains_key("below_group_floor")
    );
    // An older writer's record (no tags, no flag) still reads.
    let back: SensorHealthRecord = serde_json::from_value(empty).expect("older shape reads");
    assert!(back.tags.is_empty() && !back.flags.below_group_floor);
    // A newer writer's unknown slug survives as a string.
    let mut kit = Kit::new(&["s"], &THREE);
    kit.ingest(&vote("s", "p2", 0, false, &AB));
    let last = kit.persist("s", "p1", 1_000);
    let _ = kit
        .tracker
        .recalibration_completed(&sid("s"), UnixMillis::new(last + 1_000));
    let json = serde_json::to_string(&kit.tracker.record(&sid("s"))).expect("serialise");
    assert!(json.contains("\"tags\":[\"sensor-health:lane-warning\",\"sensor-health:probation\"]"));
    assert_eq!(kit.tracker.lanes(&sid("s"))[0].health, Probation);
}

#[test]
fn a_tag_change_alone_bumps_the_record_seq() {
    let (tracker, _) = restore(
        TrackerConfig::default(),
        registry(&["s"], &THREE),
        Vec::<RestoreRecord>::new(),
        UnixMillis::new(NOW),
    );
    let mut kit = Kit::from_tracker(tracker);
    let seq = kit.tracker.record(&sid("s")).seq;
    kit.ingest(&vote("s", "p1", NOW, false, &AB));
    assert!(kit.tracker.record(&sid("s")).seq > seq);
}
