//! Vote validation: downgrade-only rules, boundaries and rejection.

use weftos_sensor_health::{
    ContradictionVote, DowngradeReason, EvidenceLevel, IndependenceMap, IneligibleReason, ItemTags,
    ProducerId, RigRef, RigStatus, SensorId, TagTrust, TrackerConfig, UnixMillis, ValidVote,
    Verdict, VoteError, VoteStats,
};

fn sid(s: &str) -> SensorId {
    SensorId::new(s).unwrap()
}

fn level(n: u8) -> EvidenceLevel {
    EvidenceLevel::new(n).unwrap()
}

fn rig(name: &str, status: RigStatus, lvl: u8) -> RigRef {
    RigRef {
        sensor: sid(name),
        status,
        level: level(lvl),
    }
}

/// Two enrolled rigs in different groups, plus helpers to build votes against them.
fn independence() -> IndependenceMap<SensorId> {
    let tagged = |tag: &str| ItemTags::parse(&[tag], TagTrust::Enrolled).unwrap();
    IndependenceMap::from_items(&[
        (sid("r1"), tagged("common-cause:power:a")),
        (sid("r2"), tagged("common-cause:power:b")),
        (sid("r3"), tagged("common-cause:power:a")),
        (
            sid("self1"),
            ItemTags::parse(&["common-cause:power:c"], TagTrust::SelfAdvertised).unwrap(),
        ),
        (
            sid("self2"),
            ItemTags::parse(&["common-cause:power:d"], TagTrust::SelfAdvertised).unwrap(),
        ),
    ])
}

fn vote(verdict: Verdict, rigs: Vec<RigRef>, chi2: Option<(f64, f64)>) -> ContradictionVote {
    let mut v = ContradictionVote::new(
        sid("target"),
        UnixMillis::new(1_000),
        ProducerId::new("p1").unwrap(),
        verdict,
        level(1),
    )
    .with_rigs(rigs);
    if let Some((innovation, agreement)) = chi2 {
        v = v.with_stats(VoteStats {
            innovation_reduced_chi2: innovation,
            rig_agreement_reduced_chi2: agreement,
        });
    }
    v
}

fn good_rigs() -> Vec<RigRef> {
    vec![
        rig("r1", RigStatus::Known, 1),
        rig("r2", RigStatus::Known, 2),
    ]
}

fn run(v: &ContradictionVote) -> Result<ValidVote, VoteError> {
    v.validate(&TrackerConfig::default(), &independence())
}

#[test]
fn well_formed_vote_passes_unchanged() {
    let ok = run(&vote(Verdict::Contradicted, good_rigs(), Some((20.0, 1.0)))).unwrap();
    assert_eq!(ok.verdict(), &Verdict::Contradicted);
    assert_eq!(ok.downgrade(), None);
    assert!(!ok.stats_absent());
}

#[test]
fn chi2_exactly_9_0_is_supported() {
    let ok = run(&vote(Verdict::Supported, good_rigs(), Some((9.0, 1.0)))).unwrap();
    assert_eq!(ok.verdict(), &Verdict::Supported);
}

#[test]
fn chi2_just_above_9_0_is_contradicted() {
    let above = f64::from_bits(9.0_f64.to_bits() + 1);
    let ok = run(&vote(
        Verdict::Contradicted,
        good_rigs(),
        Some((above, 1.0)),
    ))
    .unwrap();
    assert_eq!(ok.verdict(), &Verdict::Contradicted);
    // The same statistic cannot be called Supported.
    assert!(matches!(
        run(&vote(Verdict::Supported, good_rigs(), Some((above, 1.0)))),
        Err(VoteError::InconsistentVerdict { .. })
    ));
}

#[test]
fn contradicted_verdict_with_chi2_9_0_is_inconsistent_vote() {
    let err = run(&vote(Verdict::Contradicted, good_rigs(), Some((9.0, 1.0)))).unwrap_err();
    assert!(
        matches!(err, VoteError::InconsistentVerdict { innovation_reduced_chi2, gate, .. } if innovation_reduced_chi2 == 9.0 && gate == 9.0)
    );
}

#[test]
fn rig_agreement_exactly_9_0_agrees() {
    let ok = run(&vote(Verdict::Supported, good_rigs(), Some((1.0, 9.0)))).unwrap();
    assert_eq!(ok.verdict(), &Verdict::Supported);
}

#[test]
fn rig_agreement_above_9_0_downgrades_to_uncorroborated() {
    let above = f64::from_bits(9.0_f64.to_bits() + 1);
    let v = run(&vote(Verdict::Supported, good_rigs(), Some((1.0, above)))).unwrap();
    assert_eq!(v.verdict(), &Verdict::Uncorroborated);
    assert_eq!(v.downgrade(), Some(DowngradeReason::RigsDisagree));
}

#[test]
fn one_rig_is_uncorroborated() {
    let v = run(&vote(
        Verdict::Contradicted,
        vec![rig("r1", RigStatus::Known, 1)],
        Some((20.0, 1.0)),
    ))
    .unwrap();
    assert_eq!(v.verdict(), &Verdict::Uncorroborated);
    assert_eq!(v.downgrade(), Some(DowngradeReason::TooFewRigs));
}

