//! The per-(sensor, producer) lane state machine (transitions S1 to S10).
//!
//! A lane counts only eligible ticks (`Supported` or `Contradicted` after validation). Every
//! transition is decided on an eligible tick, never on silence: `advance` only rolls the window
//! heads forward, so missing data can never recover a lane (S9). Time enters only as `vote.at`
//! and explicit `now` arguments.
//!
//! Memory per lane is O(1): two 5-bucket rings, a tick history capped at
//! [`TrackerConfig::per_tick_history_cap`](crate::TrackerConfig::per_tick_history_cap) entries, and a slot dedupe set with the same cap.
//! The history is what [`LaneState::rescore_without_rig`] replays (Q5).

use std::collections::BTreeSet;

use crate::ids::{ProducerId, SensorId, UnixMillis};
use crate::lane_types::{
    IngestStatus, LaneAudit, LaneIngest, LaneParams, LaneReason, LaneStorage, LaneTransition,
    RecalibrationOutcome,
};
use crate::record::{
    ContradictionHealth, MAX_EVIDENCE_RIGS, PersistentContradictionEvidence, Trigger,
};
use crate::vote::{ValidVote, Verdict};
use crate::window::{
    BucketRing, SlotSet, TickHistory, TickKind, TickRecord, TickVerdict, WindowTotals,
};

mod expiry;
mod reparam;
mod rescore;

#[derive(Debug, Clone, Copy, Default)]
struct ProbationCounters {
    eligible: u32,
    contradicted: u32,
}

#[derive(Debug, Clone, Copy)]
struct EntryMark {
    trigger: Trigger,
    start_ms: i64,
    end_ms: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Origin {
    Fresh,
    Restored,
    NoPersistedState,
}

/// One (sensor, producer) lane.
#[derive(Debug, Clone)]
pub struct LaneState {
    sensor: SensorId,
    producer: ProducerId,
    params: LaneParams,
    health: ContradictionHealth,
    enter: BucketRing,
    recover: BucketRing,
    probation: ProbationCounters,
    probation_started_ms: Option<i64>,
    entry: Option<EntryMark>,
    history: TickHistory,
    slots: SlotSet,
    latest_ms: Option<i64>,
    audit: LaneAudit,
    origin: Origin,
    /// Set by `restored`: when restore built this lane (the expiry clock).
    restored_at_ms: Option<i64>,
    /// True once any vote reached the lane, or a recalibration moved it.
    touched: bool,
}

impl LaneState {
    /// A new lane in `Clear`.
    #[must_use]
    pub fn new(sensor: SensorId, producer: ProducerId, params: LaneParams) -> Self {
        Self {
            enter: params.enter_ring(),
            recover: params.recover_ring(),
            history: TickHistory::new(params.history_cap),
            slots: SlotSet::new(params.history_cap),
            sensor,
            producer,
            params,
            health: ContradictionHealth::Clear,
            probation: ProbationCounters::default(),
            probation_started_ms: None,
            entry: None,
            latest_ms: None,
            audit: LaneAudit::default(),
            origin: Origin::Fresh,
            restored_at_ms: None,
            touched: false,
        }
    }

    /// A lane restored from a stored record. Counters start empty. `Probation` restarts its
    /// full recover window at `now`; the restart never shortens hysteresis.
    #[must_use]
    pub fn restored(
        sensor: SensorId,
        producer: ProducerId,
        params: LaneParams,
        health: ContradictionHealth,
        now: UnixMillis,
    ) -> Self {
        let mut lane = Self::new(sensor, producer, params);
        lane.health = health;
        lane.origin = Origin::Restored;
        lane.restored_at_ms = Some(now.get());
        if health == ContradictionHealth::Probation {
            lane.probation_started_ms = Some(now.get());
        }
        lane
    }

    /// A lane with no stored record: starts in `Watching` and says so (`no_persisted_state`).
    #[must_use]
    pub fn without_persisted_state(
        sensor: SensorId,
        producer: ProducerId,
        params: LaneParams,
    ) -> Self {
        let mut lane = Self::new(sensor, producer, params);
        lane.health = ContradictionHealth::Watching;
        lane.origin = Origin::NoPersistedState;
        lane
    }

