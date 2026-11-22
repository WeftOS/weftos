//! Fan-out suspension and rig-pair correlation.

mod common;

use common::g;
use core::time::Duration;
use rand::rngs::StdRng;
use rand::{Rng, SeedableRng};
use weftos_sensor_health::{
    CorrelationEffect, CorrelationMonitor, FanoutEffect, FanoutMonitor, IndependenceGroups,
    IndependenceMap, ItemTags, RigResidual, SensorId, TagTrust, UnixMillis,
};

fn id(s: &str) -> SensorId {
    SensorId::new(s).unwrap()
}

const ENTER: Duration = Duration::from_secs(300);
const RECOVER: Duration = Duration::from_secs(600);

fn t(secs: i64) -> UnixMillis {
    UnixMillis::new(secs * 1000)
}

fn tagged(items: &[(&str, &[&str])]) -> IndependenceMap<SensorId> {
    let v: Vec<(SensorId, ItemTags)> = items
        .iter()
        .map(|(n, tags)| (id(n), ItemTags::parse(tags, TagTrust::Enrolled).unwrap()))
        .collect();
    IndependenceMap::from_items(&v)
}

#[test]
fn rig_contradicting_three_sensors_is_suspended_and_flagged() {
    let mut m = FanoutMonitor::new(2);
    let rig = id("rig");
    assert!(
        m.record_contradiction(&rig, &id("s1"), g("s1"), t(0), ENTER)
            .is_none()
    );
    assert!(
        m.record_contradiction(&rig, &id("s2"), g("s2"), t(10), ENTER)
            .is_none()
    );
    let fx = m.record_contradiction(&rig, &id("s3"), g("s3"), t(20), ENTER);
    assert_eq!(fx, Some(FanoutEffect::RigSuspended { rig: rig.clone() }));
    assert!(m.is_suspended(&rig));
    assert_eq!(m.suspended_rigs(), vec![rig.clone()]);
    // already suspended: no second effect
    assert!(
        m.record_contradiction(&rig, &id("s4"), g("s4"), t(30), ENTER)
            .is_none()
    );
}

#[test]
fn rig_contradicting_two_sensors_is_not() {
    let mut m = FanoutMonitor::new(2);
    let rig = id("rig");
    for (i, s) in ["s1", "s2", "s1", "s2", "s1"].iter().enumerate() {
        assert!(
            m.record_contradiction(&rig, &id(s), g(s), t(i as i64), ENTER)
                .is_none()
        );
    }
    assert!(!m.is_suspended(&rig));
    assert_eq!(m.fanout_count(&rig, t(10), ENTER), 2);
}

#[test]
fn fanout_window_is_enter_window() {
    let mut m = FanoutMonitor::new(2);
    let rig = id("rig");
    m.record_contradiction(&rig, &id("s1"), g("s1"), t(0), ENTER);
    m.record_contradiction(&rig, &id("s2"), g("s2"), t(100), ENTER);
    // s3 arrives after s1 has aged out of the 300 s window: only 2 distinct inside it.
    assert!(
        m.record_contradiction(&rig, &id("s3"), g("s3"), t(301), ENTER)
            .is_none()
    );
    assert!(!m.is_suspended(&rig));
    // inside the window it would have suspended
    let mut n = FanoutMonitor::new(2);
    n.record_contradiction(&rig, &id("s1"), g("s1"), t(0), ENTER);
    n.record_contradiction(&rig, &id("s2"), g("s2"), t(100), ENTER);
    assert!(
        n.record_contradiction(&rig, &id("s3"), g("s3"), t(299), ENTER)
            .is_some()
    );
}

#[test]
fn suspended_rig_votes_downgrade_when_fewer_than_two_independent_rigs_remain() {
    let mut m = FanoutMonitor::new(0);
    m.record_contradiction(&id("r1"), &id("s"), g("s"), t(0), ENTER);
    let map = tagged(&[
        ("r1", &["common-cause:board:a"]),
        ("r2", &["common-cause:board:b"]),
    ]);
    let screen = m.screen_rigs(&[id("r1"), id("r2")], &map);
    assert_eq!(screen.remaining, vec![id("r2")]);
    assert_eq!(screen.removed, vec![id("r1")]);
    assert!(!screen.corroborated);
}

