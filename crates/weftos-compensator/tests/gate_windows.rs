//! Windowed action: Accept, PredictOnly, Reject, Recalibrate and recovery.

mod gate_common;

use gate_common::{gate, known, standard, tick_at, verdict};
use weftos_compensator::gate::{Action, Gate, GateConfig, accept_nis};
use weftos_sensor_health::Verdict;

const FAR: f64 = 40.0;

fn run(g: &mut Gate, from: i64, n: usize, step_ms: i64, target: f64) -> Vec<Action> {
    (0..n)
        .map(|k| {
            let at = from + i64::try_from(k).unwrap() * step_ms;
            g.step(&tick_at(at, 4, target), known).remove(0).action
        })
        .collect()
}

#[test]
fn accept_edges_are_the_95_percent_quantiles() {
    assert_eq!(accept_nis(1), 3.841);
    assert_eq!(accept_nis(2), 5.991);
}

#[test]
fn consistent_readings_are_accepted_at_unit_variance() {
    let mut g = gate(&standard());
    for action in run(&mut g, 0, 8, 1000, 20.3) {
        assert_eq!(action, Action::Accept);
    }
    let out = g.step(&tick_at(8000, 4, 20.3), known).remove(0);
    assert_eq!(out.variance_scale, 1.0);
}

#[test]
fn between_the_edges_is_predict_only_with_three_times_the_variance() {
    let mut g = gate(&standard());
    // residual 3.5 on S 1.58 (three rigs): reduced chi2 7.7, above 3.841 and below 9.
    let mut last = None;
    for k in 0..6 {
        last = Some(g.step(&tick_at(k * 1000, 4, 23.5), known).remove(0));
    }
    let out = last.unwrap();
    assert_eq!(out.action, Action::PredictOnly);
    assert_eq!(out.variance_scale, 3.0);
    assert!(out.windowed_reduced_chi2.unwrap() > accept_nis(1));
}

#[test]
fn a_single_spike_does_not_reject_but_the_vote_still_flags_it() {
    let mut g = gate(&standard());
    let _ = run(&mut g, 0, 5, 1000, 20.0);
    let out = g.step(&tick_at(5000, 4, FAR), known).remove(0);
    assert_eq!(verdict(&out), Verdict::Contradicted, "per-tick vote");
    assert_ne!(out.action, Action::Reject);
    assert_ne!(out.action, Action::Recalibrate);
    assert!(
        out.reduced_chi2.unwrap() > 36.0,
        "raw value is reported, the window clips it"
    );
    assert!(out.windowed_reduced_chi2.unwrap() <= 9.0);
    // the spike leaves the window and the sensor is accepted again
    let after = run(&mut g, 6000, 6, 1000, 20.0);
    assert!(after.iter().all(|a| *a != Action::Reject));
    assert_eq!(*after.last().unwrap(), Action::Accept);
}

#[test]
fn a_sustained_fault_rejects_only_once_the_window_is_full() {
    let mut g = gate(&standard());
    let actions = run(&mut g, 0, 5, 1000, FAR);
    assert!(
        actions[..4].iter().all(|a| *a != Action::Reject),
        "{actions:?}"
    );
    assert_eq!(actions[4], Action::Reject);
}

#[test]
fn recalibrate_follows_ten_seconds_in_the_reject_state() {
    let mut g = gate(&standard());
    // Reject starts at t = 4000 ms (fifth tick). Recalibrate at >= 14000 ms.
    let actions = run(&mut g, 0, 16, 1000, FAR);
    assert_eq!(actions[4], Action::Reject);
    assert_eq!(actions[13], Action::Reject, "t = 13000 ms, 9 s in");
    assert_eq!(actions[14], Action::Recalibrate, "t = 14000 ms, 10 s in");
    assert_eq!(actions[15], Action::Recalibrate);
}

#[test]
fn recalibrate_time_is_configurable() {
    let cfg = GateConfig {
        recalibrate_after_ms: 2000,
        ..GateConfig::default()
    };
    let mut g = Gate::new(&standard(), cfg).unwrap();
    let actions = run(&mut g, 0, 8, 1000, FAR);
    assert_eq!(actions[4], Action::Reject);
    assert_eq!(actions[5], Action::Reject);
    assert_eq!(actions[6], Action::Recalibrate);
}

#[test]
fn recovery_clears_reject_and_resets_the_timer() {
    let mut g = gate(&standard());
    let _ = run(&mut g, 0, 16, 1000, FAR);
    let healed = run(&mut g, 16_000, 8, 1000, 20.0);
    assert_eq!(*healed.last().unwrap(), Action::Accept);
    assert!(!healed[7..].contains(&Action::Reject));
    // a new fault starts a fresh timer: Reject, not an immediate Recalibrate
    let again = run(&mut g, 24_000, 5, 1000, FAR);
    assert!(again.iter().all(|a| *a != Action::Recalibrate), "{again:?}");
    assert_eq!(again[4], Action::Reject);
}

#[test]
fn reject_does_not_need_rigs_but_the_vote_does() {
    // Only the estimate pool exists (no tags): the window rejects, the vote stays Uncorroborated.
    let mut defs = standard();
    for d in &mut defs {
        d.tags.clear();
    }
    let mut g = gate(&defs);
    let mut last = None;
    for k in 0..5 {
        last = Some(g.step(&tick_at(k * 1000, 4, FAR), known).remove(0));
    }
    let out = last.unwrap();
    assert_eq!(out.action, Action::Reject);
    assert_eq!(verdict(&out), Verdict::Uncorroborated);
}

#[test]
fn csi_only_estimate_never_rejects() {
    let mut defs = standard();
    for d in &mut defs {
        d.tags.push("sensor-class:csi".to_owned());
    }
    let mut g = gate(&defs);
    let actions = run(&mut g, 0, 20, 1000, FAR);
    assert!(
        actions
            .iter()
            .all(|a| *a == Action::PredictOnly || *a == Action::Accept),
        "{actions:?}"
    );
}

#[test]
fn ineligible_ticks_are_not_counted_in_the_window() {
    let mut g = gate(&standard());
    let _ = run(&mut g, 0, 4, 1000, FAR);
    // an ineligible tick in the middle neither fills nor clears the window
    let mut t = tick_at(4000, 4, FAR);
    t.readings[0].flags.lag_transition = true;
    let out = g.step(&t, known).remove(0);
    assert_ne!(out.action, Action::Reject);
    let out = g.step(&tick_at(5000, 4, FAR), known).remove(0);
    assert_eq!(
        out.action,
        Action::Reject,
        "the fifth eligible tick fills the window"
    );
}
