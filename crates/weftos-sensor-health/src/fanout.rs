//! Rig fan-out suspension (S11).
//!
//! A rig that contradicts more than `max_fanout` distinct common-cause groups of sensors inside one
//! enter window is more likely broken than right about all of them, so it is suspended as a rig.
//! Targets that share a common cause (a tag, a same-host tag, a transitive chain, a demoted
//! correlated pair) are one group and count once: one real cause that moves several sensors is
//! not a rig fanning out. Untagged and unregistered targets are all one group, so an untagged
//! deployment never fans out. The grouping is the tracker's rig [`IndependenceMap`], pushed in
//! through [`FanoutMonitor::relabel`] whenever it is rebuilt. A suspended rig is
//! stripped from later votes' rig sets, and a vote left with fewer than two independent rigs is
//! not corroborated.
//!
//! Each (rig, sensor) entry lives for the enter window of the contradicted sensor itself, so a
//! slow sensor's contradiction is not forgotten because a fast sensor was contradicted later and
//! detection does not depend on the order of events.
//!
//! Memory is bounded: at most [`MAX_TRACKED_RIGS`] unsuspended rigs, each holding at most
//! [`MAX_SENSORS_PER_RIG`] sensors (one timestamp per sensor, old entries pruned on every record).
//! The cap is on sensors, not groups, so it bounds memory whatever the grouping.
//!
//! A suspension is never dropped to make room. When the table is full the quietest unsuspended rig
//! is forgotten; if every entry is suspended the table grows past [`MAX_TRACKED_RIGS`] (suspended
//! entries only) up to [`HARD_CAP_RIGS`]. Past that hard cap the rig cannot be tracked at all:
//! [`FanoutMonitor::suspend`] returns [`TableFull`] and [`FanoutMonitor::record_contradiction`]
//! returns [`FanoutEffect::TableFull`], so the host hears about it instead of the rig passing
//! unnoticed.

use core::time::Duration;
use std::collections::{BTreeMap, BTreeSet};

use crate::group::{GroupId, IndependenceMap};
use crate::ids::{SensorId, UnixMillis};

/// Cap on rigs tracked at once. Past it the quietest unsuspended rig is forgotten.
pub const MAX_TRACKED_RIGS: usize = 4096;
/// Cap on distinct contradicted sensors remembered per rig. Past it the oldest is forgotten.
pub const MAX_SENSORS_PER_RIG: usize = 1024;
/// Hard cap on tracked rigs, suspended ones included. See the module docs.
pub const HARD_CAP_RIGS: usize = 2 * MAX_TRACKED_RIGS;
/// Independent rigs a vote needs to be corroborated.
pub const MIN_INDEPENDENT_RIGS: usize = 2;

/// An output of the monitor for the host to act on.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum FanoutEffect {
    /// The rig contradicted too many common-cause groups and is now suspended.
    RigSuspended {
        /// The suspended rig.
        rig: SensorId,
    },
    /// The rig is Clear and has stayed under the limit for a full recover window.
    RigReleased {
        /// The released rig.
        rig: SensorId,
    },
    /// The table holds [`HARD_CAP_RIGS`] suspended rigs, so this rig could not be tracked.
    TableFull {
        /// The rig that could not be tracked.
        rig: SensorId,
    },
}

/// The fan-out table is at [`HARD_CAP_RIGS`] entries, all suspended.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("fan-out table full: {HARD_CAP_RIGS} suspended rigs tracked")]
pub struct TableFull;

/// The result of screening a vote's rig set against suspensions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RigScreen {
    /// Rigs still usable, in input order.
    pub remaining: Vec<SensorId>,
    /// Suspended rigs that were removed, in input order.
    pub removed: Vec<SensorId>,
    /// True when at least [`MIN_INDEPENDENT_RIGS`] independent rigs remain.
    pub corroborated: bool,
}

/// One live contradiction: last time, the contradicted sensor's own window (ms) and its group.
#[derive(Debug, Clone, Copy)]
struct Entry {
    at: i64,
    window: i64,
    group: GroupId,
}

/// Distinct groups among `entries`.
fn distinct_groups<'a>(entries: impl Iterator<Item = &'a Entry>) -> usize {
    entries.map(|e| e.group).collect::<BTreeSet<_>>().len()
}

