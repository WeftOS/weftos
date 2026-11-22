//! Tracker configuration, the M-of-N voting policy and their validation.
//!
//! Every default is EMPIRICAL DEFAULT: report it with each decision (ADR-302 section 3 wording).

use core::num::NonZeroUsize;
use core::time::Duration;
use std::collections::BTreeMap;

use crate::error::{ConfigError, VotingPolicyError};
use crate::ids::SensorClass;

/// Default innovation and rig-agreement gate (reduced chi2). Strict `>` contradicts.
pub const DEFAULT_CHI2_GATE: f64 = 9.0;
/// Default enter window.
pub const DEFAULT_ENTER_WINDOW: Duration = Duration::from_secs(300);
/// Default minimum eligible ticks in a window.
pub const DEFAULT_MIN_ELIGIBLE: u32 = 20;
/// Default contradicted fraction that enters Persistent.
pub const DEFAULT_P_ENTER: f64 = 0.5;
/// Default contradicted fraction at or below which Persistent may exit.
pub const DEFAULT_P_EXIT: f64 = 0.1;
/// Default bucket count per window.
pub const DEFAULT_BUCKETS: u32 = 5;
/// Default minimum buckets that must hold evidence.
pub const DEFAULT_MIN_BUCKETS: u32 = 3;
/// Default recover window.
pub const DEFAULT_RECOVER_WINDOW: Duration = Duration::from_secs(600);
/// Default fan-out limit: a rig contradicting more than this many
/// common-cause groups of sensors is suspended.
pub const DEFAULT_MAX_FANOUT: u32 = 2;
/// Default correlation above which a rig pair is demoted to one rig.
pub const DEFAULT_RHO_MAX: f64 = 0.8;
/// Default correlation below which a demoted pair is restored.
pub const DEFAULT_RHO_RELEASE: f64 = 0.6;
/// Default paired ticks needed before a correlation decision.
pub const DEFAULT_RHO_MIN_PAIRS: u32 = 30;
/// Default number of buckets a vote may arrive late and still be counted.
pub const DEFAULT_MAX_LATE_BUCKETS: u32 = 1;
/// Default residual ring length per rig pair.
pub const DEFAULT_RESIDUAL_RING: u32 = 256;
/// Default eligible ticks needed to fail probation.
pub const DEFAULT_PROBATION_MIN_ELIGIBLE: u32 = 20;
/// Default tolerance for a vote stamped ahead of the tracker clock: one enter-window bucket
/// (the default 300 s enter window over 5 buckets).
pub const DEFAULT_MAX_FUTURE_SKEW: Duration = Duration::from_secs(60);
/// Default time a restored lane may stay silent before it expires.
pub const DEFAULT_RESTORED_LANE_EXPIRY: Duration = Duration::from_secs(3600);
/// Default cap on per-lane per-tick rig history (memory stays O(1) per lane).
pub const DEFAULT_PER_TICK_HISTORY_CAP: u32 = 4096;

/// One voting rule: with at least `min_groups` independent producer groups, `required` must agree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VotingRule {
    /// Smallest group count this rule applies to.
    pub min_groups: usize,
    /// How many groups must agree.
    pub required: usize,
}

/// An M-of-N policy: the rule with the largest `min_groups <= N` gives M, clamped to N.
///
/// Policy is operator data, never a constant in the voting code: [`TrackerConfig`] holds one global
/// default and an optional override per [`SensorClass`]. A single global default is enough for v1.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VotingPolicy {
    rules: Vec<VotingRule>,
    group_floor: Option<NonZeroUsize>,
}

impl VotingPolicy {
    /// Validates and wraps `rules`.
    ///
    /// # Errors
    /// Returns [`VotingPolicyError`] when the list is empty, a `min_groups` or `required` is 0,
    /// `required > min_groups`, or `min_groups` does not strictly increase.
    pub fn new(rules: Vec<VotingRule>) -> Result<Self, VotingPolicyError> {
        if rules.is_empty() {
            return Err(VotingPolicyError::Empty);
        }
        for rule in &rules {
            if rule.min_groups == 0 {
                return Err(VotingPolicyError::ZeroMinGroups);
            }
            if rule.required == 0 {
                return Err(VotingPolicyError::ZeroRequired {
                    min_groups: rule.min_groups,
                });
            }
            if rule.required > rule.min_groups {
                return Err(VotingPolicyError::RequiredExceedsMinGroups {
                    min_groups: rule.min_groups,
                    required: rule.required,
                });
            }
        }
        for pair in rules.windows(2) {
            if pair[1].min_groups <= pair[0].min_groups {
                return Err(VotingPolicyError::NotStrictlyIncreasing {
                    previous: pair[0].min_groups,
                    next: pair[1].min_groups,
                });
            }
        }
        Ok(Self {
            rules,
            group_floor: None,
        })
    }

