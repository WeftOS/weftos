//! M7 on E0b: the ghost reaches Persistent and its source abstains, a single-rig bias never trips
//! the target.

mod m7_common;

use m7_common::{drive, fused_position, judgements_from, tick_range};
use weftos_compensator::fixture::{E0bConfig, e0b, e0b_sensor, e0b_single_rig_bias};
use weftos_compensator::metrics::{self, Judgements, Label};
use weftos_compensator::model::FaultKind;
use weftos_sensor_health::{ContradictionHealth, Effect, Verdict};

const SEEDS: [u64; 3] = [1, 2, 3];

#[test]
fn ghost_link_reaches_persistent_and_abstains() {
    for seed in SEEDS {
        let fx = e0b(seed, &E0bConfig::default());
        let ghost = fx
            .faults
            .iter()
            .find(|f| f.kind == FaultKind::MultipathGhost)
            .expect("default config has a ghost");
        let run = drive(&fx);
        assert_eq!(run.rejected, 0, "seed {seed}: the tracker rejected a vote");
        let a = e0b_sensor::LINK_A;
        let persistent = run
            .first_at(a, ContradictionHealth::Persistent, ghost.start_ms)
            .unwrap_or_else(|| panic!("seed {seed}: link A never reached Persistent"));
        let to_persistent_s = (persistent - ghost.start_ms) / 1000;
        eprintln!("m7 ghost seed {seed}: time to Persistent {to_persistent_s} s");
        assert!(
            persistent <= ghost.end_ms,
            "seed {seed}: Persistent only after the ghost ended"
        );
        // One 300 s enter window plus one 60 s bucket of slack.
        assert!(
            to_persistent_s <= 360,
            "seed {seed}: took {to_persistent_s} s"
        );
        let at = run
            .ticks
            .iter()
            .position(|t| t.at_ms == persistent)
            .expect("tick");
        let frac = run.ticks[at].fraction_after[a].expect("eligible ticks");
        assert!(frac >= 0.5, "seed {seed}: contradicted fraction {frac}");
        let late = run
            .ticks
            .iter()
            .find(|t| t.at_ms >= ghost.end_ms)
            .expect("tick at ghost end");
        assert!(
            late.abstains_before[a],
            "seed {seed}: link A should abstain while the ghost runs"
        );
        let recal = run.effects_matching(
            |e| matches!(e, Effect::RecalibrationRequested { sensor, .. } if sensor.as_str() == "csi-link-a"),
        );
        assert!(
            !recal.is_empty(),
            "seed {seed}: no RecalibrationRequested for link A"
        );
        // Nobody else goes Persistent.
        for s in [e0b_sensor::BEAM, e0b_sensor::LINK_D, e0b_sensor::CAMERA] {
            assert!(
                !run.ticks.iter().any(|t| t.at_ms <= ghost.end_ms
                    && t.health_after[s] == ContradictionHealth::Persistent),
                "seed {seed}: honest sensor {s} went Persistent during the ghost"
            );
        }
    }
}

fn abstain_judgements(fx: &weftos_compensator::model::Fixture, run: &m7_common::Run) -> Judgements {
    let mut j = Judgements::default();
    for t in &run.ticks {
        j.scores.push(vec![0.0; fx.sensors.len()]);
        j.labels.push(
            (0..fx.sensors.len())
                .map(|s| {
                    if t.abstains_before[s] {
                        Label::Contradicted
                    } else {
                        Label::Supported
                    }
                })
                .collect(),
        );
    }
    j
}

