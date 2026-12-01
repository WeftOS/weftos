//! `report.views`: derived views on the heartbeat report, schema `vsrgrp.views.v1`.
//!
//! The raw block stays in `report.metrics` (`vsrgrp.metrics.v1`), untouched.
//! This sibling field carries **derived** values only, computed from the raw
//! samples this reporter itself sent: per-card rollups of util, power, temp and
//! HBM over 1 minute, 5 minutes and 1 hour, and the run / lease state read from
//! the `bench.run*` and `vllm.up` labels. The control plane ignores unknown
//! report fields today (vsgrp-cp `docs/OBSERVABILITY.md` section 1), so the
//! field is optional and safe; it is absent until the first tick.
//!
//! # Shape
//!
//! ```json
//! "views": {
//!   "schema": "vsrgrp.views.v1",
//!   "generated_at": "2026-11-25T23:15:00Z",
//!   "source": "8G Prometheus via vsrgrp.metrics.v1 (reporter history)",
//!   "windows": {"1m": 60, "5m": 300, "1h": 3600},
//!   "cards": {
//!     "0000:cd:00.0": {
//!       "set": "ours",
//!       "attrs": {"index": "6", "module_id": "5", "numa": "1", "socket": "1", "serial": "AO02011218"},
//!       "series": {
//!         "util": {
//!           "unit": "percent",
//!           "raw": "card.util",
//!           "windows": {
//!             "1m": {"provenance": "REAL", "at": 1795646224.81, "from": 1795646165.0,
//!                    "n": 5, "min": 0, "max": 13, "mean": 6.2, "last": 13},
//!             "1h": {"provenance": "INCOMPLETE", "at": 1795646224.81, "covered_s": 900}
//!           }
//!         }
//!       }
//!     }
//!   },
//!   "runs": [{"source": "bench.run", "provenance": "REAL", "at": 1795646224.81,
//!             "labels": {"owner": "matt", "run_id": "...", "served_name": "...", "tp": "2",
//!                        "cards": "6,7", "state": "running"},
//!             "active": 1}],
//!   "errors": [{"name": "card.temp.other", "message": "no samples this tick"}]
//! }
//! ```
//!
//! # Rules
//!
//! - Cards are keyed by PCI `bus_id`, with the same attributes as the raw
//!   samples (`index` = AIP, `module_id`, `numa`, `socket`, `serial`). `set` is
//!   `ours` or `other` (the other six are observed read-only).
//! - Series: `util`, `power`, `temp`, `hbm_used`, `hbm_total`, plus `hbm_util`
//!   for ours (the registry has no `card.hbm_util.other`). `raw` names the
//!   registry series it was derived from; `unit` is that series' unit.
//! - A window (samples with `t >= at - length`) is `"provenance": "REAL"` with `n`, `min`, `max`, `mean`, `last`,
//!   `from` (oldest sample time used) and `at` (newest sample time; source time,
//!   not the reporter's clock) only when the history covers at least 90 % of the
//!   window and holds two or more samples. Otherwise it is
//!   `"provenance": "INCOMPLETE"` with `covered_s` and no numbers: never
//!   zero-filled, never a guess. `mean` is the plain mean of the raw gauge
//!   samples in the window; no rate, no unit conversion.
//! - `runs` lists each current `bench.run` / `vllm.up` series with its
//!   allowlisted labels, `provenance` `REAL` and `at`; `active` is the
//!   `bench.run.active` value for the same `run_id` when that series was read,
//!   and absent otherwise.
//! - `errors` names raw series that had no samples this tick; their windows
//!   are not extended.
//! - Budget: views are dropped first (the `other` cards, then the whole field)
//!   when the report would pass 60 KiB; `report.metrics` always has priority.

use std::collections::{BTreeMap, VecDeque};

use clawft_types::cog_topics::MetricsV1;
use serde_json::{Map, Value, json};

/// Schema id of the `report.views` field.
pub const VIEWS_SCHEMA: &str = "vsrgrp.views.v1";
/// Windows, `(name, seconds)`.
pub const WINDOWS: [(&str, f64); 3] = [("1m", 60.0), ("5m", 300.0), ("1h", 3600.0)];
/// History kept per series, seconds (the longest window).
const KEEP_S: f64 = 3600.0;
/// A window needs this share of its length covered to be REAL.
const MIN_COVERAGE: f64 = 0.9;
/// Attributes copied from raw card samples.
const ATTRS: [&str; 5] = ["index", "module_id", "numa", "socket", "serial"];
/// `(view series, raw ours name, raw other name or "")`.
const SERIES: [(&str, &str, &str); 6] = [
    ("util", "card.util", "card.util.other"),
    ("power", "card.power", "card.power.other"),
    ("temp", "card.temp", "card.temp.other"),
    ("hbm_used", "card.hbm_used", "card.hbm_used.other"),
    ("hbm_total", "card.hbm_total", "card.hbm_total.other"),
    ("hbm_util", "card.hbm_util", ""),
];

