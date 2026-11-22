//! The leave-one-out innovation gate (C3).
//!
//! Each tick, for every sensor `i` with a usable reading, the latent quantity is estimated from the
//! other same-zone, same-quantity sensors (inverse of their linear models, inverse-variance
//! weighted, restricted to the mutually agreeing subset spanning the most independent causes so an outlier is not averaged in), `y_i` is predicted, and the innovation is scored:
//! `S = R + scale^2 var(q_hat) + (sigma_t dy/dt)^2` per component, `NIS = r' S^-1 r`, reduced chi2
//! `= NIS / dim`.
//!
//! Two outputs come from that score:
//!
//! - **Action** (ADR-029 actions, windowed): `Accept` while the windowed NIS stays within the 95%
//!   chi-square edge, `PredictOnly` (variance x 3) above it, `Reject` when the mean reduced chi2
//!   over a full window of eligible ticks is strictly above 9.0, `Recalibrate` after the reject
//!   state has lasted `recalibrate_after_ms`. The window is measured per tick on the
//!   estimate pool; it needs no rigs.
//! - **Vote** (per tick, instantaneous): a [`ContradictionVote`] for the C5 tracker, which does its
//!   own persistence. `Contradicted` only under the attribution rule (see [`Gate::step`]);
//!   otherwise `Supported` when the tick's reduced chi2 is at most 9.0, `Uncorroborated` when it is
//!   above and the rig conditions fail, `Ineligible(reason)` for a flagged reading. A dropout has
//!   no vote and the action `Abstain`.
//!
//! # What fusion needs from the gate
//!
//! The evidence-upgrade guard and `SemanticProvenance` recording are fusion-side. For a
//! `Contradicted` output the gate exposes [`GateOutput::min_rig_level`], the minimum evidence level
//! of the contradicting rigs: the post-exclusion zone level must not exceed it, and the exclusion
//! (sensor id, rigs, the two chi2 values in the vote) is what the fusion records as evidence.
//!
//! # Producer tags
//!
//! [`GateConfig::producer_tags`] are attached to every vote as `with_producer_tags` with
//! `OperatorConfigured` trust. That trust is owner-granted: use it only when the transport from the
//! gate to the tracker is trusted, otherwise leave the list empty and register the producer
//! explicitly.

mod attribution;
mod config;
mod estimate;
mod ineligible;
mod state;

use weftos_sensor_health::{
    ContradictionVote, EvidenceLevel, IneligibleReason, ItemTags, ProducerId, RigRef, RigResidual,
    RigStatus, SensorId, UnixMillis, Verdict, VoteStats,
};

use self::attribution::{SensorMeta, agreeing_rigs, independent_rigs};
pub use self::config::{
    Action, DEFAULT_CSI_TAG, DEFAULT_PRODUCER, GateConfig, GateError, accept_nis,
};
use self::estimate::{Innovation, QView, innovation};
use self::state::SensorState;
use crate::model::{Reading, SensorDef, Tick};

/// What the gate decided for one sensor at one tick.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct GateOutput {
    /// Index into the sensor list given to [`Gate::new`].
    pub sensor: usize,
    /// What fusion should do with the reading.
    pub action: Action,
    /// Variance multiplier for the fusion: 1.0 except for `PredictOnly`.
    pub variance_scale: f64,
    /// NIS of this tick, `None` when the reading was missing, ineligible or had no estimate pool.
    pub nis: Option<f64>,
    /// `nis / dim`, same availability as `nis`.
    pub reduced_chi2: Option<f64>,
    /// Mean clipped reduced chi2 over the window, after this tick.
    pub windowed_reduced_chi2: Option<f64>,
    /// The vote for the tracker. `None` for a dropout.
    pub vote: Option<ContradictionVote>,
    /// For a `Contradicted` vote: the minimum evidence level of the contradicting rigs.
    pub min_rig_level: Option<EvidenceLevel>,
}

/// One sensor's reading prepared for the tick.
struct Slot {
    present: bool,
    ineligible: Option<IneligibleReason>,
    view: Option<QView>,
}

