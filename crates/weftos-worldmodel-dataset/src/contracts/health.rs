//! `sensor_health`: the periodic per-sensor self-health record (ADR-111 amendment, C14).
//!
//! The body is the C5 `SensorHealthRecord` serde shape, flat beside the envelope, so a consumer
//! restores a tracker by dropping the envelope fields and deserialising the rest.

use serde_json::Value;

use super::field::{Check, Fields, id_of, label_of};
use super::{Class, EffectiveState, Rejection};

const HEALTH: [&str; 4] = ["clear", "watching", "probation", "persistent"];
/// The one cause slug a C5 writer emits, and the only one a C5 reader recognises.
const RECOGNISED_CAUSE: &str = "persistent_contradiction";
/// Soft-cause precedence, highest first (ADR-302 Amendment 1).
const SOFT_PRECEDENCE: [&str; 5] = [
    "moderate_drift",
    "persistent_contradiction",
    "contradiction",
    "low_signal_quality",
    "elevated_uncertainty",
];
/// The closed `common-cause:<kind>:<group>` kinds (ADR-302 Amendment 1 section 6).
const KINDS: [&str; 8] = [
    "board", "power", "clock", "tx", "thermal", "mount", "host", "bus",
];
const MAX_TAGS: usize = 16;
const U32_MAX: u64 = u32::MAX as u64;
const I64_MAX: u64 = i64::MAX as u64;

fn shape(msg: impl Into<String>) -> Rejection {
    Rejection::new(Class::Shape, msg)
}

fn range(msg: impl Into<String>) -> Rejection {
    Rejection::new(Class::Range, msg)
}

fn text(msg: impl Into<String>) -> Rejection {
    Rejection::new(Class::Text, msg)
}

/// An array entry that must itself be an object.
fn entry<'a>(v: &'a Value, what: &str) -> Check<Fields<'a>> {
    v.as_object()
        .map(Fields::new)
        .ok_or_else(|| shape(format!("`{what}` entry is not an object")))
}

pub(super) fn check(f: &Fields<'_>) -> Check<EffectiveState> {
    let prov = f.object("provenance")?;
    if prov.one_of("proof", &["MEASURED", "CODE", "SYNTHETIC"])? != "CODE" {
        return Err(shape(
            "a health record is derived: provenance.proof must be CODE",
        ));
    }
    f.uint("seq", u64::MAX)?;
    let at_ms = f.uint("at_ms", I64_MAX)?;
    let t_ns = f.uint("t_ns", u64::MAX)?;
    if u128::from(at_ms) * 1_000_000 != u128::from(t_ns) {
        return Err(range("`t_ns` must equal `at_ms` x 1e6"));
    }
    f.id("sensor")?;
    let state = f.label("state", 64)?;
    let cause = f.label_opt("cause", 64)?;
    f.one_of("health", &HEALTH)?;
    if let Some(evidence) = f.object_opt("evidence")? {
        check_evidence(&evidence, cause)?;
    }
    if let Some(flags) = f.object_opt("flags")? {
        check_flags(&flags)?;
    }
    if let Some(warning) = f.object_opt("warning")? {
        for item in warning.array("producers", 32)? {
            id_of(item, "warning.producers")?;
        }
        warning.one_of("worst", &HEALTH)?;
    }
    for item in f.array_opt("lanes", 32)?.unwrap_or_default() {
        let lane = entry(item, "lanes")?;
        lane.id("producer")?;
        group_label(&lane)?;
        lane.one_of("health", &HEALTH)?;
    }
    for tag in f.array_opt("tags", MAX_TAGS)?.unwrap_or_default() {
        label_of(tag, "tags", 128)?;
    }
    for tag in f
        .array_opt("common_cause_tags", MAX_TAGS)?
        .unwrap_or_default()
    {
        common_cause_tag(label_of(tag, "common_cause_tags", 128)?)?;
    }
    Ok(effective_state(state, cause))
}

/// What a reader must act on: unrecognised states and causes are at least Degraded, never Known.
fn effective_state(state: &str, cause: Option<&str>) -> EffectiveState {
    let base = match state {
        "known" => EffectiveState::Known,
        "unknown" => EffectiveState::Unknown,
        _ => EffectiveState::Degraded,
    };
    match (base, cause) {
        (EffectiveState::Known, Some(c)) if c != RECOGNISED_CAUSE => EffectiveState::Degraded,
        (other, _) => other,
    }
}

fn check_flags(flags: &Fields<'_>) -> Check<()> {
    for key in [
        "restored",
        "no_persisted_state",
        "rig_suspended",
        "below_group_floor",
        "rescore_incomplete",
        "untagged_notice_emitted",
    ] {
        flags.boolean_opt(key)?;
    }
    flags.uint_opt("probation_started", I64_MAX)?;
    Ok(())
}

/// `untagged`, `linked`, or `<kind>:<group>` as `GroupLabel` writes it.
fn group_label(owner: &Fields<'_>) -> Check<()> {
    let label = owner.label("group", 128)?;
    if matches!(label, "untagged" | "linked") {
        return Ok(());
    }
    let (kind, group) = label
        .split_once(':')
        .ok_or_else(|| text("`group` is not `<kind>:<group>`"))?;
    kind_and_group(kind, group)
}

