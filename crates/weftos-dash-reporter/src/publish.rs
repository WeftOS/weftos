//! Optional (feature `cogbus`), not the attach to vsgrp-cp: publishes ticks as
//! cogbus `reading` messages (ADR-122) on `<kind>/<source_id>`.
//!
//! The node daemon's broker stamps `node_id`, a per-topic `seq` and its receive
//! time beside our `t_ns`; its mesh topic hub serves the topic to admitted
//! peers as `weftos://<mesh>/sensors/<source_id>/topics/<kind>` (ADR-114) once
//! an operator exposes it. There is no per-message ack beyond the broker's
//! `seq`, and none is added here.

use std::future::Future;

const _: () = assert!(crate::payload::READING_CAP == weftos_cogbus::proto::MAX_BODY);

use clawft_types::cog_topics::{METRICS_SCHEMA, MetricsV1};
use serde_json::Value;

/// Something that takes one reading and returns its broker `seq`.
pub trait Sink {
    /// Publishes one body on `<kind>/<source_id>` with schema `vsrgrp.metrics.v1`.
    ///
    /// # Errors
    ///
    /// The broker's refusal or a closed connection, as text.
    fn publish(
        &self,
        kind: &str,
        source_id: &str,
        t_ns: u64,
        body: Value,
    ) -> impl Future<Output = Result<u64, String>> + Send;
}

impl Sink for weftos_cogbus::Client {
    async fn publish(
        &self,
        kind: &str,
        source_id: &str,
        t_ns: u64,
        body: Value,
    ) -> Result<u64, String> {
        weftos_cogbus::Client::publish(self, kind, source_id, METRICS_SCHEMA, t_ns, body)
            .await
            .map_err(|e| e.to_string())
    }
}

/// Publishes every part of one tick; returns the broker `seq` of each.
///
/// # Errors
///
/// The first part that was refused; later parts are not sent.
pub async fn tick<S: Sink>(
    sink: &S,
    kind: &str,
    source_id: &str,
    t_ns: u64,
    parts: Vec<MetricsV1>,
) -> Result<Vec<u64>, String> {
    let mut seqs = Vec::with_capacity(parts.len());
    for p in parts {
        let body = serde_json::to_value(&p).map_err(|e| e.to_string())?;
        seqs.push(sink.publish(kind, source_id, t_ns, body).await?);
    }
    Ok(seqs)
}

/// The local topic, `<kind>/<source_id>`.
#[must_use]
pub fn local_topic(kind: &str, source_id: &str) -> String {
    format!("{kind}/{source_id}")
}

/// The mesh name of the topic (ADR-114): `weftos://<mesh>/sensors/<source_id>/topics/<kind>`.
#[must_use]
pub fn mesh_uri(mesh: &str, kind: &str, source_id: &str) -> String {
    format!("weftos://{mesh}/sensors/{source_id}/topics/{kind}")
}
