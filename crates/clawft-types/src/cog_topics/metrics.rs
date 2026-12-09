//! `vsrgrp.metrics.v1`: raw-ish instant readings of a host's local Prometheus
//! (vsrgrp 8G stats discovery report, sections 7 and 8).
//!
//! One message is one collection tick: for each registry name, the instant
//! vector exactly as Prometheus answered it (labels, sample time `t` in Unix
//! seconds, raw value `v`). The publisher does not rate, convert units,
//! aggregate or downsample; the graph derives every view. A query that failed
//! is listed in `errors` and left out of `readings`, never sent as a zero.
//!
//! The cogbus delivery carries the envelope (`source_id`, `node_id`, `t_ns`,
//! `seq`) beside the body, so this body keeps the transport-agnostic shape of
//! the report and has no flattened [`super::Envelope`]. A tick too large for
//! one reading is split into parts that share `collected_at` and carry `part`.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::{Check, fail};

/// The schema id, also the value of the `schema` field.
pub const METRICS_SCHEMA: &str = "vsrgrp.metrics.v1";
/// Most registry names in one message.
pub const MAX_METRIC_NAMES: usize = 64;
/// Most samples per registry name.
pub const MAX_METRIC_SAMPLES: usize = 256;
/// Exclusive upper bound of a sample time `t`, Unix seconds (year 10000), so it
/// is representable as an ISO date.
pub const MAX_METRIC_T: f64 = 253_402_300_800.0;
/// Most labels on one sample.
pub const MAX_METRIC_LABELS: usize = 24;

/// `vsrgrp.metrics.v1`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MetricsV1 {
    /// Always [`METRICS_SCHEMA`].
    pub schema: String,
    /// RFC 3339 UTC time the tick started.
    pub collected_at: String,
    /// Configured tick, seconds.
    pub cadence_s: u32,
    /// The Prometheus the readings came from.
    pub prometheus: String,
    /// Which cards are ours, as resolved and persisted at start.
    pub ours: MetricsOurs,
    /// Instant vectors keyed by registry name.
    pub readings: BTreeMap<String, MetricSeries>,
    /// Queries that failed this tick.
    pub errors: Vec<MetricError>,
    /// Present when one tick was split over several messages.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub part: Option<MetricsPart>,
}

/// The `ours` block.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MetricsOurs {
    /// The operator's setting, such as `6,7`.
    pub config: String,
    /// How it was resolved: `aip_index` or `bus_id`.
    pub resolved_as: String,
    /// Persisted PCI bus addresses, the key of every `card.*` series.
    pub bus_ids: Vec<String>,
}

/// One registry name's instant vector.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MetricSeries {
    /// Unit as the registry names it (`percent`, `bytes`, `watts`, `1`, ...).
    pub unit: String,
    /// The samples, as Prometheus returned them.
    pub samples: Vec<MetricSample>,
}

/// One element of an instant vector.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MetricSample {
    /// Series labels that key it.
    pub labels: BTreeMap<String, String>,
    /// Prometheus sample time, Unix seconds.
    pub t: serde_json::Number,
    /// Raw value.
    pub v: serde_json::Number,
}

/// A query that failed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MetricError {
    /// Registry name.
    pub name: String,
    /// Why, at most 256 chars.
    pub message: String,
}

/// Position of this message in a split tick.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct MetricsPart {
    /// 1-based index.
    pub index: u32,
    /// Parts in the tick.
    pub count: u32,
}

fn name_ok(s: &str) -> bool {
    let b = s.as_bytes();
    !b.is_empty()
        && b.len() <= 64
        && b[0].is_ascii_lowercase()
        && b.iter()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || b"_.".contains(c))
}

/// `YYYY-MM-DDTHH:MM:SS[.frac]Z`.
fn rfc3339_utc_ok(s: &str) -> bool {
    let b = s.as_bytes();
    let digits =
        |r: std::ops::Range<usize>| b.get(r).is_some_and(|x| x.iter().all(u8::is_ascii_digit));
    let at = |i: usize, c: u8| b.get(i) == Some(&c);
    let frac_ok = match b.get(19) {
        Some(b'Z') => b.len() == 20,
        Some(b'.') => {
            b.len() > 21 && b.len() <= 30 && digits(20..b.len() - 1) && b.last() == Some(&b'Z')
        }
        _ => false,
    };
    digits(0..4)
        && at(4, b'-')
        && digits(5..7)
        && at(7, b'-')
        && digits(8..10)
        && at(10, b'T')
        && digits(11..13)
        && at(13, b':')
        && digits(14..16)
        && at(16, b':')
        && digits(17..19)
        && frac_ok
}

