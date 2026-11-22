//! Metrics for the fixtures (card C2).
//!
//! The metrics take plain data, a [`Judgements`] table of one score and one [`Label`] per
//! `(tick, sensor)`, so they do not depend on the gate's types. The gate maps its per-tick verdict
//! onto [`Label`]; the no-rig [`baseline`] produces the same shape.
//!
//! "Flagged" means [`Label::Contradicted`]. A sensor is under fault at a tick when a
//! [`FaultLabel`] covers the tick's time and lists the sensor.

pub mod baseline;

use crate::model::{FaultKind, FaultLabel, Fixture, Quantity};

/// A per-tick judgement of one sensor, the shape of `weftos_sensor_health::Verdict` without its
/// payload. Ineligible ticks carry no verdict and are left out of every rate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Label {
    /// Supported by independent rigs (or, for the baseline, simply not anomalous).
    Supported,
    /// Contradicted: the sensor is flagged.
    Contradicted,
    /// Not enough independent evidence to say.
    Uncorroborated,
    /// The tick could not be judged.
    Ineligible,
}

/// One score and one label per `(tick, sensor)`: `labels[tick][sensor]`.
///
/// A higher score means more fault-like. Missing rows or columns are treated as absent data by
/// every metric.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Judgements {
    /// Fault-likeness score per tick per sensor (for example the reduced chi2 or `|z|`).
    pub scores: Vec<Vec<f64>>,
    /// Label per tick per sensor.
    pub labels: Vec<Vec<Label>>,
}

impl Judgements {
    fn label(&self, tick: usize, sensor: usize) -> Option<Label> {
        self.labels.get(tick)?.get(sensor).copied()
    }

    fn score(&self, tick: usize, sensor: usize) -> Option<f64> {
        self.scores.get(tick)?.get(sensor).copied()
    }
}

/// Counts of labels over a set of `(tick, sensor)` cells.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LabelCounts {
    /// Cells labelled `Supported`.
    pub supported: usize,
    /// Cells labelled `Contradicted`.
    pub contradicted: usize,
    /// Cells labelled `Uncorroborated`.
    pub uncorroborated: usize,
    /// Cells labelled `Ineligible`.
    pub ineligible: usize,
}

impl LabelCounts {
    fn add(&mut self, label: Label) {
        match label {
            Label::Supported => self.supported += 1,
            Label::Contradicted => self.contradicted += 1,
            Label::Uncorroborated => self.uncorroborated += 1,
            Label::Ineligible => self.ineligible += 1,
        }
    }

    /// Cells that carry a verdict (everything except `Ineligible`).
    #[must_use]
    pub fn judged(&self) -> usize {
        self.supported + self.contradicted + self.uncorroborated
    }

    /// The share of judged cells that are `Contradicted`, or `None` when none were judged.
    #[must_use]
    pub fn contradicted_rate(&self) -> Option<f64> {
        ratio(self.contradicted, self.judged())
    }

    /// The share of judged cells that are `Uncorroborated`, or `None` when none were judged.
    #[must_use]
    pub fn uncorroborated_rate(&self) -> Option<f64> {
        ratio(self.uncorroborated, self.judged())
    }
}

fn ratio(num: usize, den: usize) -> Option<f64> {
    (den > 0).then(|| num as f64 / den as f64)
}

fn covers(fault: &FaultLabel, sensor: usize, at_ms: i64) -> bool {
    fault.sensors.contains(&sensor) && at_ms >= fault.start_ms && at_ms <= fault.end_ms
}

/// True when any fault in the fixture covers `sensor` at `at_ms`.
fn under_fault(fixture: &Fixture, sensor: usize, at_ms: i64) -> bool {
    fixture.faults.iter().any(|f| covers(f, sensor, at_ms))
}

/// The area under the ROC curve for `(score, is_fault)` pairs: the probability that a random fault
/// scores higher than a random non-fault, counting ties as one half.
///
/// Returns `None` when either class is empty. Pairs with a NaN score are ignored.
#[must_use]
pub fn auc(pairs: &[(f64, bool)]) -> Option<f64> {
    let mut v: Vec<(f64, bool)> = pairs.iter().copied().filter(|(s, _)| !s.is_nan()).collect();
    let pos = v.iter().filter(|(_, f)| *f).count();
    let neg = v.len() - pos;
    if pos == 0 || neg == 0 {
        return None;
    }
    v.sort_by(|a, b| a.0.total_cmp(&b.0));
    // Mann-Whitney U with mid-ranks for ties.
    let mut rank_sum_pos = 0.0;
    let mut i = 0;
    while i < v.len() {
        let mut j = i;
        while j < v.len() && v[j].0 == v[i].0 {
            j += 1;
        }
        let mid_rank = (i + 1 + j) as f64 / 2.0;
        rank_sum_pos += mid_rank * v[i..j].iter().filter(|(_, f)| *f).count() as f64;
        i = j;
    }
    let u = rank_sum_pos - (pos * (pos + 1)) as f64 / 2.0;
    Some(u / (pos as f64 * neg as f64))
}

/// Detection AUC over every `(tick, sensor)` cell that has a score and a reading.
///
/// A cell is a positive when a fault covers it. Dropout cells have no reading and no meaningful
/// score, so they are skipped, as are `Ineligible` cells.
#[must_use]
pub fn fixture_auc(fixture: &Fixture, j: &Judgements) -> Option<f64> {
    let mut pairs = Vec::new();
    for (k, tick) in fixture.ticks.iter().enumerate() {
        for r in tick.readings.iter().filter(|r| r.value.is_some()) {
            let (Some(score), Some(label)) = (j.score(k, r.sensor), j.label(k, r.sensor)) else {
                continue;
            };
            if label != Label::Ineligible {
                pairs.push((score, under_fault(fixture, r.sensor, tick.at_ms)));
            }
        }
    }
    auc(&pairs)
}