    /// Sets a group floor: the smallest number of independent groups the class is expected to
    /// have. A sensor with at least one but fewer groups is flagged as below the floor
    /// ([`SensorVerdict::below_group_floor`](crate::SensorVerdict::below_group_floor), the
    /// `below_group_floor` record flag and the `sensor-health:below-group-floor` reading tag).
    /// The flag is warning-grade: it never changes health or disposition. A policy has no floor
    /// by default, so a class served by one group (a six-microphone array on one mount) is valid.
    #[must_use]
    pub fn with_group_floor(mut self, floor: NonZeroUsize) -> Self {
        self.group_floor = Some(floor);
        self
    }

    /// The group floor, if one is set.
    #[must_use]
    pub fn group_floor(&self) -> Option<NonZeroUsize> {
        self.group_floor
    }

    /// The rules, in increasing `min_groups` order.
    #[must_use]
    pub fn rules(&self) -> &[VotingRule] {
        &self.rules
    }

    /// How many of `n_groups` independent groups must agree. Zero groups need zero. When
    /// `n_groups` is below every rule's `min_groups` the first rule applies. The result never
    /// exceeds `n_groups`.
    #[must_use]
    pub fn required_for(&self, n_groups: usize) -> usize {
        if n_groups == 0 {
            return 0;
        }
        let rule = self
            .rules
            .iter()
            .rev()
            .find(|rule| rule.min_groups <= n_groups)
            .or_else(|| self.rules.first());
        rule.map_or(1, |rule| rule.required).min(n_groups)
    }
}

impl Default for VotingPolicy {
    /// `{1, 1}` and `{3, 2}`: one-out-of-N up to two groups, two-out-of-N from three.
    fn default() -> Self {
        Self {
            rules: vec![
                VotingRule {
                    min_groups: 1,
                    required: 1,
                },
                VotingRule {
                    min_groups: 3,
                    required: 2,
                },
            ],
            group_floor: None,
        }
    }
}

/// Validated tracker settings. Build with [`TrackerConfig::builder`].
#[derive(Debug, Clone, PartialEq)]
pub struct TrackerConfig {
    chi2_gate: f64,
    enter_window: Duration,
    min_eligible: u32,
    p_enter: f64,
    p_exit: f64,
    buckets: u32,
    min_buckets: u32,
    recover_window: Duration,
    max_fanout: u32,
    rho_max: f64,
    rho_release: f64,
    rho_min_pairs: u32,
    max_late_buckets: u32,
    residual_ring: u32,
    probation_min_eligible: u32,
    per_tick_history_cap: u32,
    max_future_skew: Duration,
    restored_lane_expiry: Duration,
    default_policy: VotingPolicy,
    class_policies: BTreeMap<SensorClass, VotingPolicy>,
}

macro_rules! accessors {
    ($($name:ident: $ty:ty),* $(,)?) => {
        $(
            /// The configured value (see the matching `DEFAULT_*` constant).
            #[must_use]
            pub fn $name(&self) -> $ty {
                self.$name
            }
        )*
    };
}

impl TrackerConfig {
    /// A builder holding the defaults.
    #[must_use]
    pub fn builder() -> TrackerConfigBuilder {
        TrackerConfigBuilder::default()
    }

    accessors! {
        chi2_gate: f64, enter_window: Duration, min_eligible: u32, p_enter: f64, p_exit: f64,
        buckets: u32, min_buckets: u32, recover_window: Duration, max_fanout: u32, rho_max: f64,
        rho_release: f64, rho_min_pairs: u32, max_late_buckets: u32, residual_ring: u32,
        probation_min_eligible: u32, per_tick_history_cap: u32, max_future_skew: Duration,
        restored_lane_expiry: Duration,
    }

    /// The policy for sensors of `class`, or the default policy when the class has none.
    #[must_use]
    pub fn policy_for(&self, class: &SensorClass) -> &VotingPolicy {
        self.class_policies
            .get(class)
            .unwrap_or(&self.default_policy)
    }

    /// The default voting policy.
    #[must_use]
    pub fn default_policy(&self) -> &VotingPolicy {
        &self.default_policy
    }
}

impl Default for TrackerConfig {
    fn default() -> Self {
        TrackerConfigBuilder::default().into_config()
    }
}

/// Builder for [`TrackerConfig`]; [`TrackerConfigBuilder::build`] validates every setting.
#[derive(Debug, Clone)]
pub struct TrackerConfigBuilder {
    inner: TrackerConfig,
}

impl Default for TrackerConfigBuilder {
    fn default() -> Self {
        Self {
            inner: TrackerConfig {
                chi2_gate: DEFAULT_CHI2_GATE,
                enter_window: DEFAULT_ENTER_WINDOW,
                min_eligible: DEFAULT_MIN_ELIGIBLE,
                p_enter: DEFAULT_P_ENTER,
                p_exit: DEFAULT_P_EXIT,
                buckets: DEFAULT_BUCKETS,
                min_buckets: DEFAULT_MIN_BUCKETS,
                recover_window: DEFAULT_RECOVER_WINDOW,
                max_fanout: DEFAULT_MAX_FANOUT,
                rho_max: DEFAULT_RHO_MAX,
                rho_release: DEFAULT_RHO_RELEASE,
                rho_min_pairs: DEFAULT_RHO_MIN_PAIRS,
                max_late_buckets: DEFAULT_MAX_LATE_BUCKETS,
                residual_ring: DEFAULT_RESIDUAL_RING,
                probation_min_eligible: DEFAULT_PROBATION_MIN_ELIGIBLE,
                per_tick_history_cap: DEFAULT_PER_TICK_HISTORY_CAP,
                max_future_skew: DEFAULT_MAX_FUTURE_SKEW,
                restored_lane_expiry: DEFAULT_RESTORED_LANE_EXPIRY,
                default_policy: VotingPolicy::default(),
                class_policies: BTreeMap::new(),
            },
        }
    }
}

