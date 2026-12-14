//! Canonical JSON, JSONL lines and digests.
//!
//! Decision (owner, 2026-12-09): digests are taken over **canonical JSON** and transcript entries
//! are stored and exchanged as **JSONL**. No CBOR.
//!
//! Canonical form, version 1:
//! - object keys sorted by their UTF-8 bytes, at every depth;
//! - no insignificant whitespace;
//! - strings escaped exactly as `serde_json` escapes them (`"`, `\`, and control characters;
//!   no escaping of `/` or of non-ASCII);
//! - numbers are integers only (a float anywhere is an error), written in plain decimal;
//! - `null`, `true`, `false` as literals.
//!
//! A change to any of these rules changes digests, so it needs a major version bump
//! (`VERSIONING.md`).

use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use sha2::{Digest as _, Sha256};

use crate::ids::Digest;

/// A value that cannot be written in canonical form.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum CanonicalError {
    /// The value did not serialize to JSON.
    #[error("value does not serialize to JSON: {0}")]
    Json(#[from] serde_json::Error),
    /// The value holds a non-integer number; the schema uses integers only.
    #[error("non-integer number {0} has no canonical form")]
    NonInteger(String),
    /// A JSONL line held a newline or was empty.
    #[error("line {line}: {reason}")]
    Line {
        /// 1-based line number.
        line: usize,
        /// What was wrong.
        reason: String,
    },
}

/// Serializes `value` to canonical JSON.
///
/// # Errors
///
/// Fails if the value does not serialize or holds a float.
pub fn to_canonical_string<T: Serialize + ?Sized>(value: &T) -> Result<String, CanonicalError> {
    let v = serde_json::to_value(value)?;
    value_to_canonical(&v)
}

/// Writes an already-parsed JSON value in canonical form.
///
/// # Errors
///
/// Fails if the value holds a float.
pub fn value_to_canonical(v: &Value) -> Result<String, CanonicalError> {
    let mut out = String::new();
    write_value(v, &mut out)?;
    Ok(out)
}

fn write_value(v: &Value, out: &mut String) -> Result<(), CanonicalError> {
    match v {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Number(n) => {
            if n.is_f64() {
                return Err(CanonicalError::NonInteger(n.to_string()));
            }
            out.push_str(&n.to_string());
        }
        Value::String(s) => out.push_str(&serde_json::to_string(s)?),
        Value::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_value(item, out)?;
            }
            out.push(']');
        }
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort_unstable_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
            out.push('{');
            for (i, k) in keys.into_iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&serde_json::to_string(k)?);
                out.push(':');
                if let Some(item) = map.get(k) {
                    write_value(item, out)?;
                }
            }
            out.push('}');
        }
    }
    Ok(())
}

/// Whether `text` is exactly the canonical form of the JSON it holds.
#[must_use]
pub fn is_canonical(text: &str) -> bool {
    serde_json::from_str::<Value>(text)
        .ok()
        .and_then(|v| value_to_canonical(&v).ok())
        .is_some_and(|c| c == text)
}

/// SHA-256 over raw bytes.
#[must_use]
pub fn sha256(bytes: &[u8]) -> Digest {
    let out = Sha256::digest(bytes);
    let mut d = [0u8; 32];
    d.copy_from_slice(&out);
    Digest(d)
}

/// SHA-256 over the canonical JSON form of `value`.
///
/// # Errors
///
/// Fails if the value has no canonical form.
pub fn digest_of<T: Serialize + ?Sized>(value: &T) -> Result<Digest, CanonicalError> {
    Ok(sha256(to_canonical_string(value)?.as_bytes()))
}

/// One JSONL line: the canonical form of `value` followed by `\n`.
///
/// Canonical JSON never contains a raw newline (string newlines are escaped), so one value is
/// always one line.
///
/// # Errors
///
/// Fails if the value has no canonical form.
pub fn to_jsonl_line<T: Serialize + ?Sized>(value: &T) -> Result<String, CanonicalError> {
    let mut s = to_canonical_string(value)?;
    s.push('\n');
    Ok(s)
}

/// Parses JSONL text: one JSON value per non-empty line. A trailing newline is allowed.
///
/// # Errors
///
/// Fails on the first line that does not parse as `T`, naming the line.
pub fn parse_jsonl<T: DeserializeOwned>(text: &str) -> Result<Vec<T>, CanonicalError> {
    let body = text.strip_suffix('\n').unwrap_or(text);
    if body.is_empty() {
        return Ok(Vec::new());
    }
    body.split('\n')
        .enumerate()
        .map(|(i, line)| {
            if line.trim().is_empty() {
                return Err(CanonicalError::Line {
                    line: i + 1,
                    reason: "empty line".to_owned(),
                });
            }
            serde_json::from_str(line).map_err(|e| CanonicalError::Line {
                line: i + 1,
                reason: e.to_string(),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn keys_sort_at_every_depth_without_whitespace() {
        let v = json!({"b": 1, "a": {"z": [3, {"y": null, "x": true}], "c": "é/\n"}});
        assert_eq!(
            value_to_canonical(&v).expect("canonical"),
            r#"{"a":{"c":"é/\n","z":[3,{"x":true,"y":null}]},"b":1}"#
        );
    }

    #[test]
    fn floats_have_no_canonical_form() {
        assert!(value_to_canonical(&json!({"a": 1.5})).is_err());
        assert!(value_to_canonical(&json!({"a": -7})).is_ok());
    }

    #[test]
    fn digest_test_vector_is_stable() {
        // Version-1 canonical-form test vector. Changing it is a major version bump.
        let v = json!({"text": "hello", "agent": "bot-1"});
        let c = value_to_canonical(&v).expect("canonical");
        assert_eq!(c, r#"{"agent":"bot-1","text":"hello"}"#);
        assert_eq!(
            sha256(b"").to_string(),
            "sha256:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
    }

    #[test]
    fn jsonl_round_trips_and_names_bad_lines() {
        let items = vec![json!({"a": 1}), json!({"b": "x\ny"})];
        let text: String = items
            .iter()
            .map(|i| to_jsonl_line(i).expect("line"))
            .collect();
        assert_eq!(text.lines().count(), 2);
        let back: Vec<Value> = parse_jsonl(&text).expect("parse");
        assert_eq!(back, items);
        let err = parse_jsonl::<Value>("{\"a\":1}\nnot json\n").expect_err("bad line");
        assert!(err.to_string().starts_with("line 2"));
    }
}
