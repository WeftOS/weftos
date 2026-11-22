//! Independence grouping for rigs and producers.

use rand::SeedableRng;
use rand::rngs::StdRng;
use rand::seq::SliceRandom;
use weftos_sensor_health::{
    GroupId, IndependenceGroups, ItemTags, ProducerSpec, SensorRegistry, SensorSpec, TagTrust,
};
use weftos_sensor_health::{ProducerId, SensorClass, SensorId};

fn enrolled(tags: &[&str]) -> ItemTags {
    ItemTags::parse(tags, TagTrust::Enrolled).unwrap()
}

#[test]
fn shared_pair_means_same_group() {
    let g = IndependenceGroups::from_tags(&[
        enrolled(&["common-cause:power:a"]),
        enrolled(&["common-cause:power:a"]),
        enrolled(&["common-cause:power:b"]),
    ]);
    assert_eq!(g.group_of(0), g.group_of(1));
    assert_ne!(g.group_of(0), g.group_of(2));
    assert_eq!(g.distinct_groups(), 2);
}

#[test]
fn different_kinds_with_the_same_group_name_are_independent() {
    let g = IndependenceGroups::from_tags(&[
        enrolled(&["common-cause:power:x"]),
        enrolled(&["common-cause:clock:x"]),
    ]);
    assert_eq!(g.distinct_groups(), 2);
}

#[test]
fn merge_is_transitive() {
    // 0 and 1 share power:a, 1 and 2 share clock:c, so 0, 1, 2 are one group; 3 stands alone.
    let g = IndependenceGroups::from_tags(&[
        enrolled(&["common-cause:power:a"]),
        enrolled(&["common-cause:power:a", "common-cause:clock:c"]),
        enrolled(&["common-cause:clock:c"]),
        enrolled(&["common-cause:board:z"]),
    ]);
    assert_eq!(g.distinct_groups(), 2);
    assert_eq!(g.group_of(0), g.group_of(2));
    assert_eq!(g.distinct_groups_among(&[0, 1, 2]), 1);
    assert_eq!(g.distinct_groups_among(&[0, 3]), 2);
}

#[test]
fn untagged_items_share_one_group() {
    let g = IndependenceGroups::from_tags(&[
        ItemTags::untagged(),
        enrolled(&[]),
        enrolled(&["temperature"]),
        enrolled(&["common-cause:power:a"]),
    ]);
    assert_eq!(g.group_of(0), Some(GroupId::UNTAGGED));
    assert_eq!(g.group_of(1), Some(GroupId::UNTAGGED));
    assert_eq!(g.group_of(2), Some(GroupId::UNTAGGED));
    assert_ne!(g.group_of(3), Some(GroupId::UNTAGGED));
    assert_eq!(g.distinct_groups(), 2);
}

#[test]
fn self_advertised_tags_are_not_counted() {
    let claimed = |t: &str| ItemTags::parse(&[t], TagTrust::SelfAdvertised).unwrap();
    let g = IndependenceGroups::from_tags(&[
        claimed("common-cause:power:a"),
        claimed("common-cause:power:b"),
    ]);
    assert_eq!(g.distinct_groups(), 1);
    assert_eq!(g.group_of(0), Some(GroupId::UNTAGGED));
}

#[test]
fn operator_configured_tags_count() {
    let op = |t: &str| ItemTags::parse(&[t], TagTrust::OperatorConfigured).unwrap();
    let g =
        IndependenceGroups::from_tags(&[op("common-cause:power:a"), op("common-cause:power:b")]);
    assert_eq!(g.distinct_groups(), 2);
}

#[test]
fn explicit_links_merge_groups() {
    let items = [
        enrolled(&["common-cause:power:a"]),
        enrolled(&["common-cause:power:b"]),
    ];
    assert_eq!(
        IndependenceGroups::from_tags_linked(&items, &[]).distinct_groups(),
        2
    );
    assert_eq!(
        IndependenceGroups::from_tags_linked(&items, &[(0, 1)]).distinct_groups(),
        1
    );
    assert_eq!(
        IndependenceGroups::from_tags_linked(&items, &[(0, 9)]).distinct_groups(),
        2
    );
}

