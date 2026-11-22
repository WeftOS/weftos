//! The no-rig baseline: a per-sensor rolling z-score detector (report section 7, E1 first step).
//!
//! Each sensor is judged only against its own recent history, with no other sensor consulted. It
//! therefore cannot corroborate anything and never emits `Uncorroborated`.

use std::collections::VecDeque;

use super::{Judgements, Label};
use crate::model::Fixture;

/// Configuration for [`zscore`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ZConfig {
    /// Number of past readings in the rolling window.
    pub window: usize,
    /// Readings needed before a sensor is judged; before that its cells are `Ineligible`.
    pub min_history: usize,
    /// `|z|` above this is `Contradicted`.
    pub threshold: f64,
}

impl Default for ZConfig {
    fn default() -> Self {
        Self {
            window: 60,
            min_history: 12,
            threshold: 4.0,
        }
    }
}

/// Runs the rolling z-score detector over a fixture.
///
/// `z = (y - mean) / max(std, sigma)` per component over the previous `window` readings, where
/// `sigma` is the sensor's believed noise (the floor stops a frozen sensor from dividing by zero).
/// The score is the largest `|z|` over components. A dropout cell is `Ineligible` with score 0.
#[must_use]
pub fn zscore(fixture: &Fixture, cfg: &ZConfig) -> Judgements {
    let dims: Vec<usize> = fixture.sensors.iter().map(|s| s.sigma.len()).collect();
    let mut history: Vec<VecDeque<Vec<f64>>> = vec![VecDeque::new(); fixture.sensors.len()];
    let mut out = Judgements::default();
    for tick in &fixture.ticks {
        let mut scores = vec![0.0; fixture.sensors.len()];
        let mut labels = vec![Label::Ineligible; fixture.sensors.len()];
        for r in &tick.readings {
            let (Some(value), Some(hist)) = (&r.value, history.get_mut(r.sensor)) else {
                continue;
            };
            let sigma = &fixture.sensors[r.sensor].sigma;
            if hist.len() >= cfg.min_history {
                let z = (0..dims[r.sensor])
                    .map(|c| {
                        let n = hist.len() as f64;
                        let mean = hist.iter().map(|h| h[c]).sum::<f64>() / n;
                        let var = hist.iter().map(|h| (h[c] - mean).powi(2)).sum::<f64>() / n;
                        ((value[c] - mean) / var.sqrt().max(sigma[c])).abs()
                    })
                    .fold(0.0, f64::max);
                scores[r.sensor] = z;
                labels[r.sensor] = if z > cfg.threshold {
                    Label::Contradicted
                } else {
                    Label::Supported
                };
            }
            hist.push_back(value.clone());
            if hist.len() > cfg.window {
                hist.pop_front();
            }
        }
        out.scores.push(scores);
        out.labels.push(labels);
    }
    out
}
