//! Contradiction votes and their validation.
//!
//! The tracker never raises a verdict. [`ContradictionVote::validate`] re-derives eligibility and
//! may only downgrade (`Supported` or `Contradicted` to `Uncorroborated`, or to
//! `Ineligible(InvalidNumeric)`) or reject a self-inconsistent vote.

use std::collections::BTreeSet;

use crate::cause::CauseSlug;
use crate::config::TrackerConfig;
use crate::error::VoteError;
use crate::group::IndependenceMap;
use crate::ids::{EvidenceLevel, ProducerId, SensorId, UnixMillis};

/// Why a tick cannot count. Unknown slugs from newer producers count toward nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum IneligibleReason {
    /// The clock quality flag is invalid.
    ClockQualityInvalid,
    /// Timestamps do not match.
    TimestampMismatch,
    /// No clock correction was applied.
    NoClockCorrection,
    /// A lag transition is in progress.
    LagTransition,
    /// A recalibration is in flight.
    RecalibrationInFlight,
    /// The frame was invalid.
    InvalidFrame,
    /// The node moved without being re-registered.
    NodeMovedUnregistered,
    /// A statistic was NaN, infinite or negative (assigned by the tracker).
    InvalidNumeric,
    /// A reason from a newer producer.
    Unrecognised(CauseSlug),
}

impl IneligibleReason {
    /// The wire slug.
    #[must_use]
    pub fn as_str(&self) -> &str {
        match self {
            Self::ClockQualityInvalid => "clock_quality_invalid",
            Self::TimestampMismatch => "timestamp_mismatch",
            Self::NoClockCorrection => "no_clock_correction",
            Self::LagTransition => "lag_transition",
            Self::RecalibrationInFlight => "recalibration_in_flight",
            Self::InvalidFrame => "invalid_frame",
            Self::NodeMovedUnregistered => "node_moved_unregistered",
            Self::InvalidNumeric => "invalid_numeric",
            Self::Unrecognised(slug) => slug.as_str(),
        }
    }

    /// Parses a wire slug; unknown slugs become [`IneligibleReason::Unrecognised`].
    #[must_use]
    pub fn from_slug(raw: &str) -> Self {
        match raw {
            "clock_quality_invalid" => Self::ClockQualityInvalid,
            "timestamp_mismatch" => Self::TimestampMismatch,
            "no_clock_correction" => Self::NoClockCorrection,
            "lag_transition" => Self::LagTransition,
            "recalibration_in_flight" => Self::RecalibrationInFlight,
            "invalid_frame" => Self::InvalidFrame,
            "node_moved_unregistered" => Self::NodeMovedUnregistered,
            "invalid_numeric" => Self::InvalidNumeric,
            other => Self::Unrecognised(CauseSlug::new(other)),
        }
    }
}
impl_slug_serde!(IneligibleReason);

/// A producer's verdict on one tick.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
#[non_exhaustive]
pub enum Verdict {
    /// The rigs support the sensor's reading.
    Supported,
    /// The rigs contradict it.
    Contradicted,
    /// Not enough independent evidence to say.
    Uncorroborated,
    /// The tick cannot be judged.
    Ineligible(IneligibleReason),
}

impl Verdict {
    /// True for `Supported` and `Contradicted`, the only verdicts that move counters.
    #[must_use]
    pub fn is_eligible(&self) -> bool {
        matches!(self, Self::Supported | Self::Contradicted)
    }
}

/// How far a rig is trusted for this tick.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
#[non_exhaustive]
pub enum RigStatus {
    /// Healthy.
    Known,
    /// Degraded.
    Degraded,
    /// Nothing known.
    Unknown,
}

/// One rig that took part in a vote.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct RigRef {
    /// The rig sensor.
    pub sensor: SensorId,
    /// Its status for this tick.
    pub status: RigStatus,
    /// Its evidence level.
    pub level: EvidenceLevel,
}

/// The producer's own statistics. Absent for sign-based votes, whose verdict is taken as attested.
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct VoteStats {
    /// Reduced chi2 of the target's innovation.
    pub innovation_reduced_chi2: f64,
    /// Reduced chi2 of the rigs' agreement with each other.
    pub rig_agreement_reduced_chi2: f64,
}

impl VoteStats {
    fn is_valid(self) -> bool {
        [
            self.innovation_reduced_chi2,
            self.rig_agreement_reduced_chi2,
        ]
        .iter()
        .all(|v| v.is_finite() && *v >= 0.0)
    }
}

