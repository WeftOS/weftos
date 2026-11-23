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
}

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
        })
    }

    /// The current weight in `[0, 1]`.
    #[must_use]
    pub fn weight(&self) -> f64 {
        self.weight
    }

    /// The audit trail since the last [`WeightRamp::drain_audit`].
    #[must_use]
    pub fn audit(&self) -> &[WeightChange] {
        &self.audit
    }

    /// Takes the audit trail, leaving it empty.
    pub fn drain_audit(&mut self) -> Vec<WeightChange> {
        std::mem::take(&mut self.audit)
    }

    /// Advances one tick and returns the new weight.
    pub fn update(&mut self, input: &WeightInput) -> f64 {
        let now = input.at.get();
        let elapsed_ms = self.last_ms.map_or(0, |last| (now - last).max(0));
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
        #[allow(clippy::cast_precision_loss)]
        let secs = elapsed_ms as f64 / 1000.0;
        #[allow(clippy::cast_precision_loss)]
        let up_rate = 1000.0 / self.cfg.ramp_up_window_ms as f64;
        let reason = if self.weight < target {
            self.weight = (self.weight + secs * up_rate).min(target);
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
        let fraction = input.contradicted_fraction.map_or(0.0, |f| {
            if f.is_finite() {
                f.clamp(0.0, 1.0)
            } else {
                1.0
            }
        });
        (1.0 - self.cfg.watch_slope * fraction).clamp(self.cfg.watch_floor, 1.0)
    }

    fn log(&mut self, at: UnixMillis, reason: WeightReason) {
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
mod tests {
    use super::*;

    fn ramp() -> WeightRamp {
        WeightRamp::new(SensorId::new("s").expect("id"), WeightConfig::default()).expect("cfg")
    }

    fn input(at_s: i64, health: ContradictionHealth, fraction: Option<f64>) -> WeightInput {
        WeightInput {
            at: UnixMillis::new(at_s * 1000),
            health,
            contradicted_fraction: fraction,
            lane_warning: false,
        }
    }

    #[test]
    fn persistent_drops_to_zero_at_once_and_resumes_at_the_floor() {
        let mut r = ramp();
        assert!((r.update(&input(0, ContradictionHealth::Clear, None)) - 1.0).abs() < 1e-12);
        assert!(
            r.update(&input(2, ContradictionHealth::Persistent, Some(0.9)))
                .abs()
                < 1e-12
        );
        assert!(
            r.update(&input(4, ContradictionHealth::Probation, None))
                .abs()
                < 1e-12
        );
        let w = r.update(&input(6, ContradictionHealth::Clear, None));
        assert!((w - 0.25).abs() < 1e-12, "{w}");
        let reasons: Vec<_> = r.audit().iter().map(|c| c.reason).collect();
        assert_eq!(
            reasons,
            [WeightReason::Abstains, WeightReason::ResumedAtFloor]
        );
    }

    #[test]
    fn ramp_up_is_slow_and_reaches_one_after_the_window() {
        let mut r = ramp();
        r.update(&input(0, ContradictionHealth::Persistent, None));
        r.update(&input(2, ContradictionHealth::Clear, None));
        let w = r.update(&input(4, ContradictionHealth::Clear, None));
        assert!(w > 0.25 && w < 0.26, "{w}");
        for s in (6..=700).step_by(2) {
            r.update(&input(s, ContradictionHealth::Clear, None));
        }
        assert!((r.weight() - 1.0).abs() < 1e-12);
        let last = r.audit().last().expect("audit");
        assert!((last.to - 1.0).abs() < 1e-12, "trail ends at the weight");
    }

    #[test]
    fn watching_penalty_is_proportional_floored_and_never_zero() {
        let mut r = ramp();
        for s in (0..60).step_by(2) {
            r.update(&input(s, ContradictionHealth::Watching, Some(0.4)));
        }
        assert!((r.weight() - 0.6).abs() < 1e-12);
        for s in (60..120).step_by(2) {
            r.update(&input(s, ContradictionHealth::Watching, Some(1.0)));
        }
        assert!((r.weight() - 0.25).abs() < 1e-12);
    }

    #[test]
    fn invalid_config_is_rejected() {
        let bad = WeightConfig {
            recover_floor: 0.0,
            ..WeightConfig::default()
        };
        assert!(matches!(
            bad.validate(),
            Err(WeightConfigError::RecoverFloor(_))
        ));
        let nan = WeightConfig {
            watch_slope: f64::NAN,
            ..WeightConfig::default()
        };
        assert!(nan.validate().is_err());
    }
}
