//! A small user-space WeftOS dashboard reporter for one node (first target: 8G, `vsrgrp`).
//!
//! **Primary path: the heartbeat.** Every `cadence` (default 15 s) it runs a
//! named PromQL [`registry`] against the local Prometheus, packs the raw
//! instant vectors into a `vsrgrp.metrics.v1` block ([`payload`]; the type is
//! [`clawft_types::cog_topics::MetricsV1`]) and sends it on
//! `POST /api/nodes/heartbeat` as `report.metrics`, beside the stock weaver
//! report fields and an optional derived-view field `report.views`
//! ([`views`], `vsrgrp.views.v1`). See [`heartbeat`] for the request, the
//! 60 KiB report trim and the 401/403/413/400 handling. 8G dials out; the
//! control plane (vsgrp-cp) ingests `report.metrics` into its readings store.
//!
//! `report.metrics` stays raw: no `rate()`, no unit conversion, no aggregation
//! of the other tenant's cards, no downsampling. A failed query is listed in
//! `errors` and absent from `readings`, never sent as a zero. Derived values
//! live only in `report.views`, each with provenance.
//!
//! Our cards are keyed by PCI bus address, resolved once from sysfs and
//! persisted ([`cards`]); `hl-smi topo` mislabels cards on 8G and the AIP
//! index has moved between boots.
//!
//! **Optional, off by default (feature `cogbus`):** the same block as an
//! ADR-122 cogbus `reading` on `host.metrics/<source_id>` ([`publish`]), for a
//! node daemon that places this binary as a cog. It is not the attach to
//! vsgrp-cp.

#[cfg(not(unix))]
compile_error!(
    "weftos-dash-reporter supports Unix hosts only: the node token file is created 0600 and \
     checked with std::os::unix; a silent no-op on other platforms would weaken that check"
);

pub mod cards;
pub mod config;
pub mod heartbeat;
pub mod http;
pub mod payload;
pub mod prom;
#[cfg(feature = "cogbus")]
pub mod publish;
pub mod registry;
pub mod selfstat;
pub mod views;
