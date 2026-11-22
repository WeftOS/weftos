//! S11: a rig suspended for fan-out is itself held at Persistent by a tracker-level latch, and
//! Q5 rescore-incomplete is surfaced as an effect and a record flag.

mod common;

use common::kit::{Kit, THREE, registry, sid, vote};
use weftos_sensor_health::{
    ContradictionHealth as H, ContradictionTracker, Disposition, Effect, TrackerConfig,
    TransitionLevel, TransitionWhy, Trigger, UnixMillis,
};

/// Three targets contradicted through `rig-a` makes it a fan-out rig (limit 2).
fn fanout(kit: &mut Kit, from_ms: i64) -> i64 {
    let last = from_ms + 140_000;
    kit.ingest(&vote("s1", "p1", last, true, &["rig-a", "rig-b"]));
    kit.ingest(&vote("s2", "p1", last + 1_000, true, &["rig-a", "rig-c"]));
    kit.ingest(&vote("s3", "p1", last + 2_000, true, &["rig-a", "rig-d"]));
    last + 2_000
}

fn is_recal(e: &Effect, who: &str) -> bool {
    matches!(e, Effect::RecalibrationRequested { sensor, .. } if sensor.as_str() == who)
}

#[test]
fn suspension_latches_the_rig_persistent_with_fanout_evidence_and_abstains() {
    let mut kit = Kit::new(&["s1", "s2", "s3"], &THREE);
    assert_eq!(kit.health("rig-a"), H::Clear);
    fanout(&mut kit, 0);
    assert!(kit.tracker.is_rig_suspended(&sid("rig-a")));
    assert_eq!(kit.health("rig-a"), H::Persistent);
    assert_eq!(
        kit.tracker.disposition(&sid("rig-a")),
        Disposition::Abstains
    );
    assert_eq!(
        kit.count_effects(|e| is_recal(e, "rig-a")),
        1,
        "one recalibration request for the rig"
    );
    let tr = kit.sensor_transitions("rig-a");
    assert_eq!(tr.len(), 1);
    assert_eq!((tr[0].from, tr[0].to), (H::Clear, H::Persistent));
    assert_eq!(tr[0].why, TransitionWhy::FanOutSuspended);
    let ev = tr[0].evidence.as_ref().expect("fan-out evidence");
    assert_eq!(ev.trigger, Trigger::FanOut);
    assert_eq!(ev.suspended_rigs, [sid("rig-a")]);
    let rec = kit.tracker.record(&sid("rig-a"));
    assert_eq!(rec.health, H::Persistent);
    assert_eq!(rec.state.as_str(), "degraded");
    assert!(rec.flags.rig_suspended);
    assert_eq!(
        rec.evidence.as_ref().map(|e| e.trigger),
        Some(Trigger::FanOut)
    );
    assert_eq!(kit.health("rig-b"), H::Clear, "other rigs are untouched");
}

#[test]
fn recalibration_does_not_lift_the_latch() {
    let mut kit = Kit::new(&["s1", "s2", "s3"], &THREE);
    let last = fanout(&mut kit, 0);
    let up = kit
        .tracker
        .recalibration_completed(&sid("rig-a"), UnixMillis::new(last + 1_000));
    assert!(up.transitions.is_empty(), "latch holds: {up:?}");
    assert_eq!(kit.health("rig-a"), H::Persistent);
}

#[test]
fn latch_is_outside_the_vote_and_release_falls_back_to_the_lane_vote() {
    let mut kit = Kit::new(&["s1", "s2", "s3"], &THREE);
    // rig-a as a target has three independent producers, all Clear (Supported ticks).
    for p in ["p1", "p2", "p3"] {
        kit.ingest(&vote("rig-a", p, 1_000, false, &["rig-b", "rig-c"]));
    }
    assert_eq!(kit.health("rig-a"), H::Clear);
    let last = fanout(&mut kit, 1_000);
    assert_eq!(
        kit.health("rig-a"),
        H::Persistent,
        "2-of-3 votes are Clear, the latch still holds Persistent"
    );
    assert!(
        kit.tracker.warning(&sid("rig-a")).is_none(),
        "no lane is above"
    );
    let early = kit.tracker.advance(UnixMillis::new(last + 100_000));
    assert!(early.transitions.is_empty());
    let late = kit.tracker.advance(UnixMillis::new(last + 700_000));
    assert!(
        late.effects
            .iter()
            .any(|e| matches!(e, Effect::RigReleased { rig } if rig.as_str() == "rig-a"))
    );
    let tr = late
        .transitions
        .iter()
        .find(|t| t.sensor == sid("rig-a") && t.level == TransitionLevel::Sensor)
        .expect("sensor-level release transition");
    assert_eq!((tr.from, tr.to), (H::Persistent, H::Clear));
    assert_eq!(tr.why, TransitionWhy::FanOutReleased);
    assert_eq!(kit.health("rig-a"), H::Clear);
    assert_eq!(
        kit.tracker.disposition(&sid("rig-a")),
        Disposition::Contributes
    );
    assert!(!kit.tracker.record(&sid("rig-a")).flags.rig_suspended);
}

