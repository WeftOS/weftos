//! The ADR-111 section 1.1 envelope, with the manifest's reason classes.

use serde_json::Value;

use super::field::{Check, Fields, id_of, num_of};
use super::{Class, Rejection};
use crate::evidence::KNOWN_TYPES;

/// Longest accepted line, in bytes (ADR-111 section 1).
pub const MAX_LINE_BYTES: usize = crate::evidence::MAX_LINE_BYTES;

/// Parse a line and check the envelope. Returns the value and its record type.
pub(super) fn parse(line: &str) -> Check<(Value, String)> {
    let line = line.trim_end_matches(['\n', '\r']);
    if line.len() > MAX_LINE_BYTES {
        return Err(Rejection::new(
            Class::Size,
            format!("line is {} bytes, limit {MAX_LINE_BYTES}", line.len()),
        ));
    }
    let value: Value = serde_json::from_str(line)
        .map_err(|e| Rejection::new(Class::Shape, format!("invalid JSON: {e}")))?;
    let obj = value
        .as_object()
        .ok_or_else(|| Rejection::new(Class::Shape, "line is not a JSON object"))?;
    let f = Fields::new(obj);
    match f.opt("schema").and_then(Value::as_str) {
        Some("spatial.evidence.v1") => {}
        Some(_) => {
            return Err(Rejection::new(
                Class::Version,
                "schema is not spatial.evidence.v1",
            ));
        }
        None => return Err(Rejection::new(Class::Version, "schema is required")),
    }
    let kind = f
        .req("type")?
        .as_str()
        .ok_or_else(|| Rejection::new(Class::Shape, "`type` is not a string"))?
        .to_owned();
    if !KNOWN_TYPES.contains(&kind.as_str()) {
        return Err(Rejection::new(
            Class::UnknownType,
            format!("unknown type {kind:?}"),
        ));
    }
    check_rest(&f)?;
    Ok((value, kind))
}

fn check_rest(f: &Fields<'_>) -> Check<()> {
    f.uint("t_ns", u64::MAX)?;
    f.one_of("frame", &["room_enu"])?;
    f.id("region")?;
    f.id("source_id")?;
    let u = num_of(f.req("uncertainty_m")?, "uncertainty_m")?;
    if !(u > 0.0 && u <= 100.0) {
        return Err(Rejection::new(
            Class::Range,
            "`uncertainty_m` outside (0, 100]",
        ));
    }
    let prov = f.object("provenance")?;
    id_of(prov.req("receipt")?, "provenance.receipt")?;
    id_of(prov.req("producer")?, "provenance.producer")?;
    prov.one_of("proof", &["MEASURED", "CODE", "SYNTHETIC"])?;
    Ok(())
}
