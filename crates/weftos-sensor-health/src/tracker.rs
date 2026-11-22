//! The contradiction tracker: lanes per (sensor, producer), M-of-N sensor health, fan-out and
//! correlation screening, and the effects the host acts on.
//!
//! One [`LaneState`] is kept per (sensor, producer) and lanes are never merged. A sensor's health
//! is the M-of-N vote of [`derive_health`](crate::derive_health) over independent producer groups.
//! Sensor-level [`Transition`]s are emitted only when that derived health changes; lane-level
//! ones are returned too, tagged [`TransitionLevel::Lane`].
//!
//! Fan-out latch (S11). A sensor suspended as a rig is held at Persistent while the suspension
//! lasts, whatever its lanes say. The latch is a structural finding about the sensor as a rig, not
//! a producer vote, so it sits outside the M-of-N count: the derived health is the lane vote
//! raised to at least Persistent. Suspension emits `RecalibrationRequested` and Persistent
//! evidence with `Trigger::FanOut`; recalibration cannot lift it. Release follows the
//! [`FanoutMonitor`] rule (the rig's own lane vote Clear, fan-out back under the limit for a
//! full recover window), after which health falls back to the lane vote.
//!
//! //! Sensors that were never registered are accepted with the default class, no native period and
//! no tags. Producers need no registration (untagged producers share one group).
//!
//! The crate is pure: all time comes from votes and explicit arguments, and the host persists
//! the returned transitions, effects and records.

use core::time::Duration;
use std::collections::BTreeMap;

use crate::cause::HealthCause;
use crate::config::TrackerConfig;
use crate::correlation::CorrelationMonitor;
use crate::error::RegistryError;
use crate::fanout::FanoutMonitor;
use crate::group::IndependenceMap;
use crate::ids::{ProducerId, SensorId, UnixMillis};
use crate::lane::LaneState;
use crate::lane_types::LaneParams;
use crate::record::{ContradictionHealth, LaneWarning, PersistentContradictionEvidence};
use crate::registry::{ProducerSpec, SensorRegistry, SensorSpec};

mod derive;
mod ingest;
pub(crate) mod install;
mod ops;
mod query;

/// What lanes created later for a restored or cold-started sensor must start from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Inherit {
    /// Restored from a record at this health.
    Restored(ContradictionHealth),
    /// No stored record: start in `Watching` and say so.
    NoPersistedState,
}

impl Inherit {
    pub(crate) fn health(self) -> ContradictionHealth {
        match self {
            Self::Restored(health) => health,
            Self::NoPersistedState => ContradictionHealth::Watching,
        }
    }
}

/// An unrecognised cause or state carried over from a stored record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Carried {
    pub(crate) cause: Option<HealthCause>,
}

#[derive(Debug)]
pub(crate) struct SensorState {
    pub(crate) lanes: BTreeMap<ProducerId, LaneState>,
    pub(crate) derived: ContradictionHealth,
    pub(crate) warning: Option<LaneWarning>,
    pub(crate) seq: u64,
    pub(crate) touched_ms: i64,
    pub(crate) last_evidence: Option<PersistentContradictionEvidence>,
    pub(crate) inherit: Option<Inherit>,
    pub(crate) carried: Option<Carried>,
    pub(crate) probation_started: Option<UnixMillis>,
    pub(crate) restored_flag: bool,
    pub(crate) no_state_flag: bool,
    pub(crate) rescore_incomplete: bool,
}

impl SensorState {
    pub(crate) fn new() -> Self {
        Self {
            lanes: BTreeMap::new(),
            derived: ContradictionHealth::Clear,
            warning: None,
            seq: 0,
            touched_ms: 0,
            last_evidence: None,
            inherit: None,
            carried: None,
            probation_started: None,
            restored_flag: false,
            no_state_flag: false,
            rescore_incomplete: false,
        }
    }

    /// Bumps the record sequence; the flags describe only the record made at restore.
    pub(crate) fn touch(&mut self, at: UnixMillis) {
        self.seq = self.seq.saturating_add(1);
        self.touched_ms = self.touched_ms.max(at.get());
        self.restored_flag = false;
        self.no_state_flag = false;
    }

    fn new_lane(
        &self,
        sensor: &SensorId,
        producer: &ProducerId,
        params: LaneParams,
        at: UnixMillis,
    ) -> LaneState {
        match self.inherit {
            Some(Inherit::Restored(health)) => {
                LaneState::restored(sensor.clone(), producer.clone(), params, health, at)
            }
            Some(Inherit::NoPersistedState) => {
                LaneState::without_persisted_state(sensor.clone(), producer.clone(), params)
            }
            None => LaneState::new(sensor.clone(), producer.clone(), params),
        }
    }
}

