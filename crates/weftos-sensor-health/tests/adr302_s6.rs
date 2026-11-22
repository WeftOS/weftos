//! ADR-302 Amendment 1 section 6 validation cases (5.1, 5.2, 5.4, 5.5, 5.6, 5.8): the `bus` kind,
//! the one-time untagged notice, the same-host vote, warning-grade intermediate lane states and
//! the M-of-N validation list.

mod common;

use common::kit::{Kit, pid, registry, sid, vote};
use weftos_sensor_health::ContradictionHealth::{Clear, Persistent, Probation, Watching};
use weftos_sensor_health::{
    CommonCauseGroup, CommonCauseKind, ContradictionHealth, ContradictionTracker, Disposition,
    Effect, GroupError, GroupId, ItemTags, LaneHealth, ProducerSpec, SensorClass, TagTrust,
    TrackerConfig, UnixMillis, VotingPolicy, VotingRule, derive_health, restore,
};

const AB: [&str; 2] = ["rig-a", "rig-b"];

fn recal_count(kit: &Kit) -> usize {
    kit.count_effects(|e| matches!(e, Effect::RecalibrationRequested { .. }))
}

fn notices(kit: &Kit) -> Vec<&Effect> {
    kit.effects
        .iter()
        .filter(|e| matches!(e, Effect::UntaggedProducersCollapsed { .. }))
        .collect()
}

fn kit_with(specs: Vec<ProducerSpec>) -> Kit {
    let mut reg = registry(&["s"], &[]);
    for spec in specs {
        reg.register_producer(spec).expect("register producer");
    }
    Kit::from_tracker(ContradictionTracker::new(TrackerConfig::default(), reg))
}

fn on_host(name: &str, host: &str) -> ProducerSpec {
    ProducerSpec::new(pid(name))
        .with_host(host)
        .expect("valid host")
}

fn open(kit: &mut Kit, producers: &[&str], at_ms: i64) {
    for p in producers {
        kit.ingest(&vote("s", p, at_ms, false, &AB));
    }
}

fn lane(producer: &str, group: GroupId, health: ContradictionHealth) -> LaneHealth {
    LaneHealth::new(pid(producer), group, health)
}

// 5.1 the `bus` kind and the closed kind list.

#[test]
fn bus_kind_parses_and_round_trips() {
    let tag = CommonCauseGroup::parse_tag("common-cause:bus:plc-7")
        .expect("valid")
        .expect("common-cause tag");
    assert_eq!(tag.kind(), CommonCauseKind::Bus);
    assert_eq!(tag.kind().as_str(), "bus");
    assert_eq!(tag.to_string(), "common-cause:bus:plc-7");
    assert_eq!("bus".parse::<CommonCauseKind>(), Ok(CommonCauseKind::Bus));
}

#[test]
fn enclosure_is_not_a_kind_use_mount() {
    assert!(matches!(
        CommonCauseGroup::parse_tag("common-cause:enclosure:cab-1"),
        Err(GroupError::UnknownKind { .. })
    ));
    assert!(CommonCauseGroup::parse_tag("common-cause:mount:cab-1").is_ok());
}

#[test]
fn bus_groups_producers_into_one_vote() {
    let producers: [(&str, &[&str]); 4] = [
        ("p1", &["common-cause:bus:plc-1"]),
        ("p2", &["common-cause:bus:plc-1"]),
        ("p3", &["common-cause:host:h3"]),
        ("p4", &["common-cause:host:h4"]),
    ];
    let mut kit = Kit::new(&["s"], &producers);
    open(&mut kit, &["p1", "p2", "p3", "p4"], 0);
    let lanes = kit.tracker.lanes(&sid("s"));
    assert_eq!(lanes[0].group, lanes[1].group, "same bus, one group");
    assert_ne!(lanes[1].group, lanes[2].group);
    assert_eq!(lanes[0].group_label.as_str(), "bus:plc-1");
    kit.persist("s", "p1", 1_000);
    kit.persist("s", "p2", 150_000);
    assert_ne!(kit.health("s"), Persistent, "one bus is one vote of three");
    assert_eq!(
        kit.tracker
            .warning(&sid("s"))
            .expect("warning")
            .producers
            .len(),
        2
    );
}

