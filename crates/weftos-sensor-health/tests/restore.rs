//! Restart: restore from the last stored record per sensor. Fail closed, never credit silence.

#![cfg(feature = "serde")]

mod common;

use common::kit::{Kit, THREE, registry, sid, vote};
use rand::rngs::StdRng;
use rand::{Rng, SeedableRng};
use serde_json::{Value, json};
use weftos_sensor_health::{
    ContradictionHealth as H, Disposition, RestoreKind, RestoreRecord, SensorHealthRecord,
    TrackerConfig, UnixMillis, VoteStatus, restore,
};

const AB: [&str; 2] = ["rig-a", "rig-b"];
const NOW: i64 = 10_000_000;

fn restore_into(
    sensors: &[&str],
    records: Vec<RestoreRecord>,
) -> (Kit, weftos_sensor_health::RestoreReport) {
    let (tracker, report) = restore(
        TrackerConfig::default(),
        registry(sensors, &THREE),
        records,
        UnixMillis::new(NOW),
    );
    (Kit::from_tracker(tracker), report)
}

/// Every report line for `sensor` is a plain restore (the registered rigs have no record).
fn plain_restore(report: &weftos_sensor_health::RestoreReport, sensor: &str) -> bool {
    report
        .for_sensor(&sid(sensor))
        .all(|e| matches!(e.kind, RestoreKind::Restored { .. }))
}

fn rec(r: SensorHealthRecord) -> RestoreRecord {
    r.into()
}

/// Edits a record through its JSON form (the record type is non_exhaustive).
fn edit(
    record: &SensorHealthRecord,
    change: impl FnOnce(&mut serde_json::Map<String, Value>),
) -> SensorHealthRecord {
    let mut value = serde_json::to_value(record).expect("serialise");
    change(value.as_object_mut().expect("object"));
    serde_json::from_value(value).expect("deserialise")
}

fn persistent_record() -> SensorHealthRecord {
    let mut kit = Kit::new(&["s"], &THREE);
    kit.persist("s", "p1", 0);
    kit.tracker.record(&sid("s"))
}

fn probation_record() -> SensorHealthRecord {
    let mut kit = Kit::new(&["s"], &THREE);
    let last = kit.persist("s", "p1", 0);
    let _ = kit
        .tracker
        .recalibration_completed(&sid("s"), UnixMillis::new(last + 1_000));
    kit.tracker.record(&sid("s"))
}

fn watching_record() -> SensorHealthRecord {
    let mut kit = Kit::new(&["s"], &THREE);
    kit.drive("s", "p1", (0, 7_000), 3, true, &AB);
    assert_eq!(kit.health("s"), H::Clear, "Watching is warning-grade (5.4)");
    assert_eq!(kit.tracker.lanes(&sid("s"))[0].health, H::Watching);
    kit.tracker.record(&sid("s"))
}

fn clear_record() -> SensorHealthRecord {
    let mut kit = Kit::new(&["s"], &THREE);
    kit.ingest(&vote("s", "p1", 0, true, &AB));
    assert_eq!(kit.tracker.lanes(&sid("s"))[0].health, H::Watching);
    kit.drive("s", "p1", (400_000, 7_000), 25, false, &AB);
    assert_eq!(kit.health("s"), H::Clear);
    kit.tracker.record(&sid("s"))
}

#[test]
fn round_trip_persistent() {
    let original = persistent_record();
    let (kit, report) = restore_into(&["s"], vec![rec(original.clone())]);
    assert_eq!(kit.health("s"), H::Persistent);
    assert_eq!(kit.tracker.disposition(&sid("s")), Disposition::Abstains);
    assert!(plain_restore(&report, "s"));
    let restored = kit.tracker.record(&sid("s"));
    assert!(restored.flags.restored);
    assert!(
        restored.seq > original.seq,
        "a restored record outranks the stored one"
    );
    assert_eq!(restored.cause, original.cause);
    assert_eq!(kit.tracker.lanes(&sid("s"))[0].producer.as_str(), "p1");
}