    /// The sensor.
    #[must_use]
    pub fn sensor(&self) -> &SensorId {
        &self.sensor
    }

    /// The producer.
    #[must_use]
    pub fn producer(&self) -> &ProducerId {
        &self.producer
    }

    /// Current state.
    #[must_use]
    pub fn health(&self) -> ContradictionHealth {
        self.health
    }

    /// True in `Persistent` and `Probation`: the readings leave fusion.
    #[must_use]
    pub fn abstains(&self) -> bool {
        matches!(
            self.health,
            ContradictionHealth::Persistent | ContradictionHealth::Probation
        )
    }

    /// True when the lane counts toward N, the number of independent groups with a lane: it has
    /// counted at least one eligible tick, was restored from a record, or is above `Clear`. A lane
    /// that only ever saw Uncorroborated, Ineligible, Late or Duplicate votes is not an
    /// independent view of the sensor and must not change M-of-N.
    #[must_use]
    pub fn counts_toward_n(&self) -> bool {
        self.audit.eligible > 0
            || self.origin == Origin::Restored
            || self.health != ContradictionHealth::Clear
    }

    /// True when built by [`LaneState::restored`].
    #[must_use]
    pub fn is_restored(&self) -> bool {
        self.origin == Origin::Restored
    }

    /// True when built by [`LaneState::without_persisted_state`].
    #[must_use]
    pub fn no_persisted_state(&self) -> bool {
        self.origin == Origin::NoPersistedState
    }

    /// When probation started, if it did.
    #[must_use]
    pub fn probation_started(&self) -> Option<UnixMillis> {
        self.probation_started_ms.map(UnixMillis::new)
    }

    /// The lane's settings.
    #[must_use]
    pub fn params(&self) -> &LaneParams {
        &self.params
    }

    /// Audit counters.
    #[must_use]
    pub fn audit(&self) -> LaneAudit {
        self.audit
    }

    /// Contradicted fraction over the enter window, `None` with no eligible ticks (for C7).
    #[must_use]
    pub fn contradicted_fraction(&self) -> Option<f64> {
        self.enter.totals().fraction()
    }

    /// `(eligible, contradicted)` ticks over the enter window.
    #[must_use]
    pub fn window_counts(&self) -> (u32, u32) {
        let totals = self.enter.totals();
        (totals.eligible, totals.contradicted)
    }

    /// Sizes of the bounded stores.
    #[must_use]
    pub fn storage(&self) -> LaneStorage {
        let (eb, ec) = self.enter.stored();
        let (rb, rc) = self.recover.stored();
        LaneStorage {
            ring_buckets: eb + rb,
            ring_chi2_values: ec + rc,
            history_len: self.history.len(),
            history_cap: self.history.cap(),
            dedupe_len: self.slots.len(),
        }
    }

    /// Rolls both rings forward to `now`. Never changes health: silence cannot recover a lane.
    pub fn advance(&mut self, now: UnixMillis) {
        self.enter.advance_to(now.get());
        self.recover.advance_to(now.get());
        self.latest_ms = Some(self.latest_ms.map_or(now.get(), |l| l.max(now.get())));
    }

    /// Takes one validated vote.
    pub fn ingest(&mut self, vote: &ValidVote) -> LaneIngest {
        self.touched = true;
        let at = vote.at().get();
        let kind = match vote.verdict() {
            Verdict::Supported => Some(TickKind::Supported),
            Verdict::Contradicted => Some(TickKind::Contradicted {
                innovation_chi2: vote.stats().map(|s| s.innovation_reduced_chi2),
            }),
            _ => None,
        };
        if kind.is_some() && !self.enter.admits(at) {
            self.audit.late = self.audit.late.saturating_add(1);
            return LaneIngest::of(IngestStatus::Late);
        }
        if !self.slots.insert(self.params.slot_of(at)) {
            self.audit.duplicate = self.audit.duplicate.saturating_add(1);
            return LaneIngest::of(IngestStatus::Duplicate);
        }
        let Some(kind) = kind else {
            match vote.verdict() {
                Verdict::Ineligible(_) => self.audit.ineligible += 1,
                _ => self.audit.uncorroborated += 1,
            }
            return LaneIngest::of(IngestStatus::Uncounted);
        };
        self.audit.eligible = self.audit.eligible.saturating_add(1);
        let latest = self.latest_ms.map_or(at, |l| l.max(at));
        self.latest_ms = Some(latest);
        let mut rigs: Vec<SensorId> = vote.rigs().iter().map(|r| r.sensor.clone()).collect();
        rigs.sort();
        rigs.dedup();
        self.count(at, kind);
        self.history.push(
            TickRecord {
                at_ms: at,
                verdict: match kind {
                    TickKind::Supported => TickVerdict::Supported,
                    TickKind::Contradicted { .. } => TickVerdict::Contradicted,
                },
                chi2: match kind {
                    TickKind::Contradicted { innovation_chi2 } => innovation_chi2,
                    TickKind::Supported => None,
                },
                rigs,
            },
            self.params.recover_window_ms,
            latest,
        );
        LaneIngest {
            status: IngestStatus::Counted,
            transition: self.evaluate(vote.at()),
        }
    }

