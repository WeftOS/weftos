//! The attribution rule and the per-tick vote, one rule per test.

mod gate_common;

use gate_common::{def, gate, known, one, reading, standard, tick, tick_at, verdict};
use weftos_compensator::gate::{Gate, GateConfig, GateError};
use weftos_sensor_health::{EvidenceLevel, RigStatus, Verdict};

/// A target reading that is far outside the rigs' consensus (reduced chi2 well above 9).
const FAR: f64 = 40.0;

#[test]
fn exactly_nine_is_supported_and_just_above_is_contradicted() {
    let two_rigs = &standard()[..3];
    let out = one(two_rigs, 24.5);
    assert_eq!(out.reduced_chi2, Some(9.0), "constructed to be exact");
    assert_eq!(verdict(&out), Verdict::Supported);
    assert_eq!(out.min_rig_level, None);

    let out = one(two_rigs, 24.6);
    assert!(out.reduced_chi2.unwrap() > 9.0);
    assert_eq!(verdict(&out), Verdict::Contradicted);
}

#[test]
fn contradicted_vote_carries_rigs_stats_residuals_and_provenance() {
    let out = one(&standard(), FAR);
    let vote = out.vote.as_ref().unwrap();
    assert_eq!(vote.verdict(), &Verdict::Contradicted);
    assert_eq!(vote.sensor().as_str(), "target");
    assert_eq!(vote.producer().as_str(), "weftos-compensator");
    assert_eq!(vote.at().get(), 0);
    assert_eq!(vote.target_level().get(), 1);
    assert_eq!(vote.rigs().len(), 3);
    assert!(vote.rigs().iter().all(|r| r.status == RigStatus::Known));
    assert_eq!(vote.residuals().len(), 3);
    let stats = vote.stats().unwrap();
    assert_eq!(stats.innovation_reduced_chi2, out.reduced_chi2.unwrap());
    assert_eq!(stats.rig_agreement_reduced_chi2, 0.0, "rigs read the same");
    assert_eq!(out.min_rig_level, Some(EvidenceLevel::new(1).unwrap()));
}

#[test]
fn untagged_rigs_cannot_corroborate() {
    let mut defs = standard();
    defs[2].tags.clear();
    defs[3].tags.clear();
    let out = one(&defs, FAR);
    assert_eq!(
        verdict(&out),
        Verdict::Uncorroborated,
        "only one tagged rig is left"
    );
    assert!(
        out.reduced_chi2.unwrap() > 9.0,
        "the estimate still sees the miss"
    );
}

#[test]
fn rigs_sharing_a_tag_count_as_one_rig() {
    let mut defs = standard();
    defs[2].tags = vec!["common-cause:board:r1".to_owned()];
    // rig1 and rig2 share board:r1, rig3 is independent: two rigs remain.
    let out = one(&defs, FAR);
    assert_eq!(verdict(&out), Verdict::Contradicted);
    assert_eq!(out.vote.as_ref().unwrap().rigs().len(), 2);

    // all three rigs share a board: one rig, not enough.
    defs[3].tags = vec!["common-cause:board:r1".to_owned()];
    let out = one(&defs, FAR);
    assert_eq!(verdict(&out), Verdict::Uncorroborated);
    assert_eq!(out.vote.as_ref().unwrap().rigs().len(), 1);
}

#[test]
fn a_rig_sharing_a_tag_with_the_target_is_not_a_rig() {
    let mut defs = standard();
    defs[1].tags = vec!["common-cause:board:t".to_owned()];
    let out = one(&defs, FAR);
    assert_eq!(verdict(&out), Verdict::Contradicted, "rig2 and rig3 remain");
    assert_eq!(out.vote.as_ref().unwrap().rigs().len(), 2);

    defs[2].tags = vec![
        "common-cause:power:t".to_owned(),
        "common-cause:board:t".to_owned(),
    ];
    let out = one(&defs, FAR);
    assert_eq!(verdict(&out), Verdict::Uncorroborated, "only rig3 remains");
}

