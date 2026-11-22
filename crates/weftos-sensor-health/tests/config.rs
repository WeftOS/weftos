//! Tracker configuration and the M-of-N voting policy.

use std::time::Duration;
use weftos_sensor_health::{
    ConfigError, SensorClass, TrackerConfig, VotingPolicy, VotingPolicyError, VotingRule,
};

fn rule(min_groups: usize, required: usize) -> VotingRule {
    VotingRule {
        min_groups,
        required,
    }
}

#[test]
fn defaults_match_card_values() {
    let c = TrackerConfig::default();
    assert_eq!(c.enter_window(), Duration::from_secs(300));
    assert_eq!(c.recover_window(), Duration::from_secs(600));
    assert_eq!(c.min_eligible(), 20);
    assert_eq!(c.p_enter(), 0.5);
    assert_eq!(c.p_exit(), 0.1);
    assert_eq!((c.buckets(), c.min_buckets()), (5, 3));
    assert_eq!(c.chi2_gate(), 9.0);
    assert_eq!(c.max_fanout(), 2);
    assert_eq!(c.rho_max(), 0.8);
    assert_eq!(c.rho_release(), 0.6);
    assert_eq!(c.rho_min_pairs(), 30);
    assert_eq!(c.max_late_buckets(), 1);
    assert_eq!(c.residual_ring(), 256);
    assert_eq!(c.probation_min_eligible(), 20);
    assert_eq!(c.per_tick_history_cap(), 4096);
    assert_eq!(c.default_policy(), &VotingPolicy::default());
    assert_eq!(TrackerConfig::builder().build().unwrap(), c);
}

#[test]
fn config_rejects_p_exit_ge_p_enter() {
    for exit in [0.5, 0.7] {
        assert_eq!(
            TrackerConfig::builder().p_exit(exit).build(),
            Err(ConfigError::ExitNotBelowEnter)
        );
    }
}

#[test]
fn config_rejects_nan_and_infinity() {
    assert!(matches!(
        TrackerConfig::builder().p_enter(f64::NAN).build(),
        Err(ConfigError::NonFinite { field: "p_enter" })
    ));
    assert!(matches!(
        TrackerConfig::builder().chi2_gate(f64::INFINITY).build(),
        Err(ConfigError::NonFinite { .. })
    ));
    assert!(matches!(
        TrackerConfig::builder().rho_max(f64::NAN).build(),
        Err(ConfigError::NonFinite { .. })
    ));
}

#[test]
fn config_rejects_probabilities_out_of_range_and_bad_gate() {
    assert!(matches!(
        TrackerConfig::builder().p_enter(1.5).build(),
        Err(ConfigError::ProbabilityOutOfRange { .. })
    ));
    assert!(matches!(
        TrackerConfig::builder().p_exit(-0.1).build(),
        Err(ConfigError::ProbabilityOutOfRange { .. })
    ));
    assert_eq!(
        TrackerConfig::builder().chi2_gate(0.0).build(),
        Err(ConfigError::Chi2GateNotPositive)
    );
}

#[test]
fn config_rejects_recover_lt_twice_window() {
    let mut b = TrackerConfig::builder();
    b.recover_window(Duration::from_secs(599));
    assert_eq!(b.build(), Err(ConfigError::RecoverWindowTooShort));
    b.recover_window(Duration::from_secs(600));
    assert!(b.build().is_ok());
}

#[test]
fn config_rejects_min_buckets_gt_buckets() {
    assert!(matches!(
        TrackerConfig::builder().min_buckets(6).build(),
        Err(ConfigError::MinBucketsExceedBuckets {
            min_buckets: 6,
            buckets: 5
        })
    ));
}

#[test]
fn config_rejects_zero_counts_and_windows() {
    assert!(matches!(
        TrackerConfig::builder().min_eligible(0).build(),
        Err(ConfigError::Zero {
            field: "min_eligible"
        })
    ));
    assert!(matches!(
        TrackerConfig::builder().buckets(0).build(),
        Err(ConfigError::Zero { field: "buckets" })
    ));
    assert!(matches!(
        TrackerConfig::builder().min_buckets(0).build(),
        Err(ConfigError::Zero {
            field: "min_buckets"
        })
    ));
    assert!(matches!(
        TrackerConfig::builder().per_tick_history_cap(0).build(),
        Err(ConfigError::Zero { .. })
    ));
    assert!(matches!(
        TrackerConfig::builder().probation_min_eligible(0).build(),
        Err(ConfigError::Zero { .. })
    ));
    assert!(matches!(
        TrackerConfig::builder()
            .enter_window(Duration::ZERO)
            .build(),
        Err(ConfigError::Zero { .. })
    ));
}

