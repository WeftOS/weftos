//! Contradiction votes and their validation.
//!
//! The tracker never raises a verdict. [`ContradictionVote::validate`] re-derives eligibility and
//! may only downgrade (`Supported` or `Contradicted` to `Uncorroborated`, or to
//! `Ineligible(InvalidNumeric)`) or reject a self-inconsistent vote.

use std::collections::BTreeSet;

use crate::cause::CauseSlug;
use crate::config::TrackerConfig;
use crate::error::VoteError;
use crate::group::{IndependenceMap, ItemTags};
use crate::ids::{EvidenceLevel, ProducerId, SensorId, UnixMillis};

/// Most rigs one vote may list. A longer list is rejected: rigs are copied into every lane's tick
/// history and paired for the correlation check, so the size must be bounded at the boundary.
pub const MAX_RIGS_PER_VOTE: usize = 32;
/// Most rig residuals one vote may carry. A longer list is rejected.
pub const MAX_RESIDUALS_PER_VOTE: usize = 32;
/// Most producer common-cause tags one vote may carry. A longer set is rejected.
pub const MAX_TAGS_PER_VOTE: usize = 16;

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
    /// ADR-137 phase alignment failed on the affected CSI node.
    PhaseAlignmentFailed,
    /// ADR-137 geometry is insufficient on the affected CSI nodes.
    GeometryInsufficient,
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
            Self::PhaseAlignmentFailed => "phase_alignment_failed",
            Self::GeometryInsufficient => "geometry_insufficient",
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
            "phase_alignment_failed" => Self::PhaseAlignmentFailed,
            "geometry_insufficient" => Self::GeometryInsufficient,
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
#[non_exhaustive]
pub struct RigRef {
    /// The rig sensor.
    pub sensor: SensorId,
    /// Its status for this tick.
    pub status: RigStatus,
    /// Its evidence level.
    pub level: EvidenceLevel,
}

impl RigRef {
    /// A rig reference.
    #[must_use]
    pub fn new(sensor: SensorId, status: RigStatus, level: EvidenceLevel) -> Self {
        Self {
            sensor,
            status,
            level,
        }
    }
}

/// The producer's own statistics. Absent for sign-based votes, whose verdict is taken as attested.
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub struct VoteStats {
    /// Reduced chi2 of the target's innovation.
    pub innovation_reduced_chi2: f64,
    /// Reduced chi2 of the rigs' agreement with each other.
    pub rig_agreement_reduced_chi2: f64,
}

impl VoteStats {
    /// Statistics from a producer.
    #[must_use]
    pub fn new(innovation_reduced_chi2: f64, rig_agreement_reduced_chi2: f64) -> Self {
        Self {
            innovation_reduced_chi2,
            rig_agreement_reduced_chi2,
        }
    }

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
#[non_exhaustive]
pub struct RigResidual {
    /// The rig.
    pub rig: SensorId,
    /// Its standardized residual.
    pub standardized: f64,
}

impl RigResidual {
    /// A residual of `rig`.
    #[must_use]
    pub fn new(rig: SensorId, standardized: f64) -> Self {
        Self { rig, standardized }
    }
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
    // Never on the wire: tag trust is the host's decision, made after it checks the transport.
    #[cfg_attr(feature = "serde", serde(skip))]
    producer_tags: Option<ItemTags>,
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
            producer_tags: None,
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

    /// Attaches the producer's common-cause tags, as vetted by the host (this is not wire data:
    /// it is skipped by serde, because the host decides the tags' trust after it checks the
    /// transport). If the producer is not registered and the tags' trust counts for voting, the
    /// tracker registers the producer with them when the vote reaches a lane. A registered
    /// producer's spec always wins, and self-advertised tags are ignored.
    #[must_use]
    pub fn with_producer_tags(mut self, tags: ItemTags) -> Self {
        self.producer_tags = Some(tags);
        self
    }