#[derive(Debug)]
struct SeriesHistory {
    unit: String,
    raw: &'static str,
    /// `(t, v)`, oldest first.
    samples: VecDeque<(f64, f64)>,
}

#[derive(Debug, Default)]
struct CardHistory {
    set: &'static str,
    attrs: BTreeMap<String, String>,
    /// view series name → its history.
    series: BTreeMap<&'static str, SeriesHistory>,
}

/// Rolling history of card samples, fed one tick at a time.
#[derive(Debug, Default)]
pub struct History {
    cards: BTreeMap<String, CardHistory>,
}

fn round(x: f64) -> f64 {
    (x * 1000.0).round() / 1000.0
}

impl History {
    /// Adds the card samples of one tick; drops samples older than an hour
    /// before the newest one, and repeats of a sample time already held.
    pub fn record(&mut self, tick: &MetricsV1) {
        for (view, ours_raw, other_raw) in SERIES {
            for (raw, set) in [(ours_raw, "ours"), (other_raw, "other")] {
                let Some(series) = (!raw.is_empty()).then(|| tick.readings.get(raw)).flatten()
                else {
                    continue;
                };
                for s in &series.samples {
                    let (Some(bus), Some(t), Some(v)) =
                        (s.labels.get("bus_id"), s.t.as_f64(), s.v.as_f64())
                    else {
                        continue;
                    };
                    let card = self.cards.entry(bus.clone()).or_default();
                    card.set = set;
                    for a in ATTRS {
                        if let Some(x) = s.labels.get(a) {
                            card.attrs.insert(a.to_owned(), x.clone());
                        }
                    }
                    let entry = card.series.entry(view).or_insert_with(|| SeriesHistory {
                        unit: series.unit.clone(),
                        raw,
                        samples: VecDeque::new(),
                    });
                    if entry.samples.back().is_none_or(|(last, _)| t > *last) {
                        entry.samples.push_back((t, v));
                    }
                    while entry
                        .samples
                        .front()
                        .is_some_and(|(old, _)| *old < t - KEEP_S)
                    {
                        entry.samples.pop_front();
                    }
                }
            }
        }
    }

    /// Renders `report.views` for the history so far.
    /// `include_other` false leaves out the `other` cards (budget step one).
    #[must_use]
    pub fn render(&self, tick: &MetricsV1, include_other: bool) -> Value {
        let mut cards = Map::new();
        for (bus, card) in &self.cards {
            if card.set == "other" && !include_other {
                continue;
            }
            let mut series = Map::new();
            for (view, SeriesHistory { unit, raw, samples }) in &card.series {
                let Some(&(at, _)) = samples.back() else {
                    continue;
                };
                let mut windows = Map::new();
                for (wname, wlen) in WINDOWS {
                    let inside: Vec<(f64, f64)> = samples
                        .iter()
                        .copied()
                        .filter(|(t, _)| *t >= at - wlen)
                        .collect();
                    let from = inside.first().map_or(at, |(t, _)| *t);
                    let covered = at - from;
                    let w = if inside.len() >= 2 && covered >= MIN_COVERAGE * wlen {
                        let vals: Vec<f64> = inside.iter().map(|(_, v)| *v).collect();
                        let n = vals.len();
                        let min = vals.iter().copied().fold(f64::INFINITY, f64::min);
                        let max = vals.iter().copied().fold(f64::NEG_INFINITY, f64::max);
                        let mean = vals.iter().sum::<f64>() / n as f64;
                        json!({
                            "provenance": "REAL", "at": at, "from": from, "n": n,
                            "min": min, "max": max, "mean": round(mean), "last": vals[n - 1],
                        })
                    } else {
                        json!({ "provenance": "INCOMPLETE", "at": at, "covered_s": round(covered) })
                    };
                    windows.insert(wname.to_owned(), w);
                }
                series.insert(
                    (*view).to_owned(),
                    json!({ "unit": unit, "raw": raw, "windows": windows }),
                );
            }
            cards.insert(
                bus.clone(),
                json!({ "set": card.set, "attrs": card.attrs, "series": series }),
            );
        }
        let mut errors = Vec::new();
        // No-claim mode: the ours series are not queried, so their absence is not an error.
        let unclaimed = tick.ours.bus_ids.is_empty();
        for (_, ours_raw, other_raw) in SERIES {
            for raw in [ours_raw, other_raw] {
                if raw.is_empty()
                    || (raw == other_raw && !include_other)
                    || (raw == ours_raw && unclaimed)
                {
                    continue;
                }
                if tick.readings.get(raw).is_none_or(|s| s.samples.is_empty()) {
                    errors.push(json!({ "name": raw, "message": "no samples this tick" }));
                }
            }
        }
        json!({
            "schema": VIEWS_SCHEMA,
            "generated_at": tick.collected_at,
            "source": "8G Prometheus via vsrgrp.metrics.v1 (reporter history)",
            "windows": WINDOWS.iter().map(|(n, s)| ((*n).to_owned(), json!(s))).collect::<Map<String, Value>>(),
            "cards": cards,
            "runs": runs(tick),
            "errors": errors,
        })
    }
}