#[test]
fn synthetic_rigs_are_not_rigs() {
    let mut defs = standard();
    defs[2].synthetic = true;
    defs[3].synthetic = true;
    assert_eq!(verdict(&one(&defs, FAR)), Verdict::Uncorroborated);
}

#[test]
fn degraded_or_unknown_rigs_are_not_rigs() {
    let defs = standard();
    let mut g = gate(&defs);
    let out = g
        .step(&tick_at(0, 4, FAR), |i| {
            if i >= 2 {
                RigStatus::Degraded
            } else {
                RigStatus::Known
            }
        })
        .remove(0);
    assert_eq!(verdict(&out), Verdict::Uncorroborated);

    let mut g = gate(&defs);
    let out = g
        .step(&tick_at(0, 4, FAR), |i| {
            if i == 3 {
                RigStatus::Unknown
            } else {
                RigStatus::Known
            }
        })
        .remove(0);
    assert_eq!(
        verdict(&out),
        Verdict::Contradicted,
        "two Known rigs remain"
    );
}

#[test]
fn rigs_that_disagree_do_not_contradict() {
    let defs = standard();
    let mut g = gate(&defs);
    // rig1 20, rig2 30: difference 10, variance 8, reduced chi2 12.5 > 9.
    let t = tick(
        0,
        vec![
            reading(0, FAR),
            reading(1, 20.0),
            reading(2, 30.0),
            reading(3, 25.0),
        ],
    );
    let out = g.step(&t, known).remove(0);
    assert_eq!(verdict(&out), Verdict::Uncorroborated);
    let stats = out.vote.as_ref().unwrap().stats().unwrap();
    assert!(stats.rig_agreement_reduced_chi2 > 9.0);
}

#[test]
fn rigs_of_lower_evidence_level_do_not_contradict() {
    let mut defs = standard();
    defs[0].evidence_level = 2;
    assert_eq!(verdict(&one(&defs, FAR)), Verdict::Uncorroborated);
    for d in &mut defs[1..] {
        d.evidence_level = 2;
    }
    let out = one(&defs, FAR);
    assert_eq!(verdict(&out), Verdict::Contradicted);
    assert_eq!(out.min_rig_level, Some(EvidenceLevel::new(2).unwrap()));
}

#[test]
fn rigs_in_another_zone_or_quantity_are_ignored() {
    let mut defs = standard();
    defs[2].zone = "other".to_owned();
    defs[3].zone = "other".to_owned();
    let out = one(&defs, FAR);
    assert_eq!(verdict(&out), Verdict::Uncorroborated);
    assert_eq!(out.vote.as_ref().unwrap().rigs().len(), 1);
}

#[test]
fn a_rig_without_a_reading_is_not_fresh() {
    let defs = standard();
    let mut g = gate(&defs);
    let t = tick(0, vec![reading(0, FAR), reading(1, 20.0), reading(2, 20.0)]);
    assert_eq!(verdict(&g.step(&t, known).remove(0)), Verdict::Contradicted);
    let t = tick(1000, vec![reading(0, FAR), reading(1, 20.0)]);
    assert_eq!(
        verdict(&g.step(&t, known).remove(0)),
        Verdict::Uncorroborated
    );
}

#[test]
fn an_untagged_target_can_still_be_contradicted() {
    let mut defs = standard();
    defs[0].tags.clear();
    assert_eq!(verdict(&one(&defs, FAR)), Verdict::Contradicted);
}

#[test]
fn csi_target_with_only_csi_rigs_is_never_contradicted() {
    let mut defs = standard();
    for d in &mut defs {
        d.tags.push("sensor-class:csi".to_owned());
    }
    let out = one(&defs, FAR);
    assert_eq!(verdict(&out), Verdict::Uncorroborated);

    // One non-CSI rig is enough to lift the rule.
    defs[1].tags.retain(|t| t != "sensor-class:csi");
    assert_eq!(verdict(&one(&defs, FAR)), Verdict::Contradicted);

    // A non-CSI target is judged normally even against CSI rigs.
    let mut defs = standard();
    for d in &mut defs[1..] {
        d.tags.push("sensor-class:csi".to_owned());
    }
    assert_eq!(verdict(&one(&defs, FAR)), Verdict::Contradicted);
}