#[test]
fn round_trip_probation_restarts_the_recover_window() {
    let (mut kit, _) = restore_into(&["s"], vec![rec(probation_record())]);
    // The sensor is Clear (Probation is warning-grade); the lane is in Probation.
    assert_eq!(kit.health("s"), H::Clear);
    assert_eq!(kit.tracker.disposition(&sid("s")), Disposition::Contributes);
    assert_eq!(kit.tracker.lanes(&sid("s"))[0].health, H::Probation);
    assert_eq!(
        kit.tracker.warning(&sid("s")).expect("warning").worst,
        H::Probation
    );
    // The sensor-level flag is for a Probation sensor, which no longer exists (5.4); the lane's
    // own window restart is shown by the recover timing below.
    assert_eq!(kit.tracker.record(&sid("s")).flags.probation_started, None);
    // 24 clean ticks in 575 s: enough data, but the window since the restart has not elapsed.
    kit.drive("s", "p1", (NOW, 25_000), 24, false, &AB);
    assert_eq!(kit.tracker.lanes(&sid("s"))[0].health, H::Probation);
    // Past T + 600 s the recover rule can hold.
    kit.drive("s", "p1", (NOW + 600_000, 5_000), 20, false, &AB);
    assert_eq!(kit.tracker.lanes(&sid("s"))[0].health, H::Clear);
    assert!(kit.tracker.warning(&sid("s")).is_none());
}

#[test]
fn round_trip_watching() {
    let (kit, _) = restore_into(&["s"], vec![rec(watching_record())]);
    assert_eq!(kit.health("s"), H::Clear, "Watching is warning-grade (5.4)");
    assert_eq!(kit.tracker.disposition(&sid("s")), Disposition::Contributes);
    assert_eq!(kit.tracker.lanes(&sid("s"))[0].health, H::Watching);
    assert_eq!(
        kit.tracker.warning(&sid("s")).expect("warning").worst,
        H::Watching
    );
}

#[test]
fn round_trip_clear_stays_clear() {
    let (kit, report) = restore_into(&["s"], vec![rec(clear_record())]);
    assert_eq!(kit.health("s"), H::Clear);
    assert!(plain_restore(&report, "s"));
    assert_eq!(kit.tracker.record(&sid("s")).state.as_str(), "known");
}

#[test]
fn restored_persistent_never_becomes_clear_through_silence_or_uncorroborated_votes() {
    let (mut kit, _) = restore_into(&["s"], vec![rec(persistent_record())]);
    let _ = kit.tracker.advance(UnixMillis::new(NOW + 30 * 86_400_000));
    assert_eq!(kit.health("s"), H::Persistent);
    for i in 0..200 {
        let v = weftos_sensor_health::ContradictionVote::new(
            sid("s"),
            UnixMillis::new(NOW + i * 1_000),
            common::kit::pid("p1"),
            weftos_sensor_health::Verdict::Uncorroborated,
            weftos_sensor_health::EvidenceLevel::new(1).unwrap(),
        );
        kit.ingest(&v);
    }
    assert_eq!(kit.health("s"), H::Persistent);
    assert_eq!(kit.tracker.disposition(&sid("s")), Disposition::Abstains);
}

#[test]
fn restored_persistent_recovers_only_through_fresh_data() {
    let (mut kit, _) = restore_into(&["s"], vec![rec(persistent_record())]);
    // 30 clean ticks over about 10 minutes of fresh data.
    kit.drive("s", "p1", (NOW, 20_000), 31, false, &AB);
    assert_eq!(kit.health("s"), H::Clear);
}

#[test]
fn missing_record_restores_as_watching_and_says_so() {
    let (mut kit, report) = restore_into(&["s"], Vec::new());
    assert_eq!(kit.health("s"), H::Watching);
    let record = kit.tracker.record(&sid("s"));
    assert!(record.flags.no_persisted_state);
    assert_eq!(record.state.as_str(), "known");
    assert!(
        report
            .for_sensor(&sid("s"))
            .any(|e| e.kind == RestoreKind::NoPersistedState)
    );
    // It reaches Clear only through a clean window of eligible ticks.
    kit.drive("s", "p1", (NOW, 7_000), 25, false, &AB);
    assert_eq!(kit.health("s"), H::Clear);
}

#[test]
fn highest_seq_wins_under_duplicates_and_reordering() {
    let old = persistent_record();
    let newer_clear = edit(&old, |o| {
        o.insert("seq".into(), json!(old.seq + 2));
        o.insert("health".into(), json!("clear"));
        o.insert("state".into(), json!("known"));
        o.insert("cause".into(), Value::Null);
        o.insert("evidence".into(), Value::Null);
        o.remove("lanes");
    });
    let base = vec![
        old.clone(),
        newer_clear.clone(),
        old.clone(),
        newer_clear.clone(),
        old,
    ];
    for shift in 0..base.len() {
        let mut order = base.clone();
        order.rotate_left(shift);
        let records = order.into_iter().map(rec).collect();
        let (kit, _) = restore_into(&["s"], records);
        assert_eq!(kit.health("s"), H::Clear, "rotation {shift}");
    }
    let mut reversed: Vec<RestoreRecord> = base.into_iter().map(rec).collect();
    reversed.reverse();
    let (kit, _) = restore_into(&["s"], reversed);
    assert_eq!(kit.health("s"), H::Clear);
}

