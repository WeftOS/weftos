//! Configuration from flags and `WEFT_DASH_*` environment variables.
//!
//! A flag `--cadence-secs 15` (or `--cadence-secs=15`) wins over
//! `WEFT_DASH_CADENCE_SECS`, which wins over the default. The cogbus socket and
//! token come from `WEFTOS_COGBUS` / `WEFTOS_COGBUS_TOKEN`, which the node
//! daemon injects when it places this cog; no secret is ever a flag.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, bail};

use crate::payload::{DEFAULT_BUDGET, MAX_BUDGET, MIN_BUDGET};
use crate::registry::{self, Entry};

/// Every key, its default and what it is.
pub const KEYS: [(&str, &str, &str); 10] = [
    ("prom-url", "http://127.0.0.1:9090", "local Prometheus"),
    ("prom-timeout-secs", "5", "per-query timeout"),
    (
        "cadence-secs",
        "15",
        "seconds between ticks (in step with the Prometheus scrape)",
    ),
    (
        "ours",
        "6,7",
        "our cards: AIP indices (resolved once via sysfs, then persisted) or bus addresses",
    ),
    (
        "sysfs-accel",
        "/sys/class/accel",
        "sysfs accel class directory",
    ),
    (
        "registry-file",
        "",
        "registry TOML replacing the built-in one",
    ),
    (
        "state-dir",
        "",
        "persisted state (default: $XDG_STATE_HOME or ~/.local/state, /weft-dash-reporter)",
    ),
    (
        "source-id",
        "8g",
        "cogbus source id: topic host.metrics/<source-id>",
    ),
    (
        "topic-kind",
        "host.metrics",
        "cogbus topic kind (must match the cog.toml [[outputs]] topic)",
    ),
    (
        "budget-bytes",
        "61440",
        "largest message body; a bigger tick is split into parts",
    ),
];

/// Resolved configuration.
#[derive(Debug, Clone)]
pub struct Config {
    pub prom_url: String,
    pub prom_timeout: Duration,
    pub cadence: Duration,
    pub ours: String,
    pub sysfs_accel: PathBuf,
    pub registry: Vec<Entry>,
    pub state_dir: PathBuf,
    pub source_id: String,
    pub topic_kind: String,
    pub budget_bytes: usize,
}

/// Splits `args` into `--key value` pairs and leftover words.
///
/// # Errors
///
/// A known `--key` with no value.
pub fn parse_args(args: &[String]) -> anyhow::Result<(BTreeMap<String, String>, Vec<String>)> {
    let mut kv = BTreeMap::new();
    let mut words = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let Some(flag) = a.strip_prefix("--") else {
            words.push(a.clone());
            continue;
        };
        let (k, v) = match flag.split_once('=') {
            Some((k, v)) => (k.to_owned(), Some(v.to_owned())),
            None => (flag.to_owned(), None),
        };
        if !KEYS.iter().any(|(name, _, _)| *name == k) {
            words.push(a.clone());
            continue;
        }
        let v = match v {
            Some(v) => v,
            None => it
                .next()
                .cloned()
                .with_context(|| format!("--{k} needs a value"))?,
        };
        kv.insert(k, v);
    }
    Ok((kv, words))
}

fn valid_source_id(s: &str) -> bool {
    let b = s.as_bytes();
    !b.is_empty()
        && b.len() <= 64
        && (b[0].is_ascii_lowercase() || b[0].is_ascii_digit())
        && b.iter()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || b"._-".contains(c))
}

