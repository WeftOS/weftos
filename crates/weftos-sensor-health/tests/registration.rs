//! Rust-review fixes: registering after the first vote re-derives at once; N counts only lanes
//! that contributed; fan-out entries live for their own sensor's window; evidence is capped.

#![cfg(feature = "serde")]

mod common;

use common::g;
use common::kit::{Kit, THREE, pid, registry, sid, vote};
use core::time::Duration;
use serde_json::{Value, json};
use weftos_sensor_health::{
    ContradictionHealth as H, FanoutMonitor, MAX_EVIDENCE_RIGS, ProducerSpec, RestoreRecord,
    SensorClass, SensorHealthRecord, SensorId, SensorSpec, TagTrust, TrackerConfig,
    TransitionLevel, TransitionWhy, UnixMillis, VoteStatus, restore,
};

const AB: [&str; 2] = ["rig-a", "rig-b"];

fn tagged(name: &str, tag: &str) -> ProducerSpec {
    ProducerSpec::new(pid(name))
        .with_tags(&[tag], TagTrust::Enrolled)
        .expect("tags")
}

// ---- Should 9 ----

#[test]
fn registering_a_producer_after_its_lane_exists_re_derives_at_once() {
    // No producer is registered, so p1..p3 share the untagged group: N = 1 and p1's Persistent
    // lane is the sensor's health.
    let mut kit = Kit::new(&["s"], &[]);
    for p in ["p2", "p3"] {
        kit.ingest(&vote("s", p, 0, false, &AB));
    }
    kit.persist("s", "p1", 1_000);
    assert_eq!(kit.health("s"), H::Persistent);
    let first = kit
        .tracker
        .register_producer(tagged("p1", "common-cause:host:h1"))
        .expect("register");
    assert!(
        first.transitions.is_empty(),
        "N = 2, M = 1: still Persistent"
    );
    // p2 gets its own group: N = 3, M = 2, and one Persistent lane is no longer enough.
    let update = kit
        .tracker
        .register_producer(tagged("p2", "common-cause:host:h2"))
        .expect("register");
    let sensor_tr: Vec<_> = update
        .transitions
        .iter()
        .filter(|t| t.level == TransitionLevel::Sensor)
        .collect();
    assert_eq!(sensor_tr.len(), 1, "{update:?}");
    assert_eq!(
        (sensor_tr[0].from, sensor_tr[0].to),
        (H::Persistent, H::Clear)
    );
    assert_eq!(sensor_tr[0].why, TransitionWhy::GroupsChanged);
    assert_eq!(kit.health("s"), H::Clear, "health is not left stale");
    assert!(kit.tracker.warning(&sid("s")).is_some());
}

#[test]
fn registering_a_sensor_after_its_first_vote_applies_the_native_period() {
    let mut kit = Kit::new(&[], &THREE);
    kit.ingest(&vote("slow", "p1", 0, false, &AB));
    let spec = SensorSpec::new(sid("slow"), SensorClass::new("co2").expect("class"))
        .with_native_period(Duration::from_secs(30));
    let _ = kit.tracker.register_sensor(spec).expect("register");
    // 31 s apart: distinct 30 s slots, 20 ticks over 589 s. With the default 300 s window the
    // lane could never enter Persistent; with the registered 600 s window it does.
    kit.drive("slow", "p1", (31_000, 31_000), 20, true, &AB);
    assert_eq!(kit.health("slow"), H::Persistent);
    let ev = kit.tracker.record(&sid("slow")).evidence.expect("evidence");
    assert_eq!(ev.thresholds.enter_window_ms, 600_000);
}

// ---- Should 10 ----

#[test]
fn a_lane_that_never_counted_a_tick_does_not_raise_n() {
    let mut kit = Kit::new(&["s"], &THREE);
    kit.ingest(&vote("s", "p2", 0, false, &AB));
    // p3 only ever sends votes that cannot count (one rig is not corroboration).
    let out = kit.ingest(&vote("s", "p3", 0, false, &["rig-a"]));
    assert!(matches!(out.status, VoteStatus::Downgraded(_)));
    kit.persist("s", "p1", 1_000);
    assert_eq!(kit.tracker.lanes(&sid("s")).len(), 3, "the lane exists");
    // N counts p1 and p2 only: 1-of-2, so p1's Persistent lane decides.
    assert_eq!(kit.health("s"), H::Persistent);
}

// ---- Should 6 ----

fn id(s: &str) -> SensorId {
    SensorId::new(s).expect("id")
}

fn t(secs: i64) -> UnixMillis {
    UnixMillis::new(secs * 1_000)
}

#[test]
fn fanout_entries_live_for_their_own_sensors_window_in_any_order() {
    let co2 = Duration::from_secs(1_200);
    let radar = Duration::from_secs(300);
    let events = [("co2", 0, co2), ("radar", 400, radar), ("x", 410, radar)];
    let orders: [[usize; 3]; 6] = [
        [0, 1, 2],
        [0, 2, 1],
        [1, 0, 2],
        [1, 2, 0],
        [2, 0, 1],
        [2, 1, 0],
    ];
    for order in orders {
        let mut m = FanoutMonitor::new(2);
        let rig = id("rig");
        let mut suspended = false;
        for i in order {
            let (sensor, at, window) = events[i];
            suspended |= m
                .record_contradiction(&rig, &id(sensor), g(sensor), t(at), window)
                .is_some();
        }
        assert!(
            suspended,
            "co2 at 0 is still live at 410 under 1200 s: {order:?}"
        );
    }
}

// ---- Should 7 ----

fn rig_record(name: &str) -> SensorHealthRecord {
    let v: Value = json!({
        "seq": 1, "at_ms": 0, "sensor": name, "state": "degraded",
        "cause": "persistent_contradiction", "health": "persistent",
        "flags": {"rig_suspended": true}
    });
    serde_json::from_value(v).expect("record")
}

#[test]
fn evidence_lists_are_capped_and_the_line_stays_under_16_kib() {
    let mut kit = Kit::new(&["s"], &THREE);
    kit.persist("s", "p1", 0);
    let mut records: Vec<RestoreRecord> = vec![kit.tracker.record(&sid("s")).into()];
    // 100 suspended rigs with ~40 byte ids, far over the cap.
    for i in 0..100 {
        let name = format!("suspended-rig-with-a-long-ish-id-{i:03}");
        records.push(rig_record(&name).into());
    }
    let (tracker, _) = restore(
        TrackerConfig::default(),
        registry(&["s"], &THREE),
        records,
        UnixMillis::new(1_000_000),
    );
    let evidence = tracker.record(&sid("s")).evidence.expect("evidence");
    assert_eq!(evidence.suspended_rigs.len(), MAX_EVIDENCE_RIGS);
    assert_eq!(evidence.suspended_rigs_truncated, 36);
    let line = serde_json::to_string(&evidence).expect("serialise");
    assert!(line.len() < 16 * 1024, "{} bytes", line.len());
}