    /// The producer tags attached by the host, if any.
    #[must_use]
    pub fn producer_tags(&self) -> Option<&ItemTags> {
        self.producer_tags.as_ref()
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

    /// Rejects a vote whose rig, residual or producer tag list is over the bounds.
    ///
    /// # Errors
    /// Returns [`VoteError::TooManyRigs`], [`VoteError::TooManyResiduals`] or
    /// [`VoteError::TooManyTags`].
    pub fn check_bounds(&self) -> Result<(), VoteError> {
        if self.rigs.len() > MAX_RIGS_PER_VOTE {
            return Err(VoteError::TooManyRigs {
                sensor: self.sensor.clone(),
                producer: self.producer.clone(),
                len: self.rigs.len(),
                max: MAX_RIGS_PER_VOTE,
            });
        }
        if self.residuals.len() > MAX_RESIDUALS_PER_VOTE {
            return Err(VoteError::TooManyResiduals {
                sensor: self.sensor.clone(),
                producer: self.producer.clone(),
                len: self.residuals.len(),
                max: MAX_RESIDUALS_PER_VOTE,
            });
        }
        let tag_count = self.producer_tags.as_ref().map_or(0, |t| t.groups().len());
        if tag_count > MAX_TAGS_PER_VOTE {
            return Err(VoteError::TooManyTags {
                sensor: self.sensor.clone(),
                producer: self.producer.clone(),
                len: tag_count,
                max: MAX_TAGS_PER_VOTE,
            });
        }
        Ok(())
    }

    /// The rigs that can corroborate this vote: the target itself is dropped (a sensor cannot
    /// corroborate itself), and so is any rig that shares a trusted common-cause group, or a
    /// demoted-pair link, with the target (it shares a cause with the thing it vouches about).
    /// The shared untagged group is not a common cause and does not exclude.
    fn corroborating_rigs(&self, independence: &IndependenceMap<SensorId>) -> Vec<RigRef> {
        let target_group = independence.group_of(&self.sensor);
        self.rigs
            .iter()
            .filter(|r| r.sensor != self.sensor)
            .filter(|r| {
                target_group.is_untagged() || independence.group_of(&r.sensor) != target_group
            })
            .cloned()
            .collect()
    }

    /// Validates the vote against the tracker's rules. Downgrade-only:
    ///
    /// 0. more than [`MAX_RIGS_PER_VOTE`] rigs or [`MAX_RESIDUALS_PER_VOTE`] residuals is
    ///    rejected;
    /// 1. fewer than two distinct rigs (the target itself and rigs sharing a common cause with it
    ///    do not count) gives `Uncorroborated`;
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
    /// own innovation statistic, or the bounds error of [`Self::check_bounds`].
    pub fn validate(
        &self,
        cfg: &TrackerConfig,
        independence: &IndependenceMap<SensorId>,
    ) -> Result<ValidVote, VoteError> {
        self.check_bounds()?;
        let rigs = self.corroborating_rigs(independence);
        if !self.verdict.is_eligible() {
            return Ok(self.finish(self.verdict.clone(), None, rigs));
        }
        let gate = cfg.chi2_gate();
        if let Some(stats) = self.stats {
            if !stats.is_valid() {
                return Ok(self.finish(
                    Verdict::Ineligible(IneligibleReason::InvalidNumeric),
                    None,
                    rigs,
                ));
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
        match self.downgrade_reason(gate, independence, &rigs) {
            Some(reason) => Ok(self.finish(Verdict::Uncorroborated, Some(reason), rigs)),
            None => Ok(self.finish(self.verdict.clone(), None, rigs)),
        }
    }

    fn downgrade_reason(
        &self,
        gate: f64,
        independence: &IndependenceMap<SensorId>,
        rigs: &[RigRef],
    ) -> Option<DowngradeReason> {
        let distinct: BTreeSet<&SensorId> = rigs.iter().map(|r| &r.sensor).collect();
        if distinct.len() < 2 {
            return Some(DowngradeReason::TooFewRigs);
        }
        if independence.distinct_groups_of(distinct.iter().copied()) < 2 {
            return Some(DowngradeReason::RigsNotIndependent);
        }
        if rigs.iter().any(|r| r.status != RigStatus::Known) {
            return Some(DowngradeReason::RigNotKnown);
        }
        if rigs.iter().any(|r| r.level < self.target_level) {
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

    fn finish(
        &self,
        verdict: Verdict,
        downgrade: Option<DowngradeReason>,
        rigs: Vec<RigRef>,
    ) -> ValidVote {
        ValidVote {
            sensor: self.sensor.clone(),
            at: self.at,
            producer: self.producer.clone(),
            verdict,
            downgrade,
            target_level: self.target_level,
            rigs,
            stats: self.stats,
            residuals: self.residuals.clone(),
        }
    }
}

mod valid;
pub use valid::{DowngradeReason, ValidVote};