#[derive(Debug, Default)]
struct RigState {
    /// Last time this rig contradicted each sensor, with that sensor's own window in ms and the
    /// sensor's current common-cause group.
    contradicted: BTreeMap<SensorId, Entry>,
    suspended: bool,
    /// Last time the fan-out count was over the limit.
    last_over: Option<i64>,
    last_event: i64,
}

/// Tracks fan-out per rig. Pure: time comes from the caller.
#[derive(Debug)]
pub struct FanoutMonitor {
    max_fanout: usize,
    rigs: BTreeMap<SensorId, RigState>,
}

fn millis(window: Duration) -> i64 {
    i64::try_from(window.as_millis()).unwrap_or(i64::MAX)
}

impl FanoutMonitor {
    /// A monitor that suspends a rig contradicting more than `max_fanout` distinct common-cause
    /// groups of sensors.
    #[must_use]
    pub fn new(max_fanout: u32) -> Self {
        Self {
            max_fanout: max_fanout as usize,
            rigs: BTreeMap::new(),
        }
    }

    /// Records that `rig` was in the rig set of an accepted Contradicted vote against `sensor`
    /// at `at`. `group` is the contradicted `sensor`'s common-cause group in the tracker's map.
    /// `window` is the enter window of the contradicted `sensor` itself: the entry is kept for
    /// that long, whatever other sensors the rig contradicts. Returns
    /// [`FanoutEffect::RigSuspended`] the first time the rig's live entries span more than
    /// `max_fanout` distinct groups.
    pub fn record_contradiction(
        &mut self,
        rig: &SensorId,
        sensor: &SensorId,
        group: GroupId,
        at: UnixMillis,
        window: Duration,
    ) -> Option<FanoutEffect> {
        let at_ms = at.get();
        let window_ms = millis(window);
        if self.make_room(rig).is_err() {
            return Some(FanoutEffect::TableFull { rig: rig.clone() });
        }
        let state = self.rigs.entry(rig.clone()).or_default();
        state.last_event = state.last_event.max(at_ms);
        let slot = state.contradicted.entry(sensor.clone()).or_insert(Entry {
            at: at_ms,
            window: window_ms,
            group,
        });
        *slot = Entry {
            at: slot.at.max(at_ms),
            window: window_ms,
            group,
        };
        let last_event = state.last_event;
        state
            .contradicted
            .retain(|_, e| e.at > last_event.saturating_sub(e.window));
        if state.contradicted.len() > MAX_SENSORS_PER_RIG
            && let Some(oldest) = state
                .contradicted
                .iter()
                .min_by_key(|&(_, e)| e.at)
                .map(|(s, _)| s.clone())
        {
            state.contradicted.remove(&oldest);
        }
        if distinct_groups(state.contradicted.values()) > self.max_fanout {
            state.last_over = Some(state.last_event);
            if !state.suspended {
                state.suspended = true;
                return Some(FanoutEffect::RigSuspended { rig: rig.clone() });
            }
        }
        None
    }

    /// Re-groups every stored entry from `map`, so a sensor registered later or a pair demoted or
    /// restored changes the count at once. The tracker calls this from every map rebuild.
    ///
    /// A re-grouping can raise a rig's count (a restored pair splits one group in two). A rig that
    /// is now over the limit is suspended here, fail closed, exactly as a new contradiction would
    /// have done, and is returned so the caller can report it (the tracker emits
    /// `Effect::RigSuspended`, re-scores and latches it). Releases are never decided here.
    #[must_use = "newly suspended rigs must be reported and latched"]
    pub fn relabel(&mut self, map: &IndependenceMap<SensorId>) -> Vec<SensorId> {
        let mut newly = Vec::new();
        for (rig, state) in &mut self.rigs {
            for (sensor, entry) in &mut state.contradicted {
                entry.group = map.group_of(sensor);
            }
            if distinct_groups(state.contradicted.values()) > self.max_fanout {
                state.last_over = Some(state.last_event);
                if !state.suspended {
                    state.suspended = true;
                    newly.push(rig.clone());
                }
            }
        }
        newly
    }

