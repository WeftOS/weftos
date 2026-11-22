//! Gate configuration, the ADR-029 actions and construction errors.

use std::error::Error;
use std::fmt;

use weftos_sensor_health::{GroupError, IdError, TagTrust};

/// Default producer id stamped on every vote.
pub const DEFAULT_PRODUCER: &str = "weftos-compensator";

/// Default phenomenon tag that marks a CSI-derived source (it is not a `common-cause:` tag).
pub const DEFAULT_CSI_TAG: &str = "sensor-class:csi";

/// What the fusion should do with a sensor's reading this tick (ADR-029 actions).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Action {
    /// Fuse at the believed noise.
    Accept,
    /// Fuse with the variance inflated by [`GateConfig::predict_only_variance_scale`].
    PredictOnly,
    /// Do not fuse this reading. This is not a "contradicted" verdict by itself.
    Reject,
    /// There is no reading to fuse this tick (a dropout). Nothing to inflate or reject, and the
    /// variance multiplier is 1.0 so a caller that applies it blindly changes nothing.
    Abstain,
    /// The reading has been rejected for [`GateConfig::recalibrate_after_ms`]: recalibrate.
    Recalibrate,
}

/// The gate's tunables. Every field has a documented default.
#[derive(Debug, Clone, PartialEq)]
pub struct GateConfig {
    /// Producer id stamped on each vote. Default [`DEFAULT_PRODUCER`].
    pub producer: String,
    /// Common-cause tags the producer advertises (`common-cause:<kind>:<group>`), attached to every
    /// vote as owner-trusted producer tags. The host decides the tags' trust; leave empty to send
    /// none. Default empty.
    pub producer_tags: Vec<String>,
    /// Trust given to each sensor's configured tags. Only `Enrolled` and `OperatorConfigured`
    /// count toward independence, so `SelfAdvertised` makes every sensor untagged and unable to
    /// be a rig. Default `OperatorConfigured`.
    pub tag_trust: TagTrust,
    /// Eligible ticks in the windowed NIS. Default 5.
    pub window_len: usize,
    /// Cap on one tick's reduced chi2 inside the window, so one wild spike cannot fill the window
    /// alone. The vote always carries the raw value. Default 36.0 (4x the reject edge): with the
    /// default window a single spike lifts the windowed mean to at most `(36 + 4) / 5 = 8`, below
    /// the edge.
    pub per_tick_clip: f64,
    /// A gap in a sensor's usable readings longer than this clears its NIS window and reject
    /// timer, ms. `None` derives it as `window_len` times the shortest interval seen between two
    /// usable ticks of that sensor (the window's own time span); before an interval is known no
    /// gap can be detected. A dropout and an ineligible spell both count as a gap, because only
    /// usable readings advance the clock. Default `None`.
    pub max_gap_ms: Option<i64>,
    /// Reject edge on reduced chi2 (windowed for the action, per tick for the vote). Strictly
    /// above rejects; exactly this value is `Supported`. Default 9.0.
    pub reject_reduced_chi2: f64,
    /// Variance multiplier for [`Action::PredictOnly`]. Default 3.0.
    pub predict_only_variance_scale: f64,
    /// Time in the reject state before `Recalibrate`, ms. Default 10 000 (ADR-029).
    pub recalibrate_after_ms: i64,
    /// Sensors carrying this tag are CSI-derived. A CSI target whose estimate and rigs are all
    /// CSI is never contradicted or rejected on that basis (ADR-029 already gates CSI links inside
    /// RuView). `None` disables the rule. Default `Some(DEFAULT_CSI_TAG)`.
    pub csi_tag: Option<String>,
}

impl Default for GateConfig {
    fn default() -> Self {
        Self {
            producer: DEFAULT_PRODUCER.to_owned(),
            producer_tags: Vec::new(),
            tag_trust: TagTrust::OperatorConfigured,
            window_len: 5,
            max_gap_ms: None,
            per_tick_clip: 36.0,
            reject_reduced_chi2: 9.0,
            predict_only_variance_scale: 3.0,
            recalibrate_after_ms: 10_000,
            csi_tag: Some(DEFAULT_CSI_TAG.to_owned()),
        }
    }
}

impl GateConfig {
    pub(super) fn validate(&self) -> Result<(), GateError> {
        let positive = |v: f64| v.is_finite() && v > 0.0;
        if self.window_len == 0 {
            return Err(GateError::Config("window_len must be at least 1"));
        }
        if !positive(self.reject_reduced_chi2) || !positive(self.per_tick_clip) {
            return Err(GateError::Config(
                "reject_reduced_chi2 and per_tick_clip must be positive and finite",
            ));
        }
        if !self.predict_only_variance_scale.is_finite() || self.predict_only_variance_scale < 1.0 {
            return Err(GateError::Config(
                "predict_only_variance_scale must be finite and at least 1",
            ));
        }
        if self.max_gap_ms.is_some_and(|g| g < 0) {
            return Err(GateError::Config("max_gap_ms must not be negative"));
        }
        if self.recalibrate_after_ms < 0 {
            return Err(GateError::Config(
                "recalibrate_after_ms must not be negative",
            ));
        }
        Ok(())
    }
}

/// The 95% chi-square quantile for `dim` degrees of freedom: the accept edge on NIS.
///
/// Exact table to 4 components (1: 3.841, 2: 5.991), Wilson-Hilferty beyond.
#[must_use]
pub fn accept_nis(dim: usize) -> f64 {
    match dim {
        0 | 1 => 3.841,
        2 => 5.991,
        3 => 7.815,
        4 => 9.488,
        d => {
            let d = super::estimate::dim_f64(d);
            let c = 2.0 / (9.0 * d);
            d * (1.0 - c + 1.644_853_6 * c.sqrt()).powi(3)
        }
    }
}

/// Why a [`Gate`](super::Gate) could not be built.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum GateError {
    /// The configuration is out of range.
    Config(&'static str),
    /// A sensor id or evidence level is invalid.
    Id {
        /// Sensor index.
        sensor: usize,
        /// The cause.
        source: IdError,
    },
    /// A sensor tag is malformed.
    Tag {
        /// Sensor index (`usize::MAX` for a producer tag).
        sensor: usize,
        /// The cause.
        source: GroupError,
    },
    /// A sensor definition is inconsistent.
    Sensor {
        /// Sensor index.
        sensor: usize,
        /// What is wrong.
        what: &'static str,
    },
}

impl fmt::Display for GateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Config(what) => write!(f, "invalid gate config: {what}"),
            Self::Id { sensor, source } => write!(f, "sensor {sensor}: {source}"),
            Self::Tag { sensor, source } => write!(f, "sensor {sensor}: bad tag: {source}"),
            Self::Sensor { sensor, what } => write!(f, "sensor {sensor}: {what}"),
        }
    }
}

impl Error for GateError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Id { source, .. } => Some(source),
            Self::Tag { source, .. } => Some(source),
            _ => None,
        }
    }
}
