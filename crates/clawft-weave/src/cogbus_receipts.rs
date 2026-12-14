//! Chain receipts for cogbus readings (ADR-122 section 5 amendment, draft
//! 2026-12-01).
//!
//! A built-in sink per configured `(kind, schema)` takes every reading of
//! that schema on `<kind>/*` and appends a **hash receipt** of it to the
//! node's chain, in process. Only the SHA-256 of the body and the broker's
//! stamps go on the chain, never the body. The cog never calls the chain;
//! it publishes as usual.
//!
//! Off by default. `[cogbus_receipts]` in `~/.weftos/weave.toml`:
//!
//! ```toml
//! [cogbus_receipts]
//! enabled = false                 # master switch (default false)
//! persist_interval_secs = 900     # durable chain save (default 15 min)
//! queue = 256                     # per-sink queue; full = drop for the sink
//!
//! [[cogbus_receipts.sinks]]
//! kind = "host.metrics"
//! schema = "vsrgrp.metrics.v1"
//!
//! [[cogbus_receipts.sinks]]
//! kind = "host.metrics"
//! schema = "telemetry.v1"
//! ```
//!
//! With `enabled = false`, or with no section, no sink is added and nothing
//! is appended. A present but invalid section adds no sink (the daemon keeps
//! running) and names the key at fault.
//!
//! Chain event: source [`CHAIN_SOURCE`], kind `<schema>.receipt`, payload
//! from [`receipt`]. `body_sha256` is the SHA-256 of the compact JSON of the
//! body as the broker holds it (`serde_json::to_vec`). `prev_body_sha256` is
//! the previous receipted body on the same topic (absent on the first); a
//! gap in `seq` is a reading the broker or this sink dropped.
//!
//! Never blocks a publisher: the broker hands readings over with `try_send`
//! into a bounded queue and drops (and counts on the topic) when it is full.
//! The append runs on a blocking thread, so a slow chain only fills the
//! queue. The chain is made durable every `persist_interval_secs` on its own
//! timer and once on shutdown, after the queues are drained.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;
use weftos_cogbus::{Broker, SinkReading};

/// The `weave.toml` section.
pub const SECTION: &str = "cogbus_receipts";
/// Chain event source of every receipt.
pub const CHAIN_SOURCE: &str = "cogbus.receipt";
/// Receipt payload version.
pub const RECEIPT_VERSION: u64 = 1;
/// Default durable save interval (15 minutes).
pub const DEFAULT_PERSIST_SECS: u64 = 900;
/// Shortest and longest accepted `persist_interval_secs`.
pub const MIN_PERSIST_SECS: u64 = 60;
/// See [`MIN_PERSIST_SECS`].
pub const MAX_PERSIST_SECS: u64 = 86_400;
/// Default per-sink queue.
pub const DEFAULT_QUEUE: usize = 256;
/// Largest accepted `queue`.
pub const MAX_QUEUE: usize = 4096;
/// Most sinks one section may name.
pub const MAX_SINKS: usize = 8;

/// The `[cogbus_receipts]` section.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReceiptsConfig {
    /// Master switch (default off).
    #[serde(default)]
    pub enabled: bool,
    /// Seconds between durable chain saves.
    #[serde(default = "default_persist")]
    pub persist_interval_secs: u64,
    /// Readings each sink holds before it drops.
    #[serde(default = "default_queue")]
    pub queue: usize,
    /// The `(kind, schema)` pairs to receipt.
    #[serde(default)]
    pub sinks: Vec<SinkSpec>,
}

/// One receipted `(kind, schema)`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SinkSpec {
    /// Topic kind, such as `host.metrics`.
    pub kind: String,
    /// Registered schema id, such as `vsrgrp.metrics.v1`.
    pub schema: String,
}

fn default_persist() -> u64 {
    DEFAULT_PERSIST_SECS
}
fn default_queue() -> usize {
    DEFAULT_QUEUE
}

impl Default for ReceiptsConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            persist_interval_secs: DEFAULT_PERSIST_SECS,
            queue: DEFAULT_QUEUE,
            sinks: Vec::new(),
        }
    }
}

impl ReceiptsConfig {
    /// The section from a parsed `weave.toml` (absent: off).
    pub fn from_config(root: &Value) -> Result<Self, String> {
        match root.get(SECTION) {
            None => Ok(Self::default()),
            Some(v) => serde_json::from_value(v.clone()).map_err(|e| format!("[{SECTION}]: {e}")),
        }
    }