macro_rules! setters {
    ($($name:ident: $ty:ty),* $(,)?) => {
        $(
            /// Sets the value; validated by `build`.
            pub fn $name(&mut self, value: $ty) -> &mut Self {
                self.inner.$name = value;
                self
            }
        )*
    };
}

impl TrackerConfigBuilder {
    setters! {
        chi2_gate: f64, enter_window: Duration, min_eligible: u32, p_enter: f64, p_exit: f64,
        buckets: u32, min_buckets: u32, recover_window: Duration, max_fanout: u32, rho_max: f64,
        rho_release: f64, rho_min_pairs: u32, max_late_buckets: u32, residual_ring: u32,
        probation_min_eligible: u32, per_tick_history_cap: u32, max_future_skew: Duration,
        restored_lane_expiry: Duration,
    }

    /// Sets the policy used by classes without their own.
    pub fn default_policy(&mut self, policy: VotingPolicy) -> &mut Self {
        self.inner.default_policy = policy;
        self
    }

    /// Sets the policy for one sensor class.
    pub fn class_policy(&mut self, class: SensorClass, policy: VotingPolicy) -> &mut Self {
        self.inner.class_policies.insert(class, policy);
        self
    }

    fn into_config(self) -> TrackerConfig {
        self.inner
    }

    /// Validates and returns the configuration.
    ///
    /// # Errors
    /// Returns [`ConfigError`] for a non-finite float, a probability outside `[0, 1]`,
    /// `p_exit >= p_enter`, `chi2_gate <= 0`, a zero count or window, `min_buckets > buckets`,
    /// `recover_window < 2 x enter_window`, `rho_min_pairs > residual_ring`, or rho settings outside `0 < rho_release < rho_max <= 1`.
    /// `max_future_skew` and `restored_lane_expiry` must be non-zero, and `restored_lane_expiry`
    /// at least `recover_window`.
    pub fn build(&self) -> Result<TrackerConfig, ConfigError> {
        let c = &self.inner;
        for (field, value) in [
            ("chi2_gate", c.chi2_gate),
            ("p_enter", c.p_enter),
            ("p_exit", c.p_exit),
            ("rho_max", c.rho_max),
            ("rho_release", c.rho_release),
        ] {
            if !value.is_finite() {
                return Err(ConfigError::NonFinite { field });
            }
        }
        if c.chi2_gate <= 0.0 {
            return Err(ConfigError::Chi2GateNotPositive);
        }
        for (field, value) in [("p_enter", c.p_enter), ("p_exit", c.p_exit)] {
            if !(0.0..=1.0).contains(&value) {
                return Err(ConfigError::ProbabilityOutOfRange { field });
            }
        }
        if c.p_exit >= c.p_enter {
            return Err(ConfigError::ExitNotBelowEnter);
        }
        for (field, value) in [
            ("min_eligible", c.min_eligible),
            ("buckets", c.buckets),
            ("min_buckets", c.min_buckets),
            ("max_fanout", c.max_fanout),
            ("rho_min_pairs", c.rho_min_pairs),
            ("residual_ring", c.residual_ring),
            ("probation_min_eligible", c.probation_min_eligible),
            ("per_tick_history_cap", c.per_tick_history_cap),
        ] {
            if value == 0 {
                return Err(ConfigError::Zero { field });
            }
        }
        if c.enter_window.is_zero() {
            return Err(ConfigError::Zero {
                field: "enter_window",
            });
        }
        if c.max_future_skew.is_zero() {
            return Err(ConfigError::Zero {
                field: "max_future_skew",
            });
        }
        if c.restored_lane_expiry.is_zero() {
            return Err(ConfigError::Zero {
                field: "restored_lane_expiry",
            });
        }
        if c.rho_min_pairs > c.residual_ring {
            return Err(ConfigError::RhoMinPairsExceedRing {
                rho_min_pairs: c.rho_min_pairs,
                residual_ring: c.residual_ring,
            });
        }
        if c.min_buckets > c.buckets {
            return Err(ConfigError::MinBucketsExceedBuckets {
                min_buckets: c.min_buckets,
                buckets: c.buckets,
            });
        }
        if c.recover_window < c.enter_window.saturating_mul(2) {
            return Err(ConfigError::RecoverWindowTooShort);
        }
        if c.restored_lane_expiry < c.recover_window {
            return Err(ConfigError::RestoredExpiryBeforeRecoverWindow);
        }
        if !(c.rho_release > 0.0 && c.rho_release < c.rho_max && c.rho_max <= 1.0) {
            return Err(ConfigError::RhoOrder);
        }
        Ok(c.clone())
    }
}
