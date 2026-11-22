//! Reading tags and tags attached to votes.

use std::collections::BTreeSet;

use super::{ContradictionTracker, Inherit, SensorState};
use crate::ids::SensorId;
use crate::reading_tag::ReadingTag;
use crate::record::ContradictionHealth;
use crate::registry::ProducerSpec;
use crate::vote::ContradictionVote;

/// The tags `state` carries. `below_floor` and `suspended` come from the vote and the fan-out
/// monitor, which the state does not hold. Sorted and deduplicated.
pub(super) fn tags_from(
    state: &SensorState,
    below_floor: bool,
    suspended: bool,
) -> Vec<ReadingTag> {
    let mut tags = BTreeSet::new();
    let in_probation = state.derived == ContradictionHealth::Probation
        || state
            .lanes
            .values()
            .any(|lane| lane.counts_toward_n() && lane.health() == ContradictionHealth::Probation);
    if in_probation {
        tags.insert(ReadingTag::Probation);
    }
    if state.carried.is_some() || matches!(state.inherit, Some(Inherit::Restored(_))) {
        tags.insert(ReadingTag::RestoredUnverified);
    }
    if matches!(state.inherit, Some(Inherit::NoPersistedState)) {
        tags.insert(ReadingTag::NoPersistedState);
    }
    if state.warning.is_some() {
        tags.insert(ReadingTag::LaneWarning);
    }
    if below_floor {
        tags.insert(ReadingTag::BelowGroupFloor);
    }
    if suspended {
        tags.insert(ReadingTag::RigSuspended);
    }
    tags.into_iter().collect()
}

impl ContradictionTracker {
    /// The caveats on `sensor`'s readings, sorted and without duplicates: probation, restored
    /// state not yet verified, no persisted state, a lane warning, fewer groups than the group
    /// floor, and rig suspension. They are derived from current state, so they clear as the state
    /// settles. A sensor never seen has none (unless it is suspended as a rig).
    #[must_use]
    pub fn reading_tags(&self, sensor: &SensorId) -> Vec<ReadingTag> {
        let suspended = self.fanout.is_suspended(sensor);
        match self.sensors.get(sensor) {
            Some(state) => {
                let below_floor = self.verdict_of(sensor, state).below_group_floor;
                tags_from(state, below_floor, suspended)
            }
            None if suspended => vec![ReadingTag::RigSuspended],
            None => Vec::new(),
        }
    }

    /// Registers the producer of `vote` from the tags attached to it, when that is allowed: the
    /// producer is not registered, the tags are trusted and non-empty, and the vote reached a
    /// lane (`reached`: the lane counted or audit-counted it; a late or duplicate vote does not).
    /// The first accepted tags stick (a registered spec always wins), so later differing tags are
    /// ignored. Returns the sensors whose lanes the producer holds, to be re-derived.
    pub(super) fn adopt_vote_tags(
        &mut self,
        vote: &ContradictionVote,
        reached: bool,
    ) -> Vec<SensorId> {
        let producer = vote.producer();
        let Some(tags) = vote.producer_tags().filter(|tags| !tags.is_untagged()) else {
            return Vec::new();
        };
        if !reached || self.registry.producer(producer).is_some() {
            return Vec::new();
        }
        let spec = ProducerSpec::new(producer.clone()).with_item_tags(tags.clone());
        if self.registry.register_producer(spec).is_err() {
            return Vec::new();
        }
        self.vote_registered.insert(producer.clone());
        self.rebuild_maps();
        self.sensors
            .iter()
            .filter(|(_, state)| state.lanes.contains_key(producer))
            .map(|(sensor, _)| sensor.clone())
            .collect()
    }
}
