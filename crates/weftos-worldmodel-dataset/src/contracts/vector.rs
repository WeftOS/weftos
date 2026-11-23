//! `compensated_vector`: what a node shares after local compensation (ADR-111 amendment, C14).

use super::field::{Check, Fields, id_of, label_of};
use super::payload;
use super::{Class, Rejection};

const KINDS: [&str; 4] = [
    "presence",
    "position",
    "direction_power",
    "covariance_sketch",
];
const MAX_INPUTS: usize = 32;
const MAX_RIGS: usize = 64;

fn shape(msg: impl Into<String>) -> Rejection {
    Rejection::new(Class::Shape, msg)
}

pub(super) fn check(f: &Fields<'_>) -> Check<()> {
    let prov = f.object("provenance")?;
    if prov.one_of("proof", &["MEASURED", "CODE", "SYNTHETIC"])? != "CODE" {
        return Err(shape(
            "a compensated vector is derived: provenance.proof must be CODE",
        ));
    }
    f.one_of(
        "uncertainty_basis",
        &["position_rms", "bearing_at_range", "node_pose"],
    )?;
    f.label("modality", 64)?;
    f.uint("evidence_level", 5)?;
    f.id("pose_ref")?;
    check_time(f)?;
    check_inputs(f)?;
    check_verdict(&f.object("verdict")?)?;
    check_phase(f)?;
    for key in ["contradiction_flags", "tags"] {
        let max = if key == "tags" { 128 } else { 64 };
        for item in f.array_opt(key, 16)?.unwrap_or_default() {
            label_of(item, key, max)?;
        }
    }
    let kind = f.one_of("payload_kind", &KINDS)?;
    payload::check(kind, &f.object("payload")?)
}

fn check_time(f: &Fields<'_>) -> Check<()> {
    let source = f.one_of(
        "time_source",
        &["gps_pps", "ntp", "parent_clock_correction", "free_running"],
    )?;
    f.num_pos("time_sigma_ns", 1e12)?;
    let clock_ref = f.id_opt("clock_ref")?;
    match (source, clock_ref) {
        ("parent_clock_correction", None) => {
            return Err(shape("`clock_ref` is required for parent_clock_correction"));
        }
        ("free_running", Some(_)) => {
            return Err(shape("`clock_ref` is not allowed for free_running"));
        }
        _ => {}
    }
    if let Some(q) = f.object_opt("clock_quality")? {
        q.num_in("offset_stdev_us", 0.0, 1e9)?;
        q.num_in("age_us", 0.0, 1e15)?;
        q.boolean("valid")?;
    }
    Ok(())
}

fn check_inputs(f: &Fields<'_>) -> Check<()> {
    let inputs = f.array("inputs", MAX_INPUTS)?;
    if inputs.is_empty() {
        return Err(shape("`inputs` must list at least one input receipt"));
    }
    for item in inputs {
        id_of(item, "inputs")?;
    }
    let retained = f.boolean("raw_retained")?;
    match (retained, f.id_opt("raw_receipt")?) {
        (true, None) => Err(shape("`raw_receipt` is required when raw_retained is true")),
        (false, Some(_)) => Err(shape(
            "`raw_receipt` is not allowed when raw_retained is false",
        )),
        _ => Ok(()),
    }
}

fn check_verdict(v: &Fields<'_>) -> Check<()> {
    let status = v.one_of(
        "status",
        &["supported", "contradicted", "uncorroborated", "ineligible"],
    )?;
    let reason = v.slug_opt("reason")?;
    if (status == "ineligible") != reason.is_some() {
        return Err(shape(
            "`verdict.reason` is required exactly when status is ineligible",
        ));
    }
    let rigs = v.array_opt("rigs", MAX_RIGS)?.unwrap_or_default();
    for rig in rigs {
        id_of(rig, "verdict.rigs")?;
    }
    let eligible = matches!(status, "supported" | "contradicted");
    if eligible && rigs.is_empty() {
        return Err(shape("a supported or contradicted verdict names its rigs"));
    }
    let chi2 = v.num_in_opt("reduced_chi2", 0.0, 1e9)?;
    if eligible && chi2.is_none() {
        return Err(shape(
            "a supported or contradicted verdict carries `reduced_chi2`",
        ));
    }
    v.num_in_opt("window_reduced_chi2", 0.0, 1e9)?;
    v.one_of_opt(
        "action",
        &["accept", "predict_only", "reject", "abstain", "recalibrate"],
    )?;
    v.num_in_opt("variance_scale", 1.0, 1e6)?;
    Ok(())
}

fn check_phase(f: &Fields<'_>) -> Check<()> {
    let mode = f.one_of_opt(
        "phase_fusion",
        &["coherent", "single_node", "amplitude_only"],
    )?;
    let reference = f.id_opt("phase_reference")?;
    let reason = f.one_of_opt(
        "non_coherent_reason",
        &[
            "phase_unavailable",
            "independent_clocks",
            "mixed_references",
        ],
    )?;
    let ok = match mode {
        Some("coherent") => reference.is_some() && reason.is_none(),
        Some("amplitude_only") => reference.is_none() && reason.is_some(),
        Some(_) => reference.is_none() && reason.is_none(),
        None => reference.is_none() && reason.is_none(),
    };
    if ok {
        Ok(())
    } else {
        Err(shape(
            "`phase_reference` goes with coherent, `non_coherent_reason` with amplitude_only, \
             and neither without `phase_fusion`",
        ))
    }
}
