//! Leave-one-out reduced chi-square votes.
//!
//! Ported from RuView local branch `live/app-runtime-fusion` (commits
//! 021202eb and eb2afdb2, unpushed as of 2026-11-20), function
//! `FusionEngine::health_votes` in `v2/crates/ruview-fusion/src/health.rs`
//! and `combine` in `v2/crates/ruview-fusion/src/estimate.rs` (RuView ADR-302
//! Amendment 1 V2). RuView is MIT-licensed (Copyright (c) 2024 rUv); its
//! crates declare `MIT OR Apache-2.0`, the same terms as WeftOS.
//!
//! Adapted for WeftOS:
//! - The estimate is any finite scalar with a positive variance, not only an
//!   occupancy probability, so it is not clamped to `[0, 1]`.
//! - RuView's ADR-302 domain verdict becomes [`SourceHealth`], set by the
//!   host from its own health checks. `NoVerdict` fails closed exactly as
//!   RuView's `None` does: such a source is neither a target nor a rig.
//! - RuView's zone (`located_in`) becomes [`GuardInput::scope`]: a source is
//!   compared only with sources measuring the same thing in the same place.
//! - A latched source is passed in by the caller ([`crate::FusionGuard`]); it
//!   stays a target (so it can drain) but can never be a rig.
//!
//! The rule, unchanged: for each target, the rigs are the other eligible
//! sources in the same scope that share no common-cause group with it. The
//! rigs must agree pairwise (reduced chi-square `<= threshold`) and include
//! at least one independent pair; then the target is compared with the
//! inverse-variance combination of the rigs. Anything less is an abstention.
//! Three distinct sources are the minimum for any vote.
//!
//! This produces votes about WeftOS's own derived data. It never assigns an
//! evidence grade.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::common_cause::{CommonCause, independent, shares_common_cause};
use crate::latch::ContradictionVote;

/// Default reduced chi-square line for "these two estimates disagree".
/// EMPIRICAL DEFAULT carried over from RuView C21 (`conflict_reduced_chi_square`
/// = 9.0, about three standard deviations for one degree of freedom); not
/// tuned on WeftOS data.
pub const DEFAULT_CHI2_THRESHOLD: f64 = 9.0;

/// One scalar estimate with its variance.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Estimate {
    /// The estimated value.
    pub value: f64,
    /// Its variance; strictly positive. Smaller means more certain.
    pub variance: f64,
}

impl Estimate {
    /// Validated constructor: `None` for a non-finite value or a variance that
    /// is not finite and strictly positive.
    #[must_use]
    pub fn new(value: f64, variance: f64) -> Option<Self> {
        (value.is_finite() && variance.is_finite() && variance > 0.0)
            .then_some(Self { value, variance })
    }

    fn usable(self) -> Option<Self> {
        Self::new(self.value, self.variance)
    }

    fn precision(self) -> f64 {
        1.0 / self.variance
    }
}

/// Inverse-variance combination of non-empty, valid estimates.
#[must_use]
pub fn combine(estimates: &[Estimate]) -> Option<Estimate> {
    if estimates.is_empty() {
        return None;
    }
    let precision: f64 = estimates.iter().map(|e| e.precision()).sum();
    let mean = estimates
        .iter()
        .map(|e| e.value * e.precision())
        .sum::<f64>()
        / precision;
    Estimate::new(mean, 1.0 / precision)
}

/// Reduced chi-square between two estimates (one degree of freedom).
#[must_use]
pub fn chi_pair(a: Estimate, b: Estimate) -> f64 {
    (a.value - b.value).powi(2) / (a.variance + b.variance)
}

/// The host's own health verdict on a source.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceHealth {
    /// No verdict exists. Fail closed: neither a target nor a rig.
    #[default]
    NoVerdict,
    /// Healthy. May be a target and a rig.
    Nominal,
    /// Working but degraded. May be a target, never a rig.
    Degraded,
    /// Known bad. Neither a target nor a rig.
    Unknown,
}

