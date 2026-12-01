//! Configuration from flags and `WEFT_DASH_*` environment variables.
//!
//! A flag `--cadence-secs 15` (or `--cadence-secs=15`) wins over
//! `WEFT_DASH_CADENCE_SECS`, which wins over the default. No secret is ever a
//! flag or a variable: the heartbeat's `wft_` token is only read from the file
//! named by `token-file` (its path is TBD from Mathew). The optional cogbus path
//! takes `WEFTOS_COGBUS` / `WEFTOS_COGBUS_TOKEN` from the placing node daemon.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, bail};

use crate::heartbeat::{NodeConfig, REPORT_BUDGET_BYTES};
use crate::payload::MIN_BUDGET;
use crate::registry::{self, Entry};

/// Every key, its default and what it is.
pub const KEYS: [(&str, &str, &str); 17] = [
    (
        "cp-url",
        "https://vsgrp-cp.vercel.app",
        "control plane base URL (POST /api/nodes/heartbeat)",
    ),
    (
        "token-file",
        "",
        "file holding the node wft_ token, mode 0600 (required to send; path TBD from Mathew)",
    ),
    ("node-id", "", "node-API UUID (required to send)"),
    (
        "installation-id",
        "",
        "installation id and report.host (default: hostname)",
    ),
    ("kind", "weft-dash-reporter", "report.kind"),
    ("http-timeout-secs", "20", "heartbeat request timeout"),
    (
        "views",
        "on",
        "emit report.views (vsrgrp.views.v1 rollups): on or off",
    ),
    ("prom-url", "http://127.0.0.1:9090", "local Prometheus"),
    ("prom-timeout-secs", "5", "per-query timeout"),
    (
        "cadence-secs",
        "15",
        "seconds between ticks (in step with the Prometheus scrape)",
    ),
    (
        "ours",
        "none",
        "our cards: AIP indices (resolved once via sysfs, then persisted) or bus addresses; \
         empty or none = no-claim (no ours.json, no ours series, payload ours.bus_ids [])",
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
        "report budget (60 KiB client trim; the dashboard cap is 64 KiB)",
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
    pub cp_url: String,
    pub token_file: PathBuf,
    pub node_id: String,
    pub installation_id: String,
    pub kind: String,
    pub http_timeout: Duration,
    pub views: bool,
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
        if !(MIN_BUDGET..=REPORT_BUDGET_BYTES).contains(&budget_bytes) {
            bail!("--budget-bytes must be within {MIN_BUDGET}..={REPORT_BUDGET_BYTES}");
        }
        let node_id = get("node-id").trim().to_ascii_lowercase();
        if !node_id.is_empty()
            && (node_id.len() != 36 || !node_id.bytes().all(|c| c.is_ascii_hexdigit() || c == b'-'))
        {
            bail!("--node-id must match /^[0-9a-f-]{{36}}$/");
        }
        let mut installation_id = get("installation-id");
        if installation_id.is_empty() {
            installation_id = std::fs::read_to_string("/etc/hostname")
                .map(|h| h.trim().to_owned())
                .unwrap_or_default();
        }
        if installation_id.len() > 160 {
            bail!("--installation-id must be at most 160 characters");
        }
        let views = match get("views").as_str() {
            "on" => true,
            "off" => false,
            other => bail!("--views must be on or off, not {other:?}"),
        };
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
            cp_url: get("cp-url"),
            token_file: PathBuf::from(get("token-file")),
            node_id,
            installation_id,
            kind: get("kind"),
            http_timeout: Duration::from_secs(num("http-timeout-secs")?.clamp(1, 120)),
            views,
        })
    }

    /// The heartbeat settings, once the send-side keys are present.
    ///
    /// # Errors
    ///
    /// Fails closed when `token-file`, `node-id` or `installation-id` is missing,
    /// naming the key; the token itself is never read here.
    pub fn node(&self) -> anyhow::Result<NodeConfig> {
        if self.token_file.as_os_str().is_empty() {
            bail!("no --token-file (WEFT_DASH_TOKEN_FILE): not sending without a node token");
        }
        if self.node_id.is_empty() {
            bail!("no --node-id (WEFT_DASH_NODE_ID): not sending without the node-API UUID");
        }
        if self.installation_id.is_empty() {
            bail!("no --installation-id and no /etc/hostname");
        }
        Ok(NodeConfig {
            cp_url: self.cp_url.clone(),
            token_file: self.token_file.clone(),
            node_id: self.node_id.clone(),
            installation_id: self.installation_id.clone(),
            kind: self.kind.clone(),
            budget_bytes: self.budget_bytes,
            views: self.views,
            timeout: self.http_timeout,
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
    fn ours_defaults_to_no_claim() {
        let env = |k: &str| (k == "HOME").then(|| "/home/matt".to_owned());
        let c = Config::resolve(&BTreeMap::new(), &env).expect("config");
        assert_eq!(c.ours, "none");
        assert!(crate::cards::is_no_claim(&c.ours));
        let (kv, _) = parse_args(&["--ours=".to_owned()]).expect("args");
        let c = Config::resolve(&kv, &env).expect("config");
        assert_eq!(c.ours, "");
        assert!(crate::cards::is_no_claim(&c.ours));
        let env_empty = |k: &str| match k {
            "HOME" => Some("/home/matt".to_owned()),
            "WEFT_DASH_OURS" => Some(String::new()),
            _ => None,
        };
        let c = Config::resolve(&BTreeMap::new(), &env_empty).expect("config");
        assert!(crate::cards::is_no_claim(&c.ours));
    }

    #[test]
    fn sending_needs_token_file_and_node_id() {
        let env = |k: &str| (k == "HOME").then(|| "/home/matt".to_owned());
        let (kv, _) = parse_args(&["--installation-id=vsrgrp".to_owned()]).expect("args");
        let c = Config::resolve(&kv, &env).expect("config");
        assert!(
            c.node()
                .expect_err("no token file")
                .to_string()
                .contains("token-file")
        );
        let (kv, _) = parse_args(&[
            "--installation-id=vsrgrp".to_owned(),
            "--token-file=/run/x".to_owned(),
            "--node-id=0B7C3A9E-1111-4222-8333-444455556666".to_owned(),
        ])
        .expect("args");
        let n = Config::resolve(&kv, &env)
            .expect("config")
            .node()
            .expect("node");
        assert_eq!(n.node_id, "0b7c3a9e-1111-4222-8333-444455556666");
        assert_eq!(n.cp_url, "https://vsgrp-cp.vercel.app");
        assert!(n.views);
        let (kv, _) = parse_args(&["--node-id=nope".to_owned()]).expect("args");
        assert!(Config::resolve(&kv, &env).is_err());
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
