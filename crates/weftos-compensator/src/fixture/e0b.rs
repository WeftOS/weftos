//! E0b: the beam fixture (report section 7).
//!
//! A walker crosses a 6 x 4 m room. The router array's beam gives one position estimate per tick
//! (the 2 to 4 antennas x 52 subcarriers are not simulated; only the beam's estimate and its
//! noise are). Four ESP32 CSI links each give their own estimate, and an optional camera track
//! gives a non-CSI one.
//!
//! Independence story, by common-cause tag:
//! - `host:router-01`: the beam.
//! - links A, B, C, D each have their own `board:esp-x`; A has `clock:xtal-1`, B and C share
//!   `clock:xtal-2` (so B and C are ONE cause), D has `clock:xtal-3`.
//! - `board:cam-01`: the camera track, tagged `sensor-class:vision`, the only non-CSI rig. Without
//!   it every rig is CSI and the "no CSI-only double reject" rule would stop any contradiction.
//!
//! Injected: a multipath ghost (persistent bias) on link A, a router own-TX artifact (the beam
//! reports the router's position), and a CFO jump on B and C (the same bias on both).

use super::CSI_CLASS_TAG;
use super::prng::Prng;
use super::tick_time;
use crate::model::{
    FaultKind, FaultLabel, Fixture, Quantity, Reading, ReadingFlags, SensorDef, Tick, TrueEvent,
};

/// Sensor indices in an E0b fixture.
pub mod sensor {
    /// The router array's beam output.
    pub const BEAM: usize = 0;
    /// ESP32 link A (the ghost link).
    pub const LINK_A: usize = 1;
    /// ESP32 link B (shares a clock with C).
    pub const LINK_B: usize = 2;
    /// ESP32 link C (shares a clock with B).
    pub const LINK_C: usize = 3;
    /// ESP32 link D.
    pub const LINK_D: usize = 4;
    /// Camera track (non-CSI), present when the config includes it.
    pub const CAMERA: usize = 5;
}

/// A span of ticks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpanSpec {
    /// First tick index.
    pub start_tick: usize,
    /// Number of ticks.
    pub len_ticks: usize,
}

/// The multipath ghost on link A.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GhostSpec {
    /// First tick index.
    pub start_tick: usize,
    /// Last ghost tick (inclusive). `None` keeps the ghost to the end of the run. Setting it lets
    /// a test exercise recovery.
    pub end_tick: Option<usize>,
    /// The persistent position bias in metres (x, y).
    pub bias_m: [f64; 2],
}

/// The common-mode CFO jump on links B and C.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CfoSpec {
    /// The faulty span.
    pub span: SpanSpec,
    /// The same bias added to both links, metres (x, y).
    pub bias_m: [f64; 2],
    /// Also raise `phase_alignment_failed` on both links while it lasts (ADR-137).
    pub flag_phase_failure: bool,
}

/// Configuration for [`e0b`].
#[derive(Debug, Clone, PartialEq)]
pub struct E0bConfig {
    /// Time of tick 0, unix ms.
    pub start_ms: i64,
    /// Tick period in ms.
    pub period_ms: i64,
    /// Number of ticks.
    pub ticks: usize,
    /// Room width and depth in metres.
    pub room_m: [f64; 2],
    /// Walker speed in m/s.
    pub speed_mps: f64,
    /// The router's position in the room frame, metres (where an own-TX artifact points).
    pub router_xy: [f64; 2],
    /// Multipath ghost on link A.
    pub ghost: Option<GhostSpec>,
    /// Router own-TX artifact on the beam.
    pub own_tx: Option<SpanSpec>,
    /// CFO jump on links B and C.
    pub cfo: Option<CfoSpec>,
    /// Add the camera track as a non-CSI position rig.
    pub include_camera: bool,
}

impl Default for E0bConfig {
    fn default() -> Self {
        Self {
            start_ms: 1_700_000_000_000,
            period_ms: 2_000,
            ticks: 1800,
            room_m: [6.0, 4.0],
            speed_mps: 0.8,
            router_xy: [0.0, 0.0],
            // 20 minutes of ghost: longer than the 300 s enter window, and it ends 30 minutes
            // before the run does, so the 600 s recovery can be seen.
            ghost: Some(GhostSpec {
                start_tick: 300,
                end_tick: Some(899),
                bias_m: [1.6, -1.2],
            }),
            own_tx: Some(SpanSpec {
                start_tick: 1300,
                len_ticks: 45,
            }),
            cfo: Some(CfoSpec {
                span: SpanSpec {
                    start_tick: 1500,
                    len_ticks: 60,
                },
                bias_m: [-1.0, 1.0],
                flag_phase_failure: false,
            }),
            include_camera: true,
        }
    }
}