/// The leave-one-out gate. Holds per-sensor windows; feed ticks in time order.
#[derive(Debug, Clone)]
pub struct Gate {
    metas: Vec<SensorMeta>,
    states: Vec<SensorState>,
    cfg: GateConfig,
    producer: ProducerId,
    producer_tags: Option<ItemTags>,
}

impl Gate {
    /// Builds a gate for `sensors` (the indices in [`Tick::readings`] refer to this slice).
    ///
    /// # Errors
    /// Returns [`GateError`] for an invalid config, id, tag, evidence level or calibration (a
    /// wrong vector length, a zero or non-finite scale, a non-positive sigma), or duplicate ids.
    pub fn new(sensors: &[SensorDef], cfg: GateConfig) -> Result<Self, GateError> {
        cfg.validate()?;
        let producer = ProducerId::new(cfg.producer.as_str()).map_err(|source| GateError::Id {
            sensor: usize::MAX,
            source,
        })?;
        let producer_tags = if cfg.producer_tags.is_empty() {
            None
        } else {
            let tags = ItemTags::parse(
                &cfg.producer_tags,
                weftos_sensor_health::TagTrust::OperatorConfigured,
            )
            .map_err(|source| GateError::Tag {
                sensor: usize::MAX,
                source,
            })?;
            Some(tags)
        };
        let mut metas: Vec<SensorMeta> = Vec::with_capacity(sensors.len());
        for (index, def) in sensors.iter().enumerate() {
            let meta = build_meta(index, def, &cfg)?;
            if metas.iter().any(|m| m.id == meta.id) {
                return Err(GateError::Sensor {
                    sensor: index,
                    what: "duplicate sensor id",
                });
            }
            metas.push(meta);
        }
        let states = vec![SensorState::default(); metas.len()];
        Ok(Self {
            metas,
            states,
            cfg,
            producer,
            producer_tags,
        })
    }

    /// The number of sensors; every [`step`](Self::step) returns this many outputs.
    #[must_use]
    pub fn len(&self) -> usize {
        self.metas.len()
    }

