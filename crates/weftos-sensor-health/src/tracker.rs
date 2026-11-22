//! The contradiction tracker: lanes per (sensor, producer), M-of-N sensor health, fan-out and
//! correlation screening, and the effects the host acts on.
//!
//! One [`LaneState`] is kept per (sensor, producer) and lanes are never merged. A sensor's health
//! is the M-of-N vote of [`derive_health`](crate::derive_health) over independent producer groups.
//! Sensor-level [`Transition`](crate::Transition)s are emitted only when that derived health changes; lane-level
//! ones are returned too, tagged [`TransitionLevel::Lane`](crate::TransitionLevel::Lane).
//!
//! Fan-out latch (S11). A sensor suspended as a rig is held at Persistent while the suspension
//! lasts, whatever its lanes say. The latch is a structural finding about the sensor as a rig, not
//! a producer vote, so it sits outside the M-of-N count: the derived health is the lane vote
//! raised to at least Persistent. Suspension emits `RecalibrationRequested` and Persistent
//! evidence with `Trigger::FanOut`; recalibration cannot lift it. Release follows the
//! [`FanoutMonitor`] rule (the rig's own lane vote Clear, fan-out back under the limit for a
//! full recover window), after which health falls back to the lane vote.
//!
//! Time. Vote timestamps are producer-supplied and untrusted. The tracker keeps one monotone
//! clock, fed only by [`ContradictionTracker::advance`] (and `restore`'s `now`); the host must
//! call `advance(now)` before the first vote and regularly after. A vote stamped more than
//! `max_future_skew` ahead of the clock is rejected ([`VoteError::FutureTimestamp`]) and counted,
//! and never moves a window. Rig release runs only from `advance`, never from a vote's own time.
//!
//! Capacity. Each sensor holds at most [`MAX_LANES_PER_SENSOR`] lanes and the tracker at most
//! [`MAX_SENSORS`] sensors; a vote that would exceed either is rejected
//! ([`VoteError::CapacityExceeded`], counted) rather than tracked. A lane is created only once its
//! first vote is counted or audit-counted, so rejected, late or duplicate votes allocate nothing.
//!
//! Sensors that were never registered are accepted with the default class, no native period and
//! no tags. Producers need no registration (untagged producers share one group; the first time two
//! or more of them have lanes for a sensor, [`Effect::UntaggedProducersCollapsed`](crate::Effect::UntaggedProducersCollapsed)
//! is emitted once so the host can log that tags would have raised N). Software producers declare
//! their host with [`ProducerSpec::with_host`](crate::ProducerSpec::with_host): one host is one vote.
//!
//! The crate is pure: all time comes from votes and explicit arguments, and the host persists
//! the returned transitions, effects and records.

use core::time::Duration;
use std::collections::{BTreeMap, BTreeSet};

use crate::cause::HealthCause;
use crate::config::TrackerConfig;
use crate::correlation::CorrelationMonitor;
use crate::error::{RegistryError, VoteError};
use crate::fanout::FanoutMonitor;
use crate::group::IndependenceMap;
use crate::ids::{ProducerId, SensorId, UnixMillis};
use crate::lane::LaneState;
use crate::lane_types::{IngestStatus, LaneParams};
use crate::reading_tag::ReadingTag;
use crate::record::{ContradictionHealth, LaneWarning, PersistentContradictionEvidence};
use crate::registry::{ProducerSpec, SensorRegistry, SensorSpec};
use crate::tracker_types::Update;

/// Most lanes one sensor holds. A vote from a new producer past this is rejected (fail closed).
pub const MAX_LANES_PER_SENSOR: usize = 32;
/// Most sensors the tracker holds state for. A vote for a new sensor past this is rejected.
pub const MAX_SENSORS: usize = 16_384;