fn pos_def(id: &str, tags: &[&str], sigma: f64, evidence_level: u8, period_ms: i64) -> SensorDef {
    SensorDef {
        id: id.to_string(),
        quantity: Quantity::Position,
        zone: "room".to_string(),
        tags: tags.iter().map(|t| (*t).to_string()).collect(),
        scale: vec![1.0, 1.0],
        offset: vec![0.0, 0.0],
        sigma: vec![sigma, sigma],
        sigma_t_ms: 100.0,
        native_period_ms: period_ms,
        evidence_level,
        synthetic: false,
    }
}

fn sensor_defs(cfg: &E0bConfig) -> Vec<SensorDef> {
    let p = cfg.period_ms;
    let mut v = vec![
        pos_def(
            "beam-router",
            &["common-cause:host:router-01", CSI_CLASS_TAG],
            0.20,
            2,
            p,
        ),
        pos_def(
            "csi-link-a",
            &[
                "common-cause:board:esp-a",
                "common-cause:clock:xtal-1",
                CSI_CLASS_TAG,
            ],
            0.35,
            2,
            p,
        ),
        pos_def(
            "csi-link-b",
            &[
                "common-cause:board:esp-b",
                "common-cause:clock:xtal-2",
                CSI_CLASS_TAG,
            ],
            0.35,
            2,
            p,
        ),
        pos_def(
            "csi-link-c",
            &[
                "common-cause:board:esp-c",
                "common-cause:clock:xtal-2",
                CSI_CLASS_TAG,
            ],
            0.35,
            2,
            p,
        ),
        pos_def(
            "csi-link-d",
            &[
                "common-cause:board:esp-d",
                "common-cause:clock:xtal-3",
                CSI_CLASS_TAG,
            ],
            0.35,
            2,
            p,
        ),
    ];
    if cfg.include_camera {
        v.push(pos_def(
            "track-camera",
            &["common-cause:board:cam-01", "sensor-class:vision"],
            0.15,
            3,
            p,
        ));
    }
    v
}

/// The walker's path: constant speed between random waypoints. Returns the positions and the ticks
/// where it reached a waypoint and turned.
fn walker_path(seed: u64, cfg: &E0bConfig) -> (Vec<[f64; 2]>, Vec<usize>) {
    let mut rng = Prng::stream(seed, 20_000);
    let step = cfg.speed_mps * cfg.period_ms as f64 / 1000.0;
    let pick = |rng: &mut Prng| {
        [
            rng.range_f64(0.3, cfg.room_m[0] - 0.3),
            rng.range_f64(0.3, cfg.room_m[1] - 0.3),
        ]
    };
    let mut pos = pick(&mut rng);
    let mut target = pick(&mut rng);
    let (mut path, mut turns) = (Vec::with_capacity(cfg.ticks), Vec::new());
    for k in 0..cfg.ticks {
        path.push(pos);
        let (dx, dy) = (target[0] - pos[0], target[1] - pos[1]);
        let dist = dx.hypot(dy);
        if dist <= step {
            pos = target;
            target = pick(&mut rng);
            turns.push(k);
        } else {
            pos = [pos[0] + dx / dist * step, pos[1] + dy / dist * step];
        }
    }
    (path, turns)
}