    /// Boundary validation (only an enabled section is checked). Kind and
    /// schema validity is the broker's (`add_sink`).
    pub fn validate(&self) -> Result<(), String> {
        if !self.enabled {
            return Ok(());
        }
        if self.sinks.is_empty() {
            return Err(format!("[{SECTION}] is enabled but names no sinks"));
        }
        if self.sinks.len() > MAX_SINKS {
            return Err(format!("[{SECTION}] names {} sinks; at most {MAX_SINKS}", self.sinks.len()));
        }
        for (i, s) in self.sinks.iter().enumerate() {
            if self.sinks[..i].contains(s) {
                return Err(format!("[{SECTION}] names {} with {} twice", s.kind, s.schema));
            }
        }
        if !(MIN_PERSIST_SECS..=MAX_PERSIST_SECS).contains(&self.persist_interval_secs) {
            return Err(format!(
                "[{SECTION}] persist_interval_secs must be {MIN_PERSIST_SECS}..={MAX_PERSIST_SECS}"
            ));
        }
        if !(1..=MAX_QUEUE).contains(&self.queue) {
            return Err(format!("[{SECTION}] queue must be 1..={MAX_QUEUE}"));
        }
        Ok(())
    }

    /// The sinks to add: none unless enabled.
    pub fn active_sinks(&self) -> &[SinkSpec] {
        if self.enabled { &self.sinks } else { &[] }
    }
}

/// Load `[cogbus_receipts]` from the user's `weave.toml` (missing file: off).
pub async fn load(home: &Path) -> Result<ReceiptsConfig, String> {
    use clawft_platform::{Platform, config_loader};
    let platform = clawft_platform::NativePlatform::new();
    let path = crate::user_daemon::user_weave_toml(home);
    let v = config_loader::load_weave_toml_file(platform.fs(), &path)
        .await
        .map_err(|e| format!("{}: {e}", path.display()))?;
    let cfg = ReceiptsConfig::from_config(&v)?;
    cfg.validate()?;
    Ok(cfg)
}

/// Lower-case hex SHA-256 of the compact JSON of `body`.
pub fn body_sha256(body: &Value) -> String {
    let bytes = serde_json::to_vec(body).unwrap_or_default();
    hex::encode(Sha256::digest(&bytes))
}

/// Chain event kind of a receipt for `schema`.
pub fn chain_kind(schema: &str) -> String {
    format!("{schema}.receipt")
}

/// The hash receipt of `r` (never the body).
pub fn receipt(r: &SinkReading, body_sha256: &str, prev: Option<&str>) -> Value {
    let d = &r.delivery;
    let mut v = json!({
        "v": RECEIPT_VERSION,
        "body_sha256": body_sha256,
        "topic": d.topic,
        "schema": d.schema,
        "source_id": d.source_id,
        "node_id": d.node_id,
        "instance_id": r.instance_id,
        "seq": d.seq,
        "t_ns": d.t_ns,
        "recv_ns": d.recv_ns,
    });
    if let Some(p) = prev {
        v["prev_body_sha256"] = p.into();
    }
    if let Some(p) = &r.project_id {
        v["project_id"] = p.as_str().into();
    }
    // Cheap correlation keys a vsrgrp.metrics.v1 body carries; copied only
    // when they are small scalars or the split marker, never the readings.
    if let Some(c) = d.body.get("collected_at").and_then(Value::as_str).filter(|c| c.len() <= 64) {
        v["collected_at"] = c.into();
    }
    if let Some(p) = d.body.get("part").filter(|p| p.is_object()) {
        v["part"] = p.clone();
    }
    v
}

/// Where receipts go: the kernel chain, or a test double.
pub trait ReceiptChain: Send + Sync + 'static {
    /// Append one receipt.
    fn append(&self, source: &str, kind: &str, payload: Value) -> Result<(), String>;
    /// Make every appended event durable on disk.
    fn persist(&self) -> Result<(), String>;
}

/// The kernel's chain, saved to its RVF checkpoint like
/// `Kernel::persist_chain_durable`.
pub struct KernelChain {
    cm: Arc<clawft_kernel::chain::ChainManager>,
    rvf: Option<PathBuf>,
}

