//! Conformance of the typed ADR-111 validator (`pose`, `compensated_vector`, `sensor_health`)
//! and the envelope against the manifest in `contracts/sensors/vectors`.
//!
//! Cases for the other record types are skipped here: `weftos-spatial-core` owns their rules.
//! Every valid vector is still run, since the envelope must accept all of them.

use serde_json::Value;
use std::path::{Path, PathBuf};
use weftos_worldmodel_dataset::contracts::{Checked, Class, EffectiveState, TYPED, validate_line};

fn vectors_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../contracts/sensors/vectors")
}

fn manifest() -> Value {
    serde_json::from_slice(&std::fs::read(vectors_dir().join("manifest.json")).unwrap()).unwrap()
}

fn read_line(file: &str) -> String {
    std::fs::read_to_string(vectors_dir().join(file)).unwrap()
}

/// The record `type` of a vector line, when the line parses far enough to say.
fn type_of(line: &str) -> Option<String> {
    let v: Value = serde_json::from_str(line.trim_end()).ok()?;
    Some(v.get("type")?.as_str()?.to_owned())
}

/// Invalid cases whose fault is an envelope field. The coordinate bound is per-type.
fn envelope_case(class: &str, file: &str) -> bool {
    let name = file.rsplit('/').next().unwrap_or(file);
    match class {
        "version" | "size" | "unknown_type" => true,
        _ => name.starts_with("env_") && name != "env_coord_too_far.jsonl",
    }
}

#[test]
fn typed_validator_agrees_with_the_manifest() {
    let manifest = manifest();
    let (mut ran, mut skipped) = (0u32, 0u32);
    let mut typed_valid = 0u32;
    let mut failures = Vec::new();
    for case in manifest["cases"].as_array().unwrap() {
        if case["kind"] != "evidence" {
            continue;
        }
        let file = case["file"].as_str().unwrap();
        let expect = case["expect"].as_str().unwrap();
        let class = case["class"].as_str().unwrap_or("");
        let line = read_line(file);
        let in_scope = expect == "valid"
            || envelope_case(class, file)
            || type_of(&line).is_some_and(|t| TYPED.contains(&t.as_str()));
        if !in_scope {
            skipped += 1;
            continue;
        }
        ran += 1;
        match (expect, validate_line(&line)) {
            ("valid", Ok(Checked::Typed { .. })) => typed_valid += 1,
            ("valid", Ok(_)) => {}
            ("valid", Err(e)) => failures.push(format!("{file}: rejected: {e}")),
            (_, Ok(_)) => failures.push(format!("{file}: accepted, expected [{class}]")),
            (_, Err(e)) if e.class().as_str() == class => {}
            (_, Err(e)) => failures.push(format!("{file}: expected [{class}], got {e}")),
        }
    }
    println!(
        "typed conformance: ran {ran}, skipped {skipped} (other types), typed valid {typed_valid}"
    );
    assert!(
        failures.is_empty(),
        "wrong verdicts:\n{}",
        failures.join("\n")
    );
    assert!(
        typed_valid >= 10,
        "too few typed valid vectors ran: {typed_valid}"
    );
    assert!(
        skipped > 0,
        "expected per-type cases of other types to be skipped"
    );
}

fn effective(file: &str) -> EffectiveState {
    match validate_line(&read_line(file)).unwrap() {
        Checked::Typed {
            effective_state: Some(s),
            ..
        } => s,
        other => panic!("{file}: expected a typed sensor_health, got {other:?}"),
    }
}

#[test]
fn unknown_cause_is_degraded_never_known() {
    let dir = "evidence/valid";
    assert_eq!(
        effective(&format!("{dir}/sensor_health_unknown_cause.jsonl")),
        EffectiveState::Degraded
    );
    assert_eq!(
        effective(&format!("{dir}/sensor_health_persistent.jsonl")),
        EffectiveState::Degraded
    );
    assert_eq!(
        effective(&format!("{dir}/sensor_health_clear.jsonl")),
        EffectiveState::Known
    );
}

#[test]
fn unrecognised_state_string_is_degraded() {
    let line = read_line("evidence/valid/sensor_health_clear.jsonl")
        .replace("\"state\":\"known\"", "\"state\":\"quarantined\"");
    match validate_line(&line).unwrap() {
        Checked::Typed {
            effective_state, ..
        } => assert_eq!(effective_state, Some(EffectiveState::Degraded)),
        other => panic!("{other:?}"),
    }
}

#[test]
fn rejection_reports_class_and_reason() {
    let e = validate_line("{\"schema\":\"spatial.evidence.v2\"}").unwrap_err();
    assert_eq!(e.class(), Class::Version);
    assert!(!e.reason().is_empty());
    assert!(e.to_string().starts_with("[version]"));
    assert_eq!(validate_line("not json").unwrap_err().class(), Class::Shape);
}

#[test]
fn types_without_typed_rules_get_the_envelope_check_only() {
    let line = read_line("evidence/valid/shell_measure.jsonl");
    assert!(matches!(
        validate_line(&line),
        Ok(Checked::EnvelopeOnly { kind }) if kind == "shell_measure"
    ));
}

#[test]
fn every_jsonl_example_in_the_adr_is_accepted() {
    let adr = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../docs/adr/adr-111-sensor-evidence-and-readings-contracts.md");
    let text = std::fs::read_to_string(adr).unwrap();
    let mut in_block = false;
    let mut checked = 0;
    for line in text.lines() {
        match (in_block, line.trim_end()) {
            (false, "```jsonl") => in_block = true,
            (true, "```") => in_block = false,
            (true, l) if !l.is_empty() => {
                if let Err(e) = validate_line(l) {
                    panic!("ADR example rejected: {e}\n{l}");
                }
                checked += 1;
            }
            _ => {}
        }
    }
    assert!(checked >= 6, "expected the ADR examples, found {checked}");
}
