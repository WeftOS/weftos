//! Owner call 1 (2026-11-22): a restored lane that stays silent expires, and its producer can
//! always come back through the normal path.

mod common;

use common::kit::{Kit, THREE, pid, registry, sid, vote};
use std::time::Duration;
use weftos_sensor_health::{
    ConfigError, ContradictionHealth as H, Effect, RestoreRecord, SensorHealthRecord,
    TrackerConfig, UnixMillis, restore,
};

const AB: [&str; 2] = ["rig-a", "rig-b"];
const NOW: i64 = 10_000_000;
const EXPIRY_MS: i64 = 3_600_000;

fn expired(kit: &Kit) -> usize {
    kit.count_effects(|e| matches!(e, Effect::RestoredLaneExpired { .. }))
}

/// p1 saw a contradiction (Watching), p2 and p3 supported: a lone-dissent record.
fn watching_record() -> SensorHealthRecord {
    let mut kit = Kit::new(&["s"], &THREE);
    kit.ingest(&vote("s", "p1", 0, true, &AB));
    for p in ["p2", "p3"] {
        kit.ingest(&vote("s", p, 0, false, &AB));
    }
    assert_eq!(kit.tracker.lanes(&sid("s"))[0].health, H::Watching);
    kit.tracker.record(&sid("s"))
}

/// Restores records at `now`; a newer unreadable record floors every lane to Watching.
fn restore_floored(records: Vec<SensorHealthRecord>, now: i64) -> Kit {
    let mut items: Vec<RestoreRecord> = records.into_iter().map(Into::into).collect();
    items.push(RestoreRecord::Unreadable {
        sensor: Some(sid("s")),
        detail: "torn write".into(),
    });
    let (tracker, _) = restore(
        TrackerConfig::default(),
        registry(&["s"], &THREE),
        items,
        UnixMillis::new(now),
    );
    Kit::from_tracker(tracker)
}

fn lane_health(kit: &Kit, producer: &str) -> Option<H> {
    kit.tracker
        .lanes(&sid("s"))
        .iter()
        .find(|l| l.producer == pid(producer))
        .map(|l| l.health)
}

#[test]
fn all_lanes_expire_and_the_sensor_falls_back_to_the_inherited_floor() {
    let mut kit = restore_floored(vec![watching_record()], NOW);
    assert_eq!(kit.tracker.lanes(&sid("s")).len(), 3);
    assert!(kit.tracker.warning(&sid("s")).is_some());
    let seq = kit.tracker.record(&sid("s")).seq;

    let _ = kit.advance(UnixMillis::new(NOW + EXPIRY_MS - 1));
    assert_eq!(expired(&kit), 0, "not yet");

    let _ = kit.advance(UnixMillis::new(NOW + EXPIRY_MS));
    assert_eq!(expired(&kit), 3);
    assert!(kit.tracker.lanes(&sid("s")).is_empty());
    assert!(kit.tracker.warning(&sid("s")).is_none(), "warning clears");
    // With no lane left the sensor holds what restore inherited: Watching.
    assert_eq!(kit.health("s"), H::Watching);
    assert!(kit.tracker.record(&sid("s")).seq > seq, "seq bumped");
}

#[test]
fn a_lane_that_gets_one_vote_before_expiry_never_expires() {
    let mut kit = restore_floored(vec![watching_record()], NOW);
    kit.ingest(&vote("s", "p1", NOW + 1_000, false, &AB));
    let _ = kit.advance(UnixMillis::new(NOW + 10 * EXPIRY_MS));
    assert_eq!(expired(&kit), 2);
    assert!(lane_health(&kit, "p1").is_some());
    assert!(lane_health(&kit, "p2").is_none());
    assert!(lane_health(&kit, "p3").is_none());
}

#[test]
fn a_restored_persistent_lane_never_expires() {
    let mut src = Kit::new(&["s"], &THREE);
    for p in ["p2", "p3"] {
        src.ingest(&vote("s", p, 0, false, &AB));
    }
    src.persist("s", "p1", 1_000);
    let mut kit = restore_floored(vec![src.tracker.record(&sid("s"))], NOW);
    let _ = kit.advance(UnixMillis::new(NOW + 10 * EXPIRY_MS));
    assert_eq!(lane_health(&kit, "p1"), Some(H::Persistent));
    assert!(lane_health(&kit, "p2").is_none(), "floored lanes expire");
    assert_eq!(expired(&kit), 2);
    assert_eq!(kit.health("s"), H::Persistent, "fail closed");
}