#[test]
fn dropping_abstaining_sources_lowers_the_fused_error_on_the_ghost_window() {
    for seed in SEEDS {
        let fx = e0b(seed, &E0bConfig::default());
        let ghost = fx
            .faults
            .iter()
            .find(|f| f.kind == FaultKind::MultipathGhost)
            .expect("ghost");
        let run = drive(&fx);
        let range = tick_range(&fx, ghost.start_ms, ghost.end_ms);
        let truth = metrics::position_truth(&fx);
        let alone: Vec<_> = range
            .clone()
            .map(|k| fused_position(&fx, k, |_| true))
            .collect();
        let comp: Vec<_> = range
            .clone()
            .map(|k| fused_position(&fx, k, |s| !run.ticks[k].abstains_before[s]))
            .collect();
        let window_truth: Vec<_> = range.clone().map(|k| truth[k].clone()).collect();
        let rms_alone = metrics::localisation_rms(&alone, &window_truth).expect("rms");
        let rms_comp = metrics::localisation_rms(&comp, &window_truth).expect("rms");
        // Ghost rejection ratios. Without the compensator nothing is dropped (0). With it the
        // ratio is the share of ghost cells where the source was abstaining. The gate's own
        // per-tick Contradicted share and the z-score baseline are given for context.
        let none = Judgements {
            scores: vec![vec![0.0; fx.sensors.len()]; fx.ticks.len()],
            labels: vec![vec![Label::Supported; fx.sensors.len()]; fx.ticks.len()],
        };
        let ratio_alone = metrics::rejection(&fx, &none, FaultKind::MultipathGhost);
        let ratio_comp = metrics::rejection(
            &fx,
            &abstain_judgements(&fx, &run),
            FaultKind::MultipathGhost,
        );
        let ratio_votes =
            metrics::rejection(&fx, &judgements_from(&run), FaultKind::MultipathGhost);
        let z = metrics::baseline::zscore(&fx, &metrics::baseline::ZConfig::default());
        let ratio_z = metrics::rejection(&fx, &z, FaultKind::MultipathGhost);
        eprintln!(
            "m7 ghost seed {seed}: rms alone {rms_alone:.3} m, with compensator {rms_comp:.3} m; \
             ghost rejection alone {:?}, abstain {:?}, gate votes {:?}, zscore {:?}",
            ratio_alone.ratio(),
            ratio_comp.ratio(),
            ratio_votes.ratio(),
            ratio_z.ratio()
        );
        assert!(
            rms_comp < rms_alone,
            "seed {seed}: {rms_comp} not below {rms_alone}"
        );
        assert_eq!(ratio_alone.ratio(), Some(0.0));
        let comp_ratio = ratio_comp.ratio().expect("ghost cells");
        assert!(comp_ratio > 0.5, "seed {seed}: abstain ratio {comp_ratio}");
    }
}

#[test]
fn single_rig_bias_never_trips_the_target() {
    for seed in SEEDS {
        let fx = e0b_single_rig_bias(seed, &E0bConfig::default());
        let run = drive(&fx);
        assert_eq!(run.rejected, 0);
        let beam = e0b_sensor::BEAM;
        let contradicted = run.count_verdicts(beam, |v| *v == Verdict::Contradicted);
        let uncorroborated = run.count_verdicts(beam, |v| *v == Verdict::Uncorroborated);
        let ever_persistent = run
            .ticks
            .iter()
            .any(|t| t.health_after[beam] == ContradictionHealth::Persistent);
        let beam_abstained = run.ticks.iter().any(|t| t.abstains_before[beam]);
        eprintln!(
            "m7 single-rig seed {seed}: beam contradicted {contradicted}, uncorroborated \
             {uncorroborated}, ever Persistent {ever_persistent}"
        );
        assert!(!ever_persistent, "seed {seed}: the beam reached Persistent");
        assert!(!beam_abstained, "seed {seed}: the beam abstained");
        // Isolated stray Contradicted ticks can occur (the biased link pulls the beam's pool
        // estimate); they must stay far from the 0.5 entry fraction.
        let max_fraction = run
            .ticks
            .iter()
            .filter_map(|t| t.fraction_after[beam])
            .fold(0.0_f64, f64::max);
        eprintln!("m7 single-rig seed {seed}: max contradicted fraction {max_fraction:.3}");
        assert!(max_fraction < 0.1, "seed {seed}: fraction {max_fraction}");
        // Not vacuous: the biased link itself is caught by the other rigs.
        assert!(
            run.ticks
                .iter()
                .any(|t| t.health_after[e0b_sensor::LINK_A] == ContradictionHealth::Persistent),
            "seed {seed}: the biased link never reached Persistent"
        );
    }
}