#[test]
fn suspended_rig_removed_but_two_others_still_valid_vote_stands() {
    let mut m = FanoutMonitor::new(0);
    m.record_contradiction(&id("r1"), &id("s"), g("s"), t(0), ENTER);
    let map = tagged(&[
        ("r1", &["common-cause:board:a"]),
        ("r2", &["common-cause:board:b"]),
        ("r3", &["common-cause:board:c"]),
    ]);
    let screen = m.screen_rigs(&[id("r1"), id("r2"), id("r3")], &map);
    assert_eq!(screen.remaining, vec![id("r2"), id("r3")]);
    assert!(screen.corroborated);
}

#[test]
fn remaining_rigs_sharing_a_cause_are_not_corroborated() {
    let m = FanoutMonitor::new(2);
    let map = tagged(&[
        ("r1", &["common-cause:power:x"]),
        ("r2", &["common-cause:power:x"]),
    ]);
    assert!(!m.screen_rigs(&[id("r1"), id("r2")], &map).corroborated);
}

#[test]
fn rig_released_only_when_clear_and_fanout_back_under_limit() {
    let mut m = FanoutMonitor::new(2);
    let rig = id("rig");
    for (i, s) in ["s1", "s2", "s3"].iter().enumerate() {
        m.record_contradiction(&rig, &id(s), g(s), t(i as i64), ENTER);
    }
    assert!(m.is_suspended(&rig));
    // not clear: never
    assert!(
        m.try_release(&rig, false, t(5000), ENTER, RECOVER)
            .is_none()
    );
    // clear but recover window since last over (t=2) not yet elapsed
    assert!(m.try_release(&rig, true, t(500), ENTER, RECOVER).is_none());
    // clear, entries aged out, full recover window elapsed
    let fx = m.try_release(&rig, true, t(2 + 600), ENTER, RECOVER);
    assert_eq!(fx, Some(FanoutEffect::RigReleased { rig: rig.clone() }));
    assert!(!m.is_suspended(&rig));
}

#[test]
fn release_blocked_while_fanout_count_still_over_limit() {
    let mut m = FanoutMonitor::new(2);
    let rig = id("rig");
    for (i, s) in ["s1", "s2", "s3"].iter().enumerate() {
        m.record_contradiction(&rig, &id(s), g(s), t(i as i64), ENTER);
    }
    // a huge recover window would pass, but the count is still 3 inside a wide enter window
    let wide = Duration::from_secs(10_000);
    assert!(
        m.try_release(&rig, true, t(100), wide, Duration::ZERO)
            .is_none()
    );
    assert!(m.is_suspended(&rig));
}

#[test]
fn fanout_memory_is_bounded() {
    let mut m = FanoutMonitor::new(1_000_000);
    let rig = id("rig");
    for i in 0..5000 {
        m.record_contradiction(
            &rig,
            &id(&format!("s{i}")),
            g(&format!("s{i}")),
            t(0),
            ENTER,
        );
    }
    assert!(m.fanout_count(&rig, t(0), ENTER) <= weftos_sensor_health::fanout::MAX_SENSORS_PER_RIG);
}

// ---- correlation ----

fn monitor() -> CorrelationMonitor {
    CorrelationMonitor::new(0.8, 0.6, 30, 256)
}

