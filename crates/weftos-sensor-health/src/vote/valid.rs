//! A vote that passed validation, and why one may be downgraded.

use super::{RigRef, RigResidual, Verdict, VoteStats};
use crate::ids::{EvidenceLevel, ProducerId, SensorId, UnixMillis};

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
    pub(super) sensor: SensorId,
    pub(super) at: UnixMillis,
    pub(super) producer: ProducerId,
    pub(super) verdict: Verdict,
    pub(super) downgrade: Option<DowngradeReason>,
    pub(super) target_level: EvidenceLevel,
    pub(super) rigs: Vec<RigRef>,
    pub(super) stats: Option<VoteStats>,
    pub(super) residuals: Vec<RigResidual>,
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

    /// The rigs that could corroborate the vote: the target itself and rigs sharing a common cause
    /// with it are already removed.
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