/// One source's reading as the guard sees it. `Default`-free on purpose:
/// every trust field must be set by the host, never by the producer's data.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GuardInput {
    /// Stable source id (the cog bus `source_id`).
    pub source: String,
    /// What and where is being measured (for example `presence/kitchen`).
    /// Sources are compared only within one scope.
    pub scope: String,
    /// The reading's estimate.
    pub estimate: Estimate,
    /// The reading's sample time, ms (producer capture clock, not arrival).
    pub t_ms: i64,
    /// Host-confirmed common-cause groups.
    pub common_causes: Vec<CommonCause>,
    /// True only when the transport established the source's identity.
    pub trusted: bool,
    /// Synthetic or replayed data: never a target or a rig.
    pub synthetic: bool,
    /// Timing, phase, geometry or calibration-id trouble, or recalibration in
    /// flight: no vote, but the source is not excluded for it.
    pub vote_blocked: bool,
    /// The host's health verdict.
    pub health: SourceHealth,
}

impl GuardInput {
    fn target_eligible(&self) -> bool {
        self.trusted
            && !self.synthetic
            && !self.vote_blocked
            && matches!(self.health, SourceHealth::Nominal | SourceHealth::Degraded)
    }

    fn rig_eligible(&self, latched: &BTreeSet<String>) -> bool {
        self.target_eligible()
            && self.health == SourceHealth::Nominal
            && !self.common_causes.is_empty()
            && !latched.contains(&self.source)
    }
}

/// One vote on one source. Empty `rigs` on abstention.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct VoteRecord {
    /// The target source.
    pub source: String,
    /// The verdict in latch form.
    pub vote: ContradictionVote,
    /// The mutually agreeing independent references, sorted.
    pub rigs: Vec<String>,
}

