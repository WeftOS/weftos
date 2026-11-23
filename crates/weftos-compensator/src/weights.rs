//! The beam-weight ramp (C5, "adaptive source weights"): a slow, reversible, audited fusion
//! weight per source, driven by the C5 tracker's view of that source.
//!
//! The ramp reads the tracker's health, contradicted fraction and lane-warning tag once per tick
//! and produces a weight in `[0, 1]` for the fusion step.
//!
//! - A source that abstains (health Persistent or Probation, which is exactly
//!   [`Disposition::Abstains`](weftos_sensor_health::Disposition::Abstains)) has weight 0 at once.
//!   The ramp never gives an abstaining source a non-zero weight. Fusion abstains rather than
//!   down-weighting a contradicted reading, so there is no partial weight in those states.
//! - A source that leaves an abstaining state restarts at
//!   [`WeightConfig::recover_floor`] and climbs to 1 over
//!   [`WeightConfig::ramp_up_window_ms`] (by default the tracker's recover window).
//! - A Watching source, or one carrying a lane warning, is pre-emptively down-weighted by
//!   `1 - watch_slope * fraction`, never below [`WeightConfig::watch_floor`] and never to 0.
//! - Up moves credit at most [`WeightConfig::max_credit_ms`] per update, so a long gap between
//!   updates cannot restore trust in one step.
//! - Down moves are fast ([`WeightConfig::down_rate_per_s`]); up moves are slow. Every state
//!   jump, and every drift of more than [`WeightConfig::audit_epsilon`], is recorded as a
//!   [`WeightChange`].
//!
//! Pure: time enters only as the tick time in [`WeightInput::at`]. No I/O, no clock.

use core::fmt;

use weftos_sensor_health::{
    ContradictionHealth, ContradictionTracker, ReadingTag, SensorId, TrackerConfig, UnixMillis,
};

/// Settings for a [`WeightRamp`]. Validate with [`WeightConfig::validate`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WeightConfig {
    /// Weight a source restarts at when it leaves Persistent or Probation, in `(0, 1]`.
    pub recover_floor: f64,
    /// Time to climb from 0 to 1 at the up-slew rate, in ms. The climb from
    /// `recover_floor` to 1 takes `(1 - recover_floor)` of this. Positive.
    pub ramp_up_window_ms: i64,
    /// Pre-emptive penalty per unit of contradicted fraction (Watching or lane warning), `>= 0`.
    pub watch_slope: f64,
    /// Lowest weight the pre-emptive penalty can reach, in `(0, 1]`.
    pub watch_floor: f64,
    /// Down-slew limit in weight per second. Positive.
    pub down_rate_per_s: f64,
    /// A drift larger than this since the last audited value is recorded, in `(0, 1)`.
    pub audit_epsilon: f64,
    /// Most elapsed time, in ms, one update may credit toward an up-slew. Positive.
    ///
    /// Elapsed time between updates is wall time, not evidence. Capping the credit means a
    /// stalled producer or a restart gap cannot restore trust in one step: the climb only
    /// advances by at most this much per update, so it needs a run of regular ticks. Set it to a
    /// few tick periods. Down moves are not capped (fail toward lower weight).
    pub max_credit_ms: i64,
}

impl Default for WeightConfig {
    fn default() -> Self {
        Self {
            recover_floor: 0.25,
            // The tracker's default recover window: max(600 s, 2 x enter window).
            ramp_up_window_ms: 600_000,
            watch_slope: 1.0,
            watch_floor: 0.25,
            down_rate_per_s: 0.05,
            audit_epsilon: 0.02,
            max_credit_ms: 10_000,
        }
    }
}

impl WeightConfig {
    /// The defaults, with the ramp-up window taken from the tracker's recover window.
    #[must_use]
    pub fn from_tracker(tracker: &TrackerConfig) -> Self {
        let ms = i64::try_from(tracker.recover_window().as_millis()).unwrap_or(i64::MAX);
        Self {
            ramp_up_window_ms: ms.max(1),
            ..Self::default()
        }
    }