#[test]
fn bus_and_host_tags_link_transitively() {
    let a = ItemTags::parse(&["common-cause:host:h1"], TagTrust::Enrolled).expect("tags");
    let b = ItemTags::parse(
        &["common-cause:host:h1", "common-cause:bus:b1"],
        TagTrust::Enrolled,
    )
    .expect("tags");
    let c = ItemTags::parse(&["common-cause:bus:b1"], TagTrust::Enrolled).expect("tags");
    let d = ItemTags::parse(&["common-cause:bus:b2"], TagTrust::Enrolled).expect("tags");
    let groups = weftos_sensor_health::IndependenceGroups::from_tags(&[a, b, c, d]);
    assert_eq!(
        groups.group_of(0),
        groups.group_of(2),
        "a and c linked through b"
    );
    assert_ne!(groups.group_of(0), groups.group_of(3));
}

// 5.2 untagged producers stay one group; one-time notice.

#[test]
fn two_untagged_producers_emit_one_notice_and_stay_one_group() {
    let mut kit = Kit::new(&["s"], &[]);
    kit.ingest(&vote("s", "x", 0, false, &AB));
    assert!(
        notices(&kit).is_empty(),
        "one untagged producer is plain 1oo1"
    );
    kit.ingest(&vote("s", "y", 0, false, &AB));
    let seen = notices(&kit);
    assert_eq!(seen.len(), 1);
    match seen[0] {
        Effect::UntaggedProducersCollapsed {
            sensor,
            untagged_producers,
        } => {
            assert_eq!(*sensor, sid("s"));
            let names: Vec<&str> = untagged_producers.iter().map(|p| p.as_str()).collect();
            assert_eq!(names, ["x", "y"]);
        }
        other => panic!("unexpected {other:?}"),
    }
    let lanes = kit.tracker.lanes(&sid("s"));
    assert!(lanes.iter().all(|l| l.group == GroupId::UNTAGGED));
    kit.ingest(&vote("s", "z", 0, false, &AB));
    kit.persist("s", "x", 1_000);
    assert_eq!(notices(&kit).len(), 1, "never again for this sensor");
    assert_eq!(kit.health("s"), Persistent, "untagged stays 1ooN");
}

#[test]
fn tagged_independent_producers_emit_no_notice() {
    let mut kit = kit_with(vec![on_host("a", "h1"), on_host("b", "h2")]);
    open(&mut kit, &["a", "b"], 0);
    assert!(notices(&kit).is_empty());
}

#[test]
fn notice_is_not_repeated_after_restore() {
    let mut kit = Kit::new(&["s"], &[]);
    open(&mut kit, &["x", "y"], 0);
    assert_eq!(notices(&kit).len(), 1);
    let record = kit.tracker.record(&sid("s"));
    assert!(record.flags.untagged_notice_emitted);
    let (tracker, _) = restore(
        TrackerConfig::default(),
        registry(&["s"], &[]),
        vec![record],
        UnixMillis::new(10_000_000),
    );
    let mut after = Kit::from_tracker(tracker);
    after.ingest(&vote("s", "z", 10_000_000, false, &AB));
    assert!(notices(&after).is_empty(), "already emitted before restart");
}

#[test]
fn notice_flag_defaults_false_in_older_records() {
    let kit = Kit::new(&["s"], &[]);
    let record = kit.tracker.record(&sid("s"));
    assert!(!record.flags.untagged_notice_emitted);
    #[cfg(feature = "serde")]
    {
        let mut value = serde_json::to_value(&record).expect("serialise");
        value["flags"]
            .as_object_mut()
            .expect("flags")
            .remove("untagged_notice_emitted");
        let back: weftos_sensor_health::SensorHealthRecord =
            serde_json::from_value(value).expect("older record reads");
        assert!(!back.flags.untagged_notice_emitted);
    }
}

// 5.5 same-host software producers are one vote.

fn four_producers_three_hosts() -> Kit {
    // The compensator and RuView share a host: three groups, two must agree.
    kit_with(vec![
        on_host("compensator", "h1"),
        on_host("ruview", "h1"),
        on_host("other-a", "h2"),
        on_host("other-b", "h3"),
    ])
}