/// Leave-one-out votes for every input, in input order. `latched` names the
/// sources currently held out; they are still voted on but never rigs. A
/// non-finite or non-positive `threshold` falls back to
/// [`DEFAULT_CHI2_THRESHOLD`]. Duplicate readings of one source abstain.
#[must_use]
pub fn leave_one_out_votes(
    inputs: &[GuardInput],
    latched: &BTreeSet<String>,
    threshold: f64,
) -> Vec<VoteRecord> {
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for i in inputs {
        *counts.entry(i.source.as_str()).or_insert(0) += 1;
    }
    let unique = |s: &str| counts.get(s) == Some(&1);
    let threshold = if threshold.is_finite() && threshold > 0.0 {
        threshold
    } else {
        DEFAULT_CHI2_THRESHOLD
    };
    inputs
        .iter()
        .map(|target| {
            let mut out = VoteRecord {
                source: target.source.clone(),
                vote: ContradictionVote::Abstain,
                rigs: Vec::new(),
            };
            if !target.target_eligible() || !unique(&target.source) {
                return out;
            }
            let Some(est) = target.estimate.usable() else {
                return out;
            };
            let rigs: Vec<(&GuardInput, Estimate)> = inputs
                .iter()
                .filter(|r| {
                    r.source != target.source
                        && unique(&r.source)
                        && r.scope == target.scope
                        && r.rig_eligible(latched)
                        && !shares_common_cause(&target.common_causes, &r.common_causes)
                })
                .filter_map(|r| r.estimate.usable().map(|e| (r, e)))
                .collect();
            let pair = rigs.iter().enumerate().any(|(i, (a, _))| {
                rigs[i + 1..]
                    .iter()
                    .any(|(b, _)| independent(&a.common_causes, &b.common_causes))
            });
            let agree = rigs.iter().enumerate().all(|(i, (_, a))| {
                rigs[i + 1..]
                    .iter()
                    .all(|(_, b)| chi_pair(*a, *b) <= threshold)
            });
            if pair && agree {
                let refs: Vec<Estimate> = rigs.iter().map(|(_, e)| *e).collect();
                if let Some(reference) = combine(&refs) {
                    out.vote = if chi_pair(est, reference) > threshold {
                        ContradictionVote::Contradicted
                    } else {
                        ContradictionVote::Supported
                    };
                    out.rigs = rigs.iter().map(|(r, _)| r.source.clone()).collect();
                    out.rigs.sort();
                }
            }
            out
        })
        .collect()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use ContradictionVote::{Abstain, Contradicted, Supported};

    /// C21's placeholder variance for a presence reading.
    pub(crate) const VAR: f64 = 0.04;

    pub(crate) fn input(source: &str, value: f64, groups: &[&str]) -> GuardInput {
        GuardInput {
            source: source.into(),
            scope: "presence/kitchen".into(),
            estimate: Estimate::new(value, VAR).unwrap(),
            t_ms: 1_000,
            common_causes: groups
                .iter()
                .map(|g| CommonCause::parse_short(g).unwrap())
                .collect(),
            trusted: true,
            synthetic: false,
            vote_blocked: false,
            health: SourceHealth::Nominal,
        }
    }

    /// Target `csi-1` plus two independent rigs that agree with each other.
    pub(crate) fn scene(target: f64) -> Vec<GuardInput> {
        vec![
            input("csi-1", target, &["tx:router-lab", "board:c6-11"]),
            input("radar-1", 0.9, &["board:venq-01"]),
            input("tof-1", 0.85, &["board:pi-02"]),
        ]
    }

    fn vote_of(v: &[VoteRecord], s: &str) -> ContradictionVote {
        v.iter().find(|r| r.source == s).unwrap().vote
    }

    fn none() -> BTreeSet<String> {
        BTreeSet::new()
    }

    #[test]
    fn contradicted_source_is_voted_contradicted_with_its_rigs() {
        let v = leave_one_out_votes(&scene(0.0), &none(), DEFAULT_CHI2_THRESHOLD);
        let r = v.iter().find(|r| r.source == "csi-1").unwrap();
        assert_eq!(r.vote, Contradicted);
        assert_eq!(r.rigs, vec!["radar-1".to_string(), "tof-1".to_string()]);
    }

    #[test]
    fn agreeing_sources_are_supported() {
        let v = leave_one_out_votes(&scene(0.88), &none(), DEFAULT_CHI2_THRESHOLD);
        assert!(v.iter().all(|r| r.vote == Supported), "{v:?}");
    }

    #[test]
    fn chi_square_overrides_a_sign_disagreement() {
        // From eb2afdb2: 0.25 vs rigs 0.9/0.85 sits on the other side of 0.5,
        // so a sign test says contradicted, but chi-square is about 6.5 <= 9.
        let v = leave_one_out_votes(&scene(0.25), &none(), DEFAULT_CHI2_THRESHOLD);
        assert_eq!(vote_of(&v, "csi-1"), Supported);
        let reference = combine(&[
            Estimate::new(0.9, VAR).unwrap(),
            Estimate::new(0.85, VAR).unwrap(),
        ])
        .unwrap();
        let chi = chi_pair(Estimate::new(0.25, VAR).unwrap(), reference);
        assert!((chi - 6.51).abs() < 0.05, "chi {chi}");
    }

    #[test]
    fn two_sources_never_vote() {
        let mut s = scene(0.0);
        s.pop();
        let v = leave_one_out_votes(&s, &none(), DEFAULT_CHI2_THRESHOLD);
        assert!(v.iter().all(|r| r.vote == Abstain));
    }

    #[test]
    fn shared_common_cause_and_untagged_rigs_abstain() {
        // A rig on the target's transmitter is not a rig.
        let mut s = scene(0.0);
        s[1].common_causes
            .push(CommonCause::parse_short("tx:router-lab").unwrap());
        assert_eq!(
            vote_of(&leave_one_out_votes(&s, &none(), 9.0), "csi-1"),
            Abstain
        );
        // Rigs that share a board with each other are not an independent pair.
        let mut s = scene(0.0);
        s[2].common_causes = s[1].common_causes.clone();
        assert_eq!(
            vote_of(&leave_one_out_votes(&s, &none(), 9.0), "csi-1"),
            Abstain
        );
        // An untagged rig is never independent.
        let mut s = scene(0.0);
        s[2].common_causes.clear();
        assert_eq!(
            vote_of(&leave_one_out_votes(&s, &none(), 9.0), "csi-1"),
            Abstain
        );
    }

    #[test]
    fn rigs_that_disagree_with_each_other_abstain() {
        let mut s = scene(0.0);
        s[2].estimate = Estimate::new(0.0, VAR).unwrap();
        s.push(input("ble-1", 0.9, &["board:ble-03"]));
        assert_eq!(
            vote_of(&leave_one_out_votes(&s, &none(), 9.0), "csi-1"),
            Abstain
        );
    }

    #[test]
    fn no_verdict_untrusted_synthetic_and_blocked_fail_closed() {
        for f in [
            (|i: &mut GuardInput| i.health = SourceHealth::NoVerdict) as fn(&mut GuardInput),
            |i| i.health = SourceHealth::Unknown,
            |i| i.trusted = false,
            |i| i.synthetic = true,
            |i| i.vote_blocked = true,
        ] {
            // As a target: abstains.
            let mut s = scene(0.0);
            f(&mut s[0]);
            assert_eq!(
                vote_of(&leave_one_out_votes(&s, &none(), 9.0), "csi-1"),
                Abstain
            );
            // As a rig: the target loses its independent pair.
            let mut s = scene(0.0);
            f(&mut s[1]);
            assert_eq!(
                vote_of(&leave_one_out_votes(&s, &none(), 9.0), "csi-1"),
                Abstain
            );
        }
    }

    #[test]
    fn degraded_may_be_a_target_but_not_a_rig() {
        let mut s = scene(0.0);
        s[0].health = SourceHealth::Degraded;
        assert_eq!(
            vote_of(&leave_one_out_votes(&s, &none(), 9.0), "csi-1"),
            Contradicted
        );
        let mut s = scene(0.0);
        s[1].health = SourceHealth::Degraded;
        assert_eq!(
            vote_of(&leave_one_out_votes(&s, &none(), 9.0), "csi-1"),
            Abstain
        );
    }

    #[test]
    fn latched_sources_are_voted_on_but_are_never_rigs() {
        let latched: BTreeSet<String> = ["csi-1".to_string()].into();
        assert_eq!(
            vote_of(&leave_one_out_votes(&scene(0.0), &latched, 9.0), "csi-1"),
            Contradicted
        );
        let latched: BTreeSet<String> = ["radar-1".to_string()].into();
        assert_eq!(
            vote_of(&leave_one_out_votes(&scene(0.0), &latched, 9.0), "csi-1"),
            Abstain
        );
    }

    #[test]
    fn duplicates_other_scopes_and_bad_estimates_abstain() {
        let mut s = scene(0.0);
        s.push(input("csi-1", 0.1, &["board:c6-11"]));
        assert!(
            leave_one_out_votes(&s, &none(), 9.0)
                .iter()
                .filter(|r| r.source == "csi-1")
                .all(|r| r.vote == Abstain)
        );
        let mut s = scene(0.0);
        s[1].scope = "presence/hall".into();
        assert_eq!(
            vote_of(&leave_one_out_votes(&s, &none(), 9.0), "csi-1"),
            Abstain
        );
        let mut s = scene(0.0);
        s[0].estimate = Estimate {
            value: f64::NAN,
            variance: VAR,
        };
        assert_eq!(
            vote_of(&leave_one_out_votes(&s, &none(), 9.0), "csi-1"),
            Abstain
        );
        assert!(Estimate::new(1.0, 0.0).is_none());
    }

    #[test]
    fn a_bad_threshold_falls_back_to_the_default() {
        for t in [f64::NAN, 0.0, -1.0, f64::INFINITY] {
            assert_eq!(
                vote_of(&leave_one_out_votes(&scene(0.25), &none(), t), "csi-1"),
                Supported
            );
            assert_eq!(
                vote_of(&leave_one_out_votes(&scene(0.0), &none(), t), "csi-1"),
                Contradicted
            );
        }
    }
}
