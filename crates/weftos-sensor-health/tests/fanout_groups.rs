//! S11: fan-out counts distinct common-cause groups of contradicted targets, not sensors.

mod common;

use common::kit::{Kit, THREE, registry_tagged_targets, sid, vote};
use common::{fanout_map, g};
use core::time::Duration;
use weftos_sensor_health::fanout::MAX_SENSORS_PER_RIG;
use weftos_sensor_health::{
    ContradictionHealth, ContradictionTracker, Effect, FanoutEffect, FanoutMonitor,
    IndependenceMap, ItemTags, SensorClass, SensorId, SensorSpec, TagTrust, TrackerConfig,
    UnixMillis,
};

const ENTER: Duration = Duration::from_secs(300);

fn id(s: &str) -> SensorId {
    SensorId::new(s).expect("valid id")
}

fn t(secs: i64) -> UnixMillis {
    UnixMillis::new(secs * 1000)
}

fn map(items: &[(&str, &[&str])], links: &[(usize, usize)]) -> IndependenceMap<SensorId> {
    let v: Vec<(SensorId, ItemTags)> = items
        .iter()
        .map(|(n, tags)| {
            (
                id(n),
                ItemTags::parse(tags, TagTrust::Enrolled).expect("tags"),
            )
        })
        .collect();
    IndependenceMap::from_items_linked(&v, links)
}

/// Records the named targets against `rig` one second apart; true when any record suspended it.
fn record_all(m: &mut FanoutMonitor, map: &IndependenceMap<SensorId>, names: &[&str]) -> bool {
    let rig = id("rig");
    let mut suspended = false;
    for (i, name) in names.iter().enumerate() {
        let at = t(i64::try_from(i).expect("small"));
        let fx = m.record_contradiction(&rig, &id(name), map.group_of(&id(name)), at, ENTER);
        suspended |= matches!(fx, Some(FanoutEffect::RigSuspended { .. }));
    }
    suspended
}

// ---- unit: the monitor ----

#[test]
fn targets_sharing_a_tag_count_once() {
    let map = map(
        &[
            ("a", &["common-cause:power:x"]),
            ("b", &["common-cause:power:x"]),
            ("c", &["common-cause:power:x"]),
        ],
        &[],
    );
    let mut m = FanoutMonitor::new(1);
    assert!(!record_all(&mut m, &map, &["a", "b", "c"]));
    assert_eq!(m.fanout_count(&id("rig"), t(5), ENTER), 1);
}

#[test]
fn a_transitive_chain_of_shared_tags_is_one_group() {
    // a-b share power:x, b-c share clock:y: a, b and c are one group although a and c share no tag.
    let map = map(
        &[
            ("a", &["common-cause:power:x"]),
            ("b", &["common-cause:power:x", "common-cause:clock:y"]),
            ("c", &["common-cause:clock:y"]),
        ],
        &[],
    );
    let mut m = FanoutMonitor::new(1);
    assert!(!record_all(&mut m, &map, &["a", "b", "c"]));
    assert_eq!(m.fanout_count(&id("rig"), t(5), ENTER), 1);
}

#[test]
fn targets_on_one_host_are_one_group() {
    let map = map(
        &[
            ("a", &["common-cause:host:h1"]),
            ("b", &["common-cause:host:h1"]),
            ("c", &["common-cause:host:h2"]),
        ],
        &[],
    );
    let mut m = FanoutMonitor::new(1);
    assert!(
        record_all(&mut m, &map, &["a", "b", "c"]),
        "two hosts is two groups"
    );
    let mut n = FanoutMonitor::new(1);
    assert!(
        !record_all(&mut n, &map, &["a", "b"]),
        "one host is one group"
    );
}

#[test]
fn a_demoted_pair_counts_once() {
    let items: &[(&str, &[&str])] = &[
        ("a", &["common-cause:board:a"]),
        ("b", &["common-cause:board:b"]),
        ("c", &["common-cause:board:c"]),
    ];
    let mut plain = FanoutMonitor::new(2);
    assert!(record_all(&mut plain, &map(items, &[]), &["a", "b", "c"]));
    let mut linked = FanoutMonitor::new(2);
    assert!(
        !record_all(&mut linked, &map(items, &[(0, 1)]), &["a", "b", "c"]),
        "a and b are one group once their pair is demoted"
    );
    assert_eq!(linked.fanout_count(&id("rig"), t(5), ENTER), 2);
}

