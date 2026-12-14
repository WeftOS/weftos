//! The persistent-contradiction latch.
//!
//! Ported from RuView local branch `live/app-runtime-fusion` (commits
//! 211b0402, 05021e2f, eb2afdb2; unpushed as of 2026-11-20), file
//! `v2/crates/ruview-ood/src/latch.rs` (RuView ADR-302 Amendment 1 §3, as
//! revised). RuView is MIT-licensed (Copyright (c) 2024 rUv) and its crates
//! declare `MIT OR Apache-2.0`, the same terms as WeftOS. Adapted: the error
//! type is this crate's [`GuardError`]; references to RuView's OOD gate are
//! replaced by this crate's [`crate::FusionGuard`]; the latch logic, defaults
//! and tests are unchanged.
//!
//! In WeftOS this guards WeftOS's own derived data (the LeWM sensor pipeline's
//! aggregate step). It never assigns an evidence grade; grading belongs to
//! RuView.
//!
//! WeftOS keeps one [`ContradictionLatch`] per source. Each cross-source
//! [`ContradictionVote`] moves a bounded net counter: a contradicted vote adds
//! one (saturating at `cap`), a supported vote subtracts one, an abstention
//! changes nothing. On top of the counter sits a **time-based persistence
//! rule**: the latch enters only when the counter is at least `enter` *and*
//! the net contradiction has stayed above zero, without a gap longer than
//! `max_gap_ms` between counted votes, for at least `persist_ms` of sample
//! time. It **clears only at zero**, so counts between `0` and `enter` never
//! flap the state.
//!
//! Why the time rule: a pure count (enter at 10) false-alarms on healthy but
//! correlated sources. With AR(1) ρ = 0.9 errors that are wrong 1% of the
//! time, the count latch entered 65 times per 10⁶ votes. Correlated error
//! episodes are short in time, a stuck or covered sensor is not, so the time
//! window separates them where a count cannot.
//!
//! Rules this type enforces by construction:
//! - **No recovery from silence.** [`ContradictionVote::Abstain`] never drains
//!   the counter. Missing, stale, uncorroborated or unhealthy readings abstain.
//! - **Silence never builds evidence either.** While the latch is clear, a gap
//!   longer than `max_gap_ms` between counted votes expires the pending
//!   episode (counter back to 0). While latched, gaps change nothing.
//! - **Recalibration does not clear it.** There is no reset method; only
//!   supported votes lower the count.
//! - **No wall clock.** Time is the vote's sample time (the reading's
//!   timestamp), supplied by the caller. The latch is pure, `Copy + Eq`, and
//!   deterministic in the votes and times it is given.
//!
//! Where votes come from is the caller's job (RuView ADR-302 Amendment 1 §6;
//! here [`crate::leave_one_out_votes`]). A vote must be
//! backed by at least two *other* fresh, healthy, verified, non-synthetic
//! sources from at least two distinct common-cause groups that agree with each
//! other; anything less is an abstention.

use serde::{Deserialize, Serialize};

use crate::error::{GuardError, Result};

/// One cross-source verdict on a sensor's reading, in latch form (RuView
/// ADR-302 Amendment 1 §7). Produced by [`crate::leave_one_out_votes`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContradictionVote {
    /// Independent, mutually agreeing rigs agree with this sensor.
    Supported,
    /// Independent, mutually agreeing rigs contradict this sensor.
    Contradicted,
    /// Not enough eligible evidence to vote (uncorroborated or ineligible).
    Abstain,
}

impl ContradictionVote {
    /// Stable machine-readable slug (the same strings RuView uses).
    pub fn as_str(self) -> &'static str {
        match self {
            ContradictionVote::Supported => "supported",
            ContradictionVote::Contradicted => "contradicted",
            ContradictionVote::Abstain => "abstain",
        }
    }
}