impl Config {
    /// Resolves flags over environment over defaults.
    ///
    /// # Errors
    ///
    /// A malformed number, source id or topic kind, an unreadable registry file,
    /// or no state dir.
    pub fn resolve(
        flags: &BTreeMap<String, String>,
        env: &dyn Fn(&str) -> Option<String>,
    ) -> anyhow::Result<Self> {
        let get = |key: &str| -> String {
            let var = format!("WEFT_DASH_{}", key.replace('-', "_").to_ascii_uppercase());
            flags
                .get(key)
                .cloned()
                .or_else(|| env(&var))
                .unwrap_or_else(|| {
                    KEYS.iter()
                        .find(|(k, _, _)| *k == key)
                        .map(|(_, d, _)| (*d).to_owned())
                        .unwrap_or_default()
                })
        };
        let num = |key: &str| -> anyhow::Result<u64> {
            get(key)
                .trim()
                .parse()
                .with_context(|| format!("--{key} is not a number"))
        };
        let source_id = get("source-id");
        if !valid_source_id(&source_id) {
            bail!("--source-id must be [a-z0-9][a-z0-9._-]* of at most 64 chars");
        }
        let topic_kind = get("topic-kind");
        if !clawft_types::cog_topics::valid_topic_kind(&topic_kind) {
            bail!("--topic-kind {topic_kind:?} is not a valid cogbus topic kind");
        }
        let registry_file = get("registry-file");
        let registry = if registry_file.is_empty() {
            registry::default_registry()
        } else {
            registry::load(registry_file.as_ref())?
        };
        let mut state_dir = PathBuf::from(get("state-dir"));
        if state_dir.as_os_str().is_empty() {
            let base = env("XDG_STATE_HOME")
                .map(PathBuf::from)
                .or_else(|| env("HOME").map(|h| PathBuf::from(h).join(".local/state")))
                .context("no --state-dir and neither XDG_STATE_HOME nor HOME is set")?;
            state_dir = base.join("weft-dash-reporter");
        }
        let budget_bytes =
            usize::try_from(num("budget-bytes")?).context("--budget-bytes too large")?;
        if !(MIN_BUDGET..=MAX_BUDGET).contains(&budget_bytes) {
            bail!(
                "--budget-bytes must be within {MIN_BUDGET}..={MAX_BUDGET} (default {DEFAULT_BUDGET})"
            );
        }
        let prom_url = get("prom-url");
        let authority = prom_url
            .split("://")
            .nth(1)
            .unwrap_or(&prom_url)
            .split('/')
            .next()
            .unwrap_or_default();
        if authority.contains('@') {
            bail!("--prom-url must not carry credentials (it is published in every reading)");
        }
        Ok(Self {
            prom_url,
            prom_timeout: Duration::from_secs(num("prom-timeout-secs")?.clamp(1, 60)),
            cadence: Duration::from_secs(num("cadence-secs")?.clamp(1, 86_400)),
            ours: get("ours"),
            sysfs_accel: PathBuf::from(get("sysfs-accel")),
            registry,
            state_dir,
            source_id,
            topic_kind,
            budget_bytes,
        })
    }

    /// Where the resolved "ours" is persisted.
    #[must_use]
    pub fn ours_file(&self) -> PathBuf {
        self.state_dir.join("ours.json")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flags_beat_env_beat_defaults() {
        let args: Vec<String> = ["dry-run", "--cadence-secs", "30", "--source-id=8g"]
            .map(String::from)
            .to_vec();
        let (kv, words) = parse_args(&args).expect("args");
        assert_eq!(words, ["dry-run"]);
        let env = |k: &str| match k {
            "WEFT_DASH_CADENCE_SECS" => Some("60".to_owned()),
            "WEFT_DASH_OURS" => Some("0000:cd:00.0".to_owned()),
            "HOME" => Some("/home/matt".to_owned()),
            _ => None,
        };
        let c = Config::resolve(&kv, &env).expect("config");
        assert_eq!(c.cadence, Duration::from_secs(30));
        assert_eq!(c.ours, "0000:cd:00.0");
        assert_eq!(c.topic_kind, "host.metrics");
        assert_eq!(
            c.ours_file(),
            PathBuf::from("/home/matt/.local/state/weft-dash-reporter/ours.json")
        );
    }

    #[test]
    fn bad_values_are_refused() {
        let (kv, _) = parse_args(&["--source-id".to_owned(), "8G!".to_owned()]).expect("args");
        assert!(Config::resolve(&kv, &|_| Some("/h".into())).is_err());
        let (kv, _) =
            parse_args(&["--prom-url=http://u:p@127.0.0.1:9090".to_owned()]).expect("args");
        assert!(
            Config::resolve(&kv, &|_| Some("/h".into())).is_err(),
            "credentials in the URL are refused"
        );
        let (kv, _) = parse_args(&["--budget-bytes=70000".to_owned()]).expect("args");
        assert!(Config::resolve(&kv, &|_| Some("/h".into())).is_err());
    }
}