#[test]
fn untagged_and_unregistered_targets_count_once() {
    let map = map(&[("a", &[]), ("b", &[])], &[]);
    let mut m = FanoutMonitor::new(1);
    assert!(!record_all(
        &mut m,
        &map,
        &["a", "b", "unregistered-1", "unregistered-2"]
    ));
    assert_eq!(m.fanout_count(&id("rig"), t(5), ENTER), 1);
}

#[test]
fn independent_groups_past_the_limit_suspend() {
    let mut m = FanoutMonitor::new(2);
    assert!(record_all(&mut m, &fanout_map(), &["s1", "s2", "s3"]));
    assert!(m.is_suspended(&id("rig")));
}

#[test]
fn relabel_regroups_stored_entries_at_once() {
    let untagged = IndependenceMap::<SensorId>::default();
    let mut m = FanoutMonitor::new(2);
    assert!(!record_all(&mut m, &untagged, &["s1", "s2", "s3"]));
    assert_eq!(m.fanout_count(&id("rig"), t(5), ENTER), 1);
    // A split that raises the count over the limit suspends at once (fail closed), and the rig
    // is returned for the caller to report.
    assert_eq!(m.relabel(&fanout_map()), vec![id("rig")]);
    assert!(m.is_suspended(&id("rig")));
    assert_eq!(
        m.fanout_count(&id("rig"), t(5), ENTER),
        3,
        "now three groups"
    );
    // Already suspended: neither the next contradiction nor another relabel reports it again.
    let fx = m.record_contradiction(&id("rig"), &id("s1"), g("s1"), t(6), ENTER);
    assert_eq!(fx, None);
    assert!(m.relabel(&fanout_map()).is_empty());
    // And merging them back shrinks it (release is still decided only by try_release).
    let _ = m.relabel(&untagged);
    assert!(m.is_suspended(&id("rig")));
    assert_eq!(m.fanout_count(&id("rig"), t(7), ENTER), 1);
}

#[test]
fn release_counts_groups() {
    let mut m = FanoutMonitor::new(2);
    assert!(record_all(&mut m, &fanout_map(), &["s1", "s2", "s3"]));
    let wide = Duration::from_secs(10_000);
    // Three groups still live inside the wide floor: no release.
    assert!(
        m.try_release(&id("rig"), true, t(100), wide, Duration::ZERO)
            .is_none()
    );
    // The same entries, regrouped to one, are under the limit: release.
    let _ = m.relabel(&IndependenceMap::default());
    let fx = m.try_release(&id("rig"), true, t(100), wide, Duration::ZERO);
    assert_eq!(fx, Some(FanoutEffect::RigReleased { rig: id("rig") }));
}

#[test]
fn the_per_rig_cap_is_on_sensors_whatever_the_grouping() {
    let names: Vec<String> = (0..MAX_SENSORS_PER_RIG + 200)
        .map(|i| format!("n{i}"))
        .collect();
    let items: Vec<(SensorId, ItemTags)> = names
        .iter()
        .map(|n| {
            let tag = format!("common-cause:board:{n}");
            (
                id(n),
                ItemTags::parse(&[tag], TagTrust::Enrolled).expect("tag"),
            )
        })
        .collect();
    let map = IndependenceMap::from_items(&items);
    let mut m = FanoutMonitor::new(1_000_000);
    for n in &names {
        m.record_contradiction(&id("rig"), &id(n), map.group_of(&id(n)), t(0), ENTER);
    }
    assert!(m.fanout_count(&id("rig"), t(0), ENTER) <= MAX_SENSORS_PER_RIG);
}

// ---- integration: the tracker ----

fn kit_with(targets: &[(&str, &[&str])]) -> Kit {
    let owned: Vec<(String, Vec<String>)> = targets
        .iter()
        .map(|(n, tags)| {
            (
                (*n).to_owned(),
                tags.iter().map(|t| (*t).to_owned()).collect(),
            )
        })
        .collect();
    let reg = registry_tagged_targets(&owned, &THREE);
    Kit::from_tracker(ContradictionTracker::new(TrackerConfig::default(), reg))
}

