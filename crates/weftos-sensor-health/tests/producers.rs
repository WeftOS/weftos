//! Producers: attribution, provenance in evidence, never summed.

mod common;

use common::kit::{Kit, THREE, pid, sid, vote, vote_stats};
use weftos_sensor_health::{
    ContradictionHealth, Disposition, Effect, GroupId, TransitionLevel, VoteStatus,
};

const RIGS_AB: [&str; 2] = ["rig-a", "rig-b"];

#[test]
fn second_producer_without_stats_is_accepted_and_attributed() {
    let mut kit = Kit::new(&["s"], &THREE);
    let first = kit.ingest(&vote_stats("s", "p1", 1_000, false, &RIGS_AB));
    let second = kit.ingest(&vote("s", "p2", 1_000, false, &RIGS_AB));
    assert_eq!(first.status, VoteStatus::Accepted);
    assert_eq!(second.status, VoteStatus::Accepted);
    let lanes = kit.tracker.lanes(&sid("s"));
    let names: Vec<&str> = lanes.iter().map(|l| l.producer.as_str()).collect();
    assert_eq!(names, ["p1", "p2"]);
    assert_ne!(lanes[0].group, lanes[1].group, "independent producers");
    assert!(lanes.iter().all(|l| l.votes == 1 && l.contradicted == 0));
}

#[test]
fn evidence_lists_both_producers() {
    let mut kit = Kit::new(&["s"], &THREE);
    kit.ingest(&vote("s", "p2", 0, false, &RIGS_AB));
    kit.persist("s", "p1", 1_000);
    let entered = kit
        .sensor_transitions("s")
        .into_iter()
        .find(|t| t.to == ContradictionHealth::Persistent)
        .expect("sensor entered persistent (1ooN with N=2)");
    let evidence = entered.evidence.as_ref().expect("evidence");
    let names: Vec<&str> = evidence
        .producers
        .iter()
        .map(|p| p.producer.as_str())
        .collect();
    assert_eq!(names, ["p1", "p2"]);
    let p1 = &evidence.producers[0];
    assert_eq!((p1.votes, p1.contradicted), (20, 20));
    let p2 = &evidence.producers[1];
    assert_eq!((p2.votes, p2.contradicted), (1, 0));
    assert_ne!(p1.group, p2.group);
    assert!(evidence.rigs.iter().any(|r| r.as_str() == "rig-a"));
}

#[test]
fn producers_are_never_summed() {
    let mut kit = Kit::new(&["s"], &THREE);
    // 10 contradicted ticks each: 20 in total, but neither lane reaches min_eligible 20.
    kit.drive("s", "p1", (0, 14_000), 10, true, &RIGS_AB);
    kit.drive("s", "p2", (140_000, 14_000), 10, true, &RIGS_AB);
    assert_ne!(kit.health("s"), ContradictionHealth::Persistent);
    assert_eq!(kit.tracker.disposition(&sid("s")), Disposition::Contributes);
    assert_eq!(
        kit.count_effects(|e| matches!(e, Effect::RecalibrationRequested { .. })),
        0
    );
    let lanes = kit.tracker.lanes(&sid("s"));
    assert!(lanes.iter().all(|l| l.votes == 10 && l.contradicted == 10));
}

#[test]
fn untagged_and_unregistered_producers_share_one_group() {
    let mut kit = Kit::new(&["s"], &[]);
    kit.ingest(&vote("s", "x", 0, false, &RIGS_AB));
    kit.ingest(&vote("s", "y", 0, false, &RIGS_AB));
    let lanes = kit.tracker.lanes(&sid("s"));
    assert_eq!(lanes.len(), 2);
    assert!(lanes.iter().all(|l| l.group == GroupId::UNTAGGED));
    // One group: one persistent lane is the group's vote.
    kit.persist("s", "x", 1_000);
    assert_eq!(kit.health("s"), ContradictionHealth::Persistent);
}

#[test]
fn lane_transitions_are_tagged_lane_level() {
    let mut kit = Kit::new(&["s"], &THREE);
    kit.persist("s", "p1", 0);
    let lane_level: Vec<_> = kit
        .transitions
        .iter()
        .filter(
            |t| matches!(&t.level, TransitionLevel::Lane { producer } if *producer == pid("p1")),
        )
        .collect();
    assert!(
        lane_level
            .iter()
            .any(|t| t.to == ContradictionHealth::Persistent)
    );
}
