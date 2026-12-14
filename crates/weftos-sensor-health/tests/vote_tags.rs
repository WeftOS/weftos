//! ADR-302 Am.1 section 6, owner call (2026-11-22): "any sensor reading can carry tags". A vote may
//! carry its producer's common-cause tags; an unregistered producer is registered from them.

#![cfg(feature = "serde")]

mod common;

use common::kit::{Kit, pid, sid, vote};
use weftos_sensor_health::ContradictionHealth::{Clear, Persistent};
use weftos_sensor_health::{
    CommonCauseGroup, CommonCauseKind, ContradictionVote, Effect, GroupName, ItemTags,
    MAX_TAGS_PER_VOTE, TagTrust, TransitionLevel, TransitionWhy, VoteError, VoteStats, VoteStatus,
};

const AB: [&str; 2] = ["rig-a", "rig-b"];

fn tags(raw: &[&str], trust: TagTrust) -> ItemTags {
    ItemTags::parse(raw, trust).expect("tags")
}

fn tagged(producer: &str, at_ms: i64, raw: &[&str]) -> ContradictionVote {
    vote("s", producer, at_ms, false, &AB).with_producer_tags(tags(raw, TagTrust::Enrolled))
}

fn registered_tags(kit: &Kit, producer: &str) -> Option<Vec<String>> {
    kit.tracker.registry().producer(&pid(producer)).map(|spec| {
        spec.tags()
            .groups()
            .iter()
            .map(ToString::to_string)
            .collect()
    })
}

fn collapsed(kit: &Kit) -> usize {
    kit.count_effects(|e| matches!(e, Effect::UntaggedProducersCollapsed { .. }))
}

#[test]
fn a_vote_registers_an_unregistered_producer_with_trusted_tags() {
    let mut kit = Kit::new(&["s"], &[]);
    kit.ingest(&tagged("m1", 0, &["common-cause:mount:mic-array-1"]));
    assert_eq!(
        registered_tags(&kit, "m1"),
        Some(vec!["common-cause:mount:mic-array-1".to_owned()])
    );
}

#[test]
fn producers_sharing_a_vote_tag_are_one_group_and_different_tags_are_two() {
    let mut kit = Kit::new(&["s"], &[]);
    kit.ingest(&tagged("m1", 0, &["common-cause:mount:arr-1"]));
    kit.ingest(&tagged("m2", 0, &["common-cause:mount:arr-1"]));
    let lanes = kit.tracker.lanes(&sid("s"));
    assert_eq!(lanes[0].group, lanes[1].group, "one mount, one group");
    assert_eq!(collapsed(&kit), 0, "tagged, so not the untagged collapse");
    kit.ingest(&tagged("m3", 0, &["common-cause:mount:arr-2"]));
    let lanes = kit.tracker.lanes(&sid("s"));
    assert_ne!(
        lanes[0].group, lanes[2].group,
        "a different mount is independent"
    );
}

#[test]
fn untagged_producers_still_collapse_without_vote_tags() {
    let mut kit = Kit::new(&["s"], &[]);
    kit.ingest(&vote("s", "m1", 0, false, &AB));
    kit.ingest(&vote("s", "m2", 0, false, &AB));
    assert_eq!(collapsed(&kit), 1);
    assert!(registered_tags(&kit, "m1").is_none());
}

#[test]
fn registration_re_derives_and_the_transition_is_in_the_outcome() {
    // p1 and p2 untagged (one group), p3 on host h3: N = 2, 1oo2, p1 Persistent trips it.
    let mut kit = Kit::new(&["s"], &[]);
    kit.ingest(&vote("s", "p2", 0, false, &AB));
    kit.ingest(&tagged("p3", 1_000, &["common-cause:host:h3"]));
    kit.persist("s", "p1", 2_000);
    assert_eq!(kit.health("s"), Persistent);
    // p2 now declares its own host: N = 3, M = 2, and only one group is Persistent.
    let out = kit.ingest(&tagged("p2", 200_000, &["common-cause:host:h2"]));
    assert_eq!(out.status, VoteStatus::Accepted);
    assert_eq!(kit.health("s"), Clear);
    let sensor_level: Vec<_> = out
        .transitions
        .iter()
        .filter(|t| t.level == TransitionLevel::Sensor)
        .collect();
    assert_eq!(sensor_level.len(), 1, "{:?}", out.transitions);
    assert_eq!(
        (sensor_level[0].from, sensor_level[0].to),
        (Persistent, Clear)
    );
    assert_eq!(sensor_level[0].why, TransitionWhy::GroupsChanged);
    assert!(
        out.effects
            .iter()
            .any(|e| matches!(e, Effect::WarningRaised { .. })),
        "p1 is now a lone dissenter: {:?}",
        out.effects
    );
}

#[test]
fn a_registered_producers_spec_always_wins() {
    let mut kit = Kit::new(&["s"], &common::kit::THREE);
    kit.ingest(&tagged("p1", 0, &["common-cause:host:elsewhere"]));
    assert_eq!(
        registered_tags(&kit, "p1"),
        Some(vec!["common-cause:host:h1".to_owned()])
    );
}