#[test]
fn with_host_adds_an_operator_configured_host_tag() {
    let spec = on_host("ruview", "h1");
    assert_eq!(spec.tags().trust(), TagTrust::OperatorConfigured);
    assert_eq!(spec.tags().groups().len(), 1);
    assert_eq!(spec.tags().groups()[0].to_string(), "common-cause:host:h1");
    assert!(!spec.tags().is_untagged());
    assert!(ProducerSpec::new(pid("p")).with_host("bad:name").is_err());
    let kept = ProducerSpec::new(pid("p"))
        .with_tags(&["common-cause:power:r1"], TagTrust::Enrolled)
        .expect("tags")
        .with_host("h1")
        .expect("host");
    assert_eq!(kept.tags().groups().len(), 2);
    assert_eq!(kept.tags().trust(), TagTrust::Enrolled);
}

#[test]
fn same_host_producers_count_as_one_vote_but_disagreement_warns() {
    let mut kit = four_producers_three_hosts();
    open(
        &mut kit,
        &["compensator", "ruview", "other-a", "other-b"],
        0,
    );
    kit.persist("s", "ruview", 1_000);
    kit.persist("s", "compensator", 150_000);
    assert_ne!(
        kit.health("s"),
        Persistent,
        "one host is one vote under 2oo3"
    );
    assert_eq!(kit.tracker.disposition(&sid("s")), Disposition::Contributes);
    assert_eq!(recal_count(&kit), 0);
    let warning = kit.tracker.warning(&sid("s")).expect("lane warning");
    assert_eq!(warning.worst, Persistent);
    let names: Vec<&str> = warning.producers.iter().map(|p| p.as_str()).collect();
    assert_eq!(names, ["compensator", "ruview"]);
}

#[test]
fn disagreement_on_one_host_warns_even_when_one_lane_is_clear() {
    let mut kit = four_producers_three_hosts();
    open(
        &mut kit,
        &["compensator", "ruview", "other-a", "other-b"],
        0,
    );
    kit.persist("s", "compensator", 1_000);
    let warning = kit.tracker.warning(&sid("s")).expect("lone dissenter");
    assert_eq!(warning.producers.len(), 1);
    assert_eq!(warning.producers[0].as_str(), "compensator");
    assert_ne!(kit.health("s"), Persistent);
}

#[test]
fn independent_hosts_are_independent_votes() {
    let mut kit = four_producers_three_hosts();
    open(
        &mut kit,
        &["compensator", "ruview", "other-a", "other-b"],
        0,
    );
    kit.persist("s", "ruview", 1_000);
    kit.persist("s", "other-a", 150_000);
    assert_eq!(kit.health("s"), Persistent, "h1 and h2 are two of three");
    assert_eq!(recal_count(&kit), 1);
}

// 5.4 intermediate external lane states are warning-grade.

#[test]
fn watching_lane_is_a_warning_not_health() {
    let mut kit = Kit::new(&["s"], &common::kit::THREE);
    for p in ["p1", "p2", "p3"] {
        kit.ingest(&vote("s", p, 0, false, &AB));
    }
    kit.drive("s", "p1", (1_000, 7_000), 5, true, &AB);
    let lanes = kit.tracker.lanes(&sid("s"));
    assert_eq!(lanes[0].health, Watching, "p1 is watching");
    assert_eq!(kit.health("s"), Clear);
    assert_eq!(kit.tracker.disposition(&sid("s")), Disposition::Contributes);
    let warning = kit.tracker.warning(&sid("s")).expect("warning");
    assert_eq!(warning.worst, Watching);
    assert_eq!(kit.tracker.record(&sid("s")).state.as_str(), "known");
}

#[test]
fn watching_and_probation_lanes_warn_when_the_vote_does_not_trip() {
    let policy = VotingPolicy::default();
    let g = |n: u32| {
        let items: Vec<ItemTags> = (0..=n)
            .map(|i| {
                ItemTags::parse(&[format!("common-cause:host:h{i}")], TagTrust::Enrolled)
                    .expect("tags")
            })
            .collect();
        weftos_sensor_health::IndependenceGroups::from_tags(&items).ids()[n as usize]
    };
    for state in [Watching, Probation] {
        let lanes = [
            lane("a", g(0), state),
            lane("b", g(1), Clear),
            lane("c", g(2), Clear),
        ];
        let verdict = derive_health(&lanes, &policy);
        assert_eq!(verdict.health, Clear, "{state:?} alone does not trip 2oo3");
        let warning = verdict.warning.expect("warning");
        assert_eq!(warning.worst, state);
    }
}

