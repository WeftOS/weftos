//! A real C5 `SensorHealthRecord` renders to an ADR-111 `sensor_health` evidence line.
//!
//! The line is the envelope plus the record's own serde shape, flat. The checks below are written
//! from the ADR-111 section 1.6 table, not from the record type, so they fail if either side
//! drifts. This crate does not depend on the dataset crate that holds the full validator.
#![cfg(feature = "serde")]

mod common;

use common::kit::{Kit, registry, sid};
use serde_json::{Map, Value, json};
use weftos_sensor_health::{
    ContradictionHealth, DomainStateKind, RestoreRecord, SensorHealthRecord, TrackerConfig,
    UnixMillis, restore,
};

const HEALTH: [&str; 4] = ["clear", "watching", "probation", "persistent"];
const MAX_LINE_BYTES: usize = 16 * 1024;
/// Body fields ADR-111 section 1.6 lists as required.
const REQUIRED: [&str; 6] = ["seq", "at_ms", "sensor", "state", "health", "flags"];
/// Envelope fields (section 1.1) that the flat body must not collide with.
const ENVELOPE: [&str; 8] = [
    "schema",
    "type",
    "t_ns",
    "frame",
    "region",
    "source_id",
    "uncertainty_m",
    "provenance",
];

/// Render the way the ADR describes: envelope first, then the record fields flat.
fn render(record: &SensorHealthRecord) -> String {
    let at_ms = record.at_ms.get();
    let mut line = Map::new();
    line.insert("schema".into(), json!("spatial.evidence.v1"));
    line.insert("type".into(), json!("sensor_health"));
    line.insert("t_ns".into(), json!(at_ms * 1_000_000));
    line.insert("frame".into(), json!("room_enu"));
    line.insert("region".into(), json!("region/urth/meso/test-room"));
    line.insert("source_id".into(), json!("weftos-tracker-1"));
    line.insert("uncertainty_m".into(), json!(100.0));
    line.insert(
        "provenance".into(),
        json!({
            "receipt": format!("health-{}-{}", record.sensor, record.seq),
            "producer": "weftos-sensor-health@0.1.0",
            "proof": "CODE"
        }),
    );
    let Value::Object(body) = serde_json::to_value(record).expect("serialise") else {
        panic!("a record serialises to an object");
    };
    for (k, v) in body {
        assert!(!ENVELOPE.contains(&k.as_str()), "body field {k} collides");
        line.insert(k, v);
    }
    serde_json::to_string(&Value::Object(line)).expect("render")
}

fn is_group_label(s: &str) -> bool {
    let kinds = [
        "board", "power", "clock", "tx", "thermal", "mount", "host", "bus",
    ];
    matches!(s, "untagged" | "linked")
        || s.split_once(':').is_some_and(|(k, g)| {
            kinds.contains(&k)
                && !g.is_empty()
                && g.len() <= 96
                && g.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._/@-".contains(&b))
        })
}

/// The ADR-111 section 1.6 shape, checked on the rendered text.
fn assert_accepted_by_adr_shape(text: &str) -> Value {
    assert!(text.len() <= MAX_LINE_BYTES, "line is {} bytes", text.len());
    let v: Value = serde_json::from_str(text).expect("json");
    for key in REQUIRED {
        assert!(v.get(key).is_some_and(|x| !x.is_null()), "missing {key}");
    }
    assert_eq!(v["type"], "sensor_health");
    assert_eq!(v["provenance"]["proof"], "CODE");
    assert_eq!(
        v["t_ns"].as_u64().unwrap(),
        v["at_ms"].as_u64().unwrap() * 1_000_000
    );
    assert!(HEALTH.contains(&v["health"].as_str().unwrap()));
    assert!(v["state"].as_str().is_some_and(|s| !s.is_empty()));
    if let Some(cause) = v.get("cause").filter(|c| !c.is_null()) {
        assert!(cause.as_str().is_some_and(|s| !s.is_empty()));
    }
    for lane in v["lanes"].as_array().map_or(&[][..], Vec::as_slice) {
        assert!(lane["producer"].is_string());
        assert!(is_group_label(lane["group"].as_str().unwrap()));
        assert!(HEALTH.contains(&lane["health"].as_str().unwrap()));
    }
    if let Some(e) = v.get("evidence").filter(|e| !e.is_null()) {
        assert!(e["contradicted"].as_u64() <= e["eligible"].as_u64());
        assert!(e["window_start_ms"].as_i64() <= e["window_end_ms"].as_i64());
        for share in e["producers"].as_array().map_or(&[][..], Vec::as_slice) {
            assert!(share["producer"].is_string());
            assert!(is_group_label(share["group"].as_str().unwrap()));
            assert!(share["contradicted"].as_u64() <= share["votes"].as_u64());
        }
        for key in ["rigs", "thresholds"] {
            assert!(e.get(key).is_some(), "evidence.{key}");
        }
    }
    v
}

