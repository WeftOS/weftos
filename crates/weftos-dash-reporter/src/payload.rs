//! One collection tick as `vsrgrp.metrics.v1` (vsgrp-cp `docs/OBSERVABILITY.md`
//! section 3, discovery report section 8): the block the reporter puts on the
//! heartbeat as `report.metrics`. [`split`] is for the optional cogbus path only;
//! the heartbeat never splits.
//!
//! Graph-side principle: this publisher is a source of raw-ish readings only.
//! Retention, normalisation, rollups and downsampling, the cadence of views and
//! every derived series (CPU %, DRAM GB/s against the 46.93 GB/s peak, "average
//! of the other cards", card-hours, tenant usage, alerts) belong to the WeftOS
//! graph, not here. Nothing in this module computes a rate, converts a unit,
//! aggregates or downsamples. When a tick does not fit one message it is split
//! into parts; no sample is thinned to make it fit.

use std::collections::BTreeMap;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use clawft_types::cog_topics::{
    MAX_METRIC_NAMES, MAX_METRIC_SAMPLES, METRICS_SCHEMA, MetricError, MetricSample, MetricSeries,
    MetricsOurs, MetricsPart, MetricsV1,
};

use crate::cards::Ours;
use crate::prom::Source;
use crate::registry::{self, Entry};

/// Cogbus reading body cap (equal to `weftos_cogbus::proto::MAX_BODY`; the
/// `cogbus` feature asserts it).
pub const READING_CAP: usize = 64 * 1024;
/// Exclusive upper bound of a sample time the control plane accepts (year 10000).
pub const MAX_SAMPLE_T: f64 = 253_402_300_800.0;
/// Default per-message budget: under the cap with room for the frame header.
pub const DEFAULT_BUDGET: usize = 60 * 1024;
/// Smallest budget accepted: a first part must hold up to 64 errors of 256 chars.
pub const MIN_BUDGET: usize = 32 * 1024;
/// Largest budget accepted: the cap minus room for the frame fields.
pub const MAX_BUDGET: usize = READING_CAP - 1024;
/// Longest error message kept.
const MAX_ERROR: usize = 256;

/// What a tick needs besides Prometheus.
#[derive(Debug, Clone)]
pub struct TickInput<'a> {
    pub registry: &'a [Entry],
    pub ours: &'a Ours,
    pub cadence: Duration,
    pub prometheus: &'a str,
    /// Wall-clock start of the tick.
    pub now: SystemTime,
}

fn short(msg: &str) -> String {
    msg.chars().take(MAX_ERROR).collect()
}

/// [`collect_with_notes`] without the notes.
pub async fn collect<S: Source>(src: &S, input: &TickInput<'_>) -> MetricsV1 {
    collect_with_notes(src, input).await.0
}

/// True for the `card.*` names, whose samples must carry a PCI `bus_id`.
fn is_card(name: &str) -> bool {
    name.starts_with("card.")
}