    /// Feeds a tick to both rings and the probation counters (S4: counters always update).
    fn count(&mut self, at_ms: i64, kind: TickKind) {
        self.enter.add(at_ms, kind);
        if self.probation_started_ms.is_none_or(|s| at_ms >= s) {
            self.recover.add(at_ms, kind);
            if self.probation_started_ms.is_some() {
                self.probation.eligible = self.probation.eligible.saturating_add(1);
                if matches!(kind, TickKind::Contradicted { .. }) {
                    self.probation.contradicted = self.probation.contradicted.saturating_add(1);
                }
            }
        }
    }

    fn enter_rule(&self, t: &WindowTotals) -> bool {
        t.eligible >= self.params.min_eligible
            && t.fraction().is_some_and(|f| f >= self.params.p_enter)
            && t.buckets_contradicted >= self.params.min_buckets
    }

    fn recover_rule(&self) -> bool {
        let t = self.recover.totals();
        t.eligible >= self.params.min_eligible
            && t.fraction().is_some_and(|f| f <= self.params.p_exit)
            && t.buckets_supported >= self.params.min_buckets
    }

    fn probation_failed(&self) -> bool {
        let p = self.probation;
        p.eligible >= self.params.probation_min_eligible
            && f64::from(p.contradicted) / f64::from(p.eligible) >= self.params.p_enter
    }

    fn evaluate(&mut self, at: UnixMillis) -> Option<LaneTransition> {
        use ContradictionHealth as H;
        let totals = self.enter.totals();
        match self.health {
            H::Clear | H::Watching if self.enter_rule(&totals) => {
                Some(self.enter_persistent(at, &totals))
            }
            H::Clear if totals.contradicted > 0 => {
                Some(self.go(H::Watching, at, LaneReason::FirstContradiction, None))
            }
            H::Watching
                if totals.eligible >= self.params.min_eligible && totals.contradicted == 0 =>
            {
                Some(self.go(H::Clear, at, LaneReason::WindowClean, None))
            }
            H::Persistent if self.recover_rule() => {
                Some(self.go(H::Clear, at, LaneReason::Recovered, None))
            }
            H::Probation if self.probation_failed() => Some(self.fail_probation(at)),
            H::Probation if self.probation_elapsed(at.get()) && self.recover_rule() => {
                Some(self.go(H::Clear, at, LaneReason::ProbationPassed, None))
            }
            _ => None,
        }
    }

    fn probation_elapsed(&self, now_ms: i64) -> bool {
        self.probation_started_ms
            .is_some_and(|s| now_ms.saturating_sub(s) >= self.params.recover_window_ms)
    }

    fn go(
        &mut self,
        to: ContradictionHealth,
        at: UnixMillis,
        reason: LaneReason,
        evidence: Option<PersistentContradictionEvidence>,
    ) -> LaneTransition {
        let from = self.health;
        self.health = to;
        let left_trial = matches!(
            from,
            ContradictionHealth::Persistent | ContradictionHealth::Probation
        ) && matches!(
            to,
            ContradictionHealth::Clear | ContradictionHealth::Watching
        );
        if to == ContradictionHealth::Clear || left_trial {
            self.entry = None;
            self.probation_started_ms = None;
            self.probation = ProbationCounters::default();
        }
        LaneTransition {
            sensor: self.sensor.clone(),
            producer: self.producer.clone(),
            from,
            to,
            at,
            reason,
            evidence,
        }
    }

