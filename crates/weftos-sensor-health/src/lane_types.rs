//! Public value types of the lane state machine: settings, transitions, outcomes, audit.

use core::time::Duration;

use crate::config::TrackerConfig;
use crate::ids::{ProducerId, SensorId, UnixMillis};
use crate::record::{ContradictionHealth, PersistentContradictionEvidence, ThresholdsUsed};
use crate::window::BucketRing;

pub(crate) fn to_ms(d: Duration) -> i64 {
    i64::try_from(d.as_millis()).unwrap_or(i64::MAX / 4)
}

/// Per-sensor lane settings, derived from the tracker config and the sensor's native period.
#[derive(Debug, Clone, PartialEq)]
pub struct LaneParams {
    pub(crate) chi2_gate: f64,
    pub(crate) p_enter: f64,
    pub(crate) p_exit: f64,
    pub(crate) min_eligible: u32,
    pub(crate) buckets: u32,
    pub(crate) min_buckets: u32,
    pub(crate) probation_min_eligible: u32,
    pub(crate) max_late_buckets: u32,
    pub(crate) residual_ring: u32,
    pub(crate) history_cap: u32,
    pub(crate) enter_window_ms: i64,
    pub(crate) recover_window_ms: i64,
    pub(crate) native_period_ms: Option<i64>,
}

impl LaneParams {
    /// Derives the settings. Enter window is `max(enter_window, min_eligible x native_period)`;
    /// recover window is `max(recover_window, 2 x enter window)` (owner Q3).
    #[must_use]
    pub fn from_config(cfg: &TrackerConfig, native_period: Option<Duration>) -> Self {
        let slow = native_period.map_or(Duration::ZERO, |p| p.saturating_mul(cfg.min_eligible()));
        let enter = cfg.enter_window().max(slow);
        let recover = cfg.recover_window().max(enter.saturating_mul(2));
        Self {
            chi2_gate: cfg.chi2_gate(),
            p_enter: cfg.p_enter(),
            p_exit: cfg.p_exit(),
            min_eligible: cfg.min_eligible(),
            buckets: cfg.buckets(),
            min_buckets: cfg.min_buckets(),
            probation_min_eligible: cfg.probation_min_eligible(),
            max_late_buckets: cfg.max_late_buckets(),
            residual_ring: cfg.residual_ring(),
            history_cap: cfg.per_tick_history_cap(),
            enter_window_ms: to_ms(enter),
            recover_window_ms: to_ms(recover),
            native_period_ms: native_period.map(|p| to_ms(p).max(1)),
        }
    }

    /// This sensor's enter window in milliseconds.
    #[must_use]
    pub fn enter_window_ms(&self) -> i64 {
        self.enter_window_ms
    }

    /// This sensor's recover window in milliseconds.
    #[must_use]
    pub fn recover_window_ms(&self) -> i64 {
        self.recover_window_ms
    }

    pub(crate) fn thresholds(&self) -> ThresholdsUsed {
        ThresholdsUsed {
            chi2_gate: self.chi2_gate,
            p_enter: self.p_enter,
            p_exit: self.p_exit,
            min_eligible: self.min_eligible,
            buckets: self.buckets,
            min_buckets: self.min_buckets,
            enter_window_ms: u64::try_from(self.enter_window_ms).unwrap_or(0),
            recover_window_ms: u64::try_from(self.recover_window_ms).unwrap_or(0),
        }
    }

    pub(crate) fn enter_ring(&self) -> BucketRing {
        BucketRing::new(
            self.enter_window_ms,
            self.buckets,
            self.max_late_buckets,
            self.residual_ring,
        )
    }

    pub(crate) fn recover_ring(&self) -> BucketRing {
        BucketRing::new(
            self.recover_window_ms,
            self.buckets,
            self.max_late_buckets,
            self.residual_ring,
        )
    }

    /// Dedupe slot: `floor(at / native_period)`, or the exact millisecond with no declared period.
    pub(crate) fn slot_of(&self, at_ms: i64) -> i64 {
        at_ms.div_euclid(self.native_period_ms.unwrap_or(1))
    }
}