/// Run / lease state from the allowlisted labels; nothing is invented.
fn runs(tick: &MetricsV1) -> Vec<Value> {
    let active: BTreeMap<&str, f64> = tick
        .readings
        .get("bench.run.active")
        .map(|s| {
            s.samples
                .iter()
                .filter_map(|x| Some((x.labels.get("run_id")?.as_str(), x.v.as_f64()?)))
                .collect()
        })
        .unwrap_or_default();
    let mut out = Vec::new();
    for source in ["bench.run", "vllm.up"] {
        let Some(series) = tick.readings.get(source) else {
            continue;
        };
        for s in &series.samples {
            let mut r =
                json!({ "source": source, "provenance": "REAL", "at": s.t, "labels": s.labels });
            if source == "bench.run"
                && let Some(a) = s
                    .labels
                    .get("run_id")
                    .and_then(|id| active.get(id.as_str()))
            {
                r["active"] = json!(a);
            }
            if source == "vllm.up" {
                r["up"] = json!(s.v);
            }
            out.push(r);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use clawft_types::cog_topics::{METRICS_SCHEMA, MetricSample, MetricSeries, MetricsOurs};

    fn tick(t: f64, util: f64) -> MetricsV1 {
        let sample = |bus: &str, idx: &str, v: f64| MetricSample {
            labels: [("bus_id", bus), ("index", idx), ("module_id", "5")]
                .into_iter()
                .map(|(k, v)| (k.to_owned(), v.to_owned()))
                .collect(),
            t: serde_json::Number::from_f64(t).expect("finite"),
            v: serde_json::Number::from_f64(v).expect("finite"),
        };
        let mut readings = BTreeMap::new();
        readings.insert(
            "card.util".to_owned(),
            MetricSeries {
                unit: "percent".into(),
                samples: vec![sample("0000:cd:00.0", "6", util)],
            },
        );
        readings.insert(
            "card.util.other".to_owned(),
            MetricSeries {
                unit: "percent".into(),
                samples: vec![sample("0000:19:00.0", "0", 50.0)],
            },
        );
        MetricsV1 {
            schema: METRICS_SCHEMA.into(),
            collected_at: "2026-11-25T23:15:00Z".into(),
            cadence_s: 15,
            prometheus: "http://127.0.0.1:9090".into(),
            ours: MetricsOurs {
                config: "6,7".into(),
                resolved_as: "aip_index".into(),
                // Claimed: an empty list would be no-claim mode.
                bus_ids: vec!["0000:cd:00.0".into(), "0000:b4:00.0".into()],
            },
            readings,
            errors: vec![],
            part: None,
        }
    }

    #[test]
    fn windows_are_real_only_when_covered_and_never_zero_filled() {
        let mut h = History::default();
        // 6 minutes of 15 s ticks: 1m and 5m are covered, 1h is not.
        let t0 = 1_795_646_000.0;
        let mut last = tick(t0, 0.0);
        for i in 0..=24 {
            last = tick(t0 + 15.0 * f64::from(i), f64::from(i));
            h.record(&last);
        }
        let v = h.render(&last, true);
        assert_eq!(v["schema"], VIEWS_SCHEMA);
        let w = &v["cards"]["0000:cd:00.0"]["series"]["util"]["windows"];
        assert_eq!(w["1m"]["provenance"], "REAL");
        assert_eq!(
            w["1m"]["n"], 5,
            "samples in the last 60 s, both ends included"
        );
        assert_eq!(w["1m"]["last"], 24.0);
        assert_eq!(w["5m"]["provenance"], "REAL");
        assert_eq!(w["1h"]["provenance"], "INCOMPLETE");
        assert!(
            w["1h"].get("mean").is_none(),
            "no numbers on an incomplete window"
        );
        assert_eq!(v["cards"]["0000:cd:00.0"]["attrs"]["index"], "6");
        assert_eq!(v["cards"]["0000:19:00.0"]["set"], "other");
        // Budget step one drops the other cards.
        assert!(
            h.render(&last, false)["cards"]
                .get("0000:19:00.0")
                .is_none()
        );
        // A series missing this tick is an error, not a zero.
        assert!(
            v["errors"]
                .as_array()
                .expect("errors")
                .iter()
                .any(|e| e["name"] == "card.power")
        );
    }

    #[test]
    fn first_tick_is_incomplete_everywhere() {
        let mut h = History::default();
        let t = tick(1_795_646_000.0, 3.0);
        h.record(&t);
        let v = h.render(&t, true);
        for (w, _) in WINDOWS {
            assert_eq!(
                v["cards"]["0000:cd:00.0"]["series"]["util"]["windows"][w]["provenance"],
                "INCOMPLETE"
            );
        }
    }
}