/// Time to detect one injected fault.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Detection {
    /// Index into [`Fixture::faults`].
    pub fault: usize,
    /// Milliseconds from the fault's start to the first flagged tick on one of its sensors, or
    /// `None` when it was never flagged during its span.
    pub time_to_detect_ms: Option<i64>,
}

/// Time to detect for every fault in the fixture.
#[must_use]
pub fn time_to_detect(fixture: &Fixture, j: &Judgements) -> Vec<Detection> {
    fixture
        .faults
        .iter()
        .enumerate()
        .map(|(fault, f)| {
            let first = fixture
                .ticks
                .iter()
                .enumerate()
                .filter(|(_, t)| t.at_ms >= f.start_ms && t.at_ms <= f.end_ms)
                .find(|(k, _)| {
                    f.sensors
                        .iter()
                        .any(|&s| j.label(*k, s) == Some(Label::Contradicted))
                })
                .map(|(_, t)| t.at_ms - f.start_ms);
            Detection {
                fault,
                time_to_detect_ms: first,
            }
        })
        .collect()
}

/// Label counts over the cells of true events with the given breadth.
///
/// Cells under a fault are excluded, so a fault that overlaps an event cannot be counted against
/// the event. `multi_sensor` selects events seen by more than one sensor (true), or by exactly one
/// (false).
fn event_counts(fixture: &Fixture, j: &Judgements, multi_sensor: bool) -> LabelCounts {
    let mut counts = LabelCounts::default();
    for event in fixture
        .events
        .iter()
        .filter(|e| (e.seen_by.len() > 1) == multi_sensor)
    {
        for (k, tick) in fixture.ticks.iter().enumerate() {
            if tick.at_ms < event.start_ms || tick.at_ms > event.end_ms {
                continue;
            }
            for &s in &event.seen_by {
                if under_fault(fixture, s, tick.at_ms) {
                    continue;
                }
                if let Some(label) = j.label(k, s) {
                    counts.add(label);
                }
            }
        }
    }
    counts
}

/// Label counts on true multi-sensor events (events seen by two or more sensors).
#[must_use]
pub fn multi_sensor_event_counts(fixture: &Fixture, j: &Judgements) -> LabelCounts {
    event_counts(fixture, j, true)
}

/// Label counts on true single-sensor events (events seen by exactly one sensor).
#[must_use]
pub fn single_sensor_event_counts(fixture: &Fixture, j: &Judgements) -> LabelCounts {
    event_counts(fixture, j, false)
}

/// The false-flag rate: the share of judged cells on true multi-sensor events that are flagged.
/// `None` when there are none.
#[must_use]
pub fn false_flag_rate(fixture: &Fixture, j: &Judgements) -> Option<f64> {
    multi_sensor_event_counts(fixture, j).contradicted_rate()
}

/// The uncorroborated share: the share of judged cells on true single-sensor events labelled
/// `Uncorroborated`. `None` when there are none.
#[must_use]
pub fn uncorroborated_share(fixture: &Fixture, j: &Judgements) -> Option<f64> {
    single_sensor_event_counts(fixture, j).uncorroborated_rate()
}

/// The walker's true position per tick (the first [`Quantity::Position`] truth entry), or `None`
/// for a tick without one.
#[must_use]
pub fn position_truth(fixture: &Fixture) -> Vec<Option<Vec<f64>>> {
    fixture
        .truth
        .iter()
        .map(|row| {
            row.iter()
                .find(|(q, _, _)| *q == Quantity::Position)
                .map(|(_, _, v)| v.clone())
        })
        .collect()
}

/// Root-mean-square Euclidean localisation error over the ticks where both an estimate and a truth
/// exist. `None` when there are no such ticks.
#[must_use]
pub fn localisation_rms(estimates: &[Option<Vec<f64>>], truth: &[Option<Vec<f64>>]) -> Option<f64> {
    let (mut sum, mut n) = (0.0, 0usize);
    for (e, t) in estimates.iter().zip(truth) {
        let (Some(e), Some(t)) = (e, t) else { continue };
        sum += e.iter().zip(t).map(|(a, b)| (a - b).powi(2)).sum::<f64>();
        n += 1;
    }
    (n > 0).then(|| (sum / n as f64).sqrt())
}

/// How many faulty cells of one kind were rejected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rejection {
    /// Cells (tick, sensor) covered by a fault of the kind that carry a verdict.
    pub faulty: usize,
    /// Of those, the cells labelled `Contradicted`.
    pub rejected: usize,
}

impl Rejection {
    /// `rejected / faulty`, or `None` when there are no faulty cells.
    #[must_use]
    pub fn ratio(&self) -> Option<f64> {
        ratio(self.rejected, self.faulty)
    }
}

/// Rejection count and ratio for faults of `kind` (for example [`FaultKind::MultipathGhost`] for
/// the ghost rejection ratio). `Ineligible` cells are not counted.
#[must_use]
pub fn rejection(fixture: &Fixture, j: &Judgements, kind: FaultKind) -> Rejection {
    let mut out = Rejection {
        faulty: 0,
        rejected: 0,
    };
    for f in fixture.faults.iter().filter(|f| f.kind == kind) {
        for (k, tick) in fixture.ticks.iter().enumerate() {
            if tick.at_ms < f.start_ms || tick.at_ms > f.end_ms {
                continue;
            }
            for &s in &f.sensors {
                match j.label(k, s) {
                    Some(Label::Ineligible) | None => {}
                    Some(label) => {
                        out.faulty += 1;
                        out.rejected += usize::from(label == Label::Contradicted);
                    }
                }
            }
        }
    }
    out
}
