//! Wire shapes: unknown slugs, unknown fields, pinned field names.
#![cfg(feature = "serde")]

use serde_json::{Value, json};
use weftos_sensor_health::{
    CauseSlug, ContradictionHealth, ContradictionVote, DomainStateKind, EvidenceLevel, HealthCause,
    IneligibleReason, LaneWarning, PersistentContradictionEvidence, ProducerId, SensorHealthRecord,
    SensorId, Verdict,
};

fn evidence_json() -> Value {
    json!({
        "sensor": "co2-1",
        "window_start_ms": 1000,
        "window_end_ms": 301000,
        "eligible": 40,
        "contradicted": 30,
        "buckets_hit": 4,
        "rigs": ["r1", "r2"],
        "median_innovation_reduced_chi2": 21.5,
        "thresholds": {
            "chi2_gate": 9.0, "p_enter": 0.5, "p_exit": 0.1, "min_eligible": 20,
            "buckets": 5, "min_buckets": 3, "enter_window_ms": 300000, "recover_window_ms": 600000
        },
        "trigger": "failed_probation",
        "producers": [{"producer": "weftos.compensator", "group": 0, "votes": 40, "contradicted": 30}],
        "suspended_rigs": [],
        "demoted_pairs": [["r1", "r2"]],
        "soft_causes": ["soft_one"]
    })
}

fn record_json() -> Value {
    json!({
        "seq": 7, "at_ms": 5000, "sensor": "co2-1", "state": "degraded",
        "cause": "persistent_contradiction", "health": "persistent",
        "evidence": evidence_json(),
        "flags": {"restored": true, "no_persisted_state": false, "rig_suspended": false, "probation_started": null, "rescore_incomplete": false}
    })
}

#[test]
fn unknown_cause_slug_is_kept_raw_degraded_and_round_trips() {
    let cause: HealthCause = serde_json::from_value(json!("future_cause_v9")).unwrap();
    assert_eq!(
        cause,
        HealthCause::Unrecognised(CauseSlug::new("future_cause_v9"))
    );
    assert!(cause.is_unrecognised());
    assert_eq!(
        serde_json::to_value(&cause).unwrap(),
        json!("future_cause_v9")
    );
    let known: HealthCause = serde_json::from_value(json!("persistent_contradiction")).unwrap();
    assert_eq!(known, HealthCause::PersistentContradiction);
    assert_eq!(
        serde_json::to_value(&known).unwrap(),
        json!("persistent_contradiction")
    );

    // A record carrying it reads as at least Degraded even if its state claims Known.
    let mut rec = record_json();
    rec["state"] = json!("known");
    rec["cause"] = json!("future_cause_v9");
    let parsed: SensorHealthRecord = serde_json::from_value(rec).unwrap();
    assert_eq!(parsed.effective_state(), DomainStateKind::Degraded);
    assert_eq!(
        serde_json::to_value(&parsed).unwrap()["cause"],
        json!("future_cause_v9")
    );
}

#[test]
fn unknown_state_string_is_degraded_never_known() {
    let mut rec = record_json();
    rec["state"] = json!("quarantined");
    let parsed: SensorHealthRecord = serde_json::from_value(rec).unwrap();
    assert_eq!(
        parsed.state,
        DomainStateKind::Unrecognised("quarantined".into())
    );
    assert_eq!(parsed.effective_state(), DomainStateKind::Degraded);
    assert_eq!(
        serde_json::to_value(&parsed).unwrap()["state"],
        json!("quarantined")
    );
}

#[test]
fn unknown_extra_fields_are_ignored() {
    let mut ev = evidence_json();
    ev["added_in_v2"] = json!({"anything": [1, 2, 3]});
    ev["thresholds"]["new_threshold"] = json!(1);
    let parsed: PersistentContradictionEvidence = serde_json::from_value(ev).unwrap();
    assert_eq!(parsed.eligible, 40);

    let mut rec = record_json();
    rec["future_field"] = json!("x");
    rec["flags"]["future_flag"] = json!(true);
    assert!(serde_json::from_value::<SensorHealthRecord>(rec).is_ok());

    let vote = json!({
        "sensor": "t", "at": 1, "producer": "p", "verdict": "supported", "target_level": 1, "extra": 5
    });
    assert!(serde_json::from_value::<ContradictionVote>(vote).is_ok());
}