/// Why a lane changed state. `rule_id` names the row of the plan's transition table.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum LaneReason {
    /// S1: a contradicted tick appeared in the enter window.
    FirstContradiction,
    /// S2: a full window of eligible ticks with none contradicted.
    WindowClean,
    /// S3: the enter rule was met.
    EntryRuleMet,
    /// S5: the recover rule was met.
    Recovered,
    /// S6: a recalibration completed.
    RecalibrationCompleted,
    /// S7: probation passed a full recover window.
    ProbationPassed,
    /// S8: probation failed.
    FailedProbation,
    /// An entry that depended on a suspended rig no longer holds without it (Q5).
    RescoredAfterRigSuspension {
        /// The suspended rig.
        rig: SensorId,
    },
}

impl LaneReason {
    /// The transition-table row, for example `"S3"`.
    #[must_use]
    pub fn rule_id(&self) -> &'static str {
        match self {
            Self::FirstContradiction => "S1",
            Self::WindowClean => "S2",
            Self::EntryRuleMet => "S3",
            Self::Recovered => "S5",
            Self::RecalibrationCompleted => "S6",
            Self::ProbationPassed => "S7",
            Self::FailedProbation => "S8",
            Self::RescoredAfterRigSuspension { .. } => "Q5",
        }
    }
}

/// A lane's change of state, with the evidence when it entered Persistent.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct LaneTransition {
    /// The sensor.
    pub sensor: SensorId,
    /// The producer.
    pub producer: ProducerId,
    /// State before.
    pub from: ContradictionHealth,
    /// State after.
    pub to: ContradictionHealth,
    /// When.
    pub at: UnixMillis,
    /// Why.
    pub reason: LaneReason,
    /// Evidence for a Persistent entry (`Entered` or `FailedProbation`).
    pub evidence: Option<PersistentContradictionEvidence>,
}

impl LaneTransition {
    /// True when the host should request a recalibration (S3).
    #[must_use]
    pub fn requests_recalibration(&self) -> bool {
        self.reason == LaneReason::EntryRuleMet
    }
}

/// What ingest did with a vote.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum IngestStatus {
    /// An eligible tick was counted.
    Counted,
    /// Too late for the ring; dropped and tallied.
    Late,
    /// Same slot already seen on this lane; ignored.
    Duplicate,
    /// Uncorroborated or ineligible; audit counters only.
    Uncounted,
}

/// The result of [`LaneState::ingest`](crate::LaneState::ingest).
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct LaneIngest {
    /// What happened to the vote.
    pub status: IngestStatus,
    /// The state change it caused, if any.
    pub transition: Option<LaneTransition>,
}

/// The result of [`LaneState::recalibration_completed`](crate::LaneState::recalibration_completed).
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum RecalibrationOutcome {
    /// Persistent moved to Probation (S6).
    MovedToProbation(Box<LaneTransition>),
    /// Any other state: logged only, nothing changes (S10).
    LoggedOnly {
        /// The state the lane stayed in.
        health: ContradictionHealth,
    },
}

/// The result of [`LaneState::rescore_without_rig`](crate::LaneState::rescore_without_rig).
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct RescoreOutcome {
    /// Ticks downgraded to Uncorroborated.
    pub downgraded_ticks: u32,
    /// The history had dropped ticks inside the span, so nothing was unwound.
    pub history_overflowed: bool,
    /// The lane left Persistent because its entry no longer holds.
    pub transition: Option<LaneTransition>,
}

/// Audit counters; they never affect health.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct LaneAudit {
    /// Eligible ticks counted.
    pub eligible: u64,
    /// Uncorroborated votes seen.
    pub uncorroborated: u64,
    /// Ineligible votes seen.
    pub ineligible: u64,
    /// Votes dropped as late.
    pub late: u64,
    /// Votes ignored as duplicates.
    pub duplicate: u64,
    /// Recalibrations logged without effect (S10).
    pub recalibrations_logged: u64,
}

/// Sizes of the lane's bounded stores, for the memory-bound check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct LaneStorage {
    /// Buckets across both rings.
    pub ring_buckets: usize,
    /// Stored chi2 values across both rings.
    pub ring_chi2_values: usize,
    /// Ticks in the history.
    pub history_len: usize,
    /// History cap.
    pub history_cap: usize,
    /// Slots in the dedupe set.
    pub dedupe_len: usize,
}

impl LaneIngest {
    pub(crate) fn of(status: IngestStatus) -> Self {
        Self {
            status,
            transition: None,
        }
    }
}