#[test]
fn csi_rule_can_be_disabled() {
    let mut defs = standard();
    for d in &mut defs {
        d.tags.push("sensor-class:csi".to_owned());
    }
    let cfg = GateConfig {
        csi_tag: None,
        ..GateConfig::default()
    };
    let mut g = Gate::new(&defs, cfg).unwrap();
    let out = g.step(&tick_at(0, 4, FAR), known).remove(0);
    assert_eq!(verdict(&out), Verdict::Contradicted);
}

#[test]
fn supported_when_within_edge_even_with_no_rigs() {
    let defs = vec![def("target", 0.5, &[], 1), def("other", 2.0, &[], 1)];
    let mut g = gate(&defs);
    let out = g.step(&tick_at(0, 2, 20.2), known).remove(0);
    assert_eq!(verdict(&out), Verdict::Supported);
    assert!(out.vote.as_ref().unwrap().rigs().is_empty());
}

#[test]
fn no_estimate_pool_gives_uncorroborated_without_stats() {
    let defs = vec![def("alone", 0.5, &["common-cause:board:a"], 1)];
    let mut g = gate(&defs);
    let out = g.step(&tick(0, vec![reading(0, 20.0)]), known).remove(0);
    assert_eq!(verdict(&out), Verdict::Uncorroborated);
    assert_eq!(out.nis, None);
    assert!(out.vote.unwrap().stats().is_none());
}

#[test]
fn producer_tags_are_attached_only_when_configured() {
    let defs = standard();
    let out = one(&defs, FAR);
    assert!(out.vote.unwrap().producer_tags().is_none());

    let cfg = GateConfig {
        producer_tags: vec!["common-cause:host:compensator-1".to_owned()],
        ..GateConfig::default()
    };
    let mut g = Gate::new(&defs, cfg).unwrap();
    let vote = g.step(&tick_at(0, 4, FAR), known).remove(0).vote.unwrap();
    assert_eq!(vote.producer_tags().unwrap().groups().len(), 1);
}

#[test]
fn construction_rejects_bad_definitions() {
    let ok = standard();
    let mut dup = ok.clone();
    dup[1].id = "target".to_owned();
    assert!(matches!(
        Gate::new(&dup, GateConfig::default()),
        Err(GateError::Sensor { sensor: 1, .. })
    ));

    let mut bad = ok.clone();
    bad[0].sigma = vec![0.0];
    assert!(matches!(
        Gate::new(&bad, GateConfig::default()),
        Err(GateError::Sensor { sensor: 0, .. })
    ));

    let mut bad = ok.clone();
    bad[0].scale = vec![0.0];
    assert!(Gate::new(&bad, GateConfig::default()).is_err());

    let mut bad = ok.clone();
    bad[0].evidence_level = 9;
    assert!(matches!(
        Gate::new(&bad, GateConfig::default()),
        Err(GateError::Id { .. })
    ));

    let mut bad = ok.clone();
    bad[0].tags = vec!["common-cause:nonsense:x".to_owned()];
    assert!(matches!(
        Gate::new(&bad, GateConfig::default()),
        Err(GateError::Tag { .. })
    ));

    let cfg = GateConfig {
        window_len: 0,
        ..GateConfig::default()
    };
    assert!(matches!(Gate::new(&ok, cfg), Err(GateError::Config(_))));
}

/// The gate's default CSI marker is the tag the fixtures put on CSI sensors.
#[test]
fn default_csi_tag_matches_the_fixture_tag() {
    assert_eq!(
        weftos_compensator::gate::DEFAULT_CSI_TAG,
        weftos_compensator::fixture::CSI_CLASS_TAG
    );
}