/// Default net count at which the latch may enter. EMPIRICAL DEFAULT: an
/// untested guess carried over from RuView (ADR-302 §3); tune on recorded
/// WeftOS data before relying on it.
pub const DEFAULT_LATCH_ENTER: u8 = 10;
/// Default saturation cap. EMPIRICAL DEFAULT, see [`DEFAULT_LATCH_ENTER`].
pub const DEFAULT_LATCH_CAP: u8 = 20;
/// Default persistence window: the net contradiction must stay above zero for
/// this long (sample time) before the latch enters. EMPIRICAL DEFAULT, chosen
/// so the Amendment 1 §8 healthy case (AR(1) ρ = 0.9, 1% wrong, one vote per
/// second) never latches over 10⁶ votes: its longest above-zero episode in
/// that simulation is under a minute.
pub const DEFAULT_LATCH_PERSIST_MS: u32 = 120_000;
/// Default longest gap between counted votes that keeps a pending (not yet
/// latched) episode alive. EMPIRICAL DEFAULT: three times the RuView ADR-424
/// staleness limit (10 s).
pub const DEFAULT_LATCH_MAX_GAP_MS: u32 = 30_000;

/// Latch thresholds. Validated: `1 <= enter <= cap`, `max_gap_ms >= 1`.
/// `persist_ms == 0` gives the original count-only rule (kept for tests and
/// comparison; not a recommended setting).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct LatchConfig {
    enter: u8,
    cap: u8,
    persist_ms: u32,
    max_gap_ms: u32,
}

impl Default for LatchConfig {
    fn default() -> Self {
        Self {
            enter: DEFAULT_LATCH_ENTER,
            cap: DEFAULT_LATCH_CAP,
            persist_ms: DEFAULT_LATCH_PERSIST_MS,
            max_gap_ms: DEFAULT_LATCH_MAX_GAP_MS,
        }
    }
}

impl LatchConfig {
    /// Validated constructor with the default timing. Rejects `enter == 0`
    /// (would latch with no evidence) and `enter > cap` (could never latch).
    pub fn new(enter: u8, cap: u8) -> Result<Self> {
        if enter == 0 {
            return Err(GuardError::InvalidParameter {
                field: "latch.enter",
                reason: "must be at least 1".to_string(),
            });
        }
        if enter > cap {
            return Err(GuardError::InvalidParameter {
                field: "latch.enter",
                reason: format!("enter {enter} must not exceed cap {cap}"),
            });
        }
        Ok(Self {
            enter,
            cap,
            ..Self::default()
        })
    }

    /// Replace the timing. Rejects `max_gap_ms == 0` (every episode would
    /// expire between two votes).
    pub fn with_timing(self, persist_ms: u32, max_gap_ms: u32) -> Result<Self> {
        if max_gap_ms == 0 {
            return Err(GuardError::InvalidParameter {
                field: "latch.max_gap_ms",
                reason: "must be at least 1".to_string(),
            });
        }
        Ok(Self {
            persist_ms,
            max_gap_ms,
            ..self
        })
    }

    /// Net count at which the latch may enter.
    pub fn enter(&self) -> u8 {
        self.enter
    }

    /// Saturation cap of the counter.
    pub fn cap(&self) -> u8 {
        self.cap
    }

    /// How long (sample time, ms) the net contradiction must stay above zero.
    pub fn persist_ms(&self) -> u32 {
        self.persist_ms
    }

    /// Longest gap (ms) between counted votes that keeps a pending episode.
    pub fn max_gap_ms(&self) -> u32 {
        self.max_gap_ms
    }
}

/// What one vote did to the latch state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LatchTransition {
    /// The latched flag did not change.
    Unchanged,
    /// The latch entered (`count >= enter`, held above zero for
    /// `persist_ms`). [`crate::FusionGuard`] then holds the source out of the
    /// aggregate until supported votes drain the count to zero.
    Entered,
    /// The latch cleared (`count` drained to 0 through supported votes).
    Cleared,
}

/// Per-sensor persistent-contradiction latch. Pure, `Copy + Eq`, no wall clock.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContradictionLatch {
    count: u8,
    latched: bool,
    /// Sample time the current above-zero episode began (clear latch only).
    #[serde(default)]
    onset_ms: Option<i64>,
    /// Sample time of the latest counted (non-abstaining) vote.
    #[serde(default)]
    last_vote_ms: Option<i64>,
}