#[test]
fn the_same_rig_listed_twice_is_one_rig() {
    let rigs = vec![
        rig("r1", RigStatus::Known, 1),
        rig("r1", RigStatus::Known, 1),
    ];
    let v = run(&vote(Verdict::Supported, rigs, None)).unwrap();
    assert_eq!(v.downgrade(), Some(DowngradeReason::TooFewRigs));
}

#[test]
fn two_rigs_same_common_cause_group_is_uncorroborated() {
    let rigs = vec![
        rig("r1", RigStatus::Known, 1),
        rig("r3", RigStatus::Known, 1),
    ];
    let v = run(&vote(Verdict::Contradicted, rigs, Some((20.0, 1.0)))).unwrap();
    assert_eq!(v.verdict(), &Verdict::Uncorroborated);
    assert_eq!(v.downgrade(), Some(DowngradeReason::RigsNotIndependent));
}

#[test]
fn untagged_rigs_cannot_vote() {
    // "u1" and "u2" are not in the map at all: both are untagged, so one shared group.
    let rigs = vec![
        rig("u1", RigStatus::Known, 1),
        rig("u2", RigStatus::Known, 1),
    ];
    let v = run(&vote(Verdict::Supported, rigs, None)).unwrap();
    assert_eq!(v.downgrade(), Some(DowngradeReason::RigsNotIndependent));
}

#[test]
fn self_advertised_tag_does_not_count_for_independence() {
    // Distinct self-advertised groups still collapse into the untagged group.
    let rigs = vec![
        rig("self1", RigStatus::Known, 1),
        rig("self2", RigStatus::Known, 1),
    ];
    let v = run(&vote(Verdict::Supported, rigs, None)).unwrap();
    assert_eq!(v.downgrade(), Some(DowngradeReason::RigsNotIndependent));
}

#[test]
fn trusted_rig_plus_untagged_rig_are_two_groups() {
    let rigs = vec![
        rig("r1", RigStatus::Known, 1),
        rig("u1", RigStatus::Known, 1),
    ];
    let v = run(&vote(Verdict::Supported, rigs, None)).unwrap();
    assert_eq!(v.verdict(), &Verdict::Supported);
}

#[test]
fn rig_not_known_downgrades() {
    for status in [RigStatus::Degraded, RigStatus::Unknown] {
        let rigs = vec![rig("r1", RigStatus::Known, 1), rig("r2", status, 1)];
        let v = run(&vote(Verdict::Supported, rigs, None)).unwrap();
        assert_eq!(
            v.downgrade(),
            Some(DowngradeReason::RigNotKnown),
            "{status:?}"
        );
    }
}

#[test]
fn rig_level_below_target_downgrades() {
    let rigs = vec![
        rig("r1", RigStatus::Known, 0),
        rig("r2", RigStatus::Known, 2),
    ];
    let v = run(&vote(Verdict::Supported, rigs, None)).unwrap();
    assert_eq!(v.downgrade(), Some(DowngradeReason::RigLevelBelowTarget));
}

#[test]
fn nan_or_inf_chi2_is_ineligible_invalid_numeric() {
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -1.0] {
        for stats in [(bad, 1.0), (1.0, bad)] {
            let v = run(&vote(Verdict::Contradicted, good_rigs(), Some(stats))).unwrap();
            assert_eq!(
                v.verdict(),
                &Verdict::Ineligible(IneligibleReason::InvalidNumeric),
                "{stats:?}"
            );
        }
    }
}

#[test]
fn uncorroborated_and_ineligible_pass_through() {
    let u = run(&vote(
        Verdict::Uncorroborated,
        vec![],
        Some((f64::NAN, 1.0)),
    ))
    .unwrap();
    assert_eq!(u.verdict(), &Verdict::Uncorroborated);
    for reason in [
        IneligibleReason::ClockQualityInvalid,
        IneligibleReason::LagTransition,
        IneligibleReason::Unrecognised(weftos_sensor_health::CauseSlug::new("future")),
    ] {
        let i = run(&vote(
            Verdict::Ineligible(reason.clone()),
            good_rigs(),
            None,
        ))
        .unwrap();
        assert_eq!(i.verdict(), &Verdict::Ineligible(reason));
    }
}

#[test]
fn absent_stats_are_attested_and_flagged() {
    let ok = run(&vote(Verdict::Contradicted, good_rigs(), None)).unwrap();
    assert_eq!(ok.verdict(), &Verdict::Contradicted);
    assert!(ok.stats_absent());
}

#[test]
fn validation_never_upgrades() {
    // A downgraded vote can never come out eligible, whatever the stats say.
    let rigs = vec![rig("r1", RigStatus::Known, 1)];
    for verdict in [Verdict::Supported, Verdict::Contradicted] {
        let stats = if verdict == Verdict::Supported {
            (1.0, 1.0)
        } else {
            (50.0, 1.0)
        };
        let v = run(&vote(verdict, rigs.clone(), Some(stats))).unwrap();
        assert_eq!(v.verdict(), &Verdict::Uncorroborated);
    }
}

#[test]
fn custom_gate_is_honoured() {
    let cfg = TrackerConfig::builder().chi2_gate(4.0).build().unwrap();
    let v = vote(Verdict::Contradicted, good_rigs(), Some((5.0, 1.0)));
    assert_eq!(
        v.validate(&cfg, &independence()).unwrap().verdict(),
        &Verdict::Contradicted
    );
}