    /// True when the gate has no sensors.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.metas.is_empty()
    }

    /// Scores one tick. Returns one [`GateOutput`] per sensor, in sensor order.
    ///
    /// `rig_status(i)` is the health of sensor `i` as a rig (`Known` is healthy). A sensor with no
    /// reading in the tick is a dropout; a reading with a wrong length or a non-finite number is
    /// `Ineligible(InvalidNumeric)`.
    ///
    /// **Contradicted** needs all of: at least two rigs from the target's zone and quantity that
    /// are fresh (a usable reading this tick), healthy (`Known`), verified (non-empty trusted
    /// tags), non-synthetic, share no common-cause pair with each other or the target, have an
    /// evidence level at least the target's and agree pairwise (reduced chi2 of their difference
    /// at most the reject edge); and the target's reduced chi2 strictly above the edge. Rigs that
    /// share a tag are one rig. A CSI target whose rigs are all CSI is never contradicted.
    pub fn step(
        &mut self,
        tick: &Tick,
        rig_status: impl Fn(usize) -> RigStatus,
    ) -> Vec<GateOutput> {
        let n = self.metas.len();
        let status: Vec<RigStatus> = (0..n).map(&rig_status).collect();
        let slots = self.prepare(tick);
        let views: Vec<Option<QView>> = slots.iter().map(|s| s.view.clone()).collect();
        let innov: Vec<Option<Innovation>> = (0..n)
            .map(|i| self.innovation_for(i, tick, &views, &status))
            .collect();
        (0..n)
            .map(|i| self.output_for(i, tick.at_ms, &slots[i], &innov, &views, &status))
            .collect()
    }

    fn prepare(&self, tick: &Tick) -> Vec<Slot> {
        let mut slots: Vec<Slot> = (0..self.metas.len())
            .map(|_| Slot {
                present: false,
                ineligible: None,
                view: None,
            })
            .collect();
        for reading in &tick.readings {
            let Some(slot) = slots.get_mut(reading.sensor) else {
                continue;
            };
            if slot.present {
                continue;
            }
            let Some(value) = &reading.value else {
                continue;
            };
            slot.present = true;
            slot.ineligible = ineligible::reason_for(&reading.flags);
            if slot.ineligible.is_some() {
                continue;
            }
            slot.view = QView::new(&self.metas[reading.sensor].def, reading, value);
            if slot.view.is_none() {
                slot.ineligible = Some(IneligibleReason::InvalidNumeric);
            }
        }
        slots
    }

    fn reading_of(tick: &Tick, i: usize) -> Option<&Reading> {
        tick.readings
            .iter()
            .find(|r| r.sensor == i && r.value.is_some())
    }

    fn innovation_for(
        &self,
        i: usize,
        tick: &Tick,
        views: &[Option<QView>],
        status: &[RigStatus],
    ) -> Option<Innovation> {
        views[i].as_ref()?;
        let reading = Self::reading_of(tick, i)?;
        let value = reading.value.as_deref()?;
        let me = &self.metas[i];
        let pool: Vec<usize> = (0..self.metas.len())
            .filter(|&j| {
                let m = &self.metas[j];
                j != i
                    && m.def.zone == me.def.zone
                    && m.def.quantity == me.def.quantity
                    && views[j].is_some()
                    && status[j] == RigStatus::Known
            })
            .collect();
        if pool.is_empty() {
            return None;
        }
        // Robust pool: only the mutually agreeing subset with the most independent groups (at the reject edge, no tag
        // filter) estimates the latent, so one wild sensor cannot drag everyone else's estimate.
        // With no agreeing pair the whole pool is used.
        let (pool, _) = agreeing_rigs(&pool, &self.metas, views, self.cfg.reject_reduced_chi2);
        Some(innovation(&me.def, reading, value, views, pool))
    }

    fn output_for(
        &mut self,
        i: usize,
        at_ms: i64,
        slot: &Slot,
        innov: &[Option<Innovation>],
        views: &[Option<QView>],
        status: &[RigStatus],
    ) -> GateOutput {
        let base = GateOutput {
            sensor: i,
            action: Action::Abstain,
            variance_scale: 1.0,
            nis: None,
            reduced_chi2: None,
            windowed_reduced_chi2: self.states[i].windowed(),
            vote: None,
            min_rig_level: None,
        };
        if !slot.present {
            return base;
        }
        if let Some(reason) = &slot.ineligible {
            return self.ineligible_output(base, at_ms, reason.clone());
        }
        let Some(inn) = innov[i].as_ref() else {
            self.states[i].observe(at_ms, &self.cfg);
            let dim = self.metas[i].def.quantity.dim();
            let action = self.states[i].action(dim, at_ms, false, &self.cfg);
            let vote = self.vote(i, at_ms, Verdict::Uncorroborated);
            return GateOutput {
                action,
                variance_scale: self.scale_for(action),
                windowed_reduced_chi2: self.states[i].windowed(),
                vote: Some(vote),
                ..base
            };
        };
        let edge = self.cfg.reject_reduced_chi2;
        let rigs = independent_rigs(i, &self.metas, views, status);
        let (rigs, agreement) = agreeing_rigs(&rigs, &self.metas, views, edge);
        if !inn.reduced.is_finite() || !agreement.is_finite() {
            return self.ineligible_output(base, at_ms, IneligibleReason::InvalidNumeric);
        }
        self.states[i].observe(at_ms, &self.cfg);
        self.states[i].push(inn.reduced, &self.cfg);
        let csi_only = self.metas[i].is_csi && inn.pool.iter().all(|&j| self.metas[j].is_csi);
        let dim = self.metas[i].def.quantity.dim();
        let action = self.states[i].action(dim, at_ms, csi_only, &self.cfg);
        let csi_rigs = self.metas[i].is_csi && rigs.iter().all(|&j| self.metas[j].is_csi);
        let attributed = rigs.len() >= 2 && agreement <= edge && !csi_rigs;
        let verdict = if inn.reduced <= edge {
            Verdict::Supported
        } else if attributed {
            Verdict::Contradicted
        } else {
            Verdict::Uncorroborated
        };
        let min_rig_level = (verdict == Verdict::Contradicted)
            .then(|| rigs.iter().map(|&j| self.metas[j].level).min())
            .flatten();
        let vote = self
            .vote(i, at_ms, verdict)
            .with_rigs(rigs.iter().map(|&j| self.rig_ref(j)).collect())
            .with_stats(VoteStats::new(inn.reduced, agreement))
            .with_residuals(
                rigs.iter()
                    .filter_map(|&j| {
                        innov[j]
                            .as_ref()
                            .map(|r| RigResidual::new(self.metas[j].id.clone(), r.z))
                    })
                    .collect(),
            );
        let vote = self.with_tags(vote);
        GateOutput {
            action,
            variance_scale: self.scale_for(action),
            nis: Some(inn.nis),
            reduced_chi2: Some(inn.reduced),
            windowed_reduced_chi2: self.states[i].windowed(),
            vote: Some(vote),
            min_rig_level,
            ..base
        }
    }

    /// The output for a reading the gate could not score. A move or a recalibration starts a new
    /// baseline, so the window and the reject timer are cleared.
    fn ineligible_output(
        &mut self,
        base: GateOutput,
        at_ms: i64,
        reason: IneligibleReason,
    ) -> GateOutput {
        let i = base.sensor;
        if matches!(
            reason,
            IneligibleReason::NodeMovedUnregistered | IneligibleReason::RecalibrationInFlight
        ) {
            self.states[i].clear();
        }
        let action = ineligible::action_for(&reason);
        let vote = self.vote(i, at_ms, Verdict::Ineligible(reason));
        GateOutput {
            action,
            variance_scale: self.scale_for(action),
            windowed_reduced_chi2: self.states[i].windowed(),
            vote: Some(vote),
            ..base
        }
    }

    fn scale_for(&self, action: Action) -> f64 {
        if action == Action::PredictOnly {
            self.cfg.predict_only_variance_scale
        } else {
            1.0
        }
    }

    fn rig_ref(&self, j: usize) -> RigRef {
        RigRef::new(
            self.metas[j].id.clone(),
            RigStatus::Known,
            self.metas[j].level,
        )
    }

    fn vote(&self, i: usize, at_ms: i64, verdict: Verdict) -> ContradictionVote {
        let vote = ContradictionVote::new(
            self.metas[i].id.clone(),
            UnixMillis::new(at_ms),
            self.producer.clone(),
            verdict,
            self.metas[i].level,
        );
        self.with_tags(vote)
    }

    fn with_tags(&self, vote: ContradictionVote) -> ContradictionVote {
        match &self.producer_tags {
            Some(tags) => vote.with_producer_tags(tags.clone()),
            None => vote,
        }
    }
}