/// Dropping the envelope and reading the rest gives the record back: restorable.
fn assert_restorable(v: &Value, original: &SensorHealthRecord) {
    let mut body = v.as_object().expect("object").clone();
    for key in ENVELOPE {
        body.remove(key);
    }
    let back: SensorHealthRecord = serde_json::from_value(Value::Object(body)).expect("restore");
    assert_eq!(&back, original);
}

fn persistent_kit() -> Kit {
    let mut kit = Kit::new(&["s"], &[("p1", &["common-cause:host:h1"])]);
    kit.persist("s", "p1", 1_000);
    kit
}

#[test]
fn persistent_record_renders_a_sensor_health_line() {
    let kit = persistent_kit();
    let record = kit.tracker.record(&sid("s"));
    assert_eq!(record.health, ContradictionHealth::Persistent);
    let v = assert_accepted_by_adr_shape(&render(&record));
    assert_eq!(v["health"], "persistent");
    assert_eq!(v["state"], "degraded");
    assert_eq!(v["cause"], "persistent_contradiction");
    assert_eq!(v["evidence"]["producers"][0]["producer"], "p1");
    assert_eq!(v["evidence"]["producers"][0]["group"], "host:h1");
    assert_eq!(v["lanes"][0]["group"], "host:h1");
    assert_restorable(&v, &record);
}

#[test]
fn probation_lane_renders_with_the_probation_tag() {
    let mut kit = persistent_kit();
    let last = kit.persist("s", "p1", 200_000);
    let _ = kit
        .tracker
        .recalibration_completed(&sid("s"), UnixMillis::new(last + 1_000));
    let record = kit.tracker.record(&sid("s"));
    let v = assert_accepted_by_adr_shape(&render(&record));
    // At sensor level the vote reads Clear; the lane carries Probation (warning-grade).
    assert_eq!(v["lanes"][0]["health"], "probation");
    assert!(
        v["tags"]
            .as_array()
            .is_some_and(|t| t.iter().any(|x| x == "sensor-health:probation"))
    );
    assert_restorable(&v, &record);
}

#[test]
fn sensor_level_probation_record_renders_after_restore() {
    let kit = persistent_kit();
    let mut value = serde_json::to_value(kit.tracker.record(&sid("s"))).unwrap();
    value["health"] = json!("probation");
    value["lanes"] = json!([]);
    value["evidence"] = Value::Null;
    let stored: SensorHealthRecord = serde_json::from_value(value).unwrap();
    let (tracker, _) = restore(
        TrackerConfig::default(),
        registry(&["s"], &[("p1", &["common-cause:host:h1"])]),
        vec![RestoreRecord::from(stored)],
        UnixMillis::new(10_000_000),
    );
    let record = tracker.record(&sid("s"));
    assert_eq!(record.health, ContradictionHealth::Probation);
    let v = assert_accepted_by_adr_shape(&render(&record));
    assert_eq!(v["health"], "probation");
    assert_restorable(&v, &record);
}

#[test]
fn two_producers_appear_in_the_lane_vector() {
    let mut kit = Kit::new(
        &["s"],
        &[
            ("p1", &["common-cause:host:h1"]),
            ("p2", &["common-cause:host:h2"]),
        ],
    );
    kit.persist("s", "p1", 1_000);
    kit.persist("s", "p2", 1_000);
    let record = kit.tracker.record(&sid("s"));
    let v = assert_accepted_by_adr_shape(&render(&record));
    let producers: Vec<&str> = v["lanes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| l["producer"].as_str().unwrap())
        .collect();
    assert_eq!(producers, ["p1", "p2"]);
    assert_restorable(&v, &record);
}

#[test]
fn unknown_cause_slug_is_kept_and_reads_as_degraded() {
    let kit = persistent_kit();
    let record = kit.tracker.record(&sid("s"));
    let mut v: Value = serde_json::from_str(&render(&record)).unwrap();
    v["state"] = json!("known");
    v["cause"] = json!("future_cause_v9");
    let text = serde_json::to_string(&v).unwrap();
    assert_accepted_by_adr_shape(&text);
    let mut body = v.as_object().unwrap().clone();
    for key in ENVELOPE {
        body.remove(key);
    }
    let read: SensorHealthRecord = serde_json::from_value(Value::Object(body)).unwrap();
    assert_eq!(read.state, DomainStateKind::Known);
    assert_eq!(read.cause.as_ref().unwrap().as_str(), "future_cause_v9");
    assert_eq!(read.effective_state(), DomainStateKind::Degraded);
}