impl ContradictionLatch {
    /// A fresh, clear latch.
    pub fn new() -> Self {
        Self::default()
    }

    /// The bounded vote counter, in `0..=cap`.
    pub fn count(&self) -> u8 {
        self.count
    }

    /// `true` while the source is held out as persistently contradicted.
    pub fn is_latched(&self) -> bool {
        self.latched
    }

    /// Sample time the pending contradiction episode began, while the latch
    /// is clear and the count is above zero.
    pub fn onset_ms(&self) -> Option<i64> {
        self.onset_ms
    }

    /// Apply one vote, taken at sample time `at_ms` (the voted reading's
    /// timestamp, in ms), under `config`.
    pub fn record(
        &mut self,
        vote: ContradictionVote,
        at_ms: i64,
        config: LatchConfig,
    ) -> LatchTransition {
        let contradicted = match vote {
            ContradictionVote::Contradicted => true,
            ContradictionVote::Supported => false,
            ContradictionVote::Abstain => return LatchTransition::Unchanged,
        };
        // Decay: a pending episode does not survive a long silence.
        if !self.latched
            && let Some(last) = self.last_vote_ms
            && at_ms.saturating_sub(last) > i64::from(config.max_gap_ms)
        {
            self.count = 0;
            self.onset_ms = None;
        }
        self.last_vote_ms = Some(self.last_vote_ms.map_or(at_ms, |last| last.max(at_ms)));
        if contradicted {
            if self.count == 0 && !self.latched {
                self.onset_ms = Some(at_ms);
            }
            self.count = self.count.saturating_add(1).min(config.cap);
        } else {
            self.count = self.count.saturating_sub(1);
        }
        if !self.latched && self.count == 0 {
            self.onset_ms = None;
        }
        let persisted = self
            .onset_ms
            .is_some_and(|onset| at_ms.saturating_sub(onset) >= i64::from(config.persist_ms));
        if !self.latched && self.count >= config.enter && persisted {
            self.latched = true;
            self.onset_ms = None;
            LatchTransition::Entered
        } else if self.latched && self.count == 0 {
            self.latched = false;
            LatchTransition::Cleared
        } else {
            LatchTransition::Unchanged
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ContradictionVote::{Abstain, Contradicted, Supported};

    /// One counted vote per second, the sample cadence the defaults assume.
    const STEP_MS: i64 = 1_000;

    /// Feed `n` votes, one every `STEP_MS`, starting after `*t`.
    fn feed(latch: &mut ContradictionLatch, t: &mut i64, vote: ContradictionVote, n: usize) {
        for _ in 0..n {
            *t += STEP_MS;
            latch.record(vote, *t, LatchConfig::default());
        }
    }

    fn count_only() -> LatchConfig {
        LatchConfig::default().with_timing(0, u32::MAX).unwrap()
    }

    #[test]
    fn config_rejects_zero_enter_enter_above_cap_and_zero_gap() {
        assert!(LatchConfig::new(0, 20).is_err());
        assert!(LatchConfig::new(21, 20).is_err());
        assert!(LatchConfig::new(20, 20).is_ok());
        assert!(LatchConfig::new(1, 1).is_ok());
        assert!(LatchConfig::default().with_timing(1_000, 0).is_err());
        let d = LatchConfig::default();
        assert_eq!((d.enter(), d.cap()), (10, 20));
        assert_eq!((d.persist_ms(), d.max_gap_ms()), (120_000, 30_000));
        // `new` keeps the default timing.
        assert_eq!(
            LatchConfig::new(5, 8).unwrap().persist_ms(),
            DEFAULT_LATCH_PERSIST_MS
        );
    }

    #[test]
    fn enters_only_after_the_persistence_window() {
        let cfg = LatchConfig::default();
        let mut l = ContradictionLatch::new();
        let t0 = 1_000_000;
        // The count reaches ENTER after 10 s, the window holds it until 120 s.
        for i in 0..120 {
            let t = t0 + i * STEP_MS;
            assert_eq!(
                l.record(Contradicted, t, cfg),
                LatchTransition::Unchanged,
                "entered early at {i} s"
            );
        }
        assert_eq!(l.count(), cfg.cap());
        assert_eq!(l.onset_ms(), Some(t0));
        assert_eq!(
            l.record(Contradicted, t0 + 120 * STEP_MS, cfg),
            LatchTransition::Entered
        );
        assert!(l.is_latched());
    }

    #[test]
    fn count_only_timing_enters_exactly_at_enter() {
        let cfg = count_only();
        let mut l = ContradictionLatch::new();
        for i in 1..i64::from(cfg.enter()) {
            assert_eq!(l.record(Contradicted, i, cfg), LatchTransition::Unchanged);
            assert!(!l.is_latched(), "latched early at count {i}");
        }
        assert_eq!(l.record(Contradicted, 10, cfg), LatchTransition::Entered);
        assert_eq!(l.count(), cfg.enter());
    }

    #[test]
    fn slow_votes_still_need_enter_votes() {
        // One vote every 20 s (inside max_gap): the window passes at 120 s,
        // the count reaches ENTER at the 10th vote (180 s after onset).
        let cfg = LatchConfig::default();
        let mut l = ContradictionLatch::new();
        for i in 0..9 {
            assert_eq!(
                l.record(Contradicted, i * 20_000, cfg),
                LatchTransition::Unchanged
            );
        }
        assert_eq!(
            l.record(Contradicted, 9 * 20_000, cfg),
            LatchTransition::Entered
        );
    }

    #[test]
    fn a_supported_majority_resets_the_window() {
        let mut l = ContradictionLatch::new();
        let mut t = 0;
        feed(&mut l, &mut t, Contradicted, 100);
        // The count drains to zero: the episode ends and its onset is dropped.
        feed(&mut l, &mut t, Supported, 20);
        assert_eq!((l.count(), l.onset_ms()), (0, None));
        // A new episode starts the window again from its own onset.
        // 120 votes span 119 s from the new onset; the 121st reaches 120 s.
        feed(&mut l, &mut t, Contradicted, 120);
        assert!(!l.is_latched());
        feed(&mut l, &mut t, Contradicted, 1);
        assert!(l.is_latched());
    }

    #[test]
    fn a_long_silence_expires_a_pending_episode_but_not_a_latch() {
        let cfg = LatchConfig::default();
        let mut l = ContradictionLatch::new();
        let mut t = 0;
        feed(&mut l, &mut t, Contradicted, 100);
        // 31 s with no counted vote (abstentions are not votes).
        t += 31_000;
        assert_eq!(l.record(Abstain, t, cfg), LatchTransition::Unchanged);
        t += 1_000;
        assert_eq!(l.record(Contradicted, t, cfg), LatchTransition::Unchanged);
        assert_eq!(
            (l.count(), l.onset_ms()),
            (1, Some(t)),
            "pending evidence decayed"
        );
        // Sparse contradictions, each after a long gap, never latch.
        for _ in 0..1_000 {
            t += 40_000;
            l.record(Contradicted, t, cfg);
            assert!(!l.is_latched());
        }
        // Once latched, a long silence changes nothing.
        feed(&mut l, &mut t, Contradicted, 121);
        assert!(l.is_latched());
        let before = l;
        t += 86_400_000;
        assert_eq!(l.record(Abstain, t, cfg), LatchTransition::Unchanged);
        assert_eq!(l, before);
        t += 1_000;
        l.record(Contradicted, t, cfg);
        assert!(l.is_latched());
    }

    #[test]
    fn clears_only_at_zero_and_does_not_flap_in_between() {
        let cfg = LatchConfig::default();
        let mut l = ContradictionLatch::new();
        let mut t = 0;
        feed(&mut l, &mut t, Contradicted, 121);
        assert!(l.is_latched());
        assert_eq!(l.count(), cfg.cap());
        // Oscillating around any count never clears it.
        for _ in 0..100 {
            t += STEP_MS;
            assert_ne!(l.record(Supported, t, cfg), LatchTransition::Cleared);
            t += STEP_MS;
            assert_ne!(l.record(Contradicted, t, cfg), LatchTransition::Entered);
            assert!(l.is_latched());
        }
        for _ in 0..cfg.cap() - 1 {
            t += STEP_MS;
            assert_eq!(l.record(Supported, t, cfg), LatchTransition::Unchanged);
            assert!(l.is_latched());
        }
        t += STEP_MS;
        assert_eq!(l.record(Supported, t, cfg), LatchTransition::Cleared);
        assert!(!l.is_latched());
        assert_eq!(l.count(), 0);
        // Below zero is floored; alternating votes never re-enter.
        feed(&mut l, &mut t, Supported, 5);
        assert_eq!(l.count(), 0);
        for _ in 0..500 {
            feed(&mut l, &mut t, Contradicted, 1);
            feed(&mut l, &mut t, Supported, 1);
            assert!(!l.is_latched(), "flapped at count {}", l.count());
        }
    }

    #[test]
    fn abstentions_never_change_anything() {
        let cfg = LatchConfig::default();
        let mut l = ContradictionLatch::new();
        let mut t = 0;
        feed(&mut l, &mut t, Contradicted, 15);
        let before = l;
        for i in 0..100_000 {
            assert_eq!(l.record(Abstain, t + i, cfg), LatchTransition::Unchanged);
        }
        assert_eq!(l, before, "silence must not drain the latch");
    }

    #[test]
    fn cap_saturates() {
        let mut l = ContradictionLatch::new();
        let mut t = 0;
        feed(&mut l, &mut t, Contradicted, 1_000);
        assert_eq!(l.count(), DEFAULT_LATCH_CAP);
        // Draining from the cap takes exactly CAP supported votes.
        feed(
            &mut l,
            &mut t,
            Supported,
            usize::from(DEFAULT_LATCH_CAP) - 1,
        );
        assert!(l.is_latched());
        feed(&mut l, &mut t, Supported, 1);
        assert!(!l.is_latched());
    }

    #[test]
    fn out_of_order_times_never_enter_early() {
        let cfg = LatchConfig::default();
        let mut l = ContradictionLatch::new();
        l.record(Contradicted, 200_000, cfg);
        for i in 0..50 {
            assert_eq!(
                l.record(Contradicted, 100_000 + i, cfg),
                LatchTransition::Unchanged
            );
        }
        assert!(!l.is_latched());
    }

    #[test]
    fn vote_serde_and_slugs_are_stable() {
        for (v, s) in [
            (Supported, "supported"),
            (Contradicted, "contradicted"),
            (Abstain, "abstain"),
        ] {
            assert_eq!(v.as_str(), s);
            assert_eq!(serde_json::to_string(&v).unwrap(), format!("\"{s}\""));
        }
        let l = ContradictionLatch {
            count: 3,
            latched: true,
            onset_ms: None,
            last_vote_ms: Some(42),
        };
        let json = serde_json::to_string(&l).unwrap();
        assert_eq!(
            json,
            r#"{"count":3,"latched":true,"onset_ms":null,"last_vote_ms":42}"#
        );
        assert_eq!(
            serde_json::from_str::<ContradictionLatch>(&json).unwrap(),
            l
        );
        // The pre-time-rule shape still reads.
        let old: ContradictionLatch =
            serde_json::from_str(r#"{"count":3,"latched":true}"#).unwrap();
        assert_eq!(
            (old.count(), old.is_latched(), old.onset_ms()),
            (3, true, None)
        );
    }

    // --- False-alarm / detection simulation (SYNTHETIC / L0) ----------------

    /// SplitMix64: a tiny deterministic PRNG so the simulation needs no
    /// dependency and is reproducible bit-for-bit.
    struct SplitMix(u64);
    impl SplitMix {
        fn next_u64(&mut self) -> u64 {
            self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = self.0;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^ (z >> 31)
        }
        fn unit(&mut self) -> f64 {
            ((self.next_u64() >> 11) as f64 + 0.5) / (1u64 << 53) as f64
        }
        /// Standard normal via Box-Muller.
        fn gauss(&mut self) -> f64 {
            let (u1, u2) = (self.unit(), self.unit());
            (-2.0 * u1.ln()).sqrt() * (2.0 * core::f64::consts::PI * u2).cos()
        }
    }

    /// One healthy three-source zone: each source has an AR(1) latent error
    /// with correlation `rho` per step and is on the wrong side of the dead
    /// band 1% of the time (latent above the 99th percentile). Source 0 is the
    /// target, sources 1 and 2 are independent rigs. One step (vote or
    /// abstention) every `step_ms`. Returns (latch entries, votes cast).
    fn simulate(
        seed: u64,
        votes: usize,
        rho: f64,
        step_ms: i64,
        cfg: LatchConfig,
    ) -> (usize, usize) {
        const P99: f64 = 2.326_347_874; // standard-normal 99th percentile
        let mut rng = SplitMix(seed);
        let innov = (1.0 - rho * rho).sqrt();
        let mut z = [rng.gauss(), rng.gauss(), rng.gauss()];
        let mut latch = ContradictionLatch::new();
        let (mut entries, mut cast) = (0, 0);
        for step in 0..votes {
            for zi in &mut z {
                *zi = rho * *zi + innov * rng.gauss();
            }
            let wrong = z.map(|zi| zi > P99);
            // Rigs that disagree with each other cannot vote.
            let vote = if wrong[1] != wrong[2] {
                Abstain
            } else if wrong[0] != wrong[1] {
                Contradicted
            } else {
                Supported
            };
            if vote != Abstain {
                cast += 1;
            }
            if latch.record(vote, step as i64 * step_ms, cfg) == LatchTransition::Entered {
                entries += 1;
            }
        }
        (entries, cast)
    }

    #[test]
    fn no_false_alarm_over_a_million_votes_with_weakly_correlated_errors() {
        for rho in [0.0, 0.5] {
            let (entries, cast) =
                simulate(0x5EED_302A, 1_000_000, rho, STEP_MS, LatchConfig::default());
            assert!(cast > 900_000);
            assert_eq!(
                entries, 0,
                "rho={rho}: latched {entries} times on healthy sources"
            );
        }
    }

    /// The exact Amendment 1 §8 false-alarm case (AR(1) ρ = 0.9, 1% wrong,
    /// 10⁶ votes at the defaults), one vote per second (≈ 11.6 days of sample
    /// time). Healthy correlated episodes stay above zero for well under the
    /// 120 s window, so the time rule never enters.
    #[test]
    fn no_false_alarm_at_rho_0_9_as_specified() {
        let (entries, cast) =
            simulate(0x5EED_302A, 1_000_000, 0.9, STEP_MS, LatchConfig::default());
        assert!(cast > 900_000);
        assert_eq!(
            entries, 0,
            "latched {entries} times on healthy sources at rho=0.9"
        );
    }

    #[test]
    fn rho_0_9_holds_at_a_faster_vote_cadence_and_other_seeds() {
        for (seed, step_ms) in [(0x5EED_302A, 100), (1, STEP_MS), (2, STEP_MS), (3, STEP_MS)] {
            let (entries, _) = simulate(seed, 1_000_000, 0.9, step_ms, LatchConfig::default());
            assert_eq!(
                entries, 0,
                "seed {seed}, step {step_ms} ms: {entries} entries"
            );
        }
    }

    #[test]
    fn the_count_only_rule_is_what_false_alarmed() {
        // Records why the time rule exists: with the window off, the same
        // healthy rho = 0.9 zone latches tens of times (65 at this seed).
        let (entries, _) = simulate(0x5EED_302A, 1_000_000, 0.9, STEP_MS, count_only());
        eprintln!("count-only rule at rho=0.9: {entries} entries per 10^6 votes");
        assert!(
            (20..200).contains(&entries),
            "count-only rule: {entries} entries per 10^6 votes"
        );
    }

    #[test]
    fn a_stuck_source_latches_within_the_window() {
        let cfg = LatchConfig::default();
        let mut l = ContradictionLatch::new();
        let mut t = 0;
        while !l.is_latched() {
            l.record(Contradicted, t, cfg);
            assert!(t <= i64::from(cfg.persist_ms()), "not latched after {t} ms");
            t += STEP_MS;
        }
        assert_eq!(t - STEP_MS, i64::from(cfg.persist_ms()));
    }
}