// 5.6 per-class policy is data with one global default.

#[test]
fn policy_is_data_with_a_global_default_and_per_class_override() {
    let class = SensorClass::new("safety").expect("class");
    let mut builder = TrackerConfig::builder();
    builder.class_policy(
        class.clone(),
        VotingPolicy::new(vec![VotingRule {
            min_groups: 1,
            required: 1,
        }])
        .expect("policy"),
    );
    let cfg = builder.build().expect("config");
    let default = VotingPolicy::default();
    assert_eq!(cfg.default_policy(), &default);
    assert_eq!(
        cfg.policy_for(&SensorClass::new("co2").expect("class")),
        &default
    );
    assert_eq!(cfg.policy_for(&class).required_for(5), 1);
    assert_eq!(default.required_for(5), 2);
}

// 5.8 validation list.

#[test]
fn n1_behaves_as_today() {
    let mut kit = Kit::new(&["s"], &[("p1", &["common-cause:host:h1"])]);
    kit.persist("s", "p1", 0);
    assert_eq!(kit.health("s"), Persistent);
    assert_eq!(kit.tracker.disposition(&sid("s")), Disposition::Abstains);
    assert_eq!(recal_count(&kit), 1);
    assert!(kit.tracker.warning(&sid("s")).is_none());
    assert!(notices(&kit).is_empty());
}

#[test]
fn defaults_at_n2_and_n3() {
    let policy = VotingPolicy::default();
    assert_eq!(policy.required_for(1), 1);
    assert_eq!(policy.required_for(2), 1);
    assert_eq!(policy.required_for(3), 2);
    assert_eq!(policy.required_for(4), 2);
}

#[test]
fn m_is_clamped_to_n() {
    let strict = VotingPolicy::new(vec![VotingRule {
        min_groups: 3,
        required: 3,
    }])
    .expect("policy");
    for n in 0..8 {
        assert!(strict.required_for(n) <= n, "M never exceeds N={n}");
        assert!(VotingPolicy::default().required_for(n) <= n);
    }
    assert_eq!(strict.required_for(2), 2, "below the rule, clamped to N");
}

#[test]
fn single_dissenting_lane_warns_and_leaves_domain_state_alone() {
    let mut kit = Kit::new(&["s"], &common::kit::THREE);
    for p in ["p1", "p2", "p3"] {
        kit.ingest(&vote("s", p, 0, false, &AB));
    }
    kit.persist("s", "p1", 1_000);
    assert!(kit.tracker.warning(&sid("s")).is_some());
    let record = kit.tracker.record(&sid("s"));
    assert_eq!(record.state.as_str(), "known");
    assert!(record.cause.is_none());
    assert_eq!(kit.health("s"), Clear);
    assert_eq!(kit.tracker.disposition(&sid("s")), Disposition::Contributes);
    assert_eq!(recal_count(&kit), 0);
}

#[test]
fn self_advertised_tags_do_not_make_independent_votes() {
    // The crate does no I/O: authenticating a producer is the transport's job (ADR-305), and a
    // result that fails it is never ingested. What the crate enforces is that tags a producer only
    // claims for itself give it no independence: it joins the shared untagged group.
    let mut reg = registry(&["s"], &[]);
    for (name, group) in [("a", "h1"), ("b", "h2")] {
        let spec = ProducerSpec::new(pid(name))
            .with_tags(
                &[format!("common-cause:host:{group}")],
                TagTrust::SelfAdvertised,
            )
            .expect("tags");
        reg.register_producer(spec).expect("producer");
    }
    let mut kit = Kit::from_tracker(ContradictionTracker::new(TrackerConfig::default(), reg));
    open(&mut kit, &["a", "b"], 0);
    let lanes = kit.tracker.lanes(&sid("s"));
    assert!(lanes.iter().all(|l| l.group == GroupId::UNTAGGED));
    assert_eq!(notices(&kit).len(), 1);
}
