//! The named PromQL registry (vsrgrp 8G stats discovery, section 7).
//!
//! Names are the public API; the PromQL behind them is publisher config. The
//! queries are run as written: no `rate()`, no unit conversion, no
//! aggregation of "the other cards". `{ours}` in a query is replaced by the
//! persisted bus addresses of our cards as a regex alternation, so a later AIP
//! index shuffle never retargets a series.
//!
//! The registry can be replaced from a TOML file of `[[entry]]` tables
//! (`name`, `promql`, `unit`, and optionally `keep_labels` or `drop_labels`).

use std::path::Path;

use serde::Deserialize;

/// Labels dropped from every sample: constant on one host, so pure bytes.
pub const ALWAYS_DROP: [&str; 3] = ["__name__", "host", "site"];

/// Which labels a sample keeps.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Labels {
    /// Everything except [`ALWAYS_DROP`] and these.
    Drop(Vec<String>),
    /// Only these.
    Keep(Vec<String>),
}

impl Labels {
    /// True if `label` is sent.
    #[must_use]
    pub fn sends(&self, label: &str) -> bool {
        match self {
            Self::Keep(k) => k.iter().any(|x| x == label),
            Self::Drop(d) => !ALWAYS_DROP.contains(&label) && !d.iter().any(|x| x == label),
        }
    }
}

/// One registry entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// Public name, `[a-z][a-z0-9_.]*`.
    pub name: String,
    /// PromQL, possibly with `{ours}`.
    pub promql: String,
    /// Unit as published.
    pub unit: String,
    /// Label rule.
    pub labels: Labels,
}

/// Run labels the spec allows on bench and vLLM series (labels only, never histograms).
const RUN_LABELS: [&str; 10] = [
    "owner",
    "container",
    "run_id",
    "model",
    "served_name",
    "tp",
    "cards",
    "warmup",
    "state",
    "instance",
];

fn e(name: &str, promql: &str, unit: &str, labels: Labels) -> Entry {
    Entry {
        name: name.into(),
        promql: promql.into(),
        unit: unit.into(),
        labels,
    }
}

fn drop(l: &[&str]) -> Labels {
    Labels::Drop(l.iter().map(|s| (*s).to_owned()).collect())
}

