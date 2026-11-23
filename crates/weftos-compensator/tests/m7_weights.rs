//! M7 on E0b: the beam-weight ramp driven by the C5 tracker on the ghost fixture. Link A's weight
//! falls, holds at 0 while it abstains, ramps back slowly and is audited; honest sources stay near
//! 1; fusing with the weights beats fusing every source unweighted and beats dropping abstainers
//! (abstain-only), strictly, on the ghost window.

mod m7_common;

use m7_common::{Run, drive, tick_range};
use weftos_compensator::fixture::{E0bConfig, e0b, e0b_sensor, e0b_single_rig_bias};
use weftos_compensator::metrics;
use weftos_compensator::model::{FaultKind, Fixture, Quantity};
use weftos_compensator::weights::{
    WeightChange, WeightConfig, WeightInput, WeightRamp, WeightReason,
};
use weftos_sensor_health::{ContradictionHealth, Disposition, SensorId, UnixMillis};

const SEEDS: [u64; 3] = [1, 2, 3];

/// Per tick, per sensor weights, plus each sensor's audit trail. The ramp reads the tracker state
/// at the start of the tick, which is what fusion sees (the same moment as `abstains_before`).
fn ramp_run(fx: &Fixture, run: &Run) -> (Vec<Vec<f64>>, Vec<Vec<WeightChange>>) {
    let cfg = WeightConfig::from_tracker(run.tracker.config());
    let mut ramps: Vec<WeightRamp> = fx
        .sensors
        .iter()
        .map(|d| WeightRamp::new(SensorId::new(&d.id).expect("id"), cfg).expect("valid config"))
        .collect();
    let weights = run
        .ticks
        .iter()
        .map(|t| {
            ramps
                .iter_mut()
                .enumerate()
                .map(|(s, r)| {
                    r.update(&WeightInput {
                        at: UnixMillis::new(t.at_ms),
                        health: t.health_before[s],
                        contradicted_fraction: t.fraction_before[s],
                        lane_warning: t.warned_before[s],
                    })
                })
                .collect()
        })
        .collect();
    (
        weights,
        ramps.iter_mut().map(WeightRamp::drain_audit).collect(),
    )
}

/// Inverse-variance fused position with each source also scaled by `weight(k, sensor)`.
fn fused(fx: &Fixture, k: usize, weight: impl Fn(usize) -> f64) -> Option<Vec<f64>> {
    let (mut sw, mut sx, mut sy) = (0.0, 0.0, 0.0);
    for r in &fx.ticks[k].readings {
        let def = &fx.sensors[r.sensor];
        let Some(v) = r
            .value
            .as_ref()
            .filter(|_| def.quantity == Quantity::Position)
        else {
            continue;
        };
        let w = weight(r.sensor) / def.sigma[0].powi(2);
        sw += w;
        sx += w * v[0];
        sy += w * v[1];
    }
    (sw > 0.0).then(|| vec![sx / sw, sy / sw])
}

fn rms(
    fx: &Fixture,
    ks: std::ops::RangeInclusive<usize>,
    weight: &dyn Fn(usize, usize) -> f64,
) -> f64 {
    let truth = metrics::position_truth(fx);
    let est: Vec<_> = ks.clone().map(|k| fused(fx, k, |s| weight(k, s))).collect();
    let tr: Vec<_> = ks.map(|k| truth[k].clone()).collect();
    metrics::localisation_rms(&est, &tr).expect("rms")
}

#[test]
fn weight_is_zero_exactly_when_the_tracker_abstains() {
    for seed in SEEDS {
        let fx = e0b(seed, &E0bConfig::default());
        let run = drive(&fx);
        let (w, _) = ramp_run(&fx, &run);
        for (k, t) in run.ticks.iter().enumerate() {
            for (s, &weight) in w[k].iter().enumerate() {
                assert_eq!(
                    weight.abs() < f64::MIN_POSITIVE,
                    t.abstains_before[s],
                    "seed {seed} tick {k} sensor {s}: weight {weight}"
                );
                assert!((0.0..=1.0).contains(&weight));
            }
        }
        let id = SensorId::new(&fx.sensors[e0b_sensor::LINK_A].id).expect("id");
        assert_eq!(
            run.tracker.disposition(&id) == Disposition::Abstains,
            w.last().expect("ticks")[e0b_sensor::LINK_A].abs() < f64::MIN_POSITIVE
        );
    }
}

