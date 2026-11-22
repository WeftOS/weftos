//! Shared data contract between the fixtures (C2), the gate (C3) and the metrics.
//!
//! Measurement model: each sensor observes the latent quantity `q` of its [`Quantity`], a vector of
//! [`Quantity::dim`] components. The model is linear with diagonal Gaussian noise:
//! `y[k] = scale[k] * q[k] + offset[k] + noise`, with `noise ~ N(0, sigma[k]^2)`.
//! The calibration (`scale`, `offset`, `sigma`) is what the operator believes. A faulty sensor
//! departs from it, and the fixture records the departure only in [`FaultLabel`]s.

/// What a sensor measures. Sensors of the same quantity can corroborate each other.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum Quantity {
    /// Occupancy or motion level, 0 (empty, still) to 1 (occupied, moving). One component.
    Presence,
    /// Air temperature in degrees C. One component.
    AirTemperature,
    /// CO2 in ppm. One component. It is slow and lagged; see [`ReadingFlags::lag_transition`].
    Co2,
    /// A walker's position in metres in the room frame (x, y). Two components (E0b).
    Position,
}

impl Quantity {
    /// The number of components.
    #[must_use]
    pub const fn dim(self) -> usize {
        match self {
            Self::Position => 2,
            _ => 1,
        }
    }
}

/// One sensor (or CSI link, or beam output) as the operator configured it.
#[derive(Debug, Clone, PartialEq)]
pub struct SensorDef {
    /// Sensor id, valid for `weftos_sensor_health::SensorId`.
    pub id: String,
    /// What it measures.
    pub quantity: Quantity,
    /// Zone id. Only sensors in the same zone corroborate each other.
    pub zone: String,
    /// `common-cause:<kind>:<group>` tags (ADR-320). Untagged sensors cannot be rigs.
    pub tags: Vec<String>,
    /// Believed per-component scale (length [`Quantity::dim`]).
    pub scale: Vec<f64>,
    /// Believed per-component offset.
    pub offset: Vec<f64>,
    /// Believed per-component noise sigma (> 0).
    pub sigma: Vec<f64>,
    /// Timing uncertainty sigma_t in ms (folded into S as (sigma_t * dy/dt)^2).
    pub sigma_t_ms: f64,
    /// Native reporting period in ms.
    pub native_period_ms: i64,
    /// Evidence level 0..=3 (`weftos_sensor_health::EvidenceLevel`).
    pub evidence_level: u8,
    /// True for a synthetic or derived source (cannot be a rig).
    pub synthetic: bool,
}

/// Per-reading conditions that make the reading ineligible for a vote (C3 card), or invalid.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)]
pub struct ReadingFlags {
    /// ADR-138 clock quality invalid.
    pub clock_invalid: bool,
    /// ADR-137 TimestampMismatch.
    pub timestamp_mismatch: bool,
    /// No clock_correction record.
    pub no_clock_correction: bool,
    /// ADR-137 PhaseAlignmentFailed (CSI nodes).
    pub phase_alignment_failed: bool,
    /// ADR-137 GeometryInsufficient (CSI nodes).
    pub geometry_insufficient: bool,
    /// Inside a modelled lag transition (for example the CO2 cycle).
    pub lag_transition: bool,
    /// A recalibration is in flight (including ADR-029 Recalibrate).
    pub recalibration_in_flight: bool,
    /// The frame is invalid.
    pub invalid_frame: bool,
    /// Node moved or bumped and not yet re-registered.
    pub node_moved: bool,
}

/// One reading of one sensor at one tick.
#[derive(Debug, Clone, PartialEq)]
pub struct Reading {
    /// Index into [`Fixture::sensors`].
    pub sensor: usize,
    /// The value (length [`Quantity::dim`]). `None` is a dropout: no reading this tick.
    pub value: Option<Vec<f64>>,
    /// Time derivative of the believed true signal, per component, per ms (for sigma_t folding).
    /// Zero when unknown.
    pub dydt_per_ms: Vec<f64>,
    /// Conditions on this reading.
    pub flags: ReadingFlags,
}

/// Every reading at one tick, already lag-aligned to the tick (alignment runs before the gate).
#[derive(Debug, Clone, PartialEq)]
pub struct Tick {
    /// Tick time, unix ms.
    pub at_ms: i64,
    /// One entry per sensor, in [`Fixture::sensors`] order.
    pub readings: Vec<Reading>,
}

/// The kinds of injected fault.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum FaultKind {
    /// A short large excursion.
    Spike,
    /// The value freezes.
    StuckAt,
    /// A constant bias.
    Offset,
    /// A bias that grows over time.
    Drift,
    /// The reading lags the truth.
    Lag,
    /// No readings.
    Dropout,
    /// E0b: a multipath ghost on one link (a persistent position bias).
    MultipathGhost,
    /// E0b: the router's own-transmit artifact (a false detection with no walker).
    OwnTxArtifact,
    /// E0b: a common-mode CFO jump on every link sharing a clock (one common cause).
    CommonModeCfoJump,
}

/// A fault the fixture injected, with its span. Hidden from the gate; used by the metrics.
#[derive(Debug, Clone, PartialEq)]
pub struct FaultLabel {
    /// The faulty sensors (more than one only for a common-mode fault).
    pub sensors: Vec<usize>,
    /// What kind.
    pub kind: FaultKind,
    /// First faulty tick, unix ms, inclusive.
    pub start_ms: i64,
    /// Last faulty tick, unix ms, inclusive.
    pub end_ms: i64,
}

/// A true event in the world (not a fault). Hidden from the gate; used by the metrics.
#[derive(Debug, Clone, PartialEq)]
pub struct TrueEvent {
    /// The sensors that can see it. One sensor is a true single-sensor event.
    pub seen_by: Vec<usize>,
    /// Start, unix ms, inclusive.
    pub start_ms: i64,
    /// End, unix ms, inclusive.
    pub end_ms: i64,
}

/// A generated fixture: what the gate sees (sensors, ticks) and the hidden truth.
#[derive(Debug, Clone, PartialEq)]
pub struct Fixture {
    /// The sensors.
    pub sensors: Vec<SensorDef>,
    /// The ticks, in time order.
    pub ticks: Vec<Tick>,
    /// Hidden truth per tick, per quantity in use: `(quantity, zone, value)`.
    pub truth: Vec<Vec<(Quantity, String, Vec<f64>)>>,
    /// Injected faults.
    pub faults: Vec<FaultLabel>,
    /// True events.
    pub events: Vec<TrueEvent>,
    /// The seed it was generated from.
    pub seed: u64,
}
