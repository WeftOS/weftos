//! Persisted shapes: the evidence for a Persistent entry and the sensor health record.
//!
//! Types and serde shape only. The host wraps these in its own envelope and owns durability:
//! a transition is committed only after the host confirms the append (ordered, on disk).
//! Readers ignore unknown fields, and unknown cause or state strings read as degraded.

use crate::cause::{CauseSlug, DomainStateKind, HealthCause};
use crate::group::GroupId;
use crate::ids::{ProducerId, SensorId, UnixMillis};

/// Health of a sensor with respect to contradiction, ordered by severity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
pub enum ContradictionHealth {
    /// No contradiction seen.
    Clear,
    /// Some contradiction, entry not met.
    Watching,
    /// Recalibrated, on trial.
    Probation,
    /// Persistently contradicted by independent rigs.
    Persistent,
}

/// Why the evidence was recorded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(rename_all = "snake_case"))]
#[non_exhaustive]
pub enum Trigger {
    /// The enter rule was met.
    Entered,
    /// Probation failed.
    FailedProbation,
    /// The sensor was suspended as a rig after fan-out.
    FanOut,
}

/// The thresholds in force when the evidence was recorded.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ThresholdsUsed {
    /// Chi2 gate.
    pub chi2_gate: f64,
    /// Enter fraction.
    pub p_enter: f64,
    /// Exit fraction.
    pub p_exit: f64,
    /// Minimum eligible ticks.
    pub min_eligible: u32,
    /// Buckets per window.
    pub buckets: u32,
    /// Minimum buckets with evidence.
    pub min_buckets: u32,
    /// Enter window for this sensor, in milliseconds.
    pub enter_window_ms: u64,
    /// Recover window for this sensor, in milliseconds.
    pub recover_window_ms: u64,
}

/// One producer's share of the votes in the evidence window.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct ProducerShare {
    /// The producer.
    pub producer: ProducerId,
    /// The producer's independence group.
    pub group: GroupId,
    /// Eligible votes from this producer.
    pub votes: u32,
    /// Of those, contradicted.
    pub contradicted: u32,
}

/// Everything behind a Persistent entry. Field names match the sensing card text.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub struct PersistentContradictionEvidence {
    /// The sensor.
    pub sensor: SensorId,
    /// Window start.
    pub window_start_ms: i64,
    /// Window end.
    pub window_end_ms: i64,
    /// Eligible ticks in the window.
    pub eligible: u32,
    /// Contradicted ticks in the window.
    pub contradicted: u32,
    /// Buckets that held a contradicted tick.
    pub buckets_hit: u32,
    /// The rigs that voted.
    pub rigs: Vec<SensorId>,
    /// Median innovation chi2 of the contradicted ticks, when stats were sent.
    pub median_innovation_reduced_chi2: Option<f64>,
    /// Thresholds in force.
    pub thresholds: ThresholdsUsed,
    /// Why this record exists.
    #[cfg_attr(feature = "serde", serde(default = "default_trigger"))]
    pub trigger: Trigger,
    /// Per-producer provenance (every lane, with its group).
    #[cfg_attr(feature = "serde", serde(default))]
    pub producers: Vec<ProducerShare>,
    /// Rigs suspended for fan-out at the time.
    #[cfg_attr(feature = "serde", serde(default))]
    pub suspended_rigs: Vec<SensorId>,
    /// Rig pairs demoted for correlated residuals at the time.
    #[cfg_attr(feature = "serde", serde(default))]
    pub demoted_pairs: Vec<(SensorId, SensorId)>,
    /// Every soft cause that matched.
    #[cfg_attr(feature = "serde", serde(default))]
    pub soft_causes: Vec<CauseSlug>,
}

#[cfg(feature = "serde")]
fn default_trigger() -> Trigger {
    Trigger::Entered
}

/// A lone dissenting lane above the derived sensor health. It never changes health or disposition.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct LaneWarning {
    /// Producers whose lanes are above the derived health.
    pub producers: Vec<ProducerId>,
    /// The worst lane severity among them.
    pub worst: ContradictionHealth,
}

/// Facts about how a record came to be.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "serde", serde(default))]
pub struct RecordFlags {
    /// Restored from a stored record after a restart.
    pub restored: bool,
    /// Restart found no stored record, so the sensor started cautious.
    pub no_persisted_state: bool,
    /// The sensor is suspended as a rig.
    pub rig_suspended: bool,
    /// When probation started, if it did.
    pub probation_started: Option<UnixMillis>,
    /// A Q5 re-score after a rig suspension could not cover every lane (tick history overflow or
    /// older than the span). Cleared when the sensor reaches Clear.
    pub rescore_incomplete: bool,
}

/// The persisted self-health record of one sensor.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub struct SensorHealthRecord {
    /// Monotonic sequence number; restore takes the highest.
    pub seq: u64,
    /// When the record was made.
    pub at_ms: UnixMillis,
    /// The sensor.
    pub sensor: SensorId,
    /// Domain state as written.
    pub state: DomainStateKind,
    /// Cause as written, if any.
    pub cause: Option<HealthCause>,
    /// Derived contradiction health.
    pub health: ContradictionHealth,
    /// Evidence for the latest Persistent entry.
    #[cfg_attr(feature = "serde", serde(default))]
    pub evidence: Option<PersistentContradictionEvidence>,
    /// How the record came to be.
    #[cfg_attr(feature = "serde", serde(default))]
    pub flags: RecordFlags,
    /// Lone-dissenter warning; omitted when there is none.
    #[cfg_attr(
        feature = "serde",
        serde(default, skip_serializing_if = "Option::is_none")
    )]
    pub warning: Option<LaneWarning>,
}

impl SensorHealthRecord {
    /// The state a reader must act on: unrecognised states and causes are at least `Degraded`.
    #[must_use]
    pub fn effective_state(&self) -> DomainStateKind {
        let state = self.state.effective_state();
        let odd_cause = self
            .cause
            .as_ref()
            .is_some_and(HealthCause::is_unrecognised);
        if odd_cause && state == DomainStateKind::Known {
            DomainStateKind::Degraded
        } else {
            state
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn severity_order() {
        assert!(ContradictionHealth::Persistent > ContradictionHealth::Probation);
        assert!(ContradictionHealth::Probation > ContradictionHealth::Watching);
        assert!(ContradictionHealth::Watching > ContradictionHealth::Clear);
    }
}