    /// Distinct common-cause groups among the targets `rig` contradicted that are still live at
    /// `now`: each entry counts while `now` is inside the larger of its own sensor's window and
    /// `window`. Pass [`Duration::ZERO`] to use the entries' own windows only.
    #[must_use]
    pub fn fanout_count(&self, rig: &SensorId, now: UnixMillis, window: Duration) -> usize {
        let floor = millis(window);
        self.rigs.get(rig).map_or(0, |state| {
            distinct_groups(state.contradicted.values().filter(|e| {
                e.at > now.get().saturating_sub(e.window.max(floor)) && e.at <= now.get()
            }))
        })
    }

    /// True while `rig` is suspended.
    #[must_use]
    pub fn is_suspended(&self, rig: &SensorId) -> bool {
        self.rigs.get(rig).is_some_and(|state| state.suspended)
    }

    /// Every suspended rig, sorted.
    #[must_use]
    pub fn suspended_rigs(&self) -> Vec<SensorId> {
        self.rigs
            .iter()
            .filter(|(_, state)| state.suspended)
            .map(|(rig, _)| rig.clone())
            .collect()
    }

    /// Releases `rig` when its own health is Clear (`rig_is_clear`), its fan-out count (distinct groups) is at
    /// or under the limit now, and it has not been over the limit for a full `recover` window.
    /// `enter` is a floor on how long a fan-out entry counts (see [`Self::fanout_count`]); the
    /// tracker passes [`Duration::ZERO`] so each entry lives for its own sensor's window.
    pub fn try_release(
        &mut self,
        rig: &SensorId,
        rig_is_clear: bool,
        now: UnixMillis,
        enter: Duration,
        recover: Duration,
    ) -> Option<FanoutEffect> {
        if !rig_is_clear || self.fanout_count(rig, now, enter) > self.max_fanout {
            return None;
        }
        let state = self.rigs.get_mut(rig)?;
        let quiet = state
            .last_over
            .is_none_or(|over| now.get().saturating_sub(over) >= millis(recover));
        if !state.suspended || !quiet {
            return None;
        }
        state.suspended = false;
        state.last_over = None;
        Some(FanoutEffect::RigReleased { rig: rig.clone() })
    }

    /// Re-suspends `rig` after a restart. Release then needs a Clear rig and a full recover
    /// window from `now`. Returns `Ok(false)` when the rig was already suspended. A suspension is
    /// never dropped silently: on a full table the quietest unsuspended rig is forgotten, or the
    /// table grows up to [`HARD_CAP_RIGS`].
    ///
    /// # Errors
    /// Returns [`TableFull`] only when [`HARD_CAP_RIGS`] suspended rigs are already held.
    pub fn suspend(&mut self, rig: &SensorId, now: UnixMillis) -> Result<bool, TableFull> {
        self.make_room(rig)?;
        let state = self.rigs.entry(rig.clone()).or_default();
        state.last_event = state.last_event.max(now.get());
        state.last_over = Some(now.get());
        Ok(!std::mem::replace(&mut state.suspended, true))
    }

    /// Makes sure `rig` has a slot: evict the quietest unsuspended rig, else grow to the hard cap.
    fn make_room(&mut self, rig: &SensorId) -> Result<(), TableFull> {
        if self.rigs.contains_key(rig) || self.rigs.len() < MAX_TRACKED_RIGS || self.evict_one() {
            return Ok(());
        }
        if self.rigs.len() < HARD_CAP_RIGS {
            Ok(())
        } else {
            Err(TableFull)
        }
    }

    /// Strips suspended rigs from `rigs` and decides whether at least two independent rigs remain.
    #[must_use]
    pub fn screen_rigs(
        &self,
        rigs: &[SensorId],
        independence: &IndependenceMap<SensorId>,
    ) -> RigScreen {
        let (removed, remaining): (Vec<SensorId>, Vec<SensorId>) =
            rigs.iter().cloned().partition(|rig| self.is_suspended(rig));
        let corroborated = independence.distinct_groups_of(&remaining) >= MIN_INDEPENDENT_RIGS;
        RigScreen {
            remaining,
            removed,
            corroborated,
        }
    }

    /// Forgets the quietest unsuspended rig. False when every tracked rig is suspended.
    fn evict_one(&mut self) -> bool {
        let victim = self
            .rigs
            .iter()
            .filter(|(_, state)| !state.suspended)
            .min_by_key(|(_, state)| state.last_event)
            .map(|(rig, _)| rig.clone());
        victim.is_some_and(|rig| self.rigs.remove(&rig).is_some())
    }
}
