//! SenML (RFC 8428) pack validation and wall-clock stamping.
//!
//! The MCU has no wall clock: its base time `bt` is uptime seconds. The host
//! replaces the first record's `bt` with the host UNIX time and appends a
//! `mcu_uptime` record carrying the original value.

use serde_json::{Map, Value, json};

/// Largest accepted pack, in bytes.
pub const MAX_PACK_BYTES: usize = 16 * 1024;

/// Why a pack was rejected.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SenmlError {
    TooLarge(usize),
    NotJson(String),
    NotArray,
    Empty,
    RecordNotObject(usize),
    MissingBaseName,
    BadBaseTime,
}

impl std::fmt::Display for SenmlError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::TooLarge(n) => write!(f, "pack is {n} bytes (max {MAX_PACK_BYTES})"),
            Self::NotJson(e) => write!(f, "pack is not JSON: {e}"),
            Self::NotArray => write!(f, "pack is not a JSON array"),
            Self::Empty => write!(f, "pack is empty"),
            Self::RecordNotObject(i) => write!(f, "record {i} is not an object"),
            Self::MissingBaseName => write!(f, "first record has no string `bn`"),
            Self::BadBaseTime => write!(f, "first record `bt` is not a number"),
        }
    }
}

impl std::error::Error for SenmlError {}

/// A validated, stamped pack.
#[derive(Debug, Clone, PartialEq)]
pub struct Stamped {
    /// Host wall-clock UNIX seconds (ms precision) placed in `bt`.
    pub wall: f64,
    /// The MCU's original `bt` (uptime seconds), when it sent one.
    pub mcu_uptime: Option<f64>,
    /// The stamped records.
    pub records: Vec<Value>,
}

impl Stamped {
    /// The stamped pack as compact JSON.
    pub fn to_json(&self) -> String {
        Value::Array(self.records.clone()).to_string()
    }
}

/// Round to millisecond precision.
pub fn round_ms(secs: f64) -> f64 {
    (secs * 1000.0).round() / 1000.0
}

/// Validate `raw` and stamp it with `now_secs` (host UNIX time, seconds).
pub fn stamp(raw: &str, now_secs: f64) -> Result<Stamped, SenmlError> {
    if raw.len() > MAX_PACK_BYTES {
        return Err(SenmlError::TooLarge(raw.len()));
    }
    let parsed: Value = serde_json::from_str(raw).map_err(|e| SenmlError::NotJson(e.to_string()))?;
    let Value::Array(mut records) = parsed else {
        return Err(SenmlError::NotArray);
    };
    if records.is_empty() {
        return Err(SenmlError::Empty);
    }
    if let Some(i) = records.iter().position(|r| !r.is_object()) {
        return Err(SenmlError::RecordNotObject(i));
    }
    let wall = round_ms(now_secs);
    let first = records[0].as_object_mut().expect("checked object");
    if !first.get("bn").is_some_and(Value::is_string) {
        return Err(SenmlError::MissingBaseName);
    }
    let mcu_uptime = match first.get("bt") {
        None => None,
        Some(v) => Some(v.as_f64().ok_or(SenmlError::BadBaseTime)?),
    };
    first.insert("bt".into(), json!(wall));
    let already = records.iter().any(|r| r.get("n").and_then(Value::as_str) == Some("mcu_uptime"));
    if let (Some(up), false) = (mcu_uptime, already) {
        let mut rec = Map::new();
        rec.insert("n".into(), json!("mcu_uptime"));
        rec.insert("u".into(), json!("s"));
        rec.insert("v".into(), first_bt_value(up));
        records.push(Value::Object(rec));
    }
    Ok(Stamped { wall, mcu_uptime, records })
}

