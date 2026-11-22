//! Seeded signal model for the statistical property tests. No proptest: plain `StdRng` loops.
//!
//! Model. The target reads `z_t + target_bias` where `z` is a unit-variance Gaussian AR(1) with
//! coefficient `rho`. Three rigs read `rig_bias[i] + e_i` with independent unit noise. The
//! producer's innovation statistic is `(z_t + target_bias - mean(rig_bias))^2` (reduced chi2, one
//! degree of freedom, so the default gate of 9 is a 3-sigma test) and its rig-agreement statistic
//! is the largest pairwise `(r_i - r_j)^2 / 2`. The verdict is Contradicted iff the innovation
//! chi2 exceeds the gate, exactly as `ContradictionVote::validate` requires.
#![allow(dead_code)]

use rand::Rng;
use rand::rngs::StdRng;
use weftos_sensor_health::{
    ContradictionHealth, ContradictionTracker, TrackerConfig, VoteStats, VoteStatus,
};

use super::kit::{registry, sid, vote};

/// Standard normal by Box-Muller.
pub fn normal(rng: &mut StdRng) -> f64 {
    loop {
        let u1: f64 = rng.r#gen();
        if u1 > f64::MIN_POSITIVE {
            let u2: f64 = rng.r#gen();
            return (-2.0 * u1.ln()).sqrt() * (core::f64::consts::TAU * u2).cos();
        }
    }
}

pub const STEP_MS: i64 = 1_000;
pub const GATE: f64 = 9.0;
const RIGS: [&str; 3] = ["rig-a", "rig-b", "rig-c"];

#[derive(Debug, Clone)]
pub struct Scenario {
    pub rho: f64,
    pub target_bias: f64,
    pub rig_bias: [f64; 3],
    /// Biases apply from this tick on.
    pub bias_from_tick: i64,
}

impl Scenario {
    pub fn healthy(rho: f64) -> Self {
        Self {
            rho,
            target_bias: 0.0,
            rig_bias: [0.0; 3],
            bias_from_tick: 0,
        }
    }
}

#[derive(Debug, Default, Clone)]
pub struct Tally {
    pub ticks: u64,
    pub accepted: u64,
    pub accepted_contradicted: u64,
    pub downgraded: u64,
    pub persistent_entries: u64,
    pub max_health: Option<ContradictionHealth>,
    pub first_persistent_ms: Option<i64>,
}

impl Tally {
    pub fn contradicted_rate(&self) -> f64 {
        if self.accepted == 0 {
            0.0
        } else {
            self.accepted_contradicted as f64 / self.accepted as f64
        }
    }

    fn note(&mut self, health: ContradictionHealth) {
        self.max_health = Some(self.max_health.map_or(health, |h| h.max(health)));
    }
}

pub fn tracker() -> ContradictionTracker {
    ContradictionTracker::new(
        TrackerConfig::default(),
        registry(&["target"], &[("p1", &[])]),
    )
}

/// Drives one target sensor for `ticks` ticks at 1 Hz and tallies what the tracker did.
pub fn run(seed_rng: &mut StdRng, ticks: i64, sc: &Scenario) -> Tally {
    let mut tracker = tracker();
    let mut tally = Tally::default();
    let innov_sd = (1.0 - sc.rho * sc.rho).sqrt();
    let mut z = normal(seed_rng);
    for i in 0..ticks {
        z = sc.rho * z + innov_sd * normal(seed_rng);
        let on = i >= sc.bias_from_tick;
        let tb = if on { sc.target_bias } else { 0.0 };
        let rb = if on { sc.rig_bias } else { [0.0; 3] };
        let fused = rb.iter().sum::<f64>() / 3.0;
        let innovation = (z + tb - fused).powi(2);
        let reads: Vec<f64> = rb.iter().map(|b| b + normal(seed_rng)).collect();
        let mut agree = 0.0_f64;
        for a in 0..3 {
            for b in (a + 1)..3 {
                agree = agree.max((reads[a] - reads[b]).powi(2) / 2.0);
            }
        }
        let contradicted = innovation > GATE;
        let at = i * STEP_MS;
        let v = vote("target", "p1", at, contradicted, &RIGS)
            .with_stats(VoteStats::new(innovation, agree));
        if tracker.clock().is_none_or(|c| v.at() > c) {
            let _ = tracker.advance(v.at());
        }
        let out = tracker.ingest(&v).expect("consistent vote");
        tally.ticks += 1;
        match out.status {
            VoteStatus::Accepted => {
                tally.accepted += 1;
                tally.accepted_contradicted += u64::from(contradicted);
            }
            VoteStatus::Downgraded(_) => tally.downgraded += 1,
            _ => {}
        }
        let entries = out
            .transitions
            .iter()
            .filter(|t| t.to == ContradictionHealth::Persistent)
            .count() as u64;
        if entries > 0 && tally.first_persistent_ms.is_none() {
            tally.first_persistent_ms = Some(at);
        }
        tally.persistent_entries += entries;
        tally.note(tracker.health(&sid("target")));
    }
    tally
}