#[test]
fn config_rejects_rho_release_ge_rho_max() {
    assert_eq!(
        TrackerConfig::builder().rho_release(0.8).build(),
        Err(ConfigError::RhoOrder)
    );
    assert_eq!(
        TrackerConfig::builder().rho_release(0.0).build(),
        Err(ConfigError::RhoOrder)
    );
    assert_eq!(
        TrackerConfig::builder().rho_max(1.1).build(),
        Err(ConfigError::RhoOrder)
    );
}

#[test]
fn default_policy_thresholds() {
    let p = VotingPolicy::default();
    assert_eq!(p.required_for(0), 0);
    assert_eq!(p.required_for(1), 1);
    assert_eq!(p.required_for(2), 1);
    assert_eq!(p.required_for(3), 2);
    assert_eq!(p.required_for(5), 2);
    assert_eq!(p.required_for(100), 2);
}

#[test]
fn required_is_clamped_to_group_count() {
    // min_groups 2 with required 2, asked with a single group: clamp to 1, not 2.
    let p = VotingPolicy::new(vec![rule(2, 2)]).unwrap();
    assert_eq!(p.required_for(1), 1);
    assert_eq!(p.required_for(2), 2);
    assert_eq!(p.required_for(9), 2);
}

#[test]
fn policy_picks_largest_min_groups_not_above_n() {
    let p = VotingPolicy::new(vec![rule(1, 1), rule(3, 2), rule(6, 4)]).unwrap();
    let got: Vec<usize> = (1..=8).map(|n| p.required_for(n)).collect();
    assert_eq!(got, vec![1, 1, 2, 2, 2, 4, 4, 4]);
}

#[test]
fn policy_validation_errors() {
    assert_eq!(VotingPolicy::new(vec![]), Err(VotingPolicyError::Empty));
    assert_eq!(
        VotingPolicy::new(vec![rule(0, 1)]),
        Err(VotingPolicyError::ZeroMinGroups)
    );
    assert_eq!(
        VotingPolicy::new(vec![rule(2, 0)]),
        Err(VotingPolicyError::ZeroRequired { min_groups: 2 })
    );
    assert_eq!(
        VotingPolicy::new(vec![rule(2, 3)]),
        Err(VotingPolicyError::RequiredExceedsMinGroups {
            min_groups: 2,
            required: 3
        })
    );
    assert_eq!(
        VotingPolicy::new(vec![rule(1, 1), rule(1, 1)]),
        Err(VotingPolicyError::NotStrictlyIncreasing {
            previous: 1,
            next: 1
        })
    );
    assert_eq!(
        VotingPolicy::new(vec![rule(3, 2), rule(2, 2)]),
        Err(VotingPolicyError::NotStrictlyIncreasing {
            previous: 3,
            next: 2
        })
    );
}

#[test]
fn per_class_policy_overrides_default() {
    let safety = SensorClass::new("safety").unwrap();
    let strict = VotingPolicy::new(vec![rule(1, 1), rule(2, 2)]).unwrap();
    let cfg = TrackerConfig::builder()
        .class_policy(safety.clone(), strict.clone())
        .build()
        .unwrap();
    assert_eq!(cfg.policy_for(&safety), &strict);
    assert_eq!(
        cfg.policy_for(&SensorClass::new("co2").unwrap()),
        &VotingPolicy::default()
    );
    assert_eq!(cfg.policy_for(&safety).required_for(2), 2);
}

#[test]
fn bad_policy_is_rejected_by_policy_constructor_not_config() {
    // A TrackerConfig can only hold validated policies; ConfigError::Policy wraps the error type.
    let err: ConfigError = VotingPolicyError::Empty.into();
    assert_eq!(err, ConfigError::Policy(VotingPolicyError::Empty));
}