#[test]
fn unreadable_record_fails_closed() {
    let unreadable = |sensor: Option<&str>| RestoreRecord::Unreadable {
        sensor: sensor.map(sid),
        detail: "bad version".to_owned(),
    };
    // Nothing else readable: Watching with a report entry.
    let (kit, report) = restore_into(&["s"], vec![unreadable(Some("s"))]);
    assert_eq!(kit.health("s"), H::Watching);
    assert!(
        report
            .for_sensor(&sid("s"))
            .any(|e| matches!(e.kind, RestoreKind::Unreadable { .. }))
    );
    // An older Clear record cannot override the unreadable newer one: every lane is raised to the
    // Watching floor. The sensor derives Clear (Watching is warning-grade, 5.4) but carries a
    // Watching lane warning until the lanes earn Clear (the record state is not an unknown one, so
    // the warning is the only carrier of the floor).
    let (mut kit, report) = restore_into(&["s"], vec![rec(clear_record()), unreadable(Some("s"))]);
    assert_eq!(kit.health("s"), H::Clear);
    assert_eq!(kit.tracker.lanes(&sid("s"))[0].health, H::Watching);
    assert_eq!(
        kit.tracker.warning(&sid("s")).expect("floor warning").worst,
        H::Watching
    );
    assert!(
        report
            .for_sensor(&sid("s"))
            .any(|e| matches!(e.kind, RestoreKind::Unreadable { .. }))
    );
    // One clean vote is not a clean window: the floor stays.
    kit.ingest(&vote("s", "p1", NOW + 1_000, false, &AB));
    assert!(kit.tracker.warning(&sid("s")).is_some());
    // The warning clears only after a clean window.
    kit.drive("s", "p1", (NOW + 400_000, 7_000), 25, false, &AB);
    assert_eq!(kit.tracker.lanes(&sid("s"))[0].health, H::Clear);
    assert!(kit.tracker.warning(&sid("s")).is_none());
    // An older Persistent record still holds.
    let (kit, _) = restore_into(
        &["s"],
        vec![rec(persistent_record()), unreadable(Some("s"))],
    );
    assert_eq!(kit.health("s"), H::Persistent);
    // Unreadable with no sensor: reported, and the registered sensor has no record.
    let (kit, report) = restore_into(&["s"], vec![unreadable(None)]);
    assert_eq!(kit.health("s"), H::Watching);
    assert!(!report.is_clean());
}

#[test]
fn unknown_cause_is_kept_raw_and_unknown_state_is_never_known() {
    let odd_cause = edit(&persistent_record(), |o| {
        o.insert("cause".into(), json!("future_cause"));
    });
    let (kit, report) = restore_into(&["s"], vec![rec(odd_cause)]);
    assert_eq!(kit.health("s"), H::Persistent);
    assert_eq!(
        kit.tracker
            .record(&sid("s"))
            .cause
            .as_ref()
            .map(|c| c.as_str().to_owned()),
        Some("future_cause".to_owned())
    );
    assert!(report.for_sensor(&sid("s")).any(
        |e| matches!(&e.kind, RestoreKind::UnrecognisedCause { raw } if raw == "future_cause")
    ));
    let odd_state = edit(&clear_record(), |o| {
        o.insert("state".into(), json!("quarantined"));
    });
    let (kit, report) = restore_into(&["s"], vec![rec(odd_state)]);
    // Fail closed: every lane is raised to the Watching floor. The sensor derives Clear
    // (warning-grade, 5.4), the lane warns, and the raw cause and the not-"known" state stay
    // until the lanes are clean.
    assert_eq!(kit.health("s"), H::Clear);
    assert_eq!(kit.tracker.lanes(&sid("s"))[0].health, H::Watching);
    assert!(kit.tracker.warning(&sid("s")).is_some());
    assert_eq!(kit.tracker.record(&sid("s")).state.as_str(), "degraded");
    assert!(
        report
            .for_sensor(&sid("s"))
            .any(|e| e.kind == RestoreKind::FlooredToWatching)
    );
}

#[test]
fn two_of_three_persistent_restores_all_named_lanes_persistent() {
    let mut kit = Kit::new(&["s"], &THREE);
    for p in ["p1", "p2", "p3"] {
        kit.ingest(&vote("s", p, 0, false, &AB));
    }
    kit.persist("s", "p1", 1_000);
    kit.persist("s", "p2", 150_000);
    assert_eq!(kit.health("s"), H::Persistent);
    let (restored, _) = restore_into(&["s"], vec![rec(kit.tracker.record(&sid("s")))]);
    assert_eq!(restored.health("s"), H::Persistent);
    let lanes = restored.tracker.lanes(&sid("s"));
    assert_eq!(lanes.len(), 3);
    let states: Vec<H> = lanes.iter().map(|l| l.health).collect();
    assert_eq!(
        states,
        vec![H::Persistent, H::Persistent, H::Clear],
        "a trusted degraded record keeps its Clear lane Clear"
    );
}