/// A standardized residual of one rig, feeding the correlation check.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct RigResidual {
    /// The rig.
    pub rig: SensorId,
    /// Its standardized residual.
    pub standardized: f64,
}

/// A vote as sent by a producer.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ContradictionVote {
    sensor: SensorId,
    at: UnixMillis,
    producer: ProducerId,
    verdict: Verdict,
    target_level: EvidenceLevel,
    #[cfg_attr(feature = "serde", serde(default))]
    rigs: Vec<RigRef>,
    #[cfg_attr(feature = "serde", serde(default))]
    stats: Option<VoteStats>,
    #[cfg_attr(feature = "serde", serde(default))]
    residuals: Vec<RigResidual>,
}

impl ContradictionVote {
    /// A vote with no rigs, stats or residuals yet.
    #[must_use]
    pub fn new(
        sensor: SensorId,
        at: UnixMillis,
        producer: ProducerId,
        verdict: Verdict,
        target_level: EvidenceLevel,
    ) -> Self {
        Self {
            sensor,
            at,
            producer,
            verdict,
            target_level,
            rigs: Vec::new(),
            stats: None,
            residuals: Vec::new(),
        }
    }

    /// Sets the rigs that took part.
    #[must_use]
    pub fn with_rigs(mut self, rigs: Vec<RigRef>) -> Self {
        self.rigs = rigs;
        self
    }

    /// Sets the producer's statistics.
    #[must_use]
    pub fn with_stats(mut self, stats: VoteStats) -> Self {
        self.stats = Some(stats);
        self
    }

    /// Sets the rig residuals.
    #[must_use]
    pub fn with_residuals(mut self, residuals: Vec<RigResidual>) -> Self {
        self.residuals = residuals;
        self
    }

    /// The voted sensor.
    #[must_use]
    pub fn sensor(&self) -> &SensorId {
        &self.sensor
    }

    /// The vote time.
    #[must_use]
    pub fn at(&self) -> UnixMillis {
        self.at
    }

    /// The sending producer.
    #[must_use]
    pub fn producer(&self) -> &ProducerId {
        &self.producer
    }

    /// The producer's verdict.
    #[must_use]
    pub fn verdict(&self) -> &Verdict {
        &self.verdict
    }

    /// The evidence level the target is held to.
    #[must_use]
    pub fn target_level(&self) -> EvidenceLevel {
        self.target_level
    }

    /// The rigs that took part.
    #[must_use]
    pub fn rigs(&self) -> &[RigRef] {
        &self.rigs
    }

    /// The producer's statistics, if sent.
    #[must_use]
    pub fn stats(&self) -> Option<VoteStats> {
        self.stats
    }

    /// The rig residuals.
    #[must_use]
    pub fn residuals(&self) -> &[RigResidual] {
        &self.residuals
    }

    /// Validates the vote against the tracker's rules. Downgrade-only:
    ///
    /// 1. fewer than two distinct rigs gives `Uncorroborated`;
    /// 2. rigs from fewer than two independence groups (untagged or untrusted tags share one
    ///    group) give `Uncorroborated`;
    /// 3. a rig whose status is not `Known`, or whose level is below the target's, gives
    ///    `Uncorroborated`;
    /// 4. rig agreement chi2 strictly above the gate gives `Uncorroborated`;
    /// 5. `Contradicted` needs innovation chi2 strictly above the gate (exactly the gate is
    ///    `Supported`), otherwise the vote is rejected as inconsistent;
    /// 6. NaN, infinite or negative statistics give `Ineligible(InvalidNumeric)`.
    ///
    /// Rules 6 and 5 run first, then 1 to 4 in order. `Uncorroborated` and `Ineligible` votes
    /// pass through unchanged.
    ///
    /// # Errors
    /// Returns [`VoteError::InconsistentVerdict`] when the verdict contradicts the producer's
    /// own innovation statistic.
    pub fn validate(
        &self,
        cfg: &TrackerConfig,
        independence: &IndependenceMap<SensorId>,
    ) -> Result<ValidVote, VoteError> {
        if !self.verdict.is_eligible() {
            return Ok(self.finish(self.verdict.clone(), None));
        }
        let gate = cfg.chi2_gate();
        if let Some(stats) = self.stats {
            if !stats.is_valid() {
                return Ok(self.finish(Verdict::Ineligible(IneligibleReason::InvalidNumeric), None));
            }
            let over_gate = stats.innovation_reduced_chi2 > gate;
            if over_gate != (self.verdict == Verdict::Contradicted) {
                return Err(VoteError::InconsistentVerdict {
                    sensor: self.sensor.clone(),
                    producer: self.producer.clone(),
                    verdict: self.verdict.clone(),
                    innovation_reduced_chi2: stats.innovation_reduced_chi2,
                    gate,
                });
            }
        }
        match self.downgrade_reason(gate, independence) {
            Some(reason) => Ok(self.finish(Verdict::Uncorroborated, Some(reason))),
            None => Ok(self.finish(self.verdict.clone(), None)),
        }
    }