impl KernelChain {
    /// `checkpoint` is the kernel's `effective_checkpoint_path()` (the JSON
    /// path; the RVF file sits beside it). `None`: appends are kept in
    /// memory until the kernel saves them at shutdown.
    pub fn new(cm: Arc<clawft_kernel::chain::ChainManager>, checkpoint: Option<String>) -> Self {
        let rvf = checkpoint.map(|c| PathBuf::from(c).with_extension("rvf"));
        Self { cm, rvf }
    }
}

impl ReceiptChain for KernelChain {
    fn append(&self, source: &str, kind: &str, payload: Value) -> Result<(), String> {
        self.cm.append(source, kind, Some(payload));
        Ok(())
    }

    fn persist(&self) -> Result<(), String> {
        let path = self.rvf.as_ref().ok_or("the chain has no checkpoint path")?;
        self.cm.save_to_rvf_durable(path).map_err(|e| format!("chain checkpoint: {e}"))?;
        self.cm.record_cutover(path).map_err(|e| format!("chain cutover record: {e}"))?;
        Ok(())
    }
}

/// What the receipt sinks did.
#[derive(Debug, Default)]
pub struct Counters {
    /// Receipts appended.
    pub appended: AtomicU64,
    /// Appends that failed.
    pub append_errors: AtomicU64,
    /// Durable saves that succeeded.
    pub persisted: AtomicU64,
    /// Durable saves that failed.
    pub persist_errors: AtomicU64,
}

/// Running receipt sinks.
pub struct ReceiptSinks {
    stop: watch::Sender<bool>,
    consumers: Mutex<Vec<JoinHandle<()>>>,
    persister: Mutex<Option<JoinHandle<()>>>,
    chain: Arc<dyn ReceiptChain>,
    /// Counts, for logs and tests.
    pub counters: Arc<Counters>,
    /// The sinks that were added.
    pub attached: Vec<SinkSpec>,
}

/// Add a sink per active `(kind, schema)` of `cfg` on `broker` and start
/// draining them into `chain`. `Ok(None)`: off (nothing added). A sink the
/// broker refuses is logged and skipped; the rest still run. Must be called
/// inside a tokio runtime.
pub fn attach(
    broker: &Broker,
    cfg: &ReceiptsConfig,
    chain: Arc<dyn ReceiptChain>,
) -> Result<Option<ReceiptSinks>, String> {
    cfg.validate()?;
    let wanted = cfg.active_sinks();
    if wanted.is_empty() {
        return Ok(None);
    }
    let (stop, stop_rx) = watch::channel(false);
    let counters = Arc::new(Counters::default());
    let mut consumers = Vec::new();
    let mut attached = Vec::new();
    for s in wanted {
        match broker.add_sink(&s.kind, &s.schema, cfg.queue) {
            Ok(rx) => {
                consumers.push(tokio::spawn(consume(rx, chain.clone(), counters.clone(), stop_rx.clone())));
                attached.push(s.clone());
            }
            Err(e) => tracing::warn!(
                target: "cogbus", kind = %s.kind, schema = %s.schema, error = %e.message,
                "chain receipt sink not added"
            ),
        }
    }
    if attached.is_empty() {
        return Err(format!("[{SECTION}]: no receipt sink could be added"));
    }
    let every = Duration::from_secs(cfg.persist_interval_secs);
    let persister = tokio::spawn(persist_every(every, chain.clone(), counters.clone(), stop_rx));
    Ok(Some(ReceiptSinks {
        stop,
        consumers: Mutex::new(consumers),
        persister: Mutex::new(Some(persister)),
        chain,
        counters,
        attached,
    }))
}

async fn consume(
    mut rx: mpsc::Receiver<SinkReading>,
    chain: Arc<dyn ReceiptChain>,
    counters: Arc<Counters>,
    mut stop: watch::Receiver<bool>,
) {
    let mut prev: HashMap<String, String> = HashMap::new();
    loop {
        tokio::select! {
            biased;
            _ = stop.changed() => break,
            r = rx.recv() => match r {
                Some(r) => one(&chain, &counters, &mut prev, r).await,
                None => return,
            },
        }
    }
    // Shutdown: what is already queued still gets its receipt.
    while let Ok(r) = rx.try_recv() {
        one(&chain, &counters, &mut prev, r).await;
    }
}

