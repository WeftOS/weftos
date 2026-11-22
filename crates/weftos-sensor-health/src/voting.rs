//! M-of-N sensor health over independent producer groups (Q1).
//!
//! Each producer's lane carries a [`ContradictionHealth`]. Lanes in one independence group are
//! one vote: the group's severity is its worst lane. With N distinct groups the policy gives M,
//! and the sensor is `Persistent` when at least M groups are `Persistent`, otherwise `Clear`.
//!
//! Only `Persistent` votes (ADR-302 Amendment 1 section 6, point 5.4). The intermediate lane
//! states `Watching` and `Probation` are warning-grade in v1: they never count as degraded in the
//! vote, so they cannot trip it or hold it up. A lane above the derived health is surfaced as a
//! [`LaneWarning`], never as health.

use std::collections::BTreeMap;

use crate::config::VotingPolicy;
use crate::group::GroupId;
use crate::ids::ProducerId;
use crate::record::{ContradictionHealth, LaneWarning};

/// One producer lane: who, which independence group, how severe.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct LaneHealth {
    /// The producer.
    pub producer: ProducerId,
    /// The producer's independence group.
    pub group: GroupId,
    /// The lane's severity.
    pub health: ContradictionHealth,
}

impl LaneHealth {
    /// A lane.
    #[must_use]
    pub fn new(producer: ProducerId, group: GroupId, health: ContradictionHealth) -> Self {
        Self {
            producer,
            group,
            health,
        }
    }
}

/// One independence group's vote.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct GroupVote {
    /// The group.
    pub group: GroupId,
    /// The worst lane severity inside the group.
    pub severity: ContradictionHealth,
    /// The producers in the group, sorted.
    pub producers: Vec<ProducerId>,
}

/// The outcome of the vote.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct SensorVerdict {
    /// The derived sensor health.
    pub health: ContradictionHealth,
    /// N, the number of independent groups with a lane.
    pub n_groups: usize,
    /// M, how many groups must agree.
    pub required: usize,
    /// Set when a lane is worse than `health`.
    pub warning: Option<LaneWarning>,
    /// Every group's vote, ordered by group id.
    pub groups: Vec<GroupVote>,
    /// True when the policy has a group floor and 0 < N < floor. Warning-grade: it never changes
    /// `health`. N = 0 (no lane yet) is not below the floor, there is nothing to flag.
    pub below_group_floor: bool,
}

/// Derives a sensor's health from its lanes under `policy`: `Persistent` when at least M groups
/// are `Persistent`, else `Clear`. `Watching` and `Probation` lanes only raise a warning (5.4).
/// The result does not depend on the order of `lanes`. No lanes give `Clear` with N = 0.
#[must_use]
pub fn derive_health(lanes: &[LaneHealth], policy: &VotingPolicy) -> SensorVerdict {
    let mut by_group: BTreeMap<GroupId, (ContradictionHealth, Vec<ProducerId>)> = BTreeMap::new();
    for lane in lanes {
        let entry = by_group
            .entry(lane.group)
            .or_insert((ContradictionHealth::Clear, Vec::new()));
        entry.0 = entry.0.max(lane.health);
        entry.1.push(lane.producer.clone());
    }
    let groups: Vec<GroupVote> = by_group
        .into_iter()
        .map(|(group, (severity, mut producers))| {
            producers.sort();
            producers.dedup();
            GroupVote {
                group,
                severity,
                producers,
            }
        })
        .collect();
    let n_groups = groups.len();
    let required = policy.required_for(n_groups);
    let persistent_groups = groups
        .iter()
        .filter(|g| g.severity == ContradictionHealth::Persistent)
        .count();
    let health = if required > 0 && persistent_groups >= required {
        ContradictionHealth::Persistent
    } else {
        ContradictionHealth::Clear
    };
    let warning = lane_warning(lanes, health);
    let below_group_floor = policy
        .group_floor()
        .is_some_and(|floor| n_groups > 0 && n_groups < floor.get());
    SensorVerdict {
        health,
        n_groups,
        required,
        warning,
        groups,
        below_group_floor,
    }
}

fn lane_warning(lanes: &[LaneHealth], health: ContradictionHealth) -> Option<LaneWarning> {
    let mut producers: Vec<ProducerId> = lanes
        .iter()
        .filter(|lane| lane.health > health)
        .map(|lane| lane.producer.clone())
        .collect();
    let worst = lanes.iter().map(|lane| lane.health).max()?;
    if producers.is_empty() {
        return None;
    }
    producers.sort();
    producers.dedup();
    Some(LaneWarning::new(producers, worst))
}
