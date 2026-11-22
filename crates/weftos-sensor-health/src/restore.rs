//! Restart: rebuild a tracker from the stored health records (plan section 3.3, owner Q7).
//!
//! The caller reads the log and passes the records; the crate does no I/O. Only the last record
//! per sensor matters (the highest `seq`); no votes are replayed. Rules, all fail-closed:
//!
//! - Persistent restores as Persistent and recovers only through fresh data and a full recover
//!   window. Probation restarts its recover window at `now`. Clear stays Clear.
//! - A registered sensor with no record restores as Watching with `no_persisted_state`.
//! - A record that is unreadable, or whose state or cause is unrecognised, never restores
//!   silently as Clear: with no lane the sensor holds Watching; with a lane vector every lane is
//!   raised to at least Watching, so the sensor carries a Watching lane warning (Watching is
//!   warning-grade, ADR-302 Am.1 section 6, 5.4). The floor and a carried unrecognised state or
//!   cause are released only once every counting lane has earned Clear. The report says why. An unknown cause
//!   slug is kept raw and re-emitted unchanged.
//! - Time since the last record is silence and earns no credit. Counters start empty.
//! - A rig recorded as suspended is suspended again, so the restart does not re-admit it.
//!
//! The record carries the full lane vector (producer, canonical group name, state) of every lane
//! that counts toward N. Restore rebuilds every lane at its recorded state, so N, M, the derived
//! health and a lone-dissent warning come back exactly as they were: a warning never turns into
//! a Persistent. A Persistent record is a floor: if the rebuilt lanes derive lower (a policy or
//! tag change since), every lane is raised to it. A Watching or Probation record's lanes come
//! back at their states and the vote decides, so it usually restores Clear with a lane warning.
//!
//! A record without a lane vector (written before it existed) restores conservatively: one lane
//! per producer named in its evidence and warning, each at the record's health (a lane named by
//! the warning at the warning's severity), so a Persistent record never derives lower, at
//! the cost that a lone-dissent warning in such a record restores as a lone lane. If it names no
//! producer, no lane is built; the sensor holds the record's health and every lane created later
//! starts from it until the sensor reaches Clear.
//!
//! The restore sets the tracker clock to `now`; time earlier than that is never trusted again.

use std::collections::{BTreeMap, BTreeSet};

use crate::config::TrackerConfig;
use crate::ids::{SensorId, UnixMillis};
use crate::record::{ContradictionHealth, SensorHealthRecord};
use crate::registry::SensorRegistry;
use crate::tracker::ContradictionTracker;

/// One item from the stored log: a record, or a note that a record could not be read.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum RestoreRecord {
    /// A decoded record.
    Record(Box<SensorHealthRecord>),
    /// A record that could not be decoded or has an unrecognised version.
    Unreadable {
        /// The sensor it belonged to, when the reader could tell.
        sensor: Option<SensorId>,
        /// What went wrong, for the report.
        detail: String,
    },
}

impl From<SensorHealthRecord> for RestoreRecord {
    fn from(record: SensorHealthRecord) -> Self {
        Self::Record(Box::new(record))
    }
}

/// What restore did for one sensor.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum RestoreKind {
    /// Restored from the last record; the health now in force.
    Restored {
        /// The restored derived health.
        health: ContradictionHealth,
    },
    /// No record: started in Watching.
    NoPersistedState,
    /// A record could not be read.
    Unreadable {
        /// The reader's description.
        detail: String,
    },
    /// The record's state string is not recognised (read as degraded).
    UnrecognisedState {
        /// The raw state.
        raw: String,
    },
    /// The record's cause slug is not recognised (kept raw and re-emitted).
    UnrecognisedCause {
        /// The raw slug.
        raw: String,
    },
    /// The record would have restored as Clear but could not be trusted: the sensor holds Watching
    /// (no lane) or every lane is raised to Watching (a lane warning) until the lanes earn Clear.
    FlooredToWatching,
    /// The sensor was suspended as a rig and is suspended again.
    RigSuspensionRestored,
    /// The record said the sensor was suspended as a rig, but the fan-out table is at its hard
    /// cap, so the suspension could not be re-installed. The sensor still restores at the
    /// record's health.
    RigSuspensionLost,
}

/// One line of the [`RestoreReport`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct RestoreEntry {
    /// The sensor, when known.
    pub sensor: Option<SensorId>,
    /// What happened.
    pub kind: RestoreKind,
}

/// What restore did, in sensor order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RestoreReport {
    entries: Vec<RestoreEntry>,
}

impl RestoreReport {
    /// Every entry.
    #[must_use]
    pub fn entries(&self) -> &[RestoreEntry] {
        &self.entries
    }

    /// The entries of one sensor.
    pub fn for_sensor<'a>(
        &'a self,
        sensor: &'a SensorId,
    ) -> impl Iterator<Item = &'a RestoreEntry> {
        self.entries
            .iter()
            .filter(move |e| e.sensor.as_ref() == Some(sensor))
    }

    /// True when every entry is a plain restore (nothing missing, unreadable or unrecognised).
    #[must_use]
    pub fn is_clean(&self) -> bool {
        self.entries
            .iter()
            .all(|e| matches!(e.kind, RestoreKind::Restored { .. }))
    }

    fn push(&mut self, sensor: Option<SensorId>, kind: RestoreKind) {
        self.entries.push(RestoreEntry { sensor, kind });
    }
}

/// Rebuilds a tracker from the stored records. See the module docs for the rules.
///
/// `records` may arrive in any order and may repeat; the highest `seq` per sensor wins (ties go to
/// the later `at_ms`, then the more severe health). `now` is the restart time.
#[must_use]
pub fn restore<I, R>(
    cfg: TrackerConfig,
    registry: SensorRegistry,
    records: I,
    now: UnixMillis,
) -> (ContradictionTracker, RestoreReport)
where
    I: IntoIterator<Item = R>,
    R: Into<RestoreRecord>,
{
    let mut report = RestoreReport::default();
    let mut best: BTreeMap<SensorId, SensorHealthRecord> = BTreeMap::new();
    let mut unreadable: BTreeSet<SensorId> = BTreeSet::new();
    for item in records {
        match item.into() {
            RestoreRecord::Record(record) => {
                let key = |r: &SensorHealthRecord| (r.seq, r.at_ms, r.health);
                let wins = best
                    .get(&record.sensor)
                    .is_none_or(|held| key(&record) > key(held));
                if wins {
                    best.insert(record.sensor.clone(), *record);
                }
            }
            RestoreRecord::Unreadable { sensor, detail } => {
                if let Some(id) = &sensor {
                    unreadable.insert(id.clone());
                }
                report.push(sensor, RestoreKind::Unreadable { detail });
            }
        }
    }
    let mut ids: BTreeSet<SensorId> = registry.sensor_ids().cloned().collect();
    ids.extend(best.keys().cloned());
    ids.extend(unreadable.iter().cloned());
    let registered: BTreeSet<SensorId> = registry.sensor_ids().cloned().collect();
    let mut tracker = ContradictionTracker::new(cfg, registry);
    tracker.seed_clock(now);
    for id in ids {
        match best.get(&id) {
            Some(record) => {
                let floor = unreadable.contains(&id);
                for kind in tracker.install_restored(record, floor, now) {
                    report.push(Some(id.clone()), kind);
                }
            }
            None if registered.contains(&id) || unreadable.contains(&id) => {
                tracker.install_no_state(&id, now);
                report.push(Some(id.clone()), RestoreKind::NoPersistedState);
            }
            None => {}
        }
    }
    (tracker, report)
}