mod derive;
mod expiry;
mod ingest;
pub(crate) mod install;
mod ops;
mod pending;
mod query;
mod tags;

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
    pub(crate) untagged_notice: bool,
    /// The tags last published; a change bumps the record `seq`.
    pub(crate) tags: Vec<ReadingTag>,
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
            untagged_notice: false,
            tags: Vec::new(),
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
    /// Producers whose spec was adopted from vote tags; an operator registration replaces it.
    vote_registered: BTreeSet<ProducerId>,
    /// Rigs a map rebuild suspended (a re-grouping raised their fan-out count), not yet reported.
    pending_suspended: BTreeSet<SensorId>,
    clock_ms: Option<i64>,
    rejected: u64,
    future_rejected: u64,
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
            vote_registered: BTreeSet::new(),
            pending_suspended: BTreeSet::new(),
            clock_ms: None,
            rejected: 0,
            future_rejected: 0,
        };
        tracker.rebuild_maps();
        tracker
    }

    /// Registers a sensor. If the sensor already has lanes (it was voted on before registration),
    /// its lanes are re-windowed under the registered native period and the sensor is re-derived
    /// at once; the returned [`Update`] carries any transitions and effects.
    ///
    /// # Errors
    /// Returns [`RegistryError`] for a duplicate id or a zero native period.
    pub fn register_sensor(&mut self, spec: SensorSpec) -> Result<Update, RegistryError> {
        let id = spec.id().clone();
        self.registry.register_sensor(spec)?;
        self.rebuild_maps();
        let params = self.lane_params(&id);
        if let Some(state) = self.sensors.get_mut(&id) {
            for lane in state.lanes.values_mut() {
                lane.reparam(params.clone());
            }
        }
        let mut out = Update::default();
        self.rederive(&[id], &mut out);
        self.report_pending_suspensions(&mut out);
        Ok(out)
    }

    /// Registers a producer's common-cause tags. Every sensor that has a lane from this producer
    /// is re-derived at once, because the producer's group may merge with others and change N and
    /// M; the returned [`Update`] carries any transitions and effects.
    ///
    /// A spec the tracker adopted from a vote's tags is not an operator registration: registering
    /// that producer here replaces it (once), so a mistaken or stale vote tag can always be
    /// corrected by the operator.
    ///
    /// # Errors
    /// Returns [`RegistryError::DuplicateProducer`] if the id is taken by an operator registration.
    pub fn register_producer(&mut self, spec: ProducerSpec) -> Result<Update, RegistryError> {
        let id = spec.id().clone();
        if self.vote_registered.remove(&id) {
            self.registry.replace_producer(spec);
        } else {
            self.registry.register_producer(spec)?;
        }
        self.rebuild_maps();
        let mut out = Update::default();
        let affected: Vec<SensorId> = self
            .sensors
            .iter()
            .filter(|(_, state)| state.lanes.contains_key(&id))
            .map(|(sensor, _)| sensor.clone())
            .collect();
        self.rederive(&affected, &mut out);
        self.report_pending_suspensions(&mut out);
        Ok(out)
    }

    /// Re-derives `sensors` at the tracker clock (or each sensor's last touch before any clock).
    fn rederive(&mut self, sensors: &[SensorId], out: &mut Update) {
        for sensor in sensors {
            let at = self
                .clock_ms
                .or_else(|| self.sensors.get(sensor).map(|s| s.touched_ms));
            self.reconcile(sensor, UnixMillis::new(at.unwrap_or(0)), &[], None, out);
        }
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

    /// Votes rejected since the tracker was built, for any reason (inconsistent verdict, too
    /// many rigs or residuals, future timestamp, missing clock, capacity).
    #[must_use]
    pub fn rejected_votes(&self) -> u64 {
        self.rejected
    }

    /// Of [`Self::rejected_votes`], those stamped further ahead of the clock than
    /// `max_future_skew` allows.
    #[must_use]
    pub fn future_timestamp_votes(&self) -> u64 {
        self.future_rejected
    }

    /// Sets the clock at restore, before any vote.
    pub(crate) fn seed_clock(&mut self, now: UnixMillis) {
        self.clock_ms = Some(self.clock_ms.map_or(now.get(), |c| c.max(now.get())));
    }

    /// The tracker clock: the highest time given to `advance`, `None` before the first call.
    #[must_use]
    pub fn clock(&self) -> Option<UnixMillis> {
        self.clock_ms.map(UnixMillis::new)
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
        let regrouped = self.fanout.relabel(&self.rig_map);
        self.pending_suspended.extend(regrouped);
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

    /// Rejects a vote the tracker will not look at: over the bounds, no clock yet, or stamped too
    /// far ahead of the clock.
    pub(super) fn admit(&mut self, vote: &crate::vote::ContradictionVote) -> Result<(), VoteError> {
        vote.check_bounds()?;
        let Some(clock) = self.clock_ms else {
            return Err(VoteError::ClockNotSet);
        };
        let skew = i64::try_from(self.cfg.max_future_skew().as_millis()).unwrap_or(i64::MAX);
        if vote.at().get() > clock.saturating_add(skew) {
            self.future_rejected = self.future_rejected.saturating_add(1);
            return Err(VoteError::FutureTimestamp {
                sensor: vote.sensor().clone(),
                producer: vote.producer().clone(),
                at_ms: vote.at().get(),
                clock_ms: clock,
                max_skew_ms: skew,
            });
        }
        Ok(())
    }

    /// Routes a validated vote to its lane. A new lane is created only if the vote is counted or
    /// audit-counted, and only within the capacity limits.
    pub(super) fn lane_ingest(
        &mut self,
        valid: &crate::vote::ValidVote,
    ) -> Result<crate::lane_types::LaneIngest, VoteError> {
        let (sensor, producer) = (valid.sensor(), valid.producer());
        if let Some(lane) = self
            .sensors
            .get_mut(sensor)
            .and_then(|state| state.lanes.get_mut(producer))
        {
            return Ok(lane.ingest(valid));
        }
        let full = |what: &'static str, max: usize| VoteError::CapacityExceeded {
            what,
            max,
            sensor: sensor.clone(),
            producer: producer.clone(),
        };
        match self.sensors.get(sensor) {
            None if self.sensors.len() >= MAX_SENSORS => return Err(full("sensors", MAX_SENSORS)),
            Some(state) if state.lanes.len() >= MAX_LANES_PER_SENSOR => {
                return Err(full("lanes per sensor", MAX_LANES_PER_SENSOR));
            }
            _ => {}
        }
        let params = self.lane_params(sensor);
        let mut lane = match self.sensors.get(sensor) {
            Some(state) => state.new_lane(sensor, producer, params, valid.at()),
            None => SensorState::new().new_lane(sensor, producer, params, valid.at()),
        };
        let ingested = lane.ingest(valid);
        if matches!(
            ingested.status,
            IngestStatus::Counted | IngestStatus::Uncounted
        ) {
            self.sensors
                .entry(sensor.clone())
                .or_insert_with(SensorState::new)
                .lanes
                .insert(producer.clone(), lane);
        }
        Ok(ingested)
    }
}