    fn enter_persistent(&mut self, at: UnixMillis, totals: &WindowTotals) -> LaneTransition {
        let start = self.enter.start_ms().unwrap_or(at.get());
        let evidence = self.evidence(
            Trigger::Entered,
            (start, at.get()),
            (
                totals.eligible,
                totals.contradicted,
                totals.buckets_contradicted,
            ),
            self.enter.median_contradicted_chi2(),
        );
        self.entry = Some(EntryMark {
            trigger: Trigger::Entered,
            start_ms: start,
            end_ms: at.get(),
        });
        self.go(
            ContradictionHealth::Persistent,
            at,
            LaneReason::EntryRuleMet,
            Some(evidence),
        )
    }

    fn fail_probation(&mut self, at: UnixMillis) -> LaneTransition {
        let start = self.probation_started_ms.unwrap_or(at.get());
        let rt = self.recover.totals();
        let evidence = self.evidence(
            Trigger::FailedProbation,
            (start, at.get()),
            (
                self.probation.eligible,
                self.probation.contradicted,
                rt.buckets_contradicted,
            ),
            self.recover.median_contradicted_chi2(),
        );
        self.entry = Some(EntryMark {
            trigger: Trigger::FailedProbation,
            start_ms: start,
            end_ms: at.get(),
        });
        self.go(
            ContradictionHealth::Persistent,
            at,
            LaneReason::FailedProbation,
            Some(evidence),
        )
    }

    /// `window` is `(start, end)` in ms; `counts` is `(eligible, contradicted, buckets_hit)`.
    fn evidence(
        &self,
        trigger: Trigger,
        window: (i64, i64),
        counts: (u32, u32, u32),
        median: Option<f64>,
    ) -> PersistentContradictionEvidence {
        let mut rigs: Vec<&SensorId> = self
            .history
            .iter()
            .filter(|t| t.verdict != TickVerdict::Downgraded)
            .filter(|t| t.at_ms >= window.0 && t.at_ms <= window.1)
            .flat_map(|t| t.rigs.iter())
            .collect::<BTreeSet<&SensorId>>()
            .into_iter()
            .collect();
        let rigs_truncated =
            u32::try_from(rigs.len().saturating_sub(MAX_EVIDENCE_RIGS)).unwrap_or(u32::MAX);
        rigs.truncate(MAX_EVIDENCE_RIGS);
        PersistentContradictionEvidence {
            sensor: self.sensor.clone(),
            window_start_ms: window.0,
            window_end_ms: window.1,
            eligible: counts.0,
            contradicted: counts.1,
            buckets_hit: counts.2,
            rigs: rigs.into_iter().cloned().collect(),
            rigs_truncated,
            suspended_rigs_truncated: 0,
            demoted_pairs_truncated: 0,
            median_innovation_reduced_chi2: median,
            thresholds: self.params.thresholds(),
            trigger,
            producers: Vec::new(),
            suspended_rigs: Vec::new(),
            demoted_pairs: Vec::new(),
            soft_causes: Vec::new(),
        }
    }

    /// A recalibration finished. Only `Persistent` moves (to `Probation`, S6); elsewhere it is
    /// logged and nothing changes (S10). The recover ring and probation counters restart, so the
    /// full recover window must elapse on fresh data.
    pub fn recalibration_completed(&mut self, at: UnixMillis) -> RecalibrationOutcome {
        if self.health != ContradictionHealth::Persistent {
            self.audit.recalibrations_logged = self.audit.recalibrations_logged.saturating_add(1);
            return RecalibrationOutcome::LoggedOnly {
                health: self.health,
            };
        }
        self.recover = self.params.recover_ring();
        self.probation = ProbationCounters::default();
        self.probation_started_ms = Some(at.get());
        self.touched = true;
        self.entry = None;
        RecalibrationOutcome::MovedToProbation(Box::new(self.go(
            ContradictionHealth::Probation,
            at,
            LaneReason::RecalibrationCompleted,
            None,
        )))
    }
}