/// Prometheus label name grammar: `[a-zA-Z_][a-zA-Z0-9_]*`, at most 64 chars.
fn label_key_ok(k: &str) -> bool {
    let b = k.as_bytes();
    !b.is_empty()
        && b.len() <= 64
        && (b[0].is_ascii_alphabetic() || b[0] == b'_')
        && b.iter().all(|c| c.is_ascii_alphanumeric() || *c == b'_')
}

/// Most parts one tick may be split into.
pub const MAX_METRIC_PARTS: u32 = 64;

impl MetricsV1 {
    /// Check the schema tag, the time format, sizes, names and label keys.
    /// `t` must satisfy `0 < t < 253402300800`. (`t` and `v` are JSON numbers,
    /// which cannot be NaN or infinite.)
    pub fn validate(&self) -> Check {
        if self.schema != METRICS_SCHEMA {
            return fail(format!("schema must be {METRICS_SCHEMA}"));
        }
        if !rfc3339_utc_ok(&self.collected_at) {
            return fail("collected_at must be an RFC 3339 UTC time (YYYY-MM-DDTHH:MM:SSZ)");
        }
        if !(1..=86_400).contains(&self.cadence_s) {
            return fail("cadence_s must be within 1..=86400");
        }
        if self.prometheus.len() > 256
            || self.ours.config.len() > 128
            || self.ours.bus_ids.len() > 16
        {
            return fail("prometheus, ours.config or ours.bus_ids is too long");
        }
        if self
            .ours
            .bus_ids
            .iter()
            .any(|b| b.is_empty() || b.len() > 32 || !b.is_ascii())
        {
            return fail("ours.bus_ids entries must be 1..=32 ASCII chars");
        }
        if !["aip_index", "bus_id"].contains(&self.ours.resolved_as.as_str()) {
            return fail("ours.resolved_as must be aip_index or bus_id");
        }
        if self.readings.len() > MAX_METRIC_NAMES || self.errors.len() > MAX_METRIC_NAMES {
            return fail(format!("at most {MAX_METRIC_NAMES} readings and errors"));
        }
        for (name, s) in &self.readings {
            if !name_ok(name) {
                return fail(format!("reading name {name:?} is not valid"));
            }
            if s.unit.len() > 16 || s.samples.len() > MAX_METRIC_SAMPLES {
                return fail(format!(
                    "{name}: unit over 16 chars or over {MAX_METRIC_SAMPLES} samples"
                ));
            }
            for x in &s.samples {
                if !x.t.as_f64().is_some_and(|t| t > 0.0 && t < MAX_METRIC_T) {
                    return fail(format!("{name}: t must satisfy 0 < t < {MAX_METRIC_T}"));
                }
                if x.labels.len() > MAX_METRIC_LABELS
                    || x.labels
                        .iter()
                        .any(|(k, v)| !label_key_ok(k) || v.len() > 256)
                {
                    return fail(format!("{name}: too many or too long labels"));
                }
            }
        }
        let mut seen = std::collections::BTreeSet::new();
        for e in &self.errors {
            if !seen.insert(e.name.as_str()) {
                return fail(format!("{} is listed twice in errors", e.name));
            }
            if !name_ok(&e.name) || e.message.chars().count() > 256 {
                return fail("errors entries need a valid name and a message of at most 256 chars");
            }
            if self.readings.contains_key(&e.name) {
                return fail(format!("{} is both a reading and an error", e.name));
            }
        }
        match self.part {
            Some(p)
                if p.count == 0
                    || p.count > MAX_METRIC_PARTS
                    || p.index == 0
                    || p.index > p.count =>
            {
                fail(format!(
                    "part must be 1 <= index <= count <= {MAX_METRIC_PARTS}"
                ))
            }
            _ => Ok(()),
        }
    }
}