/// Runs the registry once. A failed query goes to `errors` and is absent from
/// `readings`. Samples the control plane would refuse are left out rather than
/// coerced: non-finite values (JSON cannot carry them; a substitute would be an
/// invented value), times outside `0 < t < 253402300800`, and `card.*` samples
/// without a valid `bus_id`. A name whose samples were all left out is an error;
/// a partial drop keeps the good samples and is returned as a note for the log
/// (only registry names may appear in `errors`).
pub async fn collect_with_notes<S: Source>(
    src: &S,
    input: &TickInput<'_>,
) -> (MetricsV1, Vec<String>) {
    let mut notes = Vec::new();
    let started = Instant::now();
    let mut readings = BTreeMap::new();
    let mut errors = Vec::new();
    let unclaimed = input.ours.is_unclaimed();
    for entry in input.registry {
        // No-claim mode: an `{ours}` query is not run, and the name is neither a
        // reading nor an error. `!~"{ours}"` queries then match every card.
        if unclaimed && registry::claims_ours(&entry.promql) {
            continue;
        }
        if started.elapsed() >= input.cadence {
            errors.push(MetricError {
                name: entry.name.clone(),
                message: "skipped: tick ran past its cadence".into(),
            });
            continue;
        }
        match src
            .query(&registry::render(&entry.promql, &input.ours.bus_ids))
            .await
        {
            Err(e) => errors.push(MetricError {
                name: entry.name.clone(),
                message: short(&e),
            }),
            Ok(found) => {
                let total = found.len();
                let samples: Vec<MetricSample> = found
                    .into_iter()
                    .filter(|s| s.t > 0.0 && s.t < MAX_SAMPLE_T)
                    .filter(|s| {
                        !is_card(&entry.name)
                            || s.labels
                                .get("bus_id")
                                .is_some_and(|b| crate::cards::is_bus(b))
                    })
                    .filter_map(|s| {
                        let t = serde_json::Number::from_f64(s.t)?;
                        let v = serde_json::Number::from_f64(s.v)?;
                        let labels = s
                            .labels
                            .into_iter()
                            .filter(|(k, _)| entry.labels.sends(k))
                            .collect();
                        Some(MetricSample { labels, t, v })
                    })
                    .collect();
                let dropped = total - samples.len();
                let series = MetricSeries {
                    unit: entry.unit.clone(),
                    samples,
                };
                if let Err(e) = series_ok(&entry.name, &series) {
                    errors.push(MetricError {
                        name: entry.name.clone(),
                        message: short(&e),
                    });
                } else if series.samples.is_empty() && total > 0 {
                    errors.push(MetricError {
                        name: entry.name.clone(),
                        message: format!("all {total} samples were non-finite, out of time range or without bus_id"),
                    });
                } else {
                    if dropped > 0 {
                        notes.push(format!("{}: {dropped} of {total} samples left out (non-finite, bad time or no bus_id)", entry.name));
                    }
                    readings.insert(entry.name.clone(), series);
                }
            }
        }
    }
    let m = MetricsV1 {
        schema: METRICS_SCHEMA.into(),
        collected_at: rfc3339(input.now),
        cadence_s: u32::try_from(input.cadence.as_secs())
            .unwrap_or(u32::MAX)
            .max(1),
        prometheus: input.prometheus.into(),
        ours: MetricsOurs {
            config: input.ours.config.clone(),
            resolved_as: input.ours.resolved_as.clone(),
            bus_ids: input.ours.bus_ids.clone(),
        },
        readings,
        errors,
        part: None,
    };
    (m, notes)
}

/// Serialized length.
#[must_use]
pub fn len(m: &MetricsV1) -> usize {
    serde_json::to_vec(m).map_or(usize::MAX, |b| b.len())
}

/// Checks one series with the schema validator, alone in an otherwise empty message,
/// so a single bad series is demoted to an error instead of failing the whole tick.
fn series_ok(name: &str, series: &MetricSeries) -> Result<(), String> {
    if series.samples.len() > MAX_METRIC_SAMPLES {
        return Err(format!(
            "{} samples, over {MAX_METRIC_SAMPLES}; narrow the query",
            series.samples.len()
        ));
    }
    let mut probe = probe_base();
    probe.readings.insert(name.to_owned(), series.clone());
    probe.validate().map_err(|e| e.to_string())
}

fn probe_base() -> MetricsV1 {
    MetricsV1 {
        schema: METRICS_SCHEMA.into(),
        collected_at: "1970-01-01T00:00:00Z".into(),
        cadence_s: 1,
        prometheus: String::new(),
        ours: MetricsOurs {
            config: String::new(),
            resolved_as: "bus_id".into(),
            bus_ids: Vec::new(),
        },
        readings: BTreeMap::new(),
        errors: Vec::new(),
        part: None,
    }
}

/// The tick's header fields with no readings and no errors.
fn empty_like(m: &MetricsV1) -> MetricsV1 {
    MetricsV1 {
        readings: BTreeMap::new(),
        errors: Vec::new(),
        part: None,
        ..m.clone()
    }
}

/// The widest `part` value, used while measuring so the real one always fits.
const PART_PLACEHOLDER: MetricsPart = MetricsPart {
    index: u32::MAX,
    count: u32::MAX,
};