#[test]
fn empty_input_has_no_groups() {
    assert_eq!(IndependenceGroups::from_tags(&[]).distinct_groups(), 0);
}

#[test]
fn partition_does_not_depend_on_item_order() {
    let base = vec![
        enrolled(&["common-cause:power:a"]),
        enrolled(&["common-cause:power:a", "common-cause:clock:c"]),
        enrolled(&["common-cause:clock:c"]),
        enrolled(&["common-cause:board:z"]),
        ItemTags::untagged(),
        enrolled(&["common-cause:host:h", "common-cause:board:z"]),
        enrolled(&["common-cause:mount:m"]),
    ];
    let reference = IndependenceGroups::from_tags(&base);
    for seed in 0..50_u64 {
        let mut order: Vec<usize> = (0..base.len()).collect();
        order.shuffle(&mut StdRng::seed_from_u64(seed));
        let shuffled: Vec<ItemTags> = order.iter().map(|&i| base[i].clone()).collect();
        let g = IndependenceGroups::from_tags(&shuffled);
        assert_eq!(
            g.distinct_groups(),
            reference.distinct_groups(),
            "seed {seed}"
        );
        for (a, &ia) in order.iter().enumerate() {
            for (b, &ib) in order.iter().enumerate() {
                let same_ref = reference.group_of(ia) == reference.group_of(ib);
                let same_new = g.group_of(a) == g.group_of(b);
                assert_eq!(same_ref, same_new, "seed {seed} items {ia},{ib}");
            }
        }
    }
}

#[test]
fn registry_builds_sensor_and_producer_maps() {
    let mut reg = SensorRegistry::new();
    let class = SensorClass::new("co2").unwrap();
    for (name, tag) in [
        ("s1", "common-cause:power:a"),
        ("s2", "common-cause:power:a"),
        ("s3", "common-cause:power:b"),
    ] {
        let spec = SensorSpec::new(SensorId::new(name).unwrap(), class.clone())
            .with_tags(&[tag], TagTrust::Enrolled)
            .unwrap();
        reg.register_sensor(spec).unwrap();
    }
    let map = reg.sensor_independence();
    let id = |s: &str| SensorId::new(s).unwrap();
    assert_eq!(map.group_of(&id("s1")), map.group_of(&id("s2")));
    assert_ne!(map.group_of(&id("s1")), map.group_of(&id("s3")));
    assert_eq!(map.group_of(&id("unknown")), GroupId::UNTAGGED);

    for (name, tags) in [
        ("pa", vec!["common-cause:host:gw"]),
        ("pb", vec!["common-cause:host:gw"]),
        ("pc", vec![]),
    ] {
        let spec = ProducerSpec::new(ProducerId::new(name).unwrap())
            .with_tags(&tags, TagTrust::Enrolled)
            .unwrap();
        reg.register_producer(spec).unwrap();
    }
    let pmap = reg.producer_independence();
    let pid = |s: &str| ProducerId::new(s).unwrap();
    assert_eq!(pmap.distinct_groups_of([&pid("pa"), &pid("pb")]), 1);
    assert_eq!(pmap.distinct_groups_of([&pid("pa"), &pid("pc")]), 2);
    // An unregistered producer is untagged, like pc.
    assert_eq!(pmap.distinct_groups_of([&pid("pc"), &pid("never-seen")]), 1);
}

#[test]
fn registry_rejects_duplicates_and_zero_period() {
    let mut reg = SensorRegistry::new();
    let spec = || SensorSpec::new(SensorId::new("s").unwrap(), SensorClass::new("c").unwrap());
    reg.register_sensor(spec()).unwrap();
    assert!(reg.register_sensor(spec()).is_err());
    let zero = SensorSpec::new(SensorId::new("z").unwrap(), SensorClass::new("c").unwrap())
        .with_native_period(std::time::Duration::ZERO);
    assert!(reg.register_sensor(zero).is_err());
}