/// The built-in registry: the spec's section 7, CPU in the idle-only form.
#[must_use]
pub fn default_registry() -> Vec<Entry> {
    let card = || drop(&["instance", "job"]);
    let run = || Labels::Keep(RUN_LABELS.iter().map(|s| (*s).to_owned()).collect());
    let vllm = |success: bool| {
        let mut labels: Vec<String> = RUN_LABELS
            .iter()
            .copied()
            .chain(["model_name", "job"])
            .map(str::to_owned)
            .collect();
        if success {
            labels.push("finished_reason".into());
        }
        Labels::Keep(labels)
    };
    let filesystem = || {
        Labels::Keep(
            ["mountpoint", "device", "fstype"]
                .into_iter()
                .map(str::to_owned)
                .collect(),
        )
    };
    let ours = r#"{bus_id=~"{ours}"}"#;
    let other = r#"{bus_id!~"{ours}"}"#;
    vec![
        e("card.info", "hl_card_info", "1", card()),
        e("hl.smi.up", "hl_smi_up", "1", card()),
        e(
            "up",
            "up",
            "1",
            Labels::Keep(vec!["job".into(), "instance".into()]),
        ),
        e(
            "alerts.firing",
            r#"ALERTS{alertstate="firing"}"#,
            "1",
            drop(&[]),
        ),
        e(
            "card.util",
            &format!("hl_utilization_percent{ours}"),
            "percent",
            card(),
        ),
        e(
            "card.hbm_used",
            &format!("hl_memory_used_bytes{ours}"),
            "bytes",
            card(),
        ),
        e(
            "card.hbm_total",
            &format!("hl_memory_total_bytes{ours}"),
            "bytes",
            card(),
        ),
        e(
            "card.hbm_util",
            &format!("hl_memory_utilization_percent{ours}"),
            "percent",
            card(),
        ),
        e(
            "card.power",
            &format!("hl_power_watts{ours}"),
            "watts",
            card(),
        ),
        e(
            "card.temp",
            &format!("hl_temperature_celsius{ours}"),
            "celsius",
            card(),
        ),
        e(
            "card.util.other",
            &format!("hl_utilization_percent{other}"),
            "percent",
            card(),
        ),
        e(
            "card.hbm_used.other",
            &format!("hl_memory_used_bytes{other}"),
            "bytes",
            card(),
        ),
        e(
            "card.hbm_total.other",
            &format!("hl_memory_total_bytes{other}"),
            "bytes",
            card(),
        ),
        e(
            "card.power.other",
            &format!("hl_power_watts{other}"),
            "watts",
            card(),
        ),
        e(
            "card.temp.other",
            &format!("hl_temperature_celsius{other}"),
            "celsius",
            card(),
        ),
        e(
            "node.cpu.seconds",
            r#"node_cpu_seconds_total{mode="idle"}"#,
            "seconds",
            drop(&["instance", "job"]),
        ),
        e(
            "node.cpu.count",
            r#"count(node_cpu_seconds_total{mode="idle"})"#,
            "1",
            drop(&[]),
        ),
        e(
            "node.mem.total",
            "node_memory_MemTotal_bytes",
            "bytes",
            drop(&["instance", "job"]),
        ),
        e(
            "node.mem.available",
            "node_memory_MemAvailable_bytes",
            "bytes",
            drop(&["instance", "job"]),
        ),
        e(
            "node.swap.total",
            "node_memory_SwapTotal_bytes",
            "bytes",
            drop(&["instance", "job"]),
        ),
        e(
            "node.swap.free",
            "node_memory_SwapFree_bytes",
            "bytes",
            drop(&["instance", "job"]),
        ),
        e("node.load1", "node_load1", "1", drop(&["instance", "job"])),
        e(
            "node.fs.size",
            r#"node_filesystem_size_bytes{fstype="ext4",mountpoint=~"^(/|/data1|/data2|/mnt/home-nvme)$"}"#,
            "bytes",
            filesystem(),
        ),
        e(
            "node.fs.avail",
            r#"node_filesystem_avail_bytes{fstype="ext4",mountpoint=~"^(/|/data1|/data2|/mnt/home-nvme)$"}"#,
            "bytes",
            filesystem(),
        ),
        e(
            "pcm.dram.reads",
            r#"DRAM_Reads{source="uncore",socket=~"0|1"}"#,
            "bytes",
            drop(&["instance", "job"]),
        ),
        e(
            "pcm.dram.writes",
            r#"DRAM_Writes{source="uncore",socket=~"0|1"}"#,
            "bytes",
            drop(&["instance", "job"]),
        ),
        e("bench.run", "bench_run_info", "1", run()),
        e("bench.run.active", "bench_run_active", "1", run()),
        e(
            "bench.run.start",
            "bench_run_start_timestamp_seconds",
            "seconds",
            run(),
        ),
        e("vllm.up", r#"up{job="vllm"}"#, "1", vllm(false)),
        e(
            "vllm.requests.running",
            "vllm:num_requests_running",
            "1",
            vllm(false),
        ),
        e(
            "vllm.requests.waiting",
            "vllm:num_requests_waiting",
            "1",
            vllm(false),
        ),
        e(
            "vllm.requests.success",
            "vllm:request_success_total",
            "1",
            vllm(true),
        ),
        e(
            "vllm.tokens.prompt",
            "vllm:prompt_tokens_total",
            "1",
            vllm(false),
        ),
        e(
            "vllm.tokens.generation",
            "vllm:generation_tokens_total",
            "1",
            vllm(false),
        ),
        e(
            "vllm.kv.cache",
            "vllm:kv_cache_usage_perc",
            "1",
            vllm(false),
        ),
    ]
}

/// True when `promql` selects our cards: it has `{ours}` other than as a
/// `!~"{ours}"` (other cards) matcher. In no-claim mode such an entry is not
/// queried at all, so nothing is published as ours.
#[must_use]
pub fn claims_ours(promql: &str) -> bool {
    promql.replace(r#"!~"{ours}""#, "").contains("{ours}")
}

/// `{ours}` replaced by an anchored-by-PromQL regex alternation of the bus addresses
/// (dots escaped). With no buses it becomes a pattern that matches nothing.
#[must_use]
pub fn render(promql: &str, bus_ids: &[String]) -> String {
    let alt = if bus_ids.is_empty() {
        "^$".to_owned()
    } else {
        bus_ids
            .iter()
            .map(|b| b.replace('.', r"\\."))
            .collect::<Vec<_>>()
            .join("|")
    };
    promql.replace("{ours}", &alt)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FileEntry {
    name: String,
    promql: String,
    unit: String,
    #[serde(default)]
    keep_labels: Option<Vec<String>>,
    #[serde(default)]
    drop_labels: Option<Vec<String>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    entry: Vec<FileEntry>,
}

/// Most entries in a file-supplied registry (the built-in list is tested
/// separately against the payload schema's limits).
pub const MAX_ENTRIES: usize = 32;

/// Loads a registry TOML that replaces the built-in list.
///
/// # Errors
///
/// Unreadable or malformed file, more than [`MAX_ENTRIES`] entries, a bad or
/// duplicate name, a unit over 16 chars, or an entry with both label lists.
pub fn load(path: &Path) -> anyhow::Result<Vec<Entry>> {
    let f: File = toml::from_str(&std::fs::read_to_string(path)?)?;
    if f.entry.len() > MAX_ENTRIES {
        anyhow::bail!(
            "registry {}: more than {MAX_ENTRIES} entries",
            path.display()
        );
    }
    let mut out: Vec<Entry> = Vec::with_capacity(f.entry.len());
    for x in f.entry {
        let ok = x
            .name
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_lowercase)
            && x.name.len() <= 64
            && x.name
                .bytes()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || b"_.".contains(&c));
        if !ok || out.iter().any(|e| e.name == x.name) {
            anyhow::bail!(
                "registry {}: bad or duplicate name {:?}",
                path.display(),
                x.name
            );
        }
        if x.unit.is_empty() || x.unit.len() > 16 {
            anyhow::bail!("registry entry {}: unit must be 1..=16 chars", x.name);
        }
        let labels = match (x.keep_labels, x.drop_labels) {
            (Some(_), Some(_)) => anyhow::bail!(
                "registry entry {}: keep_labels or drop_labels, not both",
                x.name
            ),
            (Some(k), None) => Labels::Keep(k),
            (None, d) => Labels::Drop(d.unwrap_or_default()),
        };
        out.push(Entry {
            name: x.name,
            promql: x.promql,
            unit: x.unit,
            labels,
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claims_ours_marks_only_the_ours_matchers() {
        let r = default_registry();
        let claiming: Vec<&str> = r
            .iter()
            .filter(|e| claims_ours(&e.promql))
            .map(|e| e.name.as_str())
            .collect();
        assert_eq!(
            claiming,
            [
                "card.util",
                "card.hbm_used",
                "card.hbm_total",
                "card.hbm_util",
                "card.power",
                "card.temp"
            ]
        );
        assert!(!claims_ours(r#"hl_power_watts{bus_id!~"{ours}"}"#));
        assert!(!claims_ours("hl_card_info"));
    }

    #[test]
    fn ours_is_substituted_from_persisted_buses() {
        let q = render(
            r#"hl_power_watts{bus_id=~"{ours}"}"#,
            &["0000:cd:00.0".into(), "0000:b4:00.0".into()],
        );
        assert_eq!(
            q,
            r#"hl_power_watts{bus_id=~"0000:cd:00\\.0|0000:b4:00\\.0"}"#
        );
        assert_eq!(render("x{bus_id!~\"{ours}\"}", &[]), "x{bus_id!~\"^$\"}");
    }

    #[test]
    fn default_registry_has_no_derived_series_and_no_power_limit() {
        let r = default_registry();
        // Collection and trimming yield at most one error per registry entry;
        // partial sample drops are log notes, not additional payload errors.
        assert!(r.len() <= clawft_types::cog_topics::MAX_METRIC_NAMES);
        assert!(
            r.iter()
                .all(|e| !e.promql.contains("rate(") && !e.promql.contains("hl_power_limit"))
        );
        assert!(
            r.iter()
                .any(|e| e.name == "node.cpu.seconds" && e.promql.contains(r#"mode="idle""#))
        );
        let names: std::collections::BTreeSet<&str> = r.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names.len(), r.len(), "names are unique");
        assert!(r.iter().all(|e| !e.promql.contains("_bucket")));
    }

    #[test]
    fn default_registry_host_usage_queries_and_labels() {
        let r = default_registry();
        for (name, query, unit, labels) in [
            ("node.load1", "node_load1", "1", drop(&["instance", "job"])),
            (
                "node.fs.size",
                r#"node_filesystem_size_bytes{fstype="ext4",mountpoint=~"^(/|/data1|/data2|/mnt/home-nvme)$"}"#,
                "bytes",
                Labels::Keep(vec!["mountpoint".into(), "device".into(), "fstype".into()]),
            ),
            (
                "node.fs.avail",
                r#"node_filesystem_avail_bytes{fstype="ext4",mountpoint=~"^(/|/data1|/data2|/mnt/home-nvme)$"}"#,
                "bytes",
                Labels::Keep(vec!["mountpoint".into(), "device".into(), "fstype".into()]),
            ),
        ] {
            let entry = r.iter().find(|e| e.name == name).expect(name);
            assert_eq!(entry.promql, query, "{name}");
            assert_eq!(entry.unit, unit, "{name}");
            assert_eq!(entry.labels, labels, "{name}");
            for label in ["__name__", "host", "site", "instance", "job"] {
                assert!(!entry.labels.sends(label), "{name}: drop {label}");
            }
            assert!(!claims_ours(&entry.promql), "{name}");
        }
    }

    #[test]
    fn default_registry_vllm_usage_is_raw_and_keeps_run_identity() {
        let r = default_registry();
        for (name, query) in [
            ("vllm.up", r#"up{job="vllm"}"#),
            ("vllm.requests.running", "vllm:num_requests_running"),
            ("vllm.requests.waiting", "vllm:num_requests_waiting"),
            ("vllm.requests.success", "vllm:request_success_total"),
            ("vllm.tokens.prompt", "vllm:prompt_tokens_total"),
            ("vllm.tokens.generation", "vllm:generation_tokens_total"),
            ("vllm.kv.cache", "vllm:kv_cache_usage_perc"),
        ] {
            let entry = r.iter().find(|e| e.name == name).expect(name);
            assert_eq!(entry.promql, query, "{name}");
            assert_eq!(entry.unit, "1", "{name}: KV cache is a fraction");
            let mut expected: Vec<String> = [
                "owner",
                "container",
                "run_id",
                "model",
                "served_name",
                "tp",
                "cards",
                "warmup",
                "state",
                "instance",
                "model_name",
                "job",
            ]
            .into_iter()
            .map(str::to_owned)
            .collect();
            if name == "vllm.requests.success" {
                expected.push("finished_reason".into());
            }
            assert_eq!(entry.labels, Labels::Keep(expected.clone()), "{name}");
            for label in expected {
                assert!(entry.labels.sends(&label), "{name}: keep {label}");
            }
            for label in ["__name__", "host", "site", "le", "unexpected"] {
                assert!(!entry.labels.sends(label), "{name}: drop {label}");
            }
            assert_eq!(
                entry.labels.sends("finished_reason"),
                name == "vllm.requests.success"
            );
            assert!(!claims_ours(&entry.promql), "{name}");
        }
        for entry in r.iter().filter(|e| e.name.starts_with("bench.")) {
            assert!(!entry.labels.sends("model_name"));
            assert!(!entry.labels.sends("job"));
            assert!(!entry.labels.sends("finished_reason"));
        }
    }

    #[test]
    fn label_rules() {
        assert!(!drop(&["instance"]).sends("host"));
        assert!(!drop(&["instance"]).sends("instance"));
        assert!(drop(&["instance"]).sends("bus_id"));
        assert!(Labels::Keep(vec!["owner".into()]).sends("owner"));
        assert!(!Labels::Keep(vec!["owner".into()]).sends("le"));
    }

    #[test]
    fn file_replaces_registry() {
        let d = tempfile::tempdir().expect("tempdir");
        let p = d.path().join("r.toml");
        std::fs::write(&p, "[[entry]]\nname = \"card.util\"\npromql = \"hl_utilization_percent\"\nunit = \"percent\"\n").expect("write");
        let r = load(&p).expect("load");
        assert_eq!(r.len(), 1);
        std::fs::write(
            &p,
            "[[entry]]\nname = \"Bad\"\npromql = \"x\"\nunit = \"1\"\n",
        )
        .expect("write");
        assert!(load(&p).is_err());
    }
}
