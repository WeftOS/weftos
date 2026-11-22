//! C3 card acceptance on E0: the gate against the no-rig per-sensor z-score baseline.
//!
//! The gate runs without the tracker here (every rig `Known`), so the comparison is the detector
//! alone. Score is the gate's reduced chi2, the flag is its per-tick `Contradicted` verdict.

mod m7_common;

use m7_common::judgements_from_outputs;
use weftos_compensator::fixture::{E0Config, e0};
use weftos_compensator::gate::{Gate, GateConfig};
use weftos_compensator::metrics::baseline::{ZConfig, zscore};
use weftos_compensator::metrics::{self, Judgements};
use weftos_compensator::model::Fixture;
use weftos_sensor_health::RigStatus;

const SEEDS: [u64; 3] = [1, 2, 3];

/// One detector's figures on one fixture.
#[derive(Debug, Clone, Copy)]
struct Figures {
    auc: Option<f64>,
    false_flag: Option<f64>,
    uncorroborated: Option<f64>,
    detected: usize,
    faults: usize,
}

fn figures(fx: &Fixture, j: &Judgements) -> Figures {
    let det = metrics::time_to_detect(fx, j);
    Figures {
        auc: metrics::fixture_auc(fx, j),
        false_flag: metrics::false_flag_rate(fx, j),
        uncorroborated: metrics::uncorroborated_share(fx, j),
        detected: det.iter().filter(|d| d.time_to_detect_ms.is_some()).count(),
        faults: det.len(),
    }
}

fn gate_judgements(fx: &Fixture) -> Judgements {
    let mut gate = Gate::new(&fx.sensors, GateConfig::default()).expect("valid gate");
    let outputs: Vec<_> = fx
        .ticks
        .iter()
        .map(|t| gate.step(t, |_| RigStatus::Known))
        .collect();
    judgements_from_outputs(&outputs)
}

fn pct(v: Option<f64>) -> String {
    v.map_or_else(|| "n/a".to_owned(), |x| format!("{x:.3}"))
}

fn row(seed: u64, name: &str, f: &Figures) -> String {
    format!(
        "| {seed} | {name} | {} | {} | {} | {}/{} |",
        pct(f.auc),
        pct(f.false_flag),
        pct(f.uncorroborated),
        f.detected,
        f.faults
    )
}

#[test]
fn c3_beats_the_zscore_baseline_on_e0() {
    let mut table = vec![
        "| seed | detector | AUC | false-flag rate | uncorroborated share | faults detected |"
            .to_owned(),
        "|---|---|---|---|---|---|".to_owned(),
    ];
    let mut failures = Vec::new();
    for seed in SEEDS {
        let fx = e0(seed, &E0Config::default());
        let c3_j = gate_judgements(&fx);
        let singles = metrics::single_sensor_event_counts(&fx, &c3_j);
        if singles.contradicted != 0 {
            failures.push(format!(
                "seed {seed}: C3 flagged a true single-sensor event: {singles:?}"
            ));
        }
        let c3 = figures(&fx, &c3_j);
        let base = figures(&fx, &zscore(&fx, &ZConfig::default()));
        table.push(row(seed, "C3 gate", &c3));
        table.push(row(seed, "z-score", &base));
        match (c3.auc, base.auc) {
            (Some(a), Some(b)) if a > b => {}
            other => failures.push(format!("seed {seed}: AUC C3 vs baseline {other:?}")),
        }
        match (c3.false_flag, base.false_flag) {
            (Some(a), Some(b)) if a < b => {}
            other => failures.push(format!("seed {seed}: false-flag C3 vs baseline {other:?}")),
        }
    }
    eprintln!("m7 E0 card metrics\n{}", table.join("\n"));
    assert!(
        failures.is_empty(),
        "C3 did not beat the baseline: {failures:?}"
    );
}
