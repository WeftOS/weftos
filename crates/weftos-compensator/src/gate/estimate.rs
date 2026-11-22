//! Linear-Gaussian leave-one-out maths in latent (q) space.

use crate::model::{Reading, SensorDef};

/// A component count as `f64` (dimensions are tiny).
pub(super) fn dim_f64(dim: usize) -> f64 {
    f64::from(u16::try_from(dim).unwrap_or(u16::MAX))
}

/// One sensor's reading mapped back to the latent quantity.
#[derive(Debug, Clone)]
pub(super) struct QView {
    /// `(y - offset) / scale` per component.
    pub q: Vec<f64>,
    /// `(sigma / scale)^2` per component.
    pub var: Vec<f64>,
    /// `(sigma_t * dydt / scale)^2` per component: timing variance in q space.
    pub timing_var: Vec<f64>,
}

impl QView {
    /// Maps a reading; `None` when it has a wrong length or a non-finite number.
    pub(super) fn new(def: &SensorDef, reading: &Reading, value: &[f64]) -> Option<Self> {
        let dim = def.quantity.dim();
        let dydt_ok = reading.dydt_per_ms.is_empty() || reading.dydt_per_ms.len() == dim;
        if value.len() != dim || !dydt_ok || !value.iter().all(|v| v.is_finite()) {
            return None;
        }
        if !reading.dydt_per_ms.iter().all(|v| v.is_finite()) {
            return None;
        }
        let sound = |v: f64| v.is_finite() && v > 0.0;
        let mut view = Self {
            q: Vec::with_capacity(dim),
            var: Vec::with_capacity(dim),
            timing_var: Vec::with_capacity(dim),
        };
        for (k, y) in value.iter().enumerate() {
            let dydt = reading.dydt_per_ms.get(k).copied().unwrap_or(0.0);
            view.q.push((y - def.offset[k]) / def.scale[k]);
            view.var.push((def.sigma[k] / def.scale[k]).powi(2));
            view.timing_var
                .push((def.sigma_t_ms * dydt / def.scale[k]).powi(2));
        }
        let finite = view.q.iter().all(|v| v.is_finite())
            && view.var.iter().all(|&v| sound(v))
            && view.timing_var.iter().all(|v| v.is_finite());
        finite.then_some(view)
    }

    /// Sum of the noise variances, used to pick the best of a group of rigs.
    pub(super) fn total_var(&self) -> f64 {
        self.var.iter().sum()
    }
}

/// The leave-one-out innovation of one sensor.
#[derive(Debug, Clone)]
pub(super) struct Innovation {
    /// `r' S^-1 r`.
    pub nis: f64,
    /// `nis / dim`.
    pub reduced: f64,
    /// Signed standardized residual, `sum(r_k / sqrt(S_k)) / sqrt(dim)`; N(0,1) when consistent.
    pub z: f64,
    /// The sensors the estimate was made from.
    pub pool: Vec<usize>,
}

/// Inverse-variance weighted latent estimate from `pool`: `(q_hat, var(q_hat))`.
fn combine(views: &[Option<QView>], pool: &[usize], dim: usize) -> (Vec<f64>, Vec<f64>) {
    let mut q_hat = Vec::with_capacity(dim);
    let mut var_hat = Vec::with_capacity(dim);
    for k in 0..dim {
        let (mut sum_w, mut sum_wq) = (0.0, 0.0);
        for view in pool.iter().filter_map(|&j| views[j].as_ref()) {
            let w = 1.0 / view.var[k];
            sum_w += w;
            sum_wq += w * view.q[k];
        }
        q_hat.push(sum_wq / sum_w);
        var_hat.push(1.0 / sum_w);
    }
    (q_hat, var_hat)
}

/// Innovation of sensor `i` against the pooled estimate of `pool` (must be non-empty).
///
/// `S_k = sigma_k^2 + scale_k^2 var(q_hat)_k + (sigma_t dydt_k)^2`.
pub(super) fn innovation(
    def: &SensorDef,
    reading: &Reading,
    value: &[f64],
    views: &[Option<QView>],
    pool: Vec<usize>,
) -> Innovation {
    let dim = def.quantity.dim();
    let (q_hat, var_hat) = combine(views, &pool, dim);
    let (mut nis, mut z_sum) = (0.0, 0.0);
    for k in 0..dim {
        let predicted = def.scale[k] * q_hat[k] + def.offset[k];
        let dydt = reading.dydt_per_ms.get(k).copied().unwrap_or(0.0);
        let s = def.sigma[k].powi(2)
            + def.scale[k].powi(2) * var_hat[k]
            + (def.sigma_t_ms * dydt).powi(2);
        let r = value[k] - predicted;
        nis += r * r / s;
        z_sum += r / s.sqrt();
    }
    let d = dim_f64(dim);
    Innovation {
        nis,
        reduced: nis / d,
        z: z_sum / d.sqrt(),
        pool,
    }
}

/// Reduced chi2 of the difference between two views of the same quantity.
pub(super) fn pair_reduced_chi2(a: &QView, b: &QView) -> f64 {
    let dim = a.q.len();
    let total: f64 = (0..dim)
        .map(|k| {
            let s = a.var[k] + b.var[k] + a.timing_var[k] + b.timing_var[k];
            (a.q[k] - b.q[k]).powi(2) / s
        })
        .sum();
    let d = dim_f64(dim);
    total / d
}