fn gauss(rng: &mut StdRng) -> f64 {
    let (u1, u2): (f64, f64) = (rng.gen_range(1e-12..1.0), rng.r#gen());
    (-2.0 * u1.ln()).sqrt() * (core::f64::consts::TAU * u2).cos()
}

/// Feeds `n` samples with the target correlation `rho` (y = rho x + sqrt(1-rho^2) noise).
fn feed(
    m: &mut CorrelationMonitor,
    rng: &mut StdRng,
    rho: f64,
    n: usize,
) -> Vec<CorrelationEffect> {
    let mut out = Vec::new();
    for _ in 0..n {
        let x = gauss(rng);
        let y = rho * x + (1.0 - rho * rho).sqrt() * gauss(rng);
        out.extend(m.observe(&[RigResidual::new(id("a"), x), RigResidual::new(id("b"), y)]));
    }
    out
}

#[test]
fn correlated_rig_residuals_rho_0_85_demote_pair() {
    let mut m = monitor();
    let mut rng = StdRng::seed_from_u64(7);
    let fx = feed(&mut m, &mut rng, 0.92, 200);
    assert!(
        matches!(fx.first(), Some(CorrelationEffect::PairDemoted { .. })),
        "{fx:?}"
    );
    assert!(m.is_demoted(&id("b"), &id("a")));
    assert_eq!(m.demoted_pairs(), vec![(id("a"), id("b"))]);
}

#[test]
fn exact_rho_0_85_demotes_and_0_79_does_not() {
    // Deterministic series with an exact correlation: x alternates, y = rho x + s * z where z is
    // orthogonal to x with unit variance.
    for (rho, demoted) in [(0.85, true), (0.79, false)] {
        let mut m = monitor();
        let s = (1.0f64 - rho * rho).sqrt();
        for i in 0..60 {
            let x = if i % 2 == 0 { 1.0 } else { -1.0 };
            let z = if (i / 2) % 2 == 0 { 1.0 } else { -1.0 };
            m.push(&id("a"), &id("b"), x, rho * x + s * z);
        }
        let got = m.rho(&id("a"), &id("b")).unwrap();
        assert!((got - rho).abs() < 0.02, "rho {got}");
        assert_eq!(m.is_demoted(&id("a"), &id("b")), demoted, "rho {rho}");
    }
}

#[test]
fn rho_under_min_pairs_makes_no_decision() {
    let mut m = monitor();
    for i in 0..29 {
        let x = f64::from(i);
        assert!(m.push(&id("a"), &id("b"), x, x).is_none());
    }
    assert!(m.demoted_pairs().is_empty());
    assert!(m.rho(&id("a"), &id("b")).is_none());
    assert!(m.push(&id("a"), &id("b"), 29.0, 29.0).is_some());
}

#[test]
fn rho_release_hysteresis() {
    let mut m = monitor();
    let mut rng = StdRng::seed_from_u64(11);
    feed(&mut m, &mut rng, 0.95, 120);
    assert!(m.is_demoted(&id("a"), &id("b")));
    // between rho_release and rho_max the pair stays demoted: replace the ring with rho ~0.7
    let fx = feed(&mut m, &mut rng, 0.7, 256);
    assert!(fx.is_empty(), "no restore between 0.6 and 0.8: {fx:?}");
    assert!(m.is_demoted(&id("a"), &id("b")));
    // below 0.6: restored
    let fx = feed(&mut m, &mut rng, 0.0, 256);
    assert!(
        fx.iter()
            .any(|e| matches!(e, CorrelationEffect::PairRestored { .. })),
        "{fx:?}"
    );
    assert!(!m.is_demoted(&id("a"), &id("b")));
}

#[test]
fn zero_variance_and_nan_never_demote() {
    let mut m = monitor();
    for _ in 0..100 {
        assert!(m.push(&id("a"), &id("b"), 1.0, 1.0).is_none());
        assert!(m.push(&id("a"), &id("b"), f64::NAN, 1.0).is_none());
        assert!(m.push(&id("a"), &id("b"), 1.0, f64::INFINITY).is_none());
    }
    assert!(m.demoted_pairs().is_empty());
}

#[test]
fn demoted_pairs_feed_independence_links() {
    let mut m = monitor();
    let mut rng = StdRng::seed_from_u64(3);
    feed(&mut m, &mut rng, 0.97, 100);
    let rigs = vec![id("a"), id("b"), id("c")];
    let items: Vec<ItemTags> = vec![
        ItemTags::parse(&["common-cause:board:1"], TagTrust::Enrolled).unwrap(),
        ItemTags::parse(&["common-cause:board:2"], TagTrust::Enrolled).unwrap(),
        ItemTags::parse(&["common-cause:board:3"], TagTrust::Enrolled).unwrap(),
    ];
    let links = m.links_for(&rigs);
    assert_eq!(links, vec![(0, 1)]);
    let groups = IndependenceGroups::from_tags_linked(&items, &links);
    assert_eq!(groups.group_of(0), groups.group_of(1));
    assert_eq!(groups.distinct_groups(), 2);
}

#[test]
fn independent_noise_rigs_are_never_demoted() {
    for seed in 0..20u64 {
        let mut m = monitor();
        let mut rng = StdRng::seed_from_u64(seed);
        for _ in 0..3000 {
            let residuals: Vec<RigResidual> = ["a", "b", "c", "d"]
                .iter()
                .map(|r| RigResidual::new(id(r), gauss(&mut rng)))
                .collect();
            let fx = m.observe(&residuals);
            assert!(fx.is_empty(), "seed {seed}: {fx:?}");
        }
        assert!(m.demoted_pairs().is_empty());
    }
}
