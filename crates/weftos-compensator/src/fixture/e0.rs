//! E0: the venq 5 s pack (report section 7).
//!
//! One zone, `room`. Hidden truth: an occupancy timeline (empty and occupied spells), room
//! temperature relaxing toward an occupancy-dependent setpoint, and CO2 from a mass balance driven
//! by occupancy.
//!
//! Independence story, by common-cause tag:
//! - `board:venq-01`: radar, mic, SHT35 and DPS368 all sit on the venq board, so each quantity's
//!   venq sensors are ONE rig (the mic shares the radar's board, power and bus).
//! - `host:router-01`: the router CSI presence output.
//! - `board:esp-a|b|c`: three ESP32 CSI presence links, one board each.
//! - `board:aux-02`, `board:wall-03`: two off-board temperature sensors.
//! - `board:co2-01`: the CO2 sensor. It is alone in its quantity, so it can only be uncorroborated.

use super::faults::{self, FaultSpec};
use super::prng::Prng;
use super::{CSI_CLASS_TAG, scalar_def, tick_time};
use crate::model::{
    FaultKind, FaultLabel, Fixture, Quantity, Reading, ReadingFlags, SensorDef, Tick, TrueEvent,
};

/// Sensor indices in an E0 fixture.
pub mod sensor {
    /// Radar presence, venq board.
    pub const RADAR: usize = 0;
    /// Microphone level as a presence cue, venq board.
    pub const MIC: usize = 1;
    /// Router CSI presence.
    pub const CSI_ROUTER: usize = 2;
    /// ESP32 CSI presence link A.
    pub const CSI_ESP_A: usize = 3;
    /// ESP32 CSI presence link B.
    pub const CSI_ESP_B: usize = 4;
    /// ESP32 CSI presence link C.
    pub const CSI_ESP_C: usize = 5;
    /// SHT35 temperature, venq board.
    pub const SHT35: usize = 6;
    /// DPS368 temperature, venq board.
    pub const DPS368: usize = 7;
    /// Off-board temperature sensor on `board:aux-02`.
    pub const TEMP_AUX: usize = 8;
    /// Off-board temperature sensor on `board:wall-03`.
    pub const TEMP_WALL: usize = 9;
    /// CO2, lagged, alone in its quantity.
    pub const CO2: usize = 10;
    /// Number of sensors.
    pub const COUNT: usize = 11;
    /// The presence sensors, which all see an occupancy change.
    pub const PRESENCE: [usize; 6] = [RADAR, MIC, CSI_ROUTER, CSI_ESP_A, CSI_ESP_B, CSI_ESP_C];
}

/// A true single-sensor CO2 event (only the CO2 sensor can see it).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Co2EventKind {
    /// A short local plume (someone breathes next to the sensor): a transient rise.
    Plume,
    /// A window opens: CO2 decays several times faster for the span.
    WindowOpen,
}

/// A true single-sensor CO2 event with its span.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Co2Event {
    /// What happens.
    pub kind: Co2EventKind,
    /// First tick index.
    pub start_tick: usize,
    /// Number of ticks.
    pub len_ticks: usize,
}

/// Configuration for [`e0`].
#[derive(Debug, Clone, PartialEq)]
pub struct E0Config {
    /// Time of tick 0, unix ms.
    pub start_ms: i64,
    /// Tick period in ms (5000 for the venq pack).
    pub period_ms: i64,
    /// Number of ticks (1440 is two hours at 5 s).
    pub ticks: usize,
    /// Injected single-sensor faults.
    pub faults: Vec<FaultSpec>,
    /// True single-sensor CO2 events.
    pub co2_events: Vec<Co2Event>,
    /// Ticks after an occupancy change during which the CO2 sensor is flagged `lag_transition`.
    pub lag_transition_ticks: usize,
    /// Length in ticks of the true multi-sensor event window that follows each occupancy change.
    pub event_window_ticks: usize,
}

impl Default for E0Config {
    fn default() -> Self {
        use sensor as s;
        let f = |sensor, kind, start_tick, len_ticks, magnitude| FaultSpec {
            sensor,
            kind,
            start_tick,
            len_ticks,
            magnitude,
        };
        Self {
            start_ms: 1_700_000_000_000,
            period_ms: 5_000,
            ticks: 1440,
            faults: vec![
                f(s::RADAR, FaultKind::Spike, 100, 2, 15.0),
                f(s::MIC, FaultKind::Offset, 300, 150, 8.0),
                f(s::CSI_ESP_A, FaultKind::Dropout, 460, 30, 0.0),
                f(s::CSI_ESP_C, FaultKind::Drift, 500, 200, 15.0),
                f(s::DPS368, FaultKind::Dropout, 600, 20, 0.0),
                // Longer than the longest occupied spell, so the frozen value must go wrong.
                f(s::CSI_ESP_B, FaultKind::StuckAt, 700, 180, 0.0),
                f(s::SHT35, FaultKind::Offset, 900, 200, 10.0),
                f(s::CO2, FaultKind::Spike, 1100, 2, 20.0),
                f(s::TEMP_AUX, FaultKind::Drift, 1150, 200, 12.0),
                f(s::CSI_ROUTER, FaultKind::Lag, 1300, 100, 8.0),
            ],
            co2_events: vec![
                Co2Event {
                    kind: Co2EventKind::Plume,
                    start_tick: 800,
                    len_ticks: 6,
                },
                Co2Event {
                    kind: Co2EventKind::WindowOpen,
                    start_tick: 1350,
                    len_ticks: 36,
                },
            ],
            lag_transition_ticks: 60,
            event_window_ticks: 12,
        }
    }
}