/// Generates the E0b fixture. The same `seed` and `cfg` give the same fixture.
///
/// Truth is the walker position under [`Quantity::Position`]. True events are the walker's turns
/// (every position sensor sees them). Fault labels are time-ordered.
#[must_use]
pub fn e0b(seed: u64, cfg: &E0bConfig) -> Fixture {
    let n = cfg.ticks;
    let period = cfg.period_ms.max(1);
    let sensors = sensor_defs(cfg);
    let (path, turns) = walker_path(seed, cfg);
    let at = |k: usize| tick_time(cfg.start_ms, period, k);
    let in_span = |k: usize, start: usize, end: usize| k >= start && k <= end;

    let ghost = cfg.ghost.map(|g| {
        (
            g,
            g.end_tick
                .map_or(n.saturating_sub(1), |e| e.min(n.saturating_sub(1))),
        )
    });
    let own_tx = cfg.own_tx.filter(|s| s.len_ticks > 0).map(|s| {
        (
            s.start_tick,
            s.start_tick.saturating_add(s.len_ticks).saturating_sub(1),
        )
    });
    let cfo = cfg.cfo.filter(|c| c.span.len_ticks > 0).map(|c| {
        (
            c,
            c.span
                .start_tick
                .saturating_add(c.span.len_ticks)
                .saturating_sub(1),
        )
    });

    let mut prev: Vec<Option<[f64; 2]>> = vec![None; sensors.len()];
    let mut rngs: Vec<Prng> = (0..sensors.len())
        .map(|i| Prng::stream(seed, i as u64))
        .collect();
    let ticks: Vec<Tick> = (0..n)
        .map(|k| {
            let readings = sensors
                .iter()
                .enumerate()
                .map(|(i, def)| {
                    let mut flags = ReadingFlags::default();
                    let mut v = path[k];
                    if i == sensor::BEAM && own_tx.is_some_and(|(s, e)| in_span(k, s, e)) {
                        v = cfg.router_xy;
                    }
                    if let (sensor::LINK_A, Some((g, _))) =
                        (i, ghost.filter(|(g, e)| in_span(k, g.start_tick, *e)))
                    {
                        v = [v[0] + g.bias_m[0], v[1] + g.bias_m[1]];
                    }
                    let on_cfo_pair = i == sensor::LINK_B || i == sensor::LINK_C;
                    if let (true, Some((c, _))) = (
                        on_cfo_pair,
                        cfo.filter(|(c, e)| in_span(k, c.span.start_tick, *e)),
                    ) {
                        v = [v[0] + c.bias_m[0], v[1] + c.bias_m[1]];
                        flags.phase_alignment_failed = c.flag_phase_failure;
                    }
                    let rng = &mut rngs[i];
                    let value = vec![
                        v[0] + def.sigma[0] * rng.gaussian(),
                        v[1] + def.sigma[1] * rng.gaussian(),
                    ];
                    // Backward difference of this sensor's own previous reading, never the truth.
                    let dydt = match prev[i].replace([value[0], value[1]]) {
                        Some(p) => vec![
                            (value[0] - p[0]) / period as f64,
                            (value[1] - p[1]) / period as f64,
                        ],
                        None => vec![0.0, 0.0],
                    };
                    Reading {
                        sensor: i,
                        value: Some(value),
                        dydt_per_ms: dydt,
                        flags,
                    }
                })
                .collect();
            Tick {
                at_ms: at(k),
                readings,
            }
        })
        .collect();

    let mut faults = Vec::new();
    if let Some((g, end)) = ghost.filter(|(g, e)| g.start_tick <= *e && g.start_tick < n) {
        faults.push(FaultLabel {
            sensors: vec![sensor::LINK_A],
            kind: FaultKind::MultipathGhost,
            start_ms: at(g.start_tick),
            end_ms: at(end),
        });
    }
    if let Some((s, e)) = own_tx.filter(|(s, _)| *s < n) {
        faults.push(FaultLabel {
            sensors: vec![sensor::BEAM],
            kind: FaultKind::OwnTxArtifact,
            start_ms: at(s),
            end_ms: at(e.min(n - 1)),
        });
    }
    if let Some((c, e)) = cfo.filter(|(c, _)| c.span.start_tick < n) {
        faults.push(FaultLabel {
            sensors: vec![sensor::LINK_B, sensor::LINK_C],
            kind: FaultKind::CommonModeCfoJump,
            start_ms: at(c.span.start_tick),
            end_ms: at(e.min(n - 1)),
        });
    }
    faults.sort_by_key(|f| f.start_ms);

    let all: Vec<usize> = (0..sensors.len()).collect();
    let events = turns
        .iter()
        .map(|&k| TrueEvent {
            seen_by: all.clone(),
            start_ms: at(k),
            end_ms: at((k + 4).min(n - 1)),
        })
        .collect();
    let truth = path
        .iter()
        .map(|p| vec![(Quantity::Position, "room".to_string(), p.to_vec())])
        .collect();

    Fixture {
        sensors,
        ticks,
        truth,
        faults,
        events,
        seed,
    }
}

/// The single-rig-bias variant: only link A is biased (a ghost for the whole run), with no
/// own-TX artifact and no CFO jump. Seen from the beam (the target), exactly one independent rig
/// disagrees with it. Use it to show that a single-rig bias never trips the target.
#[must_use]
pub fn e0b_single_rig_bias(seed: u64, cfg: &E0bConfig) -> Fixture {
    let mut c = cfg.clone();
    let start = c.ghost.map_or(300, |g| g.start_tick);
    let bias = c.ghost.map_or([1.6, -1.2], |g| g.bias_m);
    c.ghost = Some(GhostSpec {
        start_tick: start,
        end_tick: None,
        bias_m: bias,
    });
    c.own_tx = None;
    c.cfo = None;
    e0b(seed, &c)
}
