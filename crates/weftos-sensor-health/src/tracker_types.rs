//! Public value types returned by the tracker: transitions, effects, outcomes, lane summaries.

use crate::group::{GroupId, GroupLabel};
use crate::ids::{ProducerId, SensorId, UnixMillis};
use crate::lane_types::LaneReason;
use crate::record::{ContradictionHealth, LaneWarning, PersistentContradictionEvidence};
use crate::vote::DowngradeReason;

/// Whether a [`Transition`] is the sensor's derived health or one producer lane's state.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum TransitionLevel {
    /// The sensor's derived (M-of-N) health changed.
    Sensor,
    /// One producer's lane changed state. The sensor's health may not have.
    Lane {
        /// The lane's producer.
        producer: ProducerId,
    },
}

/// What caused a transition.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum TransitionWhy {
    /// A lane transition (the plan's S-row or the Q5 rescore).
    Lane(LaneReason),
    /// The set of independent groups changed, which changed M.
    GroupsChanged,
    /// A space certificate was replaced: [`probation_all`](crate::ContradictionTracker::probation_all).
    ProbationAll,
    /// The sensor, acting as a rig, was suspended for fan-out (S11). Its derived health is raised
    /// to Persistent by the fan-out latch.
    FanOutSuspended,
    /// The fan-out latch on the sensor was released; health falls back to the lane vote.
    FanOutReleased,
}

/// A change of state, at sensor or lane level.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct Transition {
    /// The sensor.
    pub sensor: SensorId,
    /// Sensor-level or lane-level.
    pub level: TransitionLevel,
    /// State before.
    pub from: ContradictionHealth,
    /// State after.
    pub to: ContradictionHealth,
    /// When.
    pub at: UnixMillis,
    /// Why.
    pub why: TransitionWhy,
    /// Evidence for a Persistent entry. On sensor transitions it lists every producer lane.
    pub evidence: Option<PersistentContradictionEvidence>,
}

/// How urgently a recalibration is wanted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Urgency {
    /// Advisory: the host decides when.
    Recommended,
}

/// Something for the host to act on or persist. The crate performs none of it.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum Effect {
    /// The sensor's derived health entered Persistent.
    RecalibrationRequested {
        /// The sensor.
        sensor: SensorId,
        /// How urgently.
        urgency: Urgency,
    },
    /// A rig contradicted too many sensors and is suspended.
    RigSuspended {
        /// The rig.
        rig: SensorId,
    },
    /// A suspended rig is released.
    RigReleased {
        /// The rig.
        rig: SensorId,
    },
    /// A rig pair is correlated and now counts as one rig.
    PairDemoted {
        /// First rig.
        a: SensorId,
        /// Second rig.
        b: SensorId,
    },
    /// A demoted pair decorrelated.
    PairRestored {
        /// First rig.
        a: SensorId,
        /// Second rig.
        b: SensorId,
    },
    /// A lane is above the derived sensor health (new or changed warning).
    WarningRaised {
        /// The sensor.
        sensor: SensorId,
        /// The warning now in force.
        warning: LaneWarning,
    },
    /// The lane warning is gone.
    WarningCleared {
        /// The sensor.
        sensor: SensorId,
    },
    /// Q5 could not re-score `sensor` after `rig` was suspended: the lane's tick history had
    /// dropped ticks inside the span, so a missing tick might have needed that rig. Nothing was
    /// unwound for that lane. Also recorded in
    /// [`RecordFlags::rescore_incomplete`](crate::RecordFlags::rescore_incomplete).
    RescoreIncomplete {
        /// The sensor whose entries could not be re-scored.
        sensor: SensorId,
        /// The rig whose suspension triggered the re-score.
        rig: SensorId,
    },
    /// Two or more untagged producers have lanes for `sensor`, so they count as ONE group and the
    /// sensor stays 1ooN. With trusted common-cause tags, N could be higher. Emitted once per
    /// sensor, the first time it happens (the record flag
    /// [`RecordFlags::untagged_notice_emitted`](crate::RecordFlags::untagged_notice_emitted)
    /// keeps it from repeating after a restore). The host should log it; nothing changes.
    UntaggedProducersCollapsed {
        /// The sensor.
        sensor: SensorId,
        /// The untagged producers with lanes for the sensor, sorted.
        untagged_producers: Vec<ProducerId>,
    },
    /// A lane that restore created expired: its producer stayed silent for
    /// [`TrackerConfig::restored_lane_expiry`](crate::TrackerConfig::restored_lane_expiry), so
    /// the lane was dropped from `sensor`. The producer's registration is untouched and its next
    /// vote makes a fresh lane.
    RestoredLaneExpired {
        /// The sensor.
        sensor: SensorId,
        /// The producer whose lane expired.
        producer: ProducerId,
    },
    /// The fan-out table is full of suspended rigs and `rig` could not be tracked. The host
    /// should treat the rig as suspect by hand.
    FanoutTableFull {
        /// The rig that could not be tracked.
        rig: SensorId,
    },
}

/// Whether the sensor's readings take part in fusion.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Disposition {
    /// The readings contribute.
    Contributes,
    /// The readings leave fusion (Persistent or Probation).
    Abstains,
}

/// What ingest did with a vote.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum VoteStatus {
    /// An eligible tick was counted.
    Accepted,
    /// Validation weakened the vote to Uncorroborated; the audit counters took it.
    Downgraded(DowngradeReason),
    /// Sent as Uncorroborated or Ineligible; the audit counters took it.
    Uncounted,
    /// Too late for the window; dropped and tallied.
    Late,
    /// Same slot already seen on this lane; ignored.
    Duplicate,
}

/// The result of [`ingest`](crate::ContradictionTracker::ingest).
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
#[must_use = "the outcome holds transitions and effects the host must persist"]
pub struct IngestOutcome {
    /// What happened to the vote.
    pub status: VoteStatus,
    /// Lane-level transitions, then sensor-level ones (only when derived health changed).
    pub transitions: Vec<Transition>,
    /// Effects for the host.
    pub effects: Vec<Effect>,
    /// Suspended rigs that were stripped from this vote's rig set.
    pub stripped_rigs: Vec<SensorId>,
}

/// Transitions and effects from an operation other than a vote.
#[derive(Debug, Clone, Default, PartialEq)]
#[non_exhaustive]
#[must_use = "the update holds transitions and effects the host must persist"]
pub struct Update {
    /// Lane-level transitions, then sensor-level ones.
    pub transitions: Vec<Transition>,
    /// Effects for the host.
    pub effects: Vec<Effect>,
}

/// One producer lane of a sensor, for records and the C14 self-health report.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct LaneSummary {
    /// The producer.
    pub producer: ProducerId,
    /// Its independence group, as an in-process id (positional, not stable across registrations).
    pub group: GroupId,
    /// Its independence group by canonical name; this is what records persist.
    pub group_label: GroupLabel,
    /// The lane's state.
    pub health: ContradictionHealth,
    /// Eligible ticks in the enter window.
    pub votes: u32,
    /// Of those, contradicted.
    pub contradicted: u32,
}
