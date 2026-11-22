//! Hand-built scenarios for the gate tests. Sensor 0 is the target; the rest are candidate rigs.
#![allow(dead_code)]

use weftos_compensator::gate::{Gate, GateConfig, GateOutput};
use weftos_compensator::model::{Quantity, Reading, ReadingFlags, SensorDef, Tick};
use weftos_sensor_health::{RigStatus, Verdict};

/// An air-temperature sensor in zone `z`, scale 1, offset 0, no timing uncertainty.
pub fn def(id: &str, sigma: f64, tags: &[&str], level: u8) -> SensorDef {
    SensorDef {
        id: id.to_owned(),
        quantity: Quantity::AirTemperature,
        zone: "z".to_owned(),
        tags: tags.iter().map(|t| (*t).to_owned()).collect(),
        scale: vec![1.0],
        offset: vec![0.0],
        sigma: vec![sigma],
        sigma_t_ms: 0.0,
        native_period_ms: 1000,
        evidence_level: level,
        synthetic: false,
    }
}

/// The target (sigma 0.5, tag board:t) and three independent rigs (sigma 2, boards r1..r3).
///
/// With only `standard()[..3]` (two rigs) in the pool the estimate variance is 2, so S = 0.25 + 2 = 2.25 and a residual of
/// 4.5 gives a reduced chi2 of exactly 9.0.
pub fn standard() -> Vec<SensorDef> {
    vec![
        def("target", 0.5, &["common-cause:board:t"], 1),
        def("rig1", 2.0, &["common-cause:board:r1"], 1),
        def("rig2", 2.0, &["common-cause:board:r2"], 1),
        def("rig3", 2.0, &["common-cause:board:r3"], 1),
    ]
}

pub fn reading(sensor: usize, value: f64) -> Reading {
    Reading {
        sensor,
        value: Some(vec![value]),
        dydt_per_ms: vec![0.0],
        flags: ReadingFlags::default(),
    }
}

pub fn dropout(sensor: usize) -> Reading {
    Reading {
        sensor,
        value: None,
        dydt_per_ms: vec![0.0],
        flags: ReadingFlags::default(),
    }
}

pub fn tick(at_ms: i64, readings: Vec<Reading>) -> Tick {
    Tick { at_ms, readings }
}

/// A tick where every rig reads 20.0 and the target reads `target`.
pub fn tick_at(at_ms: i64, n: usize, target: f64) -> Tick {
    let mut readings = vec![reading(0, target)];
    readings.extend((1..n).map(|i| reading(i, 20.0)));
    tick(at_ms, readings)
}

pub fn known(_: usize) -> RigStatus {
    RigStatus::Known
}

pub fn gate(defs: &[SensorDef]) -> Gate {
    Gate::new(defs, GateConfig::default()).expect("test defs are valid")
}

/// One step on a fresh gate with all rigs `Known`.
pub fn one(defs: &[SensorDef], target: f64) -> GateOutput {
    let mut g = gate(defs);
    g.step(&tick_at(0, defs.len(), target), known).remove(0)
}

pub fn verdict(out: &GateOutput) -> Verdict {
    out.vote.as_ref().expect("vote present").verdict().clone()
}