/// One contradicted vote against `sensor`, voted by `rig-a` and a distinct partner rig.
fn contradict(kit: &mut Kit, sensor: &str, at_ms: i64, partner: &str) {
    kit.ingest(&vote(sensor, "p1", at_ms, true, &["rig-a", partner]));
}

fn rig_a_suspended(kit: &Kit) -> bool {
    kit.tracker.is_rig_suspended(&sid("rig-a"))
}

#[test]
fn tracker_shared_tag_targets_never_fan_out() {
    let x: &[&str] = &["common-cause:power:x"];
    let mut kit = kit_with(&[("s1", x), ("s2", x), ("s3", x), ("s4", x)]);
    for (i, (s, p)) in [
        ("s1", "rig-b"),
        ("s2", "rig-c"),
        ("s3", "rig-d"),
        ("s4", "rig-e"),
    ]
    .iter()
    .enumerate()
    {
        contradict(&mut kit, s, 1_000 * i64::try_from(i).expect("small"), p);
    }
    assert!(!rig_a_suspended(&kit), "four targets, one group");
}

#[test]
fn tracker_untagged_targets_never_fan_out() {
    let mut kit = kit_with(&[("s1", &[]), ("s2", &[]), ("s3", &[]), ("s4", &[])]);
    for (i, (s, p)) in [
        ("s1", "rig-b"),
        ("s2", "rig-c"),
        ("s3", "rig-d"),
        ("s4", "rig-e"),
    ]
    .iter()
    .enumerate()
    {
        contradict(&mut kit, s, 1_000 * i64::try_from(i).expect("small"), p);
    }
    assert!(
        !rig_a_suspended(&kit),
        "an untagged deployment never fans out"
    );
}

#[test]
fn tracker_two_groups_do_not_suspend_three_do() {
    let x: &[&str] = &["common-cause:power:x"];
    let y: &[&str] = &["common-cause:power:y"];
    let z: &[&str] = &["common-cause:power:z"];
    let mut kit = kit_with(&[("s1", x), ("s2", x), ("s3", y), ("s4", z)]);
    contradict(&mut kit, "s1", 0, "rig-b");
    contradict(&mut kit, "s2", 1_000, "rig-c");
    contradict(&mut kit, "s3", 2_000, "rig-d");
    assert!(
        !rig_a_suspended(&kit),
        "x and y: two groups, the limit is two"
    );
    contradict(&mut kit, "s4", 3_000, "rig-e");
    assert!(rig_a_suspended(&kit), "x, y and z: three groups");
}

#[test]
fn tracker_registering_targets_regroups_the_stored_entries() {
    // No targets are registered, so s1..s3 are unregistered: one untagged group.
    let mut kit = kit_with(&[]);
    contradict(&mut kit, "s1", 0, "rig-b");
    contradict(&mut kit, "s2", 1_000, "rig-c");
    contradict(&mut kit, "s3", 2_000, "rig-d");
    assert!(!rig_a_suspended(&kit));
    let mut suspended_by = None;
    for n in ["s1", "s2", "s3"] {
        let spec = SensorSpec::new(sid(n), SensorClass::new("co2").expect("class"))
            .with_tags(&[format!("common-cause:mount:{n}")], TagTrust::Enrolled)
            .expect("tag");
        let update = kit.tracker.register_sensor(spec).expect("register");
        let reported = update
            .effects
            .iter()
            .any(|e| matches!(e, Effect::RigSuspended { rig } if *rig == sid("rig-a")));
        if reported {
            suspended_by.get_or_insert(n);
        }
    }
    // s1 and s2 tagged leave {s1}, {s2}, {untagged s3}: three groups at the second registration,
    // so the split itself suspends rig-a (fail closed) and that registration reports it.
    assert_eq!(suspended_by, Some("s2"));
    assert!(rig_a_suspended(&kit));
    assert_eq!(
        kit.tracker.health(&sid("rig-a")),
        ContradictionHealth::Persistent,
        "latched like a vote-driven suspension"
    );
}
