//! Rust-review fixes: the record carries the full lane vector, so restore does not turn a
//! lone-dissent warning into Persistent; group names in records are canonical, not positional.

#![cfg(feature = "serde")]

mod common;

use common::kit::{Kit, THREE, pid, registry, sid, vote};
use serde_json::{Value, json};
use weftos_sensor_health::{
    ContradictionHealth as H, Disposition, Effect, ProducerSpec, RestoreKind, RestoreRecord,
    SensorHealthRecord, TagTrust, TrackerConfig, UnixMillis, restore,
};

const AB: [&str; 2] = ["rig-a", "rig-b"];
const NOW: i64 = 10_000_000;

fn edit(
    record: &SensorHealthRecord,
    change: impl FnOnce(&mut serde_json::Map<String, Value>),
) -> SensorHealthRecord {
    let mut value = serde_json::to_value(record).expect("serialise");
    change(value.as_object_mut().expect("object"));
    serde_json::from_value(value).expect("deserialise")
}

fn restore_one(record: SensorHealthRecord) -> (Kit, weftos_sensor_health::RestoreReport) {
    let records: Vec<RestoreRecord> = vec![record.into()];
    let (tracker, report) = restore(
        TrackerConfig::default(),
        registry(&["s"], &THREE),
        records,
        UnixMillis::new(NOW),
    );
    (Kit::from_tracker(tracker), report)
}

/// p1 Persistent, p2 and p3 Supported: 2-of-3 is not met, so health is Clear with a warning.
fn lone_dissent() -> Kit {
    let mut kit = Kit::new(&["s"], &THREE);
    for p in ["p2", "p3"] {
        kit.ingest(&vote("s", p, 0, false, &AB));
    }
    kit.persist("s", "p1", 1_000);
    assert_eq!(kit.health("s"), H::Clear);
    assert!(kit.tracker.warning(&sid("s")).is_some());
    kit
}

#[test]
fn restore_keeps_a_lone_dissent_warning_a_warning() {
    let kit = lone_dissent();
    let record = kit.tracker.record(&sid("s"));
    assert_eq!(record.lanes.len(), 3, "every lane that counts is persisted");
    let (mut restored, report) = restore_one(record.clone());
    assert_eq!(restored.health("s"), H::Clear, "not promoted to Persistent");
    assert_eq!(
        restored.tracker.disposition(&sid("s")),
        Disposition::Contributes
    );
    assert_eq!(restored.tracker.lanes(&sid("s")).len(), 3);
    assert_eq!(
        restored.tracker.warning(&sid("s")),
        kit.tracker.warning(&sid("s")),
        "the warning comes back as it was"
    );
    assert!(
        report.is_clean()
            || report
                .for_sensor(&sid("s"))
                .all(|e| matches!(e.kind, RestoreKind::Restored { .. }))
    );
    // The next honest vote does not flip it either, and nothing asks for a recalibration.
    let out = restored.ingest(&vote("s", "p2", NOW, false, &AB));
    assert_eq!(restored.health("s"), H::Clear);
    assert!(
        !out.effects
            .iter()
            .any(|e| matches!(e, Effect::RecalibrationRequested { .. }))
    );
}

#[test]
fn a_record_without_a_lane_vector_restores_conservatively() {
    // Written before the lane vector existed: only the warning-named lane is known, and it
    // carries its own severity, so the sensor restores at that severity. Documented limitation.
    let record = lone_dissent().tracker.record(&sid("s"));
    let legacy = edit(&record, |o| {
        o.remove("lanes");
    });
    assert!(legacy.lanes.is_empty());
    let (restored, _) = restore_one(legacy);
    assert_eq!(restored.health("s"), H::Persistent);
}

#[test]
fn lanes_are_omitted_from_json_when_empty_and_optional_on_read() {
    let record = lone_dissent().tracker.record(&sid("s"));
    let mut json = serde_json::to_value(&record).expect("serialise");
    assert!(json["lanes"].is_array());
    json.as_object_mut().expect("object").remove("lanes");
    let parsed: SensorHealthRecord = serde_json::from_value(json).expect("old record reads");
    assert!(parsed.lanes.is_empty());
    let out = serde_json::to_value(&parsed).expect("serialise");
    assert!(out.get("lanes").is_none(), "skipped when empty");
}

#[test]
fn lanes_that_derive_below_the_record_health_are_raised_never_lowered() {
    // A record at Persistent whose lane vector derives Watching (a policy or tag change since):
    // the record's health is a floor, so the lane is raised to it.
    let record = lone_dissent().tracker.record(&sid("s"));
    let inconsistent = edit(&record, |o| {
        o.insert("health".into(), json!("persistent"));
        o.insert("state".into(), json!("degraded"));
        o.insert(
            "lanes".into(),
            json!([{"producer": "p1", "group": "host:h1", "health": "watching"}]),
        );
    });
    let (restored, _) = restore_one(inconsistent);
    assert_eq!(restored.health("s"), H::Persistent);
    assert_eq!(restored.tracker.lanes(&sid("s"))[0].health, H::Persistent);
}

#[test]
fn the_persisted_group_is_a_canonical_name_that_survives_new_registrations() {
    let mut kit = Kit::new(&["s"], &THREE);
    kit.persist("s", "p1", 0);
    let label = |kit: &Kit| {
        kit.tracker
            .lanes(&sid("s"))
            .iter()
            .find(|l| l.producer == pid("p1"))
            .map(|l| l.group_label.clone())
            .expect("p1 lane")
    };
    let before = label(&kit);
    assert_eq!(before.as_str(), "host:h1");
    // A producer that sorts before every other one joins the registry.
    let spec = ProducerSpec::new(pid("a-first"))
        .with_tags(&["common-cause:host:zzz"], TagTrust::Enrolled)
        .expect("tags");
    let _ = kit.tracker.register_producer(spec).expect("register");
    assert_eq!(label(&kit), before, "label is not positional");
    let record = kit.tracker.record(&sid("s"));
    let evidence = record.evidence.expect("evidence");
    assert_eq!(evidence.producers[0].group.as_str(), "host:h1");
    assert_eq!(record.lanes[0].group.as_str(), "host:h1");
}

#[test]
fn an_untagged_group_is_named_untagged() {
    let mut kit = Kit::new(&["s"], &[]);
    kit.ingest(&vote("s", "x", 0, false, &AB));
    assert_eq!(
        kit.tracker.lanes(&sid("s"))[0].group_label.as_str(),
        "untagged"
    );
}
