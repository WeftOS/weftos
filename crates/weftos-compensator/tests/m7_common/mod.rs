//! Shared harness for the M7 integration tests: drive the C3 gate over a fixture and feed its votes
//! into the C5 tracker, the way a host would.
//!
//! Per tick: `advance(tick time)` first, then the gate step with `rig_status` read from the
//! tracker's own disposition (a sensor that abstains is `Degraded` as a rig, everything else is
//! `Known`), then every vote is ingested. The status of sensor `i` is never an input to sensor
//! `i`'s own verdict: the gate excludes the target from its own estimate pool and rig set.
#![allow(dead_code)]

use std::time::Duration;

use weftos_compensator::gate::{Gate, GateConfig};
use weftos_compensator::metrics::{Judgements, Label};
use weftos_compensator::model::{Fixture, Quantity, SensorDef};
use weftos_sensor_health::{
    ContradictionHealth, ContradictionTracker, Disposition, Effect, ProducerId, ProducerSpec,
    ReadingTag, RigStatus, SensorClass, SensorId, SensorRegistry, SensorSpec, TagTrust,
    TrackerConfig, Transition, UnixMillis, Verdict,
};

/// Producer id the gate stamps on its votes.
pub const PRODUCER: &str = "weftos-compensator";

/// The state of the run at one tick.
#[derive(Debug, Clone)]
pub struct TickRecord {
    /// Tick time, unix ms.
    pub at_ms: i64,
    /// Per sensor: the tracker said Abstains at the start of the tick (what fusion would see).
    pub abstains_before: Vec<bool>,
    /// Per sensor: derived health at the start of the tick (after `advance`, before the votes).
    pub health_before: Vec<ContradictionHealth>,
    /// Per sensor: contradicted fraction at the start of the tick.
    pub fraction_before: Vec<Option<f64>>,
    /// Per sensor: the lane-warning reading tag at the start of the tick.
    pub warned_before: Vec<bool>,
    /// Per sensor: derived health after this tick's votes.
    pub health_after: Vec<ContradictionHealth>,
    /// Per sensor: contradicted fraction after this tick's votes.
    pub fraction_after: Vec<Option<f64>>,
    /// Per sensor: the gate's verdict (`None` for a dropout).
    pub verdicts: Vec<Option<Verdict>>,
    /// Per sensor: the gate's reduced chi2.
    pub reduced: Vec<Option<f64>>,
}

/// Everything a run produced.
pub struct Run {
    /// One record per tick.
    pub ticks: Vec<TickRecord>,
    /// Effects with the tick time they came out at.
    pub effects: Vec<(i64, Effect)>,
    /// Transitions with the tick time they came out at.
    pub transitions: Vec<(i64, Transition)>,
    /// Votes the tracker rejected (must be zero).
    pub rejected: u64,
    /// The tracker after the last tick.
    pub tracker: ContradictionTracker,
}

pub fn sid(name: &str) -> SensorId {
    SensorId::new(name).expect("fixture sensor ids are valid")
}

fn class_of(def: &SensorDef) -> SensorClass {
    let quantity: Quantity = def.quantity;
    SensorClass::new(format!("{quantity:?}").to_lowercase()).expect("valid class")
}

/// Registers the fixture's sensors with their tags and native periods, and the producer.
pub fn build_tracker(fx: &Fixture) -> ContradictionTracker {
    let mut registry = SensorRegistry::new();
    for def in &fx.sensors {
        let period = Duration::from_millis(u64::try_from(def.native_period_ms).expect("period"));
        let spec = SensorSpec::new(sid(&def.id), class_of(def))
            .with_native_period(period)
            .with_tags(&def.tags, TagTrust::Enrolled)
            .expect("fixture tags are valid");
        registry.register_sensor(spec).expect("unique sensor ids");
    }
    let producer = ProducerSpec::new(ProducerId::new(PRODUCER).expect("valid producer id"));
    registry.register_producer(producer).expect("producer");
    ContradictionTracker::new(TrackerConfig::default(), registry)
}

/// Drives the gate and the tracker over every tick of `fx`.
pub fn drive(fx: &Fixture) -> Run {
    let mut tracker = build_tracker(fx);
    let mut gate = Gate::new(&fx.sensors, GateConfig::default()).expect("valid gate");
    let ids: Vec<SensorId> = fx.sensors.iter().map(|d| sid(&d.id)).collect();
    let n = ids.len();
    let (mut ticks, mut effects, mut transitions) = (Vec::new(), Vec::new(), Vec::new());
    for tick in &fx.ticks {
        let update = tracker.advance(UnixMillis::new(tick.at_ms));
        effects.extend(update.effects.into_iter().map(|e| (tick.at_ms, e)));
        transitions.extend(update.transitions.into_iter().map(|t| (tick.at_ms, t)));
        let abstains: Vec<bool> = ids
            .iter()
            .map(|id| tracker.disposition(id) == Disposition::Abstains)
            .collect();
        let health_before: Vec<_> = ids.iter().map(|id| tracker.health(id)).collect();
        let fraction_before: Vec<_> = ids
            .iter()
            .map(|id| tracker.contradicted_fraction(id))
            .collect();
        let warned_before: Vec<bool> = ids
            .iter()
            .map(|id| tracker.reading_tags(id).contains(&ReadingTag::LaneWarning))
            .collect();
        let outputs = gate.step(tick, |i| {
            if abstains[i] {
                RigStatus::Degraded
            } else {
                RigStatus::Known
            }
        });
        let mut verdicts: Vec<Option<Verdict>> = vec![None; n];
        let mut reduced: Vec<Option<f64>> = vec![None; n];
        for out in &outputs {
            reduced[out.sensor] = out.reduced_chi2;
            if let Some(vote) = &out.vote {
                verdicts[out.sensor] = Some(vote.verdict().clone());
                let outcome = tracker.ingest(vote).expect("the gate's votes are valid");
                effects.extend(outcome.effects.into_iter().map(|e| (tick.at_ms, e)));
                transitions.extend(outcome.transitions.into_iter().map(|t| (tick.at_ms, t)));
            }
        }
        ticks.push(TickRecord {
            at_ms: tick.at_ms,
            abstains_before: abstains,
            health_before,
            fraction_before,
            warned_before,
            health_after: ids.iter().map(|id| tracker.health(id)).collect(),
            fraction_after: ids
                .iter()
                .map(|id| tracker.contradicted_fraction(id))
                .collect(),
            verdicts,
            reduced,
        });
    }
    let rejected = tracker.rejected_votes();
    Run {
        ticks,
        effects,
        transitions,
        rejected,
        tracker,
    }
}

