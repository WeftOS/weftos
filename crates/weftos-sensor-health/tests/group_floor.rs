//! ADR-302 Am.1 section 6, owner call (2026-11-22): no mandatory per-class minimum of independent
//! groups. One group of one sensor type (a six-microphone array) is a valid class. A group floor
//! is data-configurable and defaults to none; below it is warning-grade.

mod common;

use core::num::NonZeroUsize;

use common::kit::{Kit, pid, registry, sid, vote};
use weftos_sensor_health::ContradictionHealth::{Clear, Persistent};
use weftos_sensor_health::{
    ContradictionTracker, Disposition, LaneHealth, ProducerSpec, ReadingTag, SensorClass,
    SensorRegistry, SensorSpec, TagTrust, TrackerConfig, VotingPolicy, derive_health,
};

const MIC_TAG: &[&str] = &["common-cause:mount:mic-array-1"];
const MICS: [&str; 6] = ["m1", "m2", "m3", "m4", "m5", "m6"];
const AB: [&str; 2] = ["rig-a", "rig-b"];

fn mic_producers() -> Vec<(&'static str, &'static [&'static str])> {
    MICS.iter().map(|m| (*m, MIC_TAG)).collect()
}

fn floor(n: usize) -> VotingPolicy {
    VotingPolicy::default().with_group_floor(NonZeroUsize::new(n).expect("nonzero"))
}

fn kit_with_policy(policy: VotingPolicy) -> Kit {
    let cfg = TrackerConfig::builder()
        .default_policy(policy)
        .build()
        .expect("config");
    Kit::with_config(cfg, &["s"], &mic_producers())
}

fn open_all(kit: &mut Kit, at_ms: i64) {
    for m in MICS {
        kit.ingest(&vote("s", m, at_ms, false, &AB));
    }
}

#[test]
fn the_default_policy_has_no_floor() {
    assert_eq!(VotingPolicy::default().group_floor(), None);
    assert_eq!(floor(2).group_floor(), NonZeroUsize::new(2));
    assert_eq!(floor(2).rules(), VotingPolicy::default().rules());
}

#[test]
fn six_producers_on_one_mount_are_one_valid_group() {
    let mut kit = Kit::new(&["s"], &mic_producers());
    open_all(&mut kit, 0);
    let lanes = kit.tracker.lanes(&sid("s"));
    assert_eq!(lanes.len(), 6);
    let groups: std::collections::BTreeSet<_> = lanes.iter().map(|l| l.group).collect();
    assert_eq!(groups.len(), 1, "one trusted tag is one group");
    let health: Vec<LaneHealth> = lanes
        .iter()
        .map(|l| LaneHealth::new(l.producer.clone(), l.group, l.health))
        .collect();
    let verdict = derive_health(&health, &VotingPolicy::default());
    assert_eq!((verdict.n_groups, verdict.required), (1, 1), "1oo1");
    assert!(!verdict.below_group_floor, "no floor, no flag");
    assert_eq!(kit.health("s"), Clear);
    assert_eq!(kit.tracker.disposition(&sid("s")), Disposition::Contributes);
    let record = kit.tracker.record(&sid("s"));
    assert!(!record.flags.below_group_floor);
    assert!(record.tags.is_empty());
    assert!(kit.tracker.reading_tags(&sid("s")).is_empty());
    assert_eq!(kit.count_effects(|_| true), 0, "no notice, no warning");
}

#[test]
fn the_one_group_going_persistent_makes_the_sensor_persistent() {
    let mut kit = Kit::new(&["s"], &mic_producers());
    open_all(&mut kit, 0);
    kit.persist("s", "m1", 1_000);
    assert_eq!(kit.health("s"), Persistent);
    assert_eq!(kit.tracker.disposition(&sid("s")), Disposition::Abstains);
}

#[test]
fn a_floor_of_two_flags_one_group_and_leaves_health_alone() {
    let mut kit = kit_with_policy(floor(2));
    open_all(&mut kit, 0);
    assert_eq!(kit.health("s"), Clear, "health is unchanged");
    assert_eq!(kit.tracker.disposition(&sid("s")), Disposition::Contributes);
    let record = kit.tracker.record(&sid("s"));
    assert!(record.flags.below_group_floor);
    assert_eq!(record.tags, ["sensor-health:below-group-floor"]);
    assert_eq!(
        kit.tracker.reading_tags(&sid("s")),
        [ReadingTag::BelowGroupFloor]
    );
    // Still a valid vote: the one group going Persistent still trips the sensor.
    kit.persist("s", "m1", 1_000);
    assert_eq!(kit.health("s"), Persistent);
    assert!(kit.tracker.record(&sid("s")).flags.below_group_floor);
}

#[test]
fn the_flag_clears_when_a_second_group_appears_and_bumps_the_seq_when_it_changes() {
    let mut reg: SensorRegistry = registry(&["s"], &mic_producers());
    reg.register_producer(
        ProducerSpec::new(pid("other"))
            .with_tags(&["common-cause:mount:mic-array-2"], TagTrust::Enrolled)
            .expect("tags"),
    )
    .expect("register");
    let cfg = TrackerConfig::builder()
        .default_policy(floor(2))
        .build()
        .expect("config");
    let mut kit = Kit::from_tracker(ContradictionTracker::new(cfg, reg));
    open_all(&mut kit, 0);
    let before = kit.tracker.record(&sid("s"));
    assert!(before.flags.below_group_floor, "seq {}", before.seq);
    assert!(before.seq > 0, "the flag appearing bumped the record seq");
    kit.ingest(&vote("s", "other", 7_000, false, &AB));
    let after = kit.tracker.record(&sid("s"));
    assert!(!after.flags.below_group_floor);
    assert!(after.tags.is_empty());
    assert!(after.seq > before.seq, "the flag clearing bumped the seq");
}

#[test]
fn no_lane_means_no_flag() {
    let kit = kit_with_policy(floor(3));
    let record = kit.tracker.record(&sid("s"));
    assert!(!record.flags.below_group_floor);
    let policy = floor(3);
    let verdict = derive_health(&[], &policy);
    assert_eq!(verdict.n_groups, 0);
    assert!(!verdict.below_group_floor);
}

#[test]
fn a_class_policy_floor_applies_to_its_class_only() {
    let class = SensorClass::new("mic").expect("class");
    let mut reg = registry(&[], &mic_producers());
    reg.register_sensor(SensorSpec::new(sid("mic-1"), class.clone()))
        .expect("sensor");
    reg.register_sensor(SensorSpec::new(
        sid("other-1"),
        SensorClass::new("co2").expect("class"),
    ))
    .expect("sensor");
    let cfg = TrackerConfig::builder()
        .class_policy(class, floor(2))
        .build()
        .expect("config");
    let mut kit = Kit::from_tracker(ContradictionTracker::new(cfg, reg));
    kit.ingest(&vote("mic-1", "m1", 0, false, &AB));
    kit.ingest(&vote("other-1", "m1", 0, false, &AB));
    assert!(kit.tracker.record(&sid("mic-1")).flags.below_group_floor);
    assert!(!kit.tracker.record(&sid("other-1")).flags.below_group_floor);
}