/// Keep integral uptimes as JSON integers (`70`, not `70.0`).
fn first_bt_value(up: f64) -> Value {
    if up.fract() == 0.0 && up.abs() < 9.0e15 {
        json!(up as i64)
    } else {
        json!(up)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PACK: &str = r#"[{"bn":"urn:dev:weftos:venq:xensiv:","bt":70,"n":"seq","v":12},{"n":"co2","u":"ppm","v":1166},{"n":"presence","vb":true},{"n":"direction","vs":"departing"}]"#;

    #[test]
    fn replaces_bt_and_appends_mcu_uptime() {
        let s = stamp(PACK, 1_763_200_000.123_4).unwrap();
        assert_eq!(s.wall, 1_763_200_000.123);
        assert_eq!(s.mcu_uptime, Some(70.0));
        assert_eq!(s.records[0]["bt"], json!(1_763_200_000.123));
        assert_eq!(s.records[0]["bn"], json!("urn:dev:weftos:venq:xensiv:"));
        assert_eq!(s.records.len(), 5);
        assert_eq!(s.records[4], json!({"n":"mcu_uptime","u":"s","v":70}));
        // other records untouched
        assert_eq!(s.records[1], json!({"n":"co2","u":"ppm","v":1166}));
    }

    #[test]
    fn round_trips_through_to_json() {
        let s = stamp(PACK, 10.0).unwrap();
        let back: Value = serde_json::from_str(&s.to_json()).unwrap();
        assert_eq!(back, Value::Array(s.records));
    }

    #[test]
    fn missing_bt_is_added_without_uptime_record() {
        let s = stamp(r#"[{"bn":"x:","n":"a","v":1}]"#, 5.0).unwrap();
        assert_eq!(s.records.len(), 1);
        assert_eq!(s.records[0]["bt"], json!(5.0));
        assert_eq!(s.mcu_uptime, None);
    }

    #[test]
    fn existing_mcu_uptime_record_is_not_duplicated() {
        let s = stamp(r#"[{"bn":"x:","bt":9},{"n":"mcu_uptime","u":"s","v":8}]"#, 5.0).unwrap();
        assert_eq!(s.records.len(), 2);
        assert_eq!(s.records[1]["v"], json!(8)); // the MCU's own record is kept
        assert_eq!(s.mcu_uptime, Some(9.0));
    }

    #[test]
    fn fractional_uptime_kept() {
        let s = stamp(r#"[{"bn":"x:","bt":12.5}]"#, 5.0).unwrap();
        assert_eq!(s.records[1]["v"], json!(12.5));
    }

    #[test]
    fn rejects_oversize() {
        let big = format!(r#"[{{"bn":"x:","n":"{}"}}]"#, "a".repeat(MAX_PACK_BYTES));
        assert!(matches!(stamp(&big, 1.0), Err(SenmlError::TooLarge(_))));
        // exactly at the limit passes the size gate
        let pad = MAX_PACK_BYTES - r#"[{"bn":"x:","n":""}]"#.len();
        let at = format!(r#"[{{"bn":"x:","n":"{}"}}]"#, "a".repeat(pad));
        assert_eq!(at.len(), MAX_PACK_BYTES);
        assert!(stamp(&at, 1.0).is_ok());
    }

    #[test]
    fn rejects_invalid_shapes() {
        assert!(matches!(stamp("not json", 1.0), Err(SenmlError::NotJson(_))));
        assert_eq!(stamp(r#"{"bn":"x"}"#, 1.0), Err(SenmlError::NotArray));
        assert_eq!(stamp("[]", 1.0), Err(SenmlError::Empty));
        assert_eq!(stamp(r#"[{"bn":"x:"},3]"#, 1.0), Err(SenmlError::RecordNotObject(1)));
        assert_eq!(stamp(r#"[{"n":"a","v":1}]"#, 1.0), Err(SenmlError::MissingBaseName));
        assert_eq!(stamp(r#"[{"bn":5}]"#, 1.0), Err(SenmlError::MissingBaseName));
        assert_eq!(stamp(r#"[{"bn":"x:","bt":"soon"}]"#, 1.0), Err(SenmlError::BadBaseTime));
    }
}
