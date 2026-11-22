//! Read-only views: health, disposition, warning, records and lane summaries.

use super::tags::tags_from;
use super::{ContradictionTracker, SensorState};
use crate::cause::{DomainStateKind, HealthCause};
use crate::ids::{SensorId, UnixMillis};
use crate::record::{
    ContradictionHealth, LaneRecord, LaneWarning, RecordFlags, SensorHealthRecord,
};
use crate::tracker_types::{Disposition, LaneSummary};

impl ContradictionTracker {
    /// The sensor's derived health. A sensor never seen is `Clear`.
    #[must_use]
    pub fn health(&self, sensor: &SensorId) -> ContradictionHealth {
        self.sensors
            .get(sensor)
            .map_or(ContradictionHealth::Clear, |state| state.derived)
    }

    /// `Abstains` exactly when the derived health is Persistent or Probation. A lane warning
    /// never changes it. The vote derives only Clear or Persistent (Watching and Probation lanes
    /// are warning-grade, ADR-302 Am.1 section 6, 5.4), so Probation here means a restored state
    /// held with no counting lane yet.
    #[must_use]
    pub fn disposition(&self, sensor: &SensorId) -> Disposition {
        match self.health(sensor) {
            ContradictionHealth::Persistent | ContradictionHealth::Probation => {
                Disposition::Abstains
            }
            _ => Disposition::Contributes,
        }
    }

    /// The lone-dissenter warning, if a lane is above the derived health.
    #[must_use]
    pub fn warning(&self, sensor: &SensorId) -> Option<&LaneWarning> {
        self.sensors.get(sensor)?.warning.as_ref()
    }

    /// The contradicted fraction over the enter window, for the fusion weight (C7): the highest
    /// fraction among the sensor's lanes (lanes are never summed). `None` with no eligible ticks.
    #[must_use]
    pub fn contradicted_fraction(&self, sensor: &SensorId) -> Option<f64> {
        self.sensors
            .get(sensor)?
            .lanes
            .values()
            .filter_map(|lane| lane.contradicted_fraction())
            .max_by(f64::total_cmp)
    }

    /// True while `rig` is suspended for fan-out.
    #[must_use]
    pub fn is_rig_suspended(&self, rig: &SensorId) -> bool {
        self.fanout.is_suspended(rig)
    }

    /// Every producer lane of `sensor`, sorted by producer.
    #[must_use]
    pub fn lanes(&self, sensor: &SensorId) -> Vec<LaneSummary> {
        self.sensors
            .get(sensor)
            .map(|state| self.summaries(state))
            .unwrap_or_default()
    }

    /// The sensors the tracker holds state for, sorted.
    pub fn sensors(&self) -> impl Iterator<Item = &SensorId> {
        self.sensors.keys()
    }

    /// The current health record. Its `seq` rises whenever the sensor's derived health, warning
    /// or suspension changes, so the highest `seq` in a log is the latest state; reading it twice
    /// with no change gives the same record. A sensor never seen reads as `Clear` with `seq` 0.
    #[must_use]
    pub fn record(&self, sensor: &SensorId) -> SensorHealthRecord {
        let Some(state) = self.sensors.get(sensor) else {
            return self.blank_record(sensor);
        };
        let degraded = matches!(
            state.derived,
            ContradictionHealth::Persistent | ContradictionHealth::Probation
        ) || state.carried.is_some();
        let cause = match state.carried.as_ref().and_then(|c| c.cause.clone()) {
            Some(raw) => Some(raw),
            None if degraded => Some(HealthCause::PersistentContradiction),
            None => None,
        };
        let below_floor = self.verdict_of(sensor, state).below_group_floor;
        let suspended = self.fanout.is_suspended(sensor);
        SensorHealthRecord {
            seq: state.seq,
            at_ms: UnixMillis::new(state.touched_ms),
            sensor: sensor.clone(),
            state: if degraded {
                DomainStateKind::Degraded
            } else {
                DomainStateKind::Known
            },
            cause,
            health: state.derived,
            evidence: self.evidence_of(state),
            flags: RecordFlags {
                restored: state.restored_flag,
                no_persisted_state: state.no_state_flag,
                rig_suspended: suspended,
                below_group_floor: below_floor,
                probation_started: state.probation_started,
                rescore_incomplete: state.rescore_incomplete,
                untagged_notice_emitted: state.untagged_notice,
            },
            warning: state.warning.clone(),
            lanes: self.lane_records(state),
            tags: tags_from(state, below_floor, suspended)
                .iter()
                .map(|tag| tag.as_str().to_owned())
                .collect(),
        }
    }

    /// The lanes that count toward N, as persisted.
    fn lane_records(&self, state: &SensorState) -> Vec<LaneRecord> {
        state
            .lanes
            .values()
            .filter(|lane| lane.counts_toward_n())
            .map(|lane| {
                LaneRecord::new(
                    lane.producer().clone(),
                    self.producer_map.label_of(lane.producer()),
                    lane.health(),
                )
            })
            .collect()
    }

    /// Records of every sensor the tracker holds state for, sorted by sensor.
    #[must_use]
    pub fn records(&self) -> Vec<SensorHealthRecord> {
        self.sensors.keys().map(|s| self.record(s)).collect()
    }

    fn evidence_of(
        &self,
        state: &SensorState,
    ) -> Option<crate::record::PersistentContradictionEvidence> {
        let mut evidence = state.last_evidence.clone()?;
        self.fill_evidence(&mut evidence, &self.summaries(state));
        Some(evidence)
    }

    fn blank_record(&self, sensor: &SensorId) -> SensorHealthRecord {
        SensorHealthRecord {
            seq: 0,
            at_ms: UnixMillis::new(0),
            sensor: sensor.clone(),
            state: DomainStateKind::Known,
            cause: None,
            health: ContradictionHealth::Clear,
            evidence: None,
            flags: RecordFlags {
                rig_suspended: self.fanout.is_suspended(sensor),
                ..RecordFlags::default()
            },
            warning: None,
            lanes: Vec::new(),
            tags: self
                .reading_tags(sensor)
                .iter()
                .map(|tag| tag.as_str().to_owned())
                .collect(),
        }
    }
}