#[test]
fn link_a_falls_holds_zero_ramps_back_and_is_audited() {
    let a = e0b_sensor::LINK_A;
    for seed in SEEDS {
        let fx = e0b(seed, &E0bConfig::default());
        let ghost = fx
            .faults
            .iter()
            .find(|f| f.kind == FaultKind::MultipathGhost)
            .expect("ghost");
        let run = drive(&fx);
        let (w, audits) = ramp_run(&fx, &run);
        let col: Vec<f64> = w.iter().map(|r| r[a]).collect();
        let first_ghost = run
            .ticks
            .iter()
            .position(|t| t.at_ms >= ghost.start_ms)
            .expect("tick");
        let persistent = run
            .ticks
            .iter()
            .position(|t| t.health_before[a] == ContradictionHealth::Persistent)
            .expect("Persistent");
        let left = (persistent..col.len())
            .find(|&k| run.ticks[k].health_before[a] != ContradictionHealth::Persistent)
            .expect("left Persistent");
        let pre_min = col[..first_ghost].iter().copied().fold(1.0, f64::min);
        let falling_min = col[first_ghost..persistent]
            .iter()
            .copied()
            .fold(1.0, f64::min);
        let zero_ticks = col[persistent..left]
            .iter()
            .filter(|&&x| x.abs() < f64::MIN_POSITIVE)
            .count();
        let at_left = col[left];
        // Monotone non-decreasing from leaving Persistent until the weight first reaches 1.
        let reach = (left..col.len()).find(|&k| col[k] >= 1.0 - 1e-12);
        let ramp_end = reach.unwrap_or(col.len() - 1);
        let monotone = col[left..=ramp_end].windows(2).all(|p| p[1] >= p[0]);
        let ramp_s = (run.ticks[ramp_end].at_ms - run.ticks[left].at_ms) / 1000;
        eprintln!(
            "m7 weights seed {seed}: link A pre-ghost min {pre_min:.3}, min before Persistent \
             {falling_min:.3}, 0 for {zero_ticks}/{} Persistent ticks, resumes at {at_left:.3}, \
             reaches 1 after {ramp_s} s, final {:.3}, audit entries {}",
            left - persistent,
            col[col.len() - 1],
            audits[a].len()
        );
        assert!(pre_min >= 0.9, "seed {seed}: pre-ghost min {pre_min}");
        assert!(
            falling_min < 0.9 && falling_min > 0.0,
            "seed {seed}: weight did not fall while Watching ({falling_min})"
        );
        assert_eq!(
            zero_ticks,
            left - persistent,
            "seed {seed}: not 0 throughout Persistent"
        );
        assert!(
            (at_left - 0.25).abs() < 1e-9,
            "seed {seed}: resumed at {at_left}"
        );
        assert!(monotone, "seed {seed}: ramp-up not monotone");
        assert!(reach.is_some(), "seed {seed}: never reached 1");
        assert!(
            ramp_s >= 440,
            "seed {seed}: ramp took {ramp_s} s, expected at least 0.75 x 600 s"
        );
        assert!((col[col.len() - 1] - 1.0).abs() < 1e-9);
        // Audit trail: chained, chronological, Abstains then ResumedAtFloor, ends at the weight.
        let trail = &audits[a];
        assert!(
            trail
                .windows(2)
                .all(|p| (p[0].to - p[1].from).abs() < 1e-12 && p[0].at <= p[1].at)
        );
        assert!((trail.first().expect("audit").from - 1.0).abs() < 1e-12);
        let abstain = trail
            .iter()
            .position(|c| c.reason == WeightReason::Abstains)
            .expect("abstain entry");
        assert!(trail[abstain].to.abs() < f64::MIN_POSITIVE);
        assert_eq!(trail[abstain + 1].reason, WeightReason::ResumedAtFloor);
        assert!(
            trail[..abstain]
                .iter()
                .any(|c| c.reason == WeightReason::Penalised)
        );
        assert!((trail.last().expect("audit").to - 1.0).abs() < 1e-9);
        assert!(trail.iter().all(|c| c.sensor.as_str() == "csi-link-a"));
    }
}

