//! Per-sensor memory: the NIS window and the reject timer.

use std::collections::VecDeque;

use super::config::{Action, GateConfig, accept_nis};

/// What the gate remembers about one sensor between ticks.
#[derive(Debug, Clone, Default)]
pub(super) struct SensorState {
    window: VecDeque<f64>,
    reject_since_ms: Option<i64>,
}

impl SensorState {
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