/// The E0 sensor definitions, in [`sensor`] order.
fn sensor_defs(period_ms: i64) -> Vec<SensorDef> {
    use Quantity::{AirTemperature as T, Co2, Presence as P};
    let d = |id, q, tags: &[&str], cal, ev| scalar_def(id, q, tags, cal, ev, period_ms);
    let mut v = vec![
        d(
            "venq-radar",
            P,
            &["common-cause:board:venq-01"],
            (1.0, 0.0, 0.08),
            2,
        ),
        d(
            "venq-mic",
            P,
            &["common-cause:board:venq-01"],
            (0.8, 0.1, 0.10),
            1,
        ),
        d(
            "csi-router",
            P,
            &["common-cause:host:router-01", CSI_CLASS_TAG],
            (1.0, 0.0, 0.10),
            2,
        ),
        d(
            "csi-esp-a",
            P,
            &["common-cause:board:esp-a", CSI_CLASS_TAG],
            (1.0, 0.0, 0.12),
            2,
        ),
        d(
            "csi-esp-b",
            P,
            &["common-cause:board:esp-b", CSI_CLASS_TAG],
            (1.0, 0.0, 0.12),
            2,
        ),
        d(
            "csi-esp-c",
            P,
            &["common-cause:board:esp-c", CSI_CLASS_TAG],
            (1.0, 0.0, 0.12),
            2,
        ),
        d(
            "venq-sht35",
            T,
            &["common-cause:board:venq-01"],
            (1.0, 0.0, 0.10),
            2,
        ),
        d(
            "venq-dps368",
            T,
            &["common-cause:board:venq-01"],
            (1.0, 0.0, 0.15),
            2,
        ),
        d(
            "temp-aux",
            T,
            &["common-cause:board:aux-02"],
            (1.0, 0.0, 0.12),
            2,
        ),
        d(
            "temp-wall",
            T,
            &["common-cause:board:wall-03"],
            (1.0, 0.0, 0.12),
            2,
        ),
        d(
            "co2-01",
            Co2,
            &["common-cause:board:co2-01"],
            (1.0, 0.0, 15.0),
            2,
        ),
    ];
    v[sensor::CO2].sigma_t_ms = 1_000.0;
    v
}

/// Hidden truth series for one run.
struct Truth {
    presence: Vec<f64>,
    temperature: Vec<f64>,
    co2: Vec<f64>,
    changes: Vec<usize>,
}

/// Occupancy spells: empty 6 to 12 minutes, occupied 8 to 14 minutes (at the configured period).
fn occupancy_timeline(rng: &mut Prng, n: usize, period_ms: i64) -> (Vec<f64>, Vec<usize>) {
    let ticks_per_min = (60_000 / period_ms.max(1)).max(1) as usize;
    let mut occupancy = vec![0.0; n];
    let mut changes = Vec::new();
    let (mut k, mut occupied) = (0usize, false);
    while k < n {
        let minutes = if occupied {
            rng.range_usize(8, 14)
        } else {
            rng.range_usize(6, 12)
        };
        let end = (k + minutes * ticks_per_min).min(n);
        if occupied {
            occupancy[k..end].fill(1.0);
        }
        k = end;
        occupied = !occupied;
        if k < n {
            changes.push(k);
        }
    }
    (occupancy, changes)
}

fn build_truth(seed: u64, cfg: &E0Config) -> Truth {
    let n = cfg.ticks;
    let dt_s = cfg.period_ms as f64 / 1000.0;
    let mut rng = Prng::stream(seed, 10_000);
    let (occupancy, changes) = occupancy_timeline(&mut rng, n, cfg.period_ms);

    let mut presence = Vec::with_capacity(n);
    let mut temperature = Vec::with_capacity(n);
    let mut co2 = Vec::with_capacity(n);
    let (mut q, mut temp, mut c) = (0.0_f64, 21.0_f64, 420.0_f64);
    for (k, &occ) in occupancy.iter().enumerate() {
        // Presence follows occupancy through a one-pole smoother (people take a moment to settle).
        q += 0.5 * (occ - q);
        // Temperature relaxes toward 21 C plus 1.5 C when occupied, tau 25 min.
        temp += (21.0 + 1.5 * occ - temp) * dt_s / 1500.0;
        // CO2 mass balance: source 0.4 ppm/s per unit presence, leak to 420 ppm with tau 30 min.
        let (mut source, mut loss) = (0.4 * q, 1.0);
        for e in cfg
            .co2_events
            .iter()
            .filter(|e| k >= e.start_tick && k < e.start_tick.saturating_add(e.len_ticks))
        {
            match e.kind {
                Co2EventKind::Plume => source += 6.0,
                Co2EventKind::WindowOpen => loss = 6.0,
            }
        }
        c += dt_s * (source - (c - 420.0) * loss / 1800.0);
        presence.push(q);
        temperature.push(temp);
        co2.push(c);
    }
    Truth {
        presence,
        temperature,
        co2,
        changes,
    }
}