#[test]
fn self_advertised_and_empty_tags_are_ignored() {
    let mut kit = Kit::new(&["s"], &[]);
    kit.ingest(
        &vote("s", "m1", 0, false, &AB)
            .with_producer_tags(tags(&["common-cause:mount:x"], TagTrust::SelfAdvertised)),
    );
    kit.ingest(&vote("s", "m2", 0, false, &AB).with_producer_tags(ItemTags::untagged()));
    kit.ingest(&tagged("m3", 0, &["temperature"]));
    for m in ["m1", "m2", "m3"] {
        assert!(registered_tags(&kit, m).is_none(), "{m} stays unregistered");
    }
    assert_eq!(collapsed(&kit), 1, "all three are still the untagged group");
}

#[test]
fn the_first_accepted_tags_stick() {
    let mut kit = Kit::new(&["s"], &[]);
    kit.ingest(&tagged("m1", 0, &["common-cause:mount:a"]));
    kit.ingest(&tagged("m1", 10_000, &["common-cause:mount:b"]));
    assert_eq!(
        registered_tags(&kit, "m1"),
        Some(vec!["common-cause:mount:a".to_owned()])
    );
}

#[test]
fn a_rejected_vote_registers_nothing() {
    let mut kit = Kit::new(&["s"], &[]);
    // Inconsistent verdict: Supported claimed, innovation chi2 over the gate.
    let bad = vote("s", "m1", 0, false, &AB)
        .with_stats(VoteStats::new(50.0, 1.0))
        .with_producer_tags(tags(&["common-cause:mount:a"], TagTrust::Enrolled));
    let _ = kit.advance(bad.at());
    assert!(matches!(
        kit.tracker.ingest(&bad),
        Err(VoteError::InconsistentVerdict { .. })
    ));
    // Stamped too far ahead of the clock.
    let future = tagged("m2", 10_000_000, &["common-cause:mount:a"]);
    assert!(matches!(
        kit.tracker.ingest(&future),
        Err(VoteError::FutureTimestamp { .. })
    ));
    assert!(registered_tags(&kit, "m1").is_none());
    assert!(registered_tags(&kit, "m2").is_none());
}

#[test]
fn a_late_vote_registers_nothing() {
    let mut kit = Kit::new(&["s"], &[]);
    kit.ingest(&vote("s", "m1", 5_000_000, false, &AB));
    let out = kit
        .tracker
        .ingest(&tagged("m1", 100_000, &["common-cause:mount:a"]))
        .expect("late is not an error");
    assert_eq!(out.status, VoteStatus::Late);
    assert!(registered_tags(&kit, "m1").is_none());
}

#[test]
fn the_tag_count_is_bounded() {
    let many = |n: usize| {
        let groups = (0..n)
            .map(|i| {
                CommonCauseGroup::new(
                    CommonCauseKind::Mount,
                    GroupName::new(&format!("g{i}")).expect("name"),
                )
            })
            .collect();
        vote("s", "m1", 0, false, &AB).with_producer_tags(ItemTags::new(groups, TagTrust::Enrolled))
    };
    let mut kit = Kit::new(&["s"], &[]);
    let _ = kit.advance(weftos_sensor_health::UnixMillis::new(0));
    assert!(kit.tracker.ingest(&many(MAX_TAGS_PER_VOTE)).is_ok());
    let over = many(MAX_TAGS_PER_VOTE + 1);
    assert!(matches!(
        kit.tracker.ingest(&over),
        Err(VoteError::TooManyTags { len, max, .. }) if len == MAX_TAGS_PER_VOTE + 1 && max == MAX_TAGS_PER_VOTE
    ));
    assert!(kit.tracker.rejected_votes() >= 1);
}

#[test]
fn tags_are_not_wire_data() {
    let v = tagged("m1", 0, &["common-cause:mount:a"]);
    let json = serde_json::to_string(&v).expect("serialise");
    assert!(!json.contains("mount"), "{json}");
    let back: ContradictionVote = serde_json::from_str(&json).expect("deserialise");
    assert!(back.producer_tags().is_none());
}

/// Review fix: a spec adopted from vote tags is not an operator registration, so the operator can
/// replace it once (a mistaken vote tag is always correctable); a second operator registration is
/// a duplicate as before.
#[test]
fn an_operator_registration_replaces_a_vote_adopted_spec_once() {
    use weftos_sensor_health::{ProducerSpec, RegistryError};
    let mut kit = Kit::new(&["s"], &[]);
    kit.ingest(&tagged("m1", 0, &["common-cause:mount:typo"]));
    assert_eq!(
        registered_tags(&kit, "m1"),
        Some(vec!["common-cause:mount:typo".to_owned()])
    );
    let spec = || {
        ProducerSpec::new(pid("m1"))
            .with_tags(&["common-cause:mount:arr-1"], TagTrust::OperatorConfigured)
            .expect("tags")
    };
    let _ = kit
        .tracker
        .register_producer(spec())
        .expect("replaces the vote spec");
    assert_eq!(
        registered_tags(&kit, "m1"),
        Some(vec!["common-cause:mount:arr-1".to_owned()])
    );
    assert!(matches!(
        kit.tracker.register_producer(spec()),
        Err(RegistryError::DuplicateProducer(_))
    ));
    // Vote tags still never override the operator's spec.
    kit.ingest(&tagged("m1", 1_000, &["common-cause:mount:other"]));
    assert_eq!(
        registered_tags(&kit, "m1"),
        Some(vec!["common-cause:mount:arr-1".to_owned()])
    );
}
