//! Seeded fault-injection fixtures (card C2).
//!
//! - [`e0`]: the venq 5 s pack, one zone, presence / temperature / CO2 sensors.
//! - [`e0b`]: the beam fixture, a walker seen by a router beam and ESP32 links.
//!
//! Every fixture is a pure function of its seed and config, so the same inputs give the same
//! [`Fixture`](crate::model::Fixture) byte for byte. Hidden truth, fault labels and true events are
//! carried next to the ticks for the metrics; the gate must only read `sensors` and `ticks`.

mod e0;
mod e0b;
mod faults;
mod prng;

pub use e0::{Co2Event, Co2EventKind, E0Config, e0, sensor as e0_sensor};
pub use e0b::{
    CfoSpec, E0bConfig, GhostSpec, SpanSpec, e0b, e0b_single_rig_bias, sensor as e0b_sensor,
};
pub use faults::FaultSpec;
pub use prng::Prng;

use crate::model::SensorDef;

/// Tag that marks a CSI-derived sensor (router beam or ESP32 link).
///
/// It is deliberately not a `common-cause:` tag, so it never affects independence. The gate reads
/// it to apply the "no CSI-only double reject" rule.
pub const CSI_CLASS_TAG: &str = "sensor-class:csi";

/// Builds a one-component [`SensorDef`] with an identity-free calibration.
pub(crate) fn scalar_def(
    id: &str,
    quantity: crate::model::Quantity,
    tags: &[&str],
    (scale, offset, sigma): (f64, f64, f64),
    evidence_level: u8,
    native_period_ms: i64,
) -> SensorDef {
    SensorDef {
        id: id.to_string(),
        quantity,
        zone: "room".to_string(),
        tags: tags.iter().map(|t| (*t).to_string()).collect(),
        scale: vec![scale],
        offset: vec![offset],
        sigma: vec![sigma],
        sigma_t_ms: 200.0,
        native_period_ms,
        evidence_level,
        synthetic: false,
    }
}

/// The unix ms time of tick `k`.
pub(crate) fn tick_time(start_ms: i64, period_ms: i64, k: usize) -> i64 {
    start_ms.saturating_add(period_ms.saturating_mul(k as i64))
}
