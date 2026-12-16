//! Process-wide counters, logged every `--stats-interval` seconds.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

#[derive(Debug, Default)]
pub struct Stats {
    pub packs_ok: AtomicU64,
    pub packs_rejected: AtomicU64,
    pub logs: AtomicU64,
    pub router_reconnects: AtomicU64,
    pub mqtt_published: AtomicU64,
    pub mqtt_dropped: AtomicU64,
    pub mqtt_reconnects: AtomicU64,
    pub mesh_published: AtomicU64,
    pub mesh_failed: AtomicU64,
    pub leaf_msgs: AtomicU64,
    pub leaf_oversize: AtomicU64,
    pub records_skipped: AtomicU64,
}

impl Stats {
    pub fn inc(c: &AtomicU64) {
        c.fetch_add(1, Relaxed);
    }

    /// One-line `key=value` summary.
    pub fn line(&self) -> String {
        let g = |c: &AtomicU64| c.load(Relaxed);
        format!(
            "packs_ok={} packs_rejected={} logs={} router_reconnects={} mqtt_published={} mqtt_dropped={} \
             mqtt_reconnects={} mesh_published={} mesh_failed={} leaf_msgs={} leaf_oversize={} records_skipped={}",
            g(&self.packs_ok),
            g(&self.packs_rejected),
            g(&self.logs),
            g(&self.router_reconnects),
            g(&self.mqtt_published),
            g(&self.mqtt_dropped),
            g(&self.mqtt_reconnects),
            g(&self.mesh_published),
            g(&self.mesh_failed),
            g(&self.leaf_msgs),
            g(&self.leaf_oversize),
            g(&self.records_skipped),
        )
    }
}