#[test]
fn restart_before_expiry_restarts_the_clock() {
    let first = restore_floored(vec![watching_record()], NOW);
    let records = first.tracker.records();
    let later = NOW + EXPIRY_MS - 1_000;
    let mut kit = restore_floored(records, later);
    let _ = kit.advance(UnixMillis::new(NOW + EXPIRY_MS));
    assert_eq!(
        expired(&kit),
        0,
        "the clock restarted at the second restore"
    );
    let _ = kit.advance(UnixMillis::new(later + EXPIRY_MS));
    assert_eq!(expired(&kit), 3);
}

#[test]
fn a_producer_comes_back_after_expiry_before_the_sensor_settled() {
    let mut kit = restore_floored(vec![watching_record()], NOW);
    let t = NOW + EXPIRY_MS;
    let _ = kit.advance(UnixMillis::new(t));
    assert!(kit.tracker.lanes(&sid("s")).is_empty());
    kit.ingest(&vote("s", "p2", t + 1_000, false, &AB));
    // The existing inherit rule: the new lane starts from the inherited Watching floor, and the
    // producer keeps its registered group (no re-registration).
    let lanes = kit.tracker.lanes(&sid("s"));
    assert_eq!(lanes.len(), 1);
    assert_eq!(lanes[0].health, H::Watching);
    assert_eq!(lanes[0].group_label.as_str(), "host:h2");
}

#[test]
fn a_producer_comes_back_after_expiry_once_the_sensor_settled() {
    let mut kit = restore_floored(vec![watching_record()], NOW);
    // p1 reports 20 clean ticks: it clears; p2 and p3 stay silent Watching lanes.
    let last = kit.drive("s", "p1", (NOW + 1_000, 7_000), 20, false, &AB);
    assert_eq!(lane_health(&kit, "p1"), Some(H::Clear));
    let t = NOW + EXPIRY_MS;
    assert!(last < t);
    let _ = kit.advance(UnixMillis::new(t));
    assert_eq!(expired(&kit), 2);
    assert!(kit.tracker.warning(&sid("s")).is_none());
    assert_eq!(kit.health("s"), H::Clear);
    // Settled: the inherited floor is gone, so the returning producer starts Clear.
    kit.ingest(&vote("s", "p2", t + 1_000, false, &AB));
    assert_eq!(lane_health(&kit, "p2"), Some(H::Clear));
    assert_eq!(kit.health("s"), H::Clear);
}

#[test]
fn config_defaults_and_validation() {
    let c = TrackerConfig::default();
    assert_eq!(c.restored_lane_expiry(), Duration::from_secs(3600));
    let build = |d| TrackerConfig::builder().restored_lane_expiry(d).build();
    assert_eq!(
        build(Duration::ZERO),
        Err(ConfigError::Zero {
            field: "restored_lane_expiry"
        })
    );
    assert_eq!(
        build(c.recover_window() - Duration::from_millis(1)),
        Err(ConfigError::RestoredExpiryBeforeRecoverWindow)
    );
    assert!(build(c.recover_window()).is_ok(), "equal is allowed");
}

/// Review fix: expiry never beats the sensor's own recover window, which a long native period
/// stretches past `restored_lane_expiry`.
#[test]
fn expiry_waits_for_a_long_native_period_recover_window() {
    use weftos_sensor_health::{LaneParams, SensorClass, SensorSpec};
    let cfg = TrackerConfig::default();
    let period = Duration::from_secs(600);
    let recover_ms = LaneParams::from_config(&cfg, Some(period)).recover_window_ms();
    assert!(
        recover_ms > EXPIRY_MS,
        "the period must stretch the window past the expiry"
    );

    let mut items: Vec<RestoreRecord> = vec![watching_record().into()];
    items.push(RestoreRecord::Unreadable {
        sensor: Some(sid("s")),
        detail: "torn write".into(),
    });
    let mut reg = registry(&[], &THREE);
    let spec = SensorSpec::new(sid("s"), SensorClass::new("co2").expect("class"))
        .with_native_period(period);
    reg.register_sensor(spec).expect("register sensor");
    let (tracker, _) = restore(cfg, reg, items, UnixMillis::new(NOW));
    let mut kit = Kit::from_tracker(tracker);
    assert_eq!(kit.tracker.lanes(&sid("s")).len(), 3);

    let _ = kit.advance(UnixMillis::new(NOW + EXPIRY_MS));
    assert_eq!(expired(&kit), 0, "the global expiry alone is too soon");
    let _ = kit.advance(UnixMillis::new(NOW + recover_ms));
    assert_eq!(expired(&kit), 3);
}
