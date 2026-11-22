//! M-of-N voting over independent producer groups.

use weftos_sensor_health::ContradictionHealth::{Clear, Persistent, Probation, Watching};
use weftos_sensor_health::{
    ContradictionHealth, IndependenceGroups, ItemTags, LaneHealth, ProducerId, TagTrust,
    VotingPolicy, VotingRule, derive_health,
};

fn p(name: &str) -> ProducerId {
    ProducerId::new(name).unwrap()
}

/// Lanes for producers `(name, tags, health)`; groups come from the tags.
fn lanes(items: &[(&str, &[&str], ContradictionHealth)]) -> Vec<LaneHealth> {
    let tags: Vec<ItemTags> = items
        .iter()
        .map(|(_, t, _)| ItemTags::parse(t, TagTrust::Enrolled).unwrap())
        .collect();
    let groups = IndependenceGroups::from_tags(&tags);
    items
        .iter()
        .zip(groups.ids())
        .map(|((name, _, h), &g)| LaneHealth::new(p(name), g, *h))
        .collect()
}

const A: &[&str] = &["common-cause:board:a"];
const B: &[&str] = &["common-cause:board:b"];
const C: &[&str] = &["common-cause:board:c"];

#[test]
fn n1_one_persistent_lane_is_persistent() {
    let v = derive_health(&lanes(&[("a", A, Persistent)]), &VotingPolicy::default());
    assert_eq!((v.health, v.n_groups, v.required), (Persistent, 1, 1));
    assert!(v.warning.is_none());
}

#[test]
fn n2_independent_one_persistent_is_persistent_one_out_of_n() {
    let v = derive_health(
        &lanes(&[("a", A, Persistent), ("b", B, Clear)]),
        &VotingPolicy::default(),
    );
    assert_eq!((v.health, v.n_groups, v.required), (Persistent, 2, 1));
}

#[test]
fn n3_one_persistent_is_not_persistent_but_warns() {
    let v = derive_health(
        &lanes(&[("a", A, Persistent), ("b", B, Clear), ("c", C, Clear)]),
        &VotingPolicy::default(),
    );
    assert_eq!((v.health, v.n_groups, v.required), (Clear, 3, 2));
    let w = v.warning.unwrap();
    assert_eq!(w.producers, vec![p("a")]);
    assert_eq!(w.worst, Persistent);
}

#[test]
fn n3_two_persistent_is_persistent() {
    let v = derive_health(
        &lanes(&[("a", A, Persistent), ("b", B, Persistent), ("c", C, Clear)]),
        &VotingPolicy::default(),
    );
    assert_eq!(v.health, Persistent);
    assert!(v.warning.is_none());
}

#[test]
fn common_cause_producers_count_as_one_vote() {
    // a1 and a2 share a board; both Persistent, but they are one group of three.
    let v = derive_health(
        &lanes(&[
            ("a1", A, Persistent),
            ("a2", A, Persistent),
            ("b", B, Clear),
            ("c", C, Clear),
        ]),
        &VotingPolicy::default(),
    );
    assert_eq!((v.health, v.n_groups, v.required), (Clear, 3, 2));
    assert_eq!(v.warning.unwrap().producers, vec![p("a1"), p("a2")]);
    let shared = v.groups.iter().find(|g| g.producers.len() == 2).unwrap();
    assert_eq!(shared.severity, Persistent);
}

#[test]
fn group_merge_is_transitive() {
    let v = derive_health(
        &lanes(&[
            ("x", &["common-cause:power:r"], Persistent),
            (
                "y",
                &["common-cause:power:r", "common-cause:clock:c"],
                Clear,
            ),
            ("z", &["common-cause:clock:c"], Persistent),
        ]),
        &VotingPolicy::default(),
    );
    assert_eq!(v.n_groups, 1);
    assert_eq!(v.health, Persistent);
}

#[test]
fn untagged_producers_form_one_group() {
    let v = derive_health(
        &lanes(&[
            ("u1", &[], Persistent),
            ("u2", &[], Persistent),
            ("b", B, Clear),
            ("c", C, Clear),
        ]),
        &VotingPolicy::default(),
    );
    assert_eq!(v.n_groups, 3);
    assert_eq!(v.health, Clear);
    assert!(v.warning.is_some());
}

#[test]
fn per_class_policy_worst_wins() {
    let worst_wins = VotingPolicy::new(vec![VotingRule {
        min_groups: 1,
        required: 1,
    }])
    .unwrap();
    let v = derive_health(
        &lanes(&[("a", A, Persistent), ("b", B, Clear), ("c", C, Clear)]),
        &worst_wins,
    );
    assert_eq!((v.health, v.required), (Persistent, 1));
}

#[test]
fn result_does_not_depend_on_input_order() {
    let base = lanes(&[
        ("a", A, Persistent),
        ("b", B, Probation),
        ("c", C, Watching),
        ("d", B, Clear),
    ]);
    let want = derive_health(&base, &VotingPolicy::default());
    let mut rotated = base.clone();
    for _ in 0..base.len() {
        rotated.rotate_left(1);
        assert_eq!(derive_health(&rotated, &VotingPolicy::default()), want);
        let mut rev = rotated.clone();
        rev.reverse();
        assert_eq!(derive_health(&rev, &VotingPolicy::default()), want);
    }
}

#[test]
fn watching_and_probation_groups_never_make_up_the_vote() {
    // ADR-302 Am.1 section 6, 5.4: only Persistent counts toward M.
    let policy = VotingPolicy::default();
    let probation = derive_health(
        &lanes(&[("a", A, Probation), ("b", B, Probation), ("c", C, Clear)]),
        &policy,
    );
    assert_eq!(probation.health, Clear);
    assert_eq!(probation.warning.expect("warning").worst, Probation);
    let watching = derive_health(
        &lanes(&[("a", A, Watching), ("b", B, Watching), ("c", C, Clear)]),
        &policy,
    );
    assert_eq!(watching.health, Clear);
    assert_eq!(watching.warning.expect("warning").worst, Watching);
    let one_watching = derive_health(
        &lanes(&[("a", A, Watching), ("b", B, Clear), ("c", C, Clear)]),
        &policy,
    );
    assert_eq!(one_watching.health, Clear);
    assert_eq!(one_watching.warning.unwrap().worst, Watching);
}

#[test]
fn only_persistent_groups_count_toward_m() {
    let v = derive_health(
        &lanes(&[("a", A, Persistent), ("b", B, Probation), ("c", C, Clear)]),
        &VotingPolicy::default(),
    );
    assert_eq!(v.health, Clear, "Probation is not the second vote");
    let w = v.warning.unwrap();
    assert_eq!(
        w.producers,
        vec![p("a"), p("b")],
        "every lane above Clear is warned"
    );
    assert_eq!(w.worst, Persistent);
    let two = derive_health(
        &lanes(&[
            ("a", A, Persistent),
            ("b", B, Persistent),
            ("c", C, Probation),
        ]),
        &VotingPolicy::default(),
    );
    assert_eq!(two.health, Persistent);
}

#[test]
fn no_lanes_is_clear_with_zero_groups() {
    let v = derive_health(&[], &VotingPolicy::default());
    assert_eq!((v.health, v.n_groups, v.required), (Clear, 0, 0));
    assert!(v.warning.is_none() && v.groups.is_empty());
}

#[test]
fn all_clear_has_no_warning() {
    let v = derive_health(
        &lanes(&[("a", A, Clear), ("b", B, Clear)]),
        &VotingPolicy::default(),
    );
    assert_eq!(v.health, Clear);
    assert!(v.warning.is_none());
}
