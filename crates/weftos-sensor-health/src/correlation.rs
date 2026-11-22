//! Rolling correlation between rig residuals (S12).
//!
//! Two rigs whose standardized residuals move together are one rig, not two. For every unordered
//! rig pair the monitor keeps a ring of paired residuals and the Pearson correlation `rho` over
//! it. A pair is demoted when `rho > rho_max` with at least `min_pairs` samples, and restored when
//! `rho < rho_release` (hysteresis). Zero variance or a non-finite result makes no decision.
//!
//! Memory is bounded: each pair holds at most `ring` samples, and at most [`MAX_TRACKED_PAIRS`]
//! pairs are tracked (the least sampled undemoted pair is forgotten first).

use std::collections::{BTreeMap, VecDeque};

use crate::ids::SensorId;
use crate::vote::RigResidual;

/// Cap on rig pairs tracked at once.
pub const MAX_TRACKED_PAIRS: usize = 4096;

/// An output of the monitor for the host to act on.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum CorrelationEffect {
    /// The pair is correlated and now counts as one rig.
    PairDemoted {
        /// First rig (the smaller id).
        a: SensorId,
        /// Second rig.
        b: SensorId,
        /// The correlation that triggered it.
        rho: f64,
    },
    /// The pair decorrelated and counts as two rigs again.
    PairRestored {
        /// First rig (the smaller id).
        a: SensorId,
        /// Second rig.
        b: SensorId,
        /// The correlation that triggered it.
        rho: f64,
    },
}

#[derive(Debug, Default)]
struct PairState {
    ring: VecDeque<(f64, f64)>,
    demoted: bool,
}

/// Tracks residual correlation per rig pair.
#[derive(Debug)]
pub struct CorrelationMonitor {
    rho_max: f64,
    rho_release: f64,
    min_pairs: usize,
    ring: usize,
    pairs: BTreeMap<(SensorId, SensorId), PairState>,
}

impl CorrelationMonitor {
    /// A monitor with the given thresholds. `ring` is clamped to at least `min_pairs` and 2.
    #[must_use]
    pub fn new(rho_max: f64, rho_release: f64, min_pairs: u32, ring: u32) -> Self {
        let min_pairs = (min_pairs as usize).max(2);
        Self {
            rho_max,
            rho_release,
            min_pairs,
            ring: (ring as usize).max(min_pairs),
            pairs: BTreeMap::new(),
        }
    }

    /// Feeds one tick's residuals. Every pair of rigs in `residuals` gets one paired sample;
    /// non-finite residuals and a rig paired with itself are skipped.
    pub fn observe(&mut self, residuals: &[RigResidual]) -> Vec<CorrelationEffect> {
        let usable: Vec<&RigResidual> = residuals
            .iter()
            .filter(|r| r.standardized.is_finite())
            .collect();
        let mut effects = Vec::new();
        for (i, first) in usable.iter().enumerate() {
            for second in &usable[i + 1..] {
                if first.rig == second.rig {
                    continue;
                }
                let ((a, x), (b, y)) = if first.rig <= second.rig {
                    (
                        (&first.rig, first.standardized),
                        (&second.rig, second.standardized),
                    )
                } else {
                    (
                        (&second.rig, second.standardized),
                        (&first.rig, first.standardized),
                    )
                };
                effects.extend(self.push(a, b, x, y));
            }
        }
        effects
    }