impl Run {
    /// First tick time at or after `from_ms` where `sensor` has `health`.
    pub fn first_at(
        &self,
        sensor: usize,
        health: ContradictionHealth,
        from_ms: i64,
    ) -> Option<i64> {
        self.ticks
            .iter()
            .find(|t| t.at_ms >= from_ms && t.health_after[sensor] == health)
            .map(|t| t.at_ms)
    }

    /// First tick time at or after `from_ms` where `sensor` is NOT `health`.
    pub fn first_not(
        &self,
        sensor: usize,
        health: ContradictionHealth,
        from_ms: i64,
    ) -> Option<i64> {
        self.ticks
            .iter()
            .find(|t| t.at_ms >= from_ms && t.health_after[sensor] != health)
            .map(|t| t.at_ms)
    }

    /// Number of ticks where `sensor`'s verdict satisfies `pred`.
    pub fn count_verdicts(&self, sensor: usize, pred: impl Fn(&Verdict) -> bool) -> usize {
        self.ticks
            .iter()
            .filter(|t| t.verdicts[sensor].as_ref().is_some_and(&pred))
            .count()
    }

    /// Effects of one kind.
    pub fn effects_matching(&self, pred: impl Fn(&Effect) -> bool) -> Vec<&(i64, Effect)> {
        self.effects.iter().filter(|(_, e)| pred(e)).collect()
    }
}

/// Inverse-variance fused position of the sources `include` allows, `None` when none remain.
pub fn fused_position(fx: &Fixture, k: usize, include: impl Fn(usize) -> bool) -> Option<Vec<f64>> {
    let (mut sw, mut sx, mut sy) = (0.0, 0.0, 0.0);
    for r in &fx.ticks[k].readings {
        let def = &fx.sensors[r.sensor];
        let Some(v) = r
            .value
            .as_ref()
            .filter(|_| def.quantity == Quantity::Position)
        else {
            continue;
        };
        if !include(r.sensor) {
            continue;
        }
        let w = 1.0 / def.sigma[0].powi(2);
        sw += w;
        sx += w * v[0];
        sy += w * v[1];
    }
    (sw > 0.0).then(|| vec![sx / sw, sy / sw])
}

/// Tick index range (inclusive) covered by `[start_ms, end_ms]`.
pub fn tick_range(fx: &Fixture, start_ms: i64, end_ms: i64) -> std::ops::RangeInclusive<usize> {
    let first = fx
        .ticks
        .iter()
        .position(|t| t.at_ms >= start_ms)
        .unwrap_or(0);
    let last = fx
        .ticks
        .iter()
        .rposition(|t| t.at_ms <= end_ms)
        .unwrap_or(0);
    first..=last
}

/// Maps the gate's verdicts to a metrics table: the score is the reduced chi2 (0 when absent).
pub fn judgements_from(run: &Run) -> Judgements {
    let mut j = Judgements::default();
    for t in &run.ticks {
        let labels = t
            .verdicts
            .iter()
            .map(|v| match v {
                Some(Verdict::Supported) => Label::Supported,
                Some(Verdict::Contradicted) => Label::Contradicted,
                Some(Verdict::Uncorroborated) => Label::Uncorroborated,
                Some(_) | None => Label::Ineligible,
            })
            .collect();
        j.labels.push(labels);
        j.scores
            .push(t.reduced.iter().map(|r| r.unwrap_or(0.0)).collect());
    }
    j
}

/// Same mapping as [`judgements_from`], from raw gate outputs (no tracker in the loop).
pub fn judgements_from_outputs(
    outputs: &[Vec<weftos_compensator::gate::GateOutput>],
) -> Judgements {
    let mut j = Judgements::default();
    for tick in outputs {
        let mut labels = vec![Label::Ineligible; tick.len()];
        let mut scores = vec![0.0; tick.len()];
        for out in tick {
            scores[out.sensor] = out.reduced_chi2.unwrap_or(0.0);
            labels[out.sensor] = match out.vote.as_ref().map(|v| v.verdict()) {
                Some(Verdict::Supported) => Label::Supported,
                Some(Verdict::Contradicted) => Label::Contradicted,
                Some(Verdict::Uncorroborated) => Label::Uncorroborated,
                _ => Label::Ineligible,
            };
        }
        j.labels.push(labels);
        j.scores.push(scores);
    }
    j
}