    /// Checks every field.
    ///
    /// # Errors
    ///
    /// [`WeightConfigError`] naming the first field out of range or not finite.
    pub fn validate(&self) -> Result<(), WeightConfigError> {
        let unit = |v: f64| v.is_finite() && v > 0.0 && v <= 1.0;
        if !unit(self.recover_floor) {
            return Err(WeightConfigError::RecoverFloor(self.recover_floor));
        }
        if !unit(self.watch_floor) {
            return Err(WeightConfigError::WatchFloor(self.watch_floor));
        }
        if !self.watch_slope.is_finite() || self.watch_slope < 0.0 {
            return Err(WeightConfigError::WatchSlope(self.watch_slope));
        }
        if self.ramp_up_window_ms <= 0 {
            return Err(WeightConfigError::RampUpWindow(self.ramp_up_window_ms));
        }
        if !self.down_rate_per_s.is_finite() || self.down_rate_per_s <= 0.0 {
            return Err(WeightConfigError::DownRate(self.down_rate_per_s));
        }
        if !(self.audit_epsilon.is_finite() && self.audit_epsilon > 0.0 && self.audit_epsilon < 1.0)
        {
            return Err(WeightConfigError::AuditEpsilon(self.audit_epsilon));
        }
        if self.max_credit_ms <= 0 {
            return Err(WeightConfigError::MaxCredit(self.max_credit_ms));
        }
        Ok(())
    }
}

/// A [`WeightConfig`] field is out of range.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub enum WeightConfigError {
    /// `recover_floor` must be in `(0, 1]`.
    RecoverFloor(f64),
    /// `watch_floor` must be in `(0, 1]`.
    WatchFloor(f64),
    /// `watch_slope` must be finite and non-negative.
    WatchSlope(f64),
    /// `ramp_up_window_ms` must be positive.
    RampUpWindow(i64),
    /// `down_rate_per_s` must be finite and positive.
    DownRate(f64),
    /// `audit_epsilon` must be in `(0, 1)`.
    AuditEpsilon(f64),
    /// `max_credit_ms` must be positive.
    MaxCredit(i64),
}

impl fmt::Display for WeightConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::RecoverFloor(v) => write!(f, "recover_floor {v} is not in (0, 1]"),
            Self::WatchFloor(v) => write!(f, "watch_floor {v} is not in (0, 1]"),
            Self::WatchSlope(v) => write!(f, "watch_slope {v} is not finite and non-negative"),
            Self::RampUpWindow(v) => write!(f, "ramp_up_window_ms {v} is not positive"),
            Self::DownRate(v) => write!(f, "down_rate_per_s {v} is not finite and positive"),
            Self::AuditEpsilon(v) => write!(f, "audit_epsilon {v} is not in (0, 1)"),
            Self::MaxCredit(v) => write!(f, "max_credit_ms {v} is not positive"),
        }
    }
}

impl std::error::Error for WeightConfigError {}

/// What the tracker says about one source at one tick.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WeightInput {
    /// Tick time. Must not go backwards between updates (an earlier time counts as no elapsed time).
    pub at: UnixMillis,
    /// The sensor's derived health.
    pub health: ContradictionHealth,
    /// The sensor's contradicted fraction (`None` with no eligible ticks).
    ///
    /// Only read while the source is penalised (Watching or lane warning). `None` and any
    /// non-finite value both mean "unknown" and are treated as the worst case, fraction 1, so the
    /// source gets the watch floor: unknown fails toward lower weight, never toward 1. Finite
    /// values are clamped to `[0, 1]`.
    pub contradicted_fraction: Option<f64>,
    /// The sensor carries the lane-warning reading tag.
    pub lane_warning: bool,
}

impl WeightInput {
    /// Reads the input for `sensor` from the tracker's query API.
    #[must_use]
    pub fn from_tracker(tracker: &ContradictionTracker, sensor: &SensorId, at: UnixMillis) -> Self {
        Self {
            at,
            health: tracker.health(sensor),
            contradicted_fraction: tracker.contradicted_fraction(sensor),
            lane_warning: tracker
                .reading_tags(sensor)
                .contains(&ReadingTag::LaneWarning),
        }
    }
}

/// Why a weight moved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum WeightReason {
    /// The source entered Persistent or Probation: weight jumped to 0.
    Abstains,
    /// The source left Persistent or Probation: weight restarted at the floor.
    ResumedAtFloor,
    /// Down-slew toward a pre-emptive penalty (Watching or lane warning).
    Penalised,
    /// Up-slew toward a higher target.
    Recovering,
}

/// One audited weight movement.
#[derive(Debug, Clone, PartialEq)]
pub struct WeightChange {
    /// The source.
    pub sensor: SensorId,
    /// Tick time of the movement.
    pub at: UnixMillis,
    /// The last audited weight.
    pub from: f64,
    /// The weight after this tick.
    pub to: f64,
    /// Why it moved.
    pub reason: WeightReason,
}

/// The ramp for one source.
#[derive(Debug, Clone)]
pub struct WeightRamp {
    sensor: SensorId,
    cfg: WeightConfig,
    weight: f64,
    audited: f64,
    last_ms: Option<i64>,
    abstaining: bool,
    audit: Vec<WeightChange>,
    dropped: u64,
}