async fn one(chain: &Arc<dyn ReceiptChain>, counters: &Counters, prev: &mut HashMap<String, String>, r: SinkReading) {
    let sha = body_sha256(&r.delivery.body);
    let payload = receipt(&r, &sha, prev.get(&r.delivery.topic).map(String::as_str));
    let kind = chain_kind(&r.delivery.schema);
    let c = chain.clone();
    let res = tokio::task::spawn_blocking(move || c.append(CHAIN_SOURCE, &kind, payload))
        .await
        .unwrap_or_else(|e| Err(format!("append task: {e}")));
    match res {
        Ok(()) => {
            counters.appended.fetch_add(1, Ordering::Relaxed);
            prev.insert(r.delivery.topic, sha);
        }
        Err(e) => {
            let n = counters.append_errors.fetch_add(1, Ordering::Relaxed);
            if n.is_power_of_two() || n == 0 {
                tracing::warn!(target: "cogbus", error = %e, failures = n + 1, "chain receipt not appended");
            }
        }
    }
}

async fn persist_now(chain: &Arc<dyn ReceiptChain>, counters: &Counters) {
    let c = chain.clone();
    let res = tokio::task::spawn_blocking(move || c.persist())
        .await
        .unwrap_or_else(|e| Err(format!("persist task: {e}")));
    match res {
        Ok(()) => {
            counters.persisted.fetch_add(1, Ordering::Relaxed);
        }
        Err(e) => {
            let n = counters.persist_errors.fetch_add(1, Ordering::Relaxed);
            if n.is_power_of_two() || n == 0 {
                tracing::warn!(target: "cogbus", error = %e, failures = n + 1, "chain receipts not made durable; retried next interval");
            }
        }
    }
}

async fn persist_every(
    every: Duration,
    chain: Arc<dyn ReceiptChain>,
    counters: Arc<Counters>,
    mut stop: watch::Receiver<bool>,
) {
    let mut tick = tokio::time::interval_at(tokio::time::Instant::now() + every, every);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            biased;
            _ = stop.changed() => return,
            _ = tick.tick() => persist_now(&chain, &counters).await,
        }
    }
}

impl ReceiptSinks {
    /// Stop: drain what is queued into the chain (within `timeout`), then
    /// make the chain durable once. Idempotent.
    pub async fn shutdown(&self, timeout: Duration) {
        if self.stop.send_replace(true) {
            return;
        }
        let consumers: Vec<_> = self.consumers.lock().map(|mut g| std::mem::take(&mut *g)).unwrap_or_default();
        let drained = tokio::time::timeout(timeout, async {
            for h in consumers {
                let _ = h.await;
            }
        })
        .await;
        if drained.is_err() {
            tracing::warn!(target: "cogbus", "chain receipt queues not drained before shutdown");
        }
        if let Some(h) = self.persister.lock().ok().and_then(|mut g| g.take()) {
            let _ = h.await;
        }
        persist_now(&self.chain, &self.counters).await;
    }
}

static RUNTIME: OnceLock<ReceiptSinks> = OnceLock::new();

/// Daemon wiring: load the section from `home`'s `weave.toml` and attach
/// to `broker` (first call wins). Off, or broken config: nothing added.
pub async fn install(broker: &Broker, home: Option<&Path>, chain: Arc<dyn ReceiptChain>) {
    if RUNTIME.get().is_some() {
        return;
    }
    let cfg = match home {
        Some(h) => match load(h).await {
            Ok(c) => c,
            Err(e) => {
                tracing::error!(error = %e, "cogbus chain receipts are OFF: weave.toml [cogbus_receipts] is invalid");
                return;
            }
        },
        None => return,
    };
    match attach(broker, &cfg, chain) {
        Ok(None) => {}
        Ok(Some(rt)) => {
            let names: Vec<String> = rt.attached.iter().map(|s| format!("{}/{}", s.kind, s.schema)).collect();
            tracing::info!(target: "cogbus", sinks = ?names, persist_secs = cfg.persist_interval_secs, queue = cfg.queue, "cogbus chain receipts on");
            let _ = RUNTIME.set(rt);
        }
        Err(e) => tracing::error!(error = %e, "cogbus chain receipts are OFF"),
    }
}

/// Daemon shutdown step: drain and persist, when receipts are on.
pub async fn shutdown(timeout: Duration) {
    if let Some(rt) = RUNTIME.get() {
        rt.shutdown(timeout).await;
    }
}

#[cfg(test)]
#[path = "cogbus_receipts_tests.rs"]
mod tests;