/// Tracks contradiction health for many sensors from many producers. See the module docs.
#[derive(Debug)]
pub struct ContradictionTracker {
    cfg: TrackerConfig,
    registry: SensorRegistry,
    rig_map: IndependenceMap<SensorId>,
    producer_map: IndependenceMap<ProducerId>,
    fanout: FanoutMonitor,
    correlation: CorrelationMonitor,
    sensors: BTreeMap<SensorId, SensorState>,
    latest_ms: i64,
    rejected: u64,
}

fn duration_ms(ms: i64) -> Duration {
    Duration::from_millis(u64::try_from(ms).unwrap_or(0))
}

impl ContradictionTracker {
    /// A tracker over the registered sensors and producers.
    #[must_use]
    pub fn new(cfg: TrackerConfig, registry: SensorRegistry) -> Self {
        let fanout = FanoutMonitor::new(cfg.max_fanout());
        let correlation = CorrelationMonitor::new(
            cfg.rho_max(),
            cfg.rho_release(),
            cfg.rho_min_pairs(),
            cfg.residual_ring(),
        );
        let mut tracker = Self {
            cfg,
            registry,
            rig_map: IndependenceMap::default(),
            producer_map: IndependenceMap::default(),
            fanout,
            correlation,
            sensors: BTreeMap::new(),
            latest_ms: i64::MIN,
            rejected: 0,
        };
        tracker.rebuild_maps();
        tracker
    }

    /// Registers a sensor.
    ///
    /// # Errors
    /// Returns [`RegistryError`] for a duplicate id or a zero native period.
    pub fn register_sensor(&mut self, spec: SensorSpec) -> Result<(), RegistryError> {
        self.registry.register_sensor(spec)?;
        self.rebuild_maps();
        Ok(())
    }

    /// Registers a producer's common-cause tags. Sensors are re-derived at their next vote.
    ///
    /// # Errors
    /// Returns [`RegistryError::DuplicateProducer`] if the id is taken.
    pub fn register_producer(&mut self, spec: ProducerSpec) -> Result<(), RegistryError> {
        self.registry.register_producer(spec)?;
        self.rebuild_maps();
        Ok(())
    }

    /// The configuration in force.
    #[must_use]
    pub fn config(&self) -> &TrackerConfig {
        &self.cfg
    }

    /// The registry.
    #[must_use]
    pub fn registry(&self) -> &SensorRegistry {
        &self.registry
    }

    /// Votes rejected as inconsistent since the tracker was built.
    #[must_use]
    pub fn rejected_votes(&self) -> u64 {
        self.rejected
    }

    /// Rebuilds the rig and producer independence maps. Demoted rig pairs count as one rig, and
    /// a demoted rig that is not registered is treated as untagged.
    fn rebuild_maps(&mut self) {
        let mut items = self.registry.sensor_tags();
        for (a, b) in self.correlation.demoted_pairs() {
            for rig in [a, b] {
                if !items.iter().any(|(known, _)| *known == rig) {
                    items.push((rig, crate::group::ItemTags::untagged()));
                }
            }
        }
        let keys: Vec<SensorId> = items.iter().map(|(key, _)| key.clone()).collect();
        let links = self.correlation.links_for(&keys);
        self.rig_map = IndependenceMap::from_items_linked(&items, &links);
        self.producer_map = self.registry.producer_independence();
    }

    fn lane_params(&self, sensor: &SensorId) -> LaneParams {
        let period = self
            .registry
            .sensor(sensor)
            .and_then(SensorSpec::native_period);
        LaneParams::from_config(&self.cfg, period)
    }

    /// `(enter, recover)` windows of `sensor`.
    fn windows(&self, sensor: &SensorId) -> (Duration, Duration) {
        let params = self.lane_params(sensor);
        (
            duration_ms(params.enter_window_ms()),
            duration_ms(params.recover_window_ms()),
        )
    }

    fn ensure_lane(&mut self, sensor: &SensorId, producer: &ProducerId, at: UnixMillis) {
        let params = self.lane_params(sensor);
        let state = self
            .sensors
            .entry(sensor.clone())
            .or_insert_with(SensorState::new);
        if !state.lanes.contains_key(producer) {
            let lane = state.new_lane(sensor, producer, params, at);
            state.lanes.insert(producer.clone(), lane);
        }
    }
}