fn build_meta(index: usize, def: &SensorDef, cfg: &GateConfig) -> Result<SensorMeta, GateError> {
    let bad = |what| GateError::Sensor {
        sensor: index,
        what,
    };
    let id = SensorId::new(def.id.as_str()).map_err(|source| GateError::Id {
        sensor: index,
        source,
    })?;
    let level = EvidenceLevel::new(def.evidence_level).map_err(|source| GateError::Id {
        sensor: index,
        source,
    })?;
    let tags = ItemTags::parse(&def.tags, cfg.tag_trust).map_err(|source| GateError::Tag {
        sensor: index,
        source,
    })?;
    let dim = def.quantity.dim();
    if def.scale.len() != dim || def.offset.len() != dim || def.sigma.len() != dim {
        return Err(bad(
            "scale, offset and sigma must have one entry per component",
        ));
    }
    if !def.scale.iter().all(|s| s.is_finite() && *s != 0.0)
        || !def.offset.iter().all(|o| o.is_finite())
    {
        return Err(bad("scale must be finite and non-zero, offset finite"));
    }
    if !def.sigma.iter().all(|s| s.is_finite() && *s > 0.0) {
        return Err(bad("sigma must be finite and positive"));
    }
    if !def.sigma_t_ms.is_finite() || def.sigma_t_ms < 0.0 {
        return Err(bad("sigma_t_ms must be finite and not negative"));
    }
    let is_csi = cfg.csi_tag.as_ref().is_some_and(|t| def.tags.contains(t));
    Ok(SensorMeta {
        def: def.clone(),
        id,
        tags,
        level,
        is_csi,
    })
}