/// Splits a tick into messages of at most `budget` bytes each, by whole
/// registry names and at most [`MAX_METRIC_NAMES`] names per message. Errors
/// ride in the first part. A single name too large for any message becomes an
/// error rather than being thinned. Sizes are measured with the widest `part`
/// field in place, so setting the real one never pushes a part over budget.
#[must_use]
pub fn split(mut tick: MetricsV1, budget: usize) -> Vec<MetricsV1> {
    if len(&tick) <= budget && tick.readings.len() <= MAX_METRIC_NAMES {
        return vec![tick];
    }
    let readings = std::mem::take(&mut tick.readings);
    let mut base = empty_like(&tick);
    base.part = Some(PART_PLACEHOLDER);
    let mut errors = std::mem::take(&mut tick.errors);
    let mut fitting = Vec::with_capacity(readings.len());
    for (name, series) in readings {
        let mut alone = base.clone();
        alone.readings.insert(name.clone(), series);
        if len(&alone) > budget {
            errors.push(MetricError {
                name,
                message: format!("one reading over the {budget}-byte message budget"),
            });
        } else {
            let series = alone.readings.remove(&name).expect("just inserted");
            fitting.push((name, series));
        }
    }
    let mut first = base.clone();
    first.errors = errors;
    let mut parts: Vec<MetricsV1> = vec![first];
    for (name, series) in fitting {
        let last = parts.last_mut().expect("parts starts with one element");
        if last.readings.len() < MAX_METRIC_NAMES {
            last.readings.insert(name.clone(), series);
            if len(last) <= budget {
                continue;
            }
            let series = last.readings.remove(&name).expect("just inserted");
            let mut next = base.clone();
            next.readings.insert(name, series);
            parts.push(next);
        } else {
            let mut next = base.clone();
            next.readings.insert(name, series);
            parts.push(next);
        }
    }
    let count = u32::try_from(parts.len()).unwrap_or(u32::MAX);
    for (i, p) in parts.iter_mut().enumerate() {
        p.part = (count > 1).then(|| MetricsPart {
            index: u32::try_from(i + 1).unwrap_or(u32::MAX),
            count,
        });
    }
    parts
}

/// RFC 3339 UTC, second precision.
#[must_use]
pub fn rfc3339(t: SystemTime) -> String {
    let secs = t.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let (days, rem) = (secs / 86_400, secs % 86_400);
    // Howard Hinnant's civil-from-days.
    let z = i64::try_from(days).unwrap_or(0) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

/// Unix nanoseconds of `t` (the producer clock `t_ns` of the reading).
#[must_use]
pub fn t_ns(t: SystemTime) -> u64 {
    t.duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_nanos()).unwrap_or(u64::MAX))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(n: usize) -> MetricSample {
        MetricSample {
            labels: [("cpu".to_owned(), n.to_string())].into_iter().collect(),
            t: serde_json::Number::from(1_795_644_530u64),
            v: serde_json::Number::from(n),
        }
    }

    fn tick(names: usize, samples: usize) -> MetricsV1 {
        let mut m = probe_base();
        m.collected_at = "2026-11-25T22:08:50Z".into();
        for i in 0..names {
            m.readings.insert(
                format!("x.n{i}"),
                MetricSeries {
                    unit: "1".into(),
                    samples: (0..samples).map(sample).collect(),
                },
            );
        }
        m.errors.push(MetricError {
            name: "up".into(),
            message: "timed out".into(),
        });
        m
    }

    #[test]
    fn split_respects_name_count_budget_and_validates() {
        // 100 small names fit in bytes but not in the 64-name limit.
        let parts = split(tick(100, 1), MAX_BUDGET);
        assert_eq!(parts.len(), 2);
        assert!(
            parts
                .iter()
                .all(|p| p.readings.len() <= MAX_METRIC_NAMES && p.validate().is_ok())
        );
        assert_eq!(parts.iter().map(|p| p.readings.len()).sum::<usize>(), 100);
        // Near the cap, the real `part` field never pushes a part over budget.
        let parts = split(tick(40, 256), MAX_BUDGET);
        assert!(parts.len() > 1);
        for p in &parts {
            assert!(len(p) <= MAX_BUDGET, "{} > {MAX_BUDGET}", len(p));
            p.validate().expect("valid part");
        }
        assert_eq!(parts[0].errors.len(), 1, "errors ride in part 1 only");
        assert!(parts[1..].iter().all(|p| p.errors.is_empty()));
    }

    #[test]
    fn rfc3339_matches_known_instants() {
        assert_eq!(rfc3339(UNIX_EPOCH), "1970-01-01T00:00:00Z");
        assert_eq!(
            rfc3339(UNIX_EPOCH + Duration::from_secs(1_795_644_530)),
            "2026-11-25T22:08:50Z"
        );
        assert_eq!(
            rfc3339(UNIX_EPOCH + Duration::from_secs(951_782_400)),
            "2000-02-29T00:00:00Z"
        );
    }
}
