//! Single-sensor fault injection for scalar sensors.

use crate::model::FaultKind;

/// One injected single-sensor fault.
///
/// `magnitude` is in units of the sensor's believed sigma for `Spike`, `Offset` and `Drift` (a
/// drift reaches `magnitude` sigma at its last tick). For `Lag` it is the filter time constant in
/// ticks. It is ignored for `StuckAt` and `Dropout`. Faults on the same sensor are applied in list
/// order and should not overlap.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FaultSpec {
    /// Index of the sensor in the fixture's sensor list. Out-of-range indices are ignored.
    pub sensor: usize,
    /// What kind of fault. Only the single-sensor kinds are applied; the E0b kinds are ignored.
    pub kind: FaultKind,
    /// First faulty tick index.
    pub start_tick: usize,
    /// Number of faulty ticks. Zero is ignored; spans past the end are clipped.
    pub len_ticks: usize,
    /// Size of the fault, see the type docs.
    pub magnitude: f64,
}

impl FaultSpec {
    /// The last faulty tick index (inclusive) clipped to a run of `n` ticks, if any tick is faulty.
    pub(crate) fn end_tick(&self, n: usize) -> Option<usize> {
        if self.len_ticks == 0 || self.start_tick >= n {
            return None;
        }
        Some(
            self.start_tick
                .saturating_add(self.len_ticks)
                .saturating_sub(1)
                .min(n - 1),
        )
    }
}

/// Applies `spec` to `out`, the sensor's value series.
///
/// `clean` is the noise-free believed signal and `noise` the noise already drawn for each tick, so
/// a lag fault can re-filter the signal and keep the same noise.
pub(crate) fn apply(
    spec: &FaultSpec,
    sigma: f64,
    clean: &[f64],
    noise: &[f64],
    out: &mut [Option<f64>],
) {
    let Some(end) = spec.end_tick(out.len()) else {
        return;
    };
    let start = spec.start_tick;
    let len = (end - start + 1) as f64;
    match spec.kind {
        FaultKind::Spike | FaultKind::Offset => {
            for v in out[start..=end].iter_mut().flatten() {
                *v += spec.magnitude * sigma;
            }
        }
        FaultKind::Drift => {
            for (i, v) in out[start..=end].iter_mut().enumerate() {
                if let Some(v) = v {
                    *v += spec.magnitude * sigma * (i + 1) as f64 / len;
                }
            }
        }
        FaultKind::StuckAt => {
            if let Some(frozen) = out[start] {
                for v in out[start..=end].iter_mut().filter(|v| v.is_some()) {
                    *v = Some(frozen);
                }
            }
        }
        FaultKind::Lag => {
            let alpha = 1.0 / spec.magnitude.max(1.0);
            let mut state = clean[start];
            for k in start..=end {
                state += alpha * (clean[k] - state);
                if out[k].is_some() {
                    out[k] = Some(state + noise[k]);
                }
            }
        }
        FaultKind::Dropout => {
            for v in &mut out[start..=end] {
                *v = None;
            }
        }
        FaultKind::MultipathGhost | FaultKind::OwnTxArtifact | FaultKind::CommonModeCfoJump => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(kind: FaultKind, start: usize, len: usize, magnitude: f64) -> FaultSpec {
        FaultSpec {
            sensor: 0,
            kind,
            start_tick: start,
            len_ticks: len,
            magnitude,
        }
    }

    fn run(kind: FaultKind, magnitude: f64) -> Vec<Option<f64>> {
        let clean: Vec<f64> = (0..10).map(|k| if k < 5 { 0.0 } else { 1.0 }).collect();
        let noise = vec![0.0; 10];
        let mut out: Vec<Option<f64>> = clean.iter().map(|c| Some(*c)).collect();
        apply(&spec(kind, 3, 5, magnitude), 0.1, &clean, &noise, &mut out);
        out
    }

    #[test]
    fn offset_adds_sigma_multiples_only_in_span() {
        let out = run(FaultKind::Offset, 10.0);
        assert_eq!(out[2], Some(0.0));
        assert_eq!(out[3], Some(1.0));
        assert_eq!(out[7], Some(2.0));
        assert_eq!(out[8], Some(1.0));
    }

    #[test]
    fn drift_ramps_to_magnitude() {
        let out = run(FaultKind::Drift, 10.0);
        assert!((out[7].unwrap() - (1.0 + 1.0)).abs() < 1e-12);
        assert!((out[3].unwrap() - 0.2).abs() < 1e-12);
    }

    #[test]
    fn stuck_freezes_first_value() {
        let out = run(FaultKind::StuckAt, 0.0);
        for v in &out[3..=7] {
            assert_eq!(*v, Some(0.0));
        }
        assert_eq!(out[8], Some(1.0));
    }

    #[test]
    fn dropout_clears_span() {
        let out = run(FaultKind::Dropout, 0.0);
        assert!(out[3..=7].iter().all(Option::is_none));
        assert!(out[2].is_some() && out[8].is_some());
    }

    #[test]
    fn lag_trails_a_step() {
        let out = run(FaultKind::Lag, 4.0);
        let at5 = out[5].unwrap();
        assert!(at5 > 0.0 && at5 < 1.0, "at5 = {at5}");
    }

    #[test]
    fn out_of_range_and_empty_specs_are_ignored() {
        let mut out = vec![Some(1.0); 4];
        apply(
            &spec(FaultKind::Offset, 9, 2, 5.0),
            1.0,
            &[0.0; 4],
            &[0.0; 4],
            &mut out,
        );
        apply(
            &spec(FaultKind::Offset, 1, 0, 5.0),
            1.0,
            &[0.0; 4],
            &[0.0; 4],
            &mut out,
        );
        assert_eq!(out, vec![Some(1.0); 4]);
        assert_eq!(spec(FaultKind::Spike, 2, 100, 1.0).end_tick(4), Some(3));
    }
}