#[test]
fn release_waits_for_the_rigs_own_lanes_to_recover() {
    let mut kit = Kit::new(&["s1", "s2", "s3"], &THREE);
    // rig-a itself is Persistent as a target through its own lane.
    let last = kit.drive("rig-a", "p1", (0, 7_000), 20, true, &["rig-b", "rig-c"]);
    assert_eq!(kit.health("rig-a"), H::Persistent);
    let last = fanout(&mut kit, last);
    assert!(kit.tracker.is_rig_suspended(&sid("rig-a")));
    let up = kit.tracker.advance(UnixMillis::new(last + 5_000_000));
    assert!(
        !up.effects
            .iter()
            .any(|e| matches!(e, Effect::RigReleased { .. })),
        "a Persistent lane blocks release, silence never recovers it"
    );
    assert!(kit.tracker.is_rig_suspended(&sid("rig-a")));
    assert_eq!(kit.health("rig-a"), H::Persistent);
}

#[test]
fn rescore_incomplete_is_an_effect_and_a_record_flag() {
    let cfg = TrackerConfig::builder()
        .per_tick_history_cap(10)
        .build()
        .expect("config");
    let tracker = ContradictionTracker::new(cfg, registry(&["s1", "s2", "s3"], &THREE));
    let mut kit = Kit::from_tracker(tracker);
    // 20 ticks into a cap of 10: the history cannot cover the entry window.
    let last = kit.persist("s1", "p1", 0);
    assert_eq!(kit.health("s1"), H::Persistent);
    assert!(!kit.tracker.record(&sid("s1")).flags.rescore_incomplete);
    kit.ingest(&vote("s2", "p1", last + 7_000, true, &["rig-a", "rig-c"]));
    kit.ingest(&vote("s3", "p1", last + 8_000, true, &["rig-a", "rig-d"]));
    let hits: Vec<&Effect> = kit
        .effects
        .iter()
        .filter(|e| matches!(e, Effect::RescoreIncomplete { .. }))
        .collect();
    assert!(
        hits.iter().any(|e| matches!(e,
            Effect::RescoreIncomplete { sensor, rig }
                if sensor.as_str() == "s1" && rig.as_str() == "rig-a")),
        "{hits:?}"
    );
    assert_eq!(kit.health("s1"), H::Persistent, "nothing was unwound");
    assert!(kit.tracker.record(&sid("s1")).flags.rescore_incomplete);
}

mod table {
    use core::time::Duration;
    use weftos_sensor_health::fanout::{HARD_CAP_RIGS, MAX_TRACKED_RIGS};
    use weftos_sensor_health::{
        FanoutEffect, FanoutMonitor, IndependenceMap, SensorId, TableFull, UnixMillis,
    };

    fn rig(i: usize) -> SensorId {
        SensorId::new(format!("rig-{i}")).expect("valid id")
    }

    #[test]
    fn suspend_on_a_full_table_evicts_an_unsuspended_rig_never_a_suspension() {
        let mut m = FanoutMonitor::new(2);
        let now = UnixMillis::new(1_000);
        let window = Duration::from_secs(300);
        let sensor = SensorId::new("s").expect("valid id");
        let group = IndependenceMap::default().group_of(&sensor);
        for i in 0..MAX_TRACKED_RIGS {
            m.record_contradiction(&rig(i), &sensor, group, now, window);
        }
        assert_eq!(m.suspend(&rig(MAX_TRACKED_RIGS), now), Ok(true));
        assert!(m.is_suspended(&rig(MAX_TRACKED_RIGS)));
    }

    #[test]
    fn suspend_grows_past_the_cap_when_all_are_suspended_then_fails_loudly() {
        let mut m = FanoutMonitor::new(2);
        let now = UnixMillis::new(1_000);
        for i in 0..HARD_CAP_RIGS {
            assert_eq!(m.suspend(&rig(i), now), Ok(true), "rig {i}");
        }
        assert_eq!(m.suspended_rigs().len(), HARD_CAP_RIGS);
        assert_eq!(m.suspend(&rig(HARD_CAP_RIGS), now), Err(TableFull));
        let sensor = SensorId::new("s").expect("valid id");
        let group = IndependenceMap::default().group_of(&sensor);
        let fx = m.record_contradiction(
            &rig(HARD_CAP_RIGS),
            &sensor,
            group,
            now,
            Duration::from_secs(300),
        );
        assert_eq!(
            fx,
            Some(FanoutEffect::TableFull {
                rig: rig(HARD_CAP_RIGS)
            })
        );
        assert!(m.is_suspended(&rig(0)), "no suspension was dropped");
    }
}