/// Most entries the audit trail holds. When full, the oldest entry is dropped and counted in
/// [`WeightRamp::audit_dropped`]. Drain each tick to lose nothing.
pub const MAX_AUDIT_ENTRIES: usize = 1024;

impl WeightRamp {
    /// A ramp at weight 1.
    ///
    /// # Errors
    ///
    /// [`WeightConfigError`] when `cfg` fails [`WeightConfig::validate`].
    pub fn new(sensor: SensorId, cfg: WeightConfig) -> Result<Self, WeightConfigError> {
        cfg.validate()?;
        Ok(Self {
            sensor,
            cfg,
            weight: 1.0,
            audited: 1.0,
            last_ms: None,
            abstaining: false,
            audit: Vec::new(),
            dropped: 0,
        })
    }

    /// The current weight in `[0, 1]`.
    #[must_use]
    pub fn weight(&self) -> f64 {
        self.weight
    }

    /// Entries dropped (oldest first) because the trail reached [`MAX_AUDIT_ENTRIES`].
    #[must_use]
    pub fn audit_dropped(&self) -> u64 {
        self.dropped
    }

    /// The audit trail since the last [`WeightRamp::drain_audit`], at most [`MAX_AUDIT_ENTRIES`].
    #[must_use]
    pub fn audit(&self) -> &[WeightChange] {
        &self.audit
    }

    /// Takes the audit trail, leaving it empty. The dropped counter is not reset.
    pub fn drain_audit(&mut self) -> Vec<WeightChange> {
        std::mem::take(&mut self.audit)
    }

    /// Advances one tick and returns the new weight.
    pub fn update(&mut self, input: &WeightInput) -> f64 {
        let now = input.at.get();
        let elapsed_ms = self
            .last_ms
            .map_or(0, |last| now.saturating_sub(last).max(0));
        self.last_ms = Some(self.last_ms.map_or(now, |last| last.max(now)));
        if matches!(
            input.health,
            ContradictionHealth::Persistent | ContradictionHealth::Probation
        ) {
            self.abstaining = true;
            if self.weight > 0.0 {
                self.weight = 0.0;
                self.log(input.at, WeightReason::Abstains);
            }
            return self.weight;
        }
        let target = self.target(input);
        if self.abstaining {
            self.abstaining = false;
            self.weight = self.cfg.recover_floor.min(target);
            self.log(input.at, WeightReason::ResumedAtFloor);
            return self.weight;
        }
        let (secs, up_secs, up_rate);
        #[expect(
            clippy::cast_precision_loss,
            reason = "millisecond counts are far below 2^53"
        )]
        {
            secs = elapsed_ms as f64 / 1000.0;
            up_secs = elapsed_ms.min(self.cfg.max_credit_ms) as f64 / 1000.0;
            up_rate = 1000.0 / self.cfg.ramp_up_window_ms as f64;
        }
        let reason = if self.weight < target {
            self.weight = (self.weight + up_secs * up_rate).min(target);
            WeightReason::Recovering
        } else {
            self.weight = (self.weight - secs * self.cfg.down_rate_per_s).max(target);
            WeightReason::Penalised
        };
        let settled = (self.weight - target).abs() < f64::EPSILON;
        let drifted = (self.weight - self.audited).abs() > self.cfg.audit_epsilon;
        if drifted || (settled && (self.weight - self.audited).abs() > f64::EPSILON) {
            self.log(input.at, reason);
        }
        self.weight
    }

    fn target(&self, input: &WeightInput) -> f64 {
        let penalised = input.health == ContradictionHealth::Watching || input.lane_warning;
        if !penalised {
            return 1.0;
        }
        let fraction = input
            .contradicted_fraction
            .filter(|f| f.is_finite())
            .map_or(1.0, |f| f.clamp(0.0, 1.0));
        (1.0 - self.cfg.watch_slope * fraction).clamp(self.cfg.watch_floor, 1.0)
    }

    fn log(&mut self, at: UnixMillis, reason: WeightReason) {
        if self.audit.len() >= MAX_AUDIT_ENTRIES {
            self.audit.remove(0);
            self.dropped = self.dropped.saturating_add(1);
        }
        self.audit.push(WeightChange {
            sensor: self.sensor.clone(),
            at,
            from: self.audited,
            to: self.weight,
            reason,
        });
        self.audited = self.weight;
    }
}

#[cfg(test)]
#[path = "weights_tests.rs"]
mod tests;