/// Generates the E0 fixture. The same `seed` and `cfg` give the same fixture.
///
/// Fault specs with an out-of-range sensor, zero length or a start past the end are ignored.
/// Backward difference of a sensor's OWN observed series at tick `k`, per ms.
///
/// This is what a real pipeline can compute: it uses only what the sensor reported, never the
/// hidden truth. It is zero for the first reading and whenever the previous reading was missing
/// (after a dropout). Noise on the two readings shows up in the difference, as it would live.
fn observed_dydt(series: &[Option<f64>], k: usize, period_ms: i64) -> f64 {
    let prev = k.checked_sub(1).and_then(|p| series[p]);
    match (prev, series[k]) {
        (Some(a), Some(b)) => (b - a) / period_ms as f64,
        _ => 0.0,
    }
}

#[must_use]
pub fn e0(seed: u64, cfg: &E0Config) -> Fixture {
    let n = cfg.ticks;
    let period = cfg.period_ms.max(1);
    let sensors = sensor_defs(cfg.period_ms);
    let truth = build_truth(seed, cfg);
    let at = |k: usize| tick_time(cfg.start_ms, period, k);

    // Per-sensor clean signal, noise and value series.
    let mut clean = Vec::with_capacity(sensors.len());
    let mut values = Vec::with_capacity(sensors.len());
    for (i, def) in sensors.iter().enumerate() {
        let src = match def.quantity {
            Quantity::Presence => &truth.presence,
            Quantity::AirTemperature => &truth.temperature,
            _ => &truth.co2,
        };
        let c: Vec<f64> = src
            .iter()
            .map(|q| def.scale[0] * q + def.offset[0])
            .collect();
        let mut rng = Prng::stream(seed, i as u64);
        let noise: Vec<f64> = (0..n).map(|_| def.sigma[0] * rng.gaussian()).collect();
        let mut out: Vec<Option<f64>> = c.iter().zip(&noise).map(|(a, b)| Some(a + b)).collect();
        for spec in cfg.faults.iter().filter(|f| f.sensor == i) {
            faults::apply(spec, def.sigma[0], &c, &noise, &mut out);
        }
        clean.push(c);
        values.push(out);
    }

    let lag_flag = |k: usize| {
        truth
            .changes
            .iter()
            .any(|&c| k >= c && k < c + cfg.lag_transition_ticks)
    };
    let ticks: Vec<Tick> = (0..n)
        .map(|k| Tick {
            at_ms: at(k),
            readings: (0..sensors.len())
                .map(|i| Reading {
                    sensor: i,
                    value: values[i][k].map(|v| vec![v]),
                    dydt_per_ms: vec![observed_dydt(&values[i], k, period)],
                    flags: ReadingFlags {
                        lag_transition: i == sensor::CO2 && lag_flag(k),
                        ..ReadingFlags::default()
                    },
                })
                .collect(),
        })
        .collect();

    let truth_rows = (0..n)
        .map(|k| {
            vec![
                (
                    Quantity::Presence,
                    "room".to_string(),
                    vec![truth.presence[k]],
                ),
                (
                    Quantity::AirTemperature,
                    "room".to_string(),
                    vec![truth.temperature[k]],
                ),
                (Quantity::Co2, "room".to_string(), vec![truth.co2[k]]),
            ]
        })
        .collect();

    let fault_labels = cfg
        .faults
        .iter()
        .filter(|f| f.sensor < sensors.len())
        .filter_map(|f| {
            f.end_tick(n).map(|end| FaultLabel {
                sensors: vec![f.sensor],
                kind: f.kind,
                start_ms: at(f.start_tick),
                end_ms: at(end),
            })
        })
        .collect();

    let window = cfg.event_window_ticks.max(1);
    let mut events: Vec<TrueEvent> = truth
        .changes
        .iter()
        .map(|&c| TrueEvent {
            seen_by: sensor::PRESENCE.to_vec(),
            start_ms: at(c),
            end_ms: at((c + window - 1).min(n - 1)),
        })
        .collect();
    events.extend(
        cfg.co2_events
            .iter()
            .filter(|e| e.len_ticks > 0 && e.start_tick < n)
            .map(|e| TrueEvent {
                seen_by: vec![sensor::CO2],
                start_ms: at(e.start_tick),
                end_ms: at(e
                    .start_tick
                    .saturating_add(e.len_ticks)
                    .saturating_sub(1)
                    .min(n - 1)),
            }),
    );

    Fixture {
        sensors,
        ticks,
        truth: truth_rows,
        faults: fault_labels,
        events,
        seed,
    }
}
