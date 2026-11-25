//! A small user-space WeftOS cog that publishes one host's Prometheus readings
//! as a mesh sensor stream (first target: 8G, `vsrgrp`).
//!
//! Every `cadence` it runs a named PromQL [`registry`] against the local
//! Prometheus, packs the raw instant vectors into a `vsrgrp.metrics.v1`
//! message ([`payload`]; the type is
//! [`clawft_types::cog_topics::MetricsV1`]) and publishes it as a cogbus
//! `reading` on `host.metrics/<source_id>` through the node daemon's broker
//! ([`publish`], ADR-122). The node's mesh topic hub serves that topic to
//! admitted peers as `weftos://<mesh>/sensors/<source_id>/topics/host.metrics`
//! (ADR-114). Node identity, Noise key exchange, transport and pairing are the
//! node daemon's, not this cog's.
//!
//! Graph-side principle: this publisher is a source of raw-ish readings only.
//! It never computes a rate, converts a unit, aggregates the other tenant's
//! cards or downsamples. Retention, normalisation, rollups, the cadence of
//! views and every derived series are the WeftOS graph's job.
//!
//! Our cards are keyed by PCI bus address, resolved once from sysfs and
//! persisted ([`cards`]); `hl-smi topo` mislabels cards on 8G and the AIP
//! index has moved between boots.
//!
//! The `http-heartbeat` feature keeps a legacy HTTP node-API client under test
//! ([`http`]); it is not the publish path and the binary does not use it.

pub mod cards;
pub mod config;
#[cfg(feature = "http-heartbeat")]
pub mod http;
pub mod payload;
pub mod prom;
pub mod publish;
pub mod registry;
pub mod selfstat;