#[test]
fn evidence_field_names_are_pinned() {
    let parsed: PersistentContradictionEvidence = serde_json::from_value(evidence_json()).unwrap();
    let out = serde_json::to_value(&parsed).unwrap();
    let obj = out.as_object().unwrap();
    for name in [
        "sensor",
        "window_start_ms",
        "window_end_ms",
        "eligible",
        "contradicted",
        "buckets_hit",
        "rigs",
        "median_innovation_reduced_chi2",
        "thresholds",
        "trigger",
        "producers",
        "suspended_rigs",
        "demoted_pairs",
        "soft_causes",
    ] {
        assert!(obj.contains_key(name), "missing evidence field {name}");
    }
    assert_eq!(
        obj.len(),
        14,
        "unexpected evidence fields: {:?}",
        obj.keys().collect::<Vec<_>>()
    );
    assert_eq!(out, evidence_json());
}

#[test]
fn old_evidence_without_extras_still_reads() {
    let mut ev = evidence_json();
    for k in [
        "trigger",
        "producers",
        "suspended_rigs",
        "demoted_pairs",
        "soft_causes",
    ] {
        ev.as_object_mut().unwrap().remove(k);
    }
    let parsed: PersistentContradictionEvidence = serde_json::from_value(ev).unwrap();
    assert!(parsed.producers.is_empty());
}

#[test]
fn record_round_trips_and_omits_empty_warning() {
    let parsed: SensorHealthRecord = serde_json::from_value(record_json()).unwrap();
    assert_eq!(parsed.health, ContradictionHealth::Persistent);
    assert_eq!(parsed.effective_state(), DomainStateKind::Degraded);
    let out = serde_json::to_value(&parsed).unwrap();
    assert!(out.get("warning").is_none());
    assert_eq!(out, record_json());
}

#[test]
fn record_carries_a_lane_warning() {
    let mut rec = record_json();
    rec["state"] = json!("known");
    rec["health"] = json!("watching");
    rec["warning"] = json!({"producers": ["ruview.source_fusion"], "worst": "persistent"});
    let parsed: SensorHealthRecord = serde_json::from_value(rec.clone()).unwrap();
    assert_eq!(
        parsed.warning,
        Some(LaneWarning {
            producers: vec![ProducerId::new("ruview.source_fusion").unwrap()],
            worst: ContradictionHealth::Persistent
        })
    );
    assert_eq!(
        serde_json::to_value(&parsed).unwrap()["warning"],
        rec["warning"]
    );
}

#[test]
fn ineligible_reasons_round_trip_with_unknown_kept() {
    let v: Verdict = serde_json::from_value(json!({"ineligible": "lag_transition"})).unwrap();
    assert_eq!(v, Verdict::Ineligible(IneligibleReason::LagTransition));
    let odd: Verdict = serde_json::from_value(json!({"ineligible": "brand_new_reason"})).unwrap();
    assert_eq!(
        odd,
        Verdict::Ineligible(IneligibleReason::Unrecognised(CauseSlug::new(
            "brand_new_reason"
        )))
    );
    assert_eq!(
        serde_json::to_value(&odd).unwrap(),
        json!({"ineligible": "brand_new_reason"})
    );
}

#[test]
fn vote_round_trips() {
    let raw = json!({
        "sensor": "t", "at": 42, "producer": "p", "verdict": "contradicted", "target_level": 2,
        "rigs": [{"sensor": "r1", "status": "known", "level": 2}],
        "stats": {"innovation_reduced_chi2": 12.0, "rig_agreement_reduced_chi2": 1.0},
        "residuals": [{"rig": "r1", "standardized": 0.5}]
    });
    let vote: ContradictionVote = serde_json::from_value(raw.clone()).unwrap();
    assert_eq!(vote.rigs().len(), 1);
    assert_eq!(vote.target_level(), EvidenceLevel::new(2).unwrap());
    assert_eq!(serde_json::to_value(&vote).unwrap(), raw);
}

#[test]
fn invalid_ids_and_levels_are_rejected_on_read() {
    assert!(serde_json::from_value::<SensorId>(json!("")).is_err());
    assert!(serde_json::from_value::<EvidenceLevel>(json!(4)).is_err());
    assert!(serde_json::from_value::<EvidenceLevel>(json!(3)).is_ok());
}

#[test]
fn health_serialises_as_snake_case() {
    for (h, s) in [
        (ContradictionHealth::Clear, "clear"),
        (ContradictionHealth::Watching, "watching"),
        (ContradictionHealth::Probation, "probation"),
        (ContradictionHealth::Persistent, "persistent"),
    ] {
        assert_eq!(serde_json::to_value(h).unwrap(), json!(s));
    }
}