#[test]
fn a_record_naming_no_producer_hands_its_health_to_new_lanes() {
    let bare = edit(&persistent_record(), |o| {
        o.insert("evidence".into(), Value::Null);
        o.remove("lanes");
    });
    let (mut kit, _) = restore_into(&["s"], vec![rec(bare)]);
    assert_eq!(kit.health("s"), H::Persistent, "held with no lane yet");
    assert!(kit.tracker.lanes(&sid("s")).is_empty());
    let out = kit.ingest(&vote("s", "p2", NOW, false, &AB));
    assert_eq!(out.status, VoteStatus::Accepted);
    assert_eq!(
        kit.health("s"),
        H::Persistent,
        "the new lane starts Persistent"
    );
    assert_eq!(kit.tracker.lanes(&sid("s"))[0].health, H::Persistent);
    let update = kit
        .tracker
        .recalibration_completed(&sid("s"), UnixMillis::new(NOW + 1));
    assert!(!update.transitions.is_empty());
    assert_eq!(kit.tracker.lanes(&sid("s"))[0].health, H::Probation);
    assert_eq!(
        kit.health("s"),
        H::Clear,
        "Probation is warning-grade (5.4)"
    );
}

#[test]
fn a_rig_recorded_as_suspended_stays_suspended_after_restart() {
    let mut kit = Kit::new(&["s1", "s2", "s3"], &THREE);
    let last = kit.persist("s1", "p1", 0);
    kit.ingest(&vote("s2", "p1", last + 7_000, true, &["rig-a", "rig-c"]));
    kit.ingest(&vote("s3", "p1", last + 8_000, true, &["rig-a", "rig-d"]));
    let rig_record = kit.tracker.record(&sid("rig-a"));
    assert!(rig_record.flags.rig_suspended);
    let (restored, report) = restore_into(&["s1", "s2", "s3"], vec![rec(rig_record)]);
    assert!(restored.tracker.is_rig_suspended(&sid("rig-a")));
    assert!(
        report
            .for_sensor(&sid("rig-a"))
            .any(|e| e.kind == RestoreKind::RigSuspensionRestored)
    );
}

fn random_history(seed: u64) -> Kit {
    let mut rng = StdRng::seed_from_u64(seed);
    let mut kit = Kit::new(&["s1", "s2"], &THREE);
    let p_contradict = rng.gen_range(0.3..0.95);
    let mut at = 0i64;
    for step in 0..1500 {
        at += rng.gen_range(500..3_000);
        let sensor = if rng.gen_bool(0.5) { "s1" } else { "s2" };
        let producer = ["p1", "p2", "p3"][rng.gen_range(0..3)];
        let rigs: &[&str] = if rng.gen_bool(0.8) {
            &AB
        } else {
            &["rig-a", "rig-c"]
        };
        kit.ingest(&vote(
            sensor,
            producer,
            at,
            rng.gen_bool(p_contradict),
            rigs,
        ));
        if step % 15 == 14 {
            assert_restore_not_weaker(&kit, at, seed);
        }
        if step == 900 {
            let _ = kit
                .tracker
                .recalibration_completed(&sid("s1"), UnixMillis::new(at));
        }
    }
    kit
}

fn assert_restore_not_weaker(kit: &Kit, at: i64, seed: u64) {
    let records: Vec<RestoreRecord> = kit.tracker.records().into_iter().map(rec).collect();
    let (tracker, _) = restore(
        TrackerConfig::default(),
        registry(&["s1", "s2"], &THREE),
        records,
        UnixMillis::new(at + 1),
    );
    for sensor in ["s1", "s2"] {
        let (before, after) = (kit.health(sensor), tracker.health(&sid(sensor)));
        assert!(
            after >= before,
            "seed {seed} {sensor}: {before:?} restored as {after:?}"
        );
        if kit.tracker.disposition(&sid(sensor)) == Disposition::Abstains {
            assert_eq!(
                tracker.disposition(&sid(sensor)),
                Disposition::Abstains,
                "seed {seed}"
            );
        }
    }
}

#[test]
fn restored_severity_is_never_below_the_original() {
    let mut saw_degraded = false;
    for seed in 0..40 {
        let kit = random_history(seed);
        saw_degraded |= kit
            .tracker
            .records()
            .iter()
            .any(|r| r.health >= H::Probation);
    }
    assert!(
        saw_degraded,
        "the seeds must reach Persistent or Probation at least once"
    );
}