    /// Adds one paired sample for the unordered pair `{a, b}`.
    pub fn push(
        &mut self,
        a: &SensorId,
        b: &SensorId,
        x: f64,
        y: f64,
    ) -> Option<CorrelationEffect> {
        if a == b || !x.is_finite() || !y.is_finite() {
            return None;
        }
        let (lo, hi, x, y) = if a <= b { (a, b, x, y) } else { (b, a, y, x) };
        let key = (lo.clone(), hi.clone());
        if !self.pairs.contains_key(&key) && self.pairs.len() >= MAX_TRACKED_PAIRS {
            self.evict_one();
        }
        let state = self.pairs.entry(key).or_default();
        if state.ring.len() == self.ring {
            state.ring.pop_front();
        }
        state.ring.push_back((x, y));
        if state.ring.len() < self.min_pairs {
            return None;
        }
        let rho = pearson(&state.ring).filter(|r| r.is_finite())?;
        if !state.demoted && rho > self.rho_max {
            state.demoted = true;
            Some(CorrelationEffect::PairDemoted {
                a: lo.clone(),
                b: hi.clone(),
                rho,
            })
        } else if state.demoted && rho < self.rho_release {
            state.demoted = false;
            Some(CorrelationEffect::PairRestored {
                a: lo.clone(),
                b: hi.clone(),
                rho,
            })
        } else {
            None
        }
    }

    /// The demoted pairs, each ordered (smaller id first), sorted.
    #[must_use]
    pub fn demoted_pairs(&self) -> Vec<(SensorId, SensorId)> {
        self.pairs
            .iter()
            .filter(|(_, state)| state.demoted)
            .map(|(key, _)| key.clone())
            .collect()
    }

    /// True when `{a, b}` is currently demoted.
    #[must_use]
    pub fn is_demoted(&self, a: &SensorId, b: &SensorId) -> bool {
        let key = if a <= b {
            (a.clone(), b.clone())
        } else {
            (b.clone(), a.clone())
        };
        self.pairs.get(&key).is_some_and(|state| state.demoted)
    }

    /// The demoted pairs as index links into `items`, for
    /// [`IndependenceGroups::from_tags_linked`](crate::group::IndependenceGroups::from_tags_linked).
    /// Pairs with a rig missing from `items` are left out.
    #[must_use]
    pub fn links_for(&self, items: &[SensorId]) -> Vec<(usize, usize)> {
        let index_of = |id: &SensorId| items.iter().position(|item| item == id);
        self.pairs
            .iter()
            .filter(|(_, state)| state.demoted)
            .filter_map(|((a, b), _)| Some((index_of(a)?, index_of(b)?)))
            .collect()
    }

    /// The current correlation of the pair, when there are enough samples and it is defined.
    #[must_use]
    pub fn rho(&self, a: &SensorId, b: &SensorId) -> Option<f64> {
        let key = if a <= b {
            (a.clone(), b.clone())
        } else {
            (b.clone(), a.clone())
        };
        let state = self.pairs.get(&key)?;
        (state.ring.len() >= self.min_pairs)
            .then(|| pearson(&state.ring))
            .flatten()
    }

    fn evict_one(&mut self) {
        let victim = self
            .pairs
            .iter()
            .filter(|(_, state)| !state.demoted)
            .min_by_key(|(_, state)| state.ring.len())
            .map(|(key, _)| key.clone());
        if let Some(key) = victim {
            self.pairs.remove(&key);
        }
    }
}

/// Pearson correlation of the pairs. `None` for fewer than two pairs or zero variance.
fn pearson(pairs: &VecDeque<(f64, f64)>) -> Option<f64> {
    let n = pairs.len() as f64;
    if pairs.len() < 2 {
        return None;
    }
    let (sx, sy) = pairs
        .iter()
        .fold((0.0, 0.0), |(sx, sy), &(x, y)| (sx + x, sy + y));
    let (mx, my) = (sx / n, sy / n);
    let (mut sxx, mut syy, mut sxy) = (0.0, 0.0, 0.0);
    for &(x, y) in pairs {
        let (dx, dy) = (x - mx, y - my);
        sxx += dx * dx;
        syy += dy * dy;
        sxy += dx * dy;
    }
    let denom = (sxx * syy).sqrt();
    if !denom.is_finite() || denom <= f64::EPSILON * n {
        return None;
    }
    Some((sxy / denom).clamp(-1.0, 1.0))
}
