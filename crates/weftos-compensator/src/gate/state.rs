//! Per-sensor memory: the NIS window and the reject timer.

use std::collections::VecDeque;

use super::config::{Action, GateConfig, accept_nis};

/// What the gate remembers about one sensor between ticks.
#[derive(Debug, Clone, Default)]
pub(super) struct SensorState {
    window: VecDeque<f64>,
    reject_since_ms: Option<i64>,
    last_ms: Option<i64>,
    min_interval_ms: Option<i64>,
}

impl SensorState {
    /// Notes that the sensor had a usable reading at `at_ms`, first clearing the window and the
    /// reject timer when the gap since the previous usable reading is longer than the window's
    /// time span (see [`GateConfig::max_gap_ms`]). Returns true when it cleared.
    pub(super) fn observe(&mut self, at_ms: i64, cfg: &GateConfig) -> bool {
        let mut cleared = false;
        if let Some(last) = self.last_ms {
            let dt = at_ms.saturating_sub(last);
            let span = i64::try_from(cfg.window_len).unwrap_or(i64::MAX);
            let limit = cfg
                .max_gap_ms
                .or_else(|| self.min_interval_ms.map(|m| m.saturating_mul(span)));
            if limit.is_some_and(|l| dt > l) {
                self.clear();
                cleared = true;
            } else if dt > 0 {
                self.min_interval_ms = Some(self.min_interval_ms.map_or(dt, |m| m.min(dt)));
            }
        }
        self.last_ms = Some(at_ms);
        cleared
    }

    /// Forgets the window and the reject timer (a new baseline). The learned tick interval stays.
    pub(super) fn clear(&mut self) {
        self.window.clear();
        self.reject_since_ms = None;
        self.last_ms = None;
    }

    /// Records one eligible tick's reduced chi2 (clipped).
    pub(super) fn push(&mut self, reduced: f64, cfg: &GateConfig) {
        if self.window.len() == cfg.window_len {
            self.window.pop_front();
        }
        self.window.push_back(reduced.min(cfg.per_tick_clip));
    }

    /// Mean reduced chi2 over the window, `None` when empty.
    pub(super) fn windowed(&self) -> Option<f64> {
        if self.window.is_empty() {
            return None;
        }
        let n = u16::try_from(self.window.len()).map_or(f64::from(u16::MAX), f64::from);
        Some(self.window.iter().sum::<f64>() / n)
    }

    /// The action for the current window, advancing the reject timer.
    ///
    /// Reject needs a full window whose mean is strictly above the edge. `capped` (the CSI-only
    /// rule) never lets a sensor reach Reject or Recalibrate.
    pub(super) fn action(
        &mut self,
        dim: usize,
        now_ms: i64,
        capped: bool,
        cfg: &GateConfig,
    ) -> Action {
        let Some(mean) = self.windowed() else {
            return Action::Accept;
        };
        let full = self.window.len() == cfg.window_len;
        if full && mean > cfg.reject_reduced_chi2 && !capped {
            let since = *self.reject_since_ms.get_or_insert(now_ms);
            return if now_ms.saturating_sub(since) >= cfg.recalibrate_after_ms {
                Action::Recalibrate
            } else {
                Action::Reject
            };
        }
        self.reject_since_ms = None;
        let mean_nis = mean * super::estimate::dim_f64(dim);
        if mean_nis <= accept_nis(dim) {
            Action::Accept
        } else {
            Action::PredictOnly
        }
    }
}