#[test]
fn honest_sources_stay_near_one() {
    for seed in SEEDS {
        let fx = e0b(seed, &E0bConfig::default());
        let run = drive(&fx);
        let (w, _) = ramp_run(&fx, &run);
        // The beam (own-TX artifact) and links B and C (CFO jump) carry injected faults in the
        // default fixture, so they are reported but not bounded; D and the camera are honest.
        for s in [e0b_sensor::BEAM, e0b_sensor::LINK_B, e0b_sensor::LINK_C] {
            let min = w.iter().map(|r| r[s]).fold(1.0, f64::min);
            eprintln!("m7 weights seed {seed}: faulted sensor {s} (reported only) min {min:.3}");
        }
        for s in [e0b_sensor::LINK_D, e0b_sensor::CAMERA] {
            let min = w.iter().map(|r| r[s]).fold(1.0, f64::min);
            let mean = w.iter().map(|r| r[s]).sum::<f64>() / w.len() as f64;
            eprintln!("m7 weights seed {seed}: honest sensor {s} min {min:.3} mean {mean:.4}");
            assert!(min >= 0.99, "seed {seed}: sensor {s} min weight {min}");
            assert!(mean >= 0.999, "seed {seed}: sensor {s} mean weight {mean}");
        }
    }
}

#[test]
fn weighted_fusion_beats_abstain_only_which_beats_unweighted_fusion() {
    for seed in SEEDS {
        let fx = e0b(seed, &E0bConfig::default());
        let ghost = fx
            .faults
            .iter()
            .find(|f| f.kind == FaultKind::MultipathGhost)
            .expect("ghost");
        let run = drive(&fx);
        let (w, _) = ramp_run(&fx, &run);
        let gw = tick_range(&fx, ghost.start_ms, ghost.end_ms);
        let all = 0..=fx.ticks.len() - 1;
        // unweighted: every source at weight 1, inverse-variance only. abstain-only: 0 while the
        // tracker abstains, else 1. ramp: the ramp weight.
        let a: &dyn Fn(usize, usize) -> f64 = &|_, _| 1.0;
        let b: &dyn Fn(usize, usize) -> f64 = &|k, s| {
            if run.ticks[k].abstains_before[s] {
                0.0
            } else {
                1.0
            }
        };
        let c: &dyn Fn(usize, usize) -> f64 = &|k, s| w[k][s];
        let (a_g, b_g, c_g) = (
            rms(&fx, gw.clone(), a),
            rms(&fx, gw.clone(), b),
            rms(&fx, gw, c),
        );
        let (a_r, b_r, c_r) = (
            rms(&fx, all.clone(), a),
            rms(&fx, all.clone(), b),
            rms(&fx, all, c),
        );
        eprintln!(
            "m7 weights seed {seed}: RMS m ghost window unweighted {a_g:.4} abstain-only {b_g:.4} \
             ramp {c_g:.4}; whole run unweighted {a_r:.4} abstain-only {b_r:.4} ramp {c_r:.4}"
        );
        assert!(
            c_g < b_g && b_g < a_g,
            "seed {seed}: ghost window not strictly ramp {c_g} < abstain-only {b_g} < unweighted {a_g}"
        );
        assert!(
            c_r < b_r && b_r < a_r,
            "seed {seed}: whole run not strictly ramp {c_r} < abstain-only {b_r} < unweighted {a_r}"
        );
    }
}

#[test]
fn single_rig_bias_never_cuts_the_beam_weight() {
    for seed in SEEDS {
        let fx = e0b_single_rig_bias(seed, &E0bConfig::default());
        let run = drive(&fx);
        let (w, audits) = ramp_run(&fx, &run);
        let min = w.iter().map(|r| r[e0b_sensor::BEAM]).fold(1.0, f64::min);
        eprintln!(
            "m7 weights single-rig seed {seed}: beam min weight {min:.3}, audit entries {}",
            audits[e0b_sensor::BEAM].len()
        );
        assert!(min >= 0.9, "seed {seed}: beam weight fell to {min}");
    }
}