    fn downgrade_reason(
        &self,
        gate: f64,
        independence: &IndependenceMap<SensorId>,
    ) -> Option<DowngradeReason> {
        let distinct: BTreeSet<&SensorId> = self.rigs.iter().map(|r| &r.sensor).collect();
        if distinct.len() < 2 {
            return Some(DowngradeReason::TooFewRigs);
        }
        if independence.distinct_groups_of(distinct.iter().copied()) < 2 {
            return Some(DowngradeReason::RigsNotIndependent);
        }
        if self.rigs.iter().any(|r| r.status != RigStatus::Known) {
            return Some(DowngradeReason::RigNotKnown);
        }
        if self.rigs.iter().any(|r| r.level < self.target_level) {
            return Some(DowngradeReason::RigLevelBelowTarget);
        }
        if self
            .stats
            .is_some_and(|s| s.rig_agreement_reduced_chi2 > gate)
        {
            return Some(DowngradeReason::RigsDisagree);
        }
        None
    }

    fn finish(&self, verdict: Verdict, downgrade: Option<DowngradeReason>) -> ValidVote {
        ValidVote {
            sensor: self.sensor.clone(),
            at: self.at,
            producer: self.producer.clone(),
            verdict,
            downgrade,
            target_level: self.target_level,
            rigs: self.rigs.clone(),
            stats: self.stats,
            residuals: self.residuals.clone(),
        }
    }
}

/// Why a vote was downgraded to `Uncorroborated`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum DowngradeReason {
    /// Fewer than two distinct rigs.
    TooFewRigs,
    /// Rigs fall in fewer than two independence groups.
    RigsNotIndependent,
    /// A rig is not `Known`.
    RigNotKnown,
    /// A rig's evidence level is below the target's.
    RigLevelBelowTarget,
    /// Rig agreement chi2 is above the gate.
    RigsDisagree,
}

/// A vote that passed validation. Its verdict is what the lanes may count.
#[derive(Debug, Clone, PartialEq)]
pub struct ValidVote {
    sensor: SensorId,
    at: UnixMillis,
    producer: ProducerId,
    verdict: Verdict,
    downgrade: Option<DowngradeReason>,
    target_level: EvidenceLevel,
    rigs: Vec<RigRef>,
    stats: Option<VoteStats>,
    residuals: Vec<RigResidual>,
}

impl ValidVote {
    /// The voted sensor.
    #[must_use]
    pub fn sensor(&self) -> &SensorId {
        &self.sensor
    }

    /// The vote time.
    #[must_use]
    pub fn at(&self) -> UnixMillis {
        self.at
    }

    /// The sending producer.
    #[must_use]
    pub fn producer(&self) -> &ProducerId {
        &self.producer
    }

    /// The verdict after validation.
    #[must_use]
    pub fn verdict(&self) -> &Verdict {
        &self.verdict
    }

    /// Why the verdict was downgraded to `Uncorroborated`, if it was.
    #[must_use]
    pub fn downgrade(&self) -> Option<DowngradeReason> {
        self.downgrade
    }

    /// The evidence level the target was held to.
    #[must_use]
    pub fn target_level(&self) -> EvidenceLevel {
        self.target_level
    }

    /// The rigs that took part.
    #[must_use]
    pub fn rigs(&self) -> &[RigRef] {
        &self.rigs
    }

    /// The producer's statistics, if sent.
    #[must_use]
    pub fn stats(&self) -> Option<VoteStats> {
        self.stats
    }

    /// True when the producer sent no statistics (sign-based vote taken as attested).
    #[must_use]
    pub fn stats_absent(&self) -> bool {
        self.stats.is_none()
    }

    /// The rig residuals.
    #[must_use]
    pub fn residuals(&self) -> &[RigResidual] {
        &self.residuals
    }
}