fn kind_and_group(kind: &str, group: &str) -> Check<()> {
    if !KINDS.contains(&kind) {
        return Err(shape(format!(
            "common-cause kind {kind:?} is not one of {KINDS:?}"
        )));
    }
    let ok = !group.is_empty()
        && group.len() <= 96
        && group
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'/' | b'@' | b'-'));
    if ok {
        Ok(())
    } else {
        Err(text(
            "common-cause group must be 1 to 96 of [A-Za-z0-9._/@-]",
        ))
    }
}

fn common_cause_tag(tag: &str) -> Check<()> {
    let rest = tag
        .strip_prefix("common-cause:")
        .ok_or_else(|| text("tag must start with `common-cause:`"))?;
    let (kind, group) = rest
        .split_once(':')
        .ok_or_else(|| text("tag must be `common-cause:<kind>:<group>`"))?;
    kind_and_group(kind, group)
}

fn check_evidence(e: &Fields<'_>, cause: Option<&str>) -> Check<()> {
    e.id("sensor")?;
    let start = e.num_in("window_start_ms", 0.0, I64_MAX as f64)?;
    let end = e.num_in("window_end_ms", 0.0, I64_MAX as f64)?;
    if end < start {
        return Err(range("evidence window ends before it starts"));
    }
    let eligible = e.uint("eligible", U32_MAX)?;
    if e.uint("contradicted", U32_MAX)? > eligible {
        return Err(range("`contradicted` exceeds `eligible`"));
    }
    let buckets_hit = e.uint("buckets_hit", U32_MAX)?;
    for rig in e.array("rigs", 64)? {
        id_of(rig, "rigs")?;
    }
    e.num_in_opt("median_innovation_reduced_chi2", 0.0, 1e9)?;
    check_thresholds(&e.object("thresholds")?, buckets_hit)?;
    e.one_of_opt("trigger", &["entered", "failed_probation", "fan_out"])?;
    for item in e.array_opt("producers", 64)?.unwrap_or_default() {
        let share = entry(item, "producers")?;
        share.id("producer")?;
        group_label(&share)?;
        let votes = share.uint("votes", U32_MAX)?;
        if share.uint("contradicted", U32_MAX)? > votes {
            return Err(range("producer `contradicted` exceeds `votes`"));
        }
    }
    for rig in e.array_opt("suspended_rigs", 64)?.unwrap_or_default() {
        id_of(rig, "suspended_rigs")?;
    }
    for pair in e.array_opt("demoted_pairs", 32)?.unwrap_or_default() {
        match pair.as_array().map(Vec::as_slice) {
            Some([a, b]) => {
                id_of(a, "demoted_pairs")?;
                id_of(b, "demoted_pairs")?;
            }
            _ => return Err(shape("`demoted_pairs` entry is not a pair of ids")),
        }
    }
    for key in [
        "rigs_truncated",
        "suspended_rigs_truncated",
        "demoted_pairs_truncated",
    ] {
        e.uint_opt(key, U32_MAX)?;
    }
    check_soft_causes(e, cause)
}

fn check_thresholds(t: &Fields<'_>, buckets_hit: u64) -> Check<()> {
    t.num_pos("chi2_gate", 1e6)?;
    t.num_in("p_enter", 0.0, 1.0)?;
    t.num_in("p_exit", 0.0, 1.0)?;
    t.uint("min_eligible", U32_MAX)?;
    let buckets = t.uint("buckets", U32_MAX)?;
    let min_buckets = t.uint("min_buckets", U32_MAX)?;
    if buckets == 0 || min_buckets > buckets || buckets_hit > buckets {
        return Err(range(
            "need buckets >= 1, min_buckets <= buckets and buckets_hit <= buckets",
        ));
    }
    t.uint("enter_window_ms", 1_000_000_000_000)?;
    t.uint("recover_window_ms", 1_000_000_000_000)?;
    Ok(())
}

/// `cause` is the highest-precedence soft cause among `soft_causes`, when all are known slugs.
fn check_soft_causes(e: &Fields<'_>, cause: Option<&str>) -> Check<()> {
    let mut slugs = Vec::new();
    for item in e.array_opt("soft_causes", MAX_TAGS)?.unwrap_or_default() {
        slugs.push(label_of(item, "soft_causes", 64)?);
    }
    let rank = |s: &str| SOFT_PRECEDENCE.iter().position(|p| *p == s);
    if slugs.is_empty() || slugs.iter().any(|s| rank(s).is_none()) {
        return Ok(());
    }
    let best = slugs.iter().min_by_key(|s| rank(s)).copied();
    match (cause, best) {
        (Some(c), Some(b)) if c != b => Err(shape(format!(
            "`cause` {c:?} is not the highest-precedence soft cause {b:?}"
        ))),
        (None, Some(_)) => Err(shape("`cause` is missing but soft causes matched")),
        _ => Ok(()),
    }
}
