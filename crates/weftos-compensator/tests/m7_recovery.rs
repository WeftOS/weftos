//! M7 recovery: a Persistent link leaves Persistent only after the recovery hysteresis, and never
//! on silence.

mod m7_common;

use m7_common::drive;
use weftos_compensator::fixture::{E0bConfig, GhostSpec, e0b, e0b_sensor};
use weftos_compensator::model::FaultKind;
use weftos_sensor_health::{ContradictionHealth, Verdict};

const SEEDS: [u64; 3] = [1, 2, 3];
/// The tracker's default recover window: `max(600 s, 2 x enter window)` = 600 s.
const RECOVER_MS: i64 = 600_000;
/// One of the five buckets of the recover window.
const BUCKET_MS: i64 = 120_000;
/// The tracker's default `p_exit`.
const P_EXIT: f64 = 0.1;

#[test]
fn link_leaves_persistent_only_after_the_recovery_window_of_fresh_data() {
    for seed in SEEDS {
        // Ghost only. With the default CFO span a fan-out latch can re-suspend link A (see
        // m7_fanout.rs), which would confound the recovery timing.
        let cfg = E0bConfig {
            own_tx: None,
            cfo: None,
            ..E0bConfig::default()
        };
        let fx = e0b(seed, &cfg);
        let ghost = fx
            .faults
            .iter()
            .find(|f| f.kind == FaultKind::MultipathGhost)
            .expect("ghost");
        let run = drive(&fx);
        let a = e0b_sensor::LINK_A;
        let persistent = run
            .first_at(a, ContradictionHealth::Persistent, ghost.start_ms)
            .expect("Persistent");
        let left = run
            .first_not(a, ContradictionHealth::Persistent, persistent)
            .unwrap_or_else(|| panic!("seed {seed}: link A never left Persistent"));
        let after_end_s = (left - ghost.end_ms) / 1000;
        eprintln!("m7 recovery seed {seed}: left Persistent {after_end_s} s after the ghost ended");
        // The tracker's recover window is 600 s in five 120 s buckets, and the exit rule is
        // "contradicted fraction at most p_exit (0.1) over the window", not "no contradicted tick".
        // So the ghost's last ticks can still sit in the oldest bucket when the lane exits: the
        // earliest exit is one bucket short of the full window.
        assert!(
            left >= ghost.end_ms + RECOVER_MS - BUCKET_MS,
            "seed {seed}: left {after_end_s} s after the ghost ended"
        );
        let (c, e) = trailing_share(&run, a, left, RECOVER_MS - BUCKET_MS / 2);
        assert!(
            c as f64 <= P_EXIT * e as f64,
            "seed {seed}: {c} contradicted of {e} eligible in the trailing 540 s"
        );
        let end = fx.ticks.last().expect("ticks").at_ms;
        assert!(
            left < end,
            "seed {seed}: did not leave before the run ended"
        );
        assert_eq!(
            run.ticks.last().expect("ticks").health_after[a],
            ContradictionHealth::Clear,
            "seed {seed}"
        );
    }
}

#[test]
fn silence_does_not_clear_a_persistent_link() {
    for seed in SEEDS {
        // The ghost never ends; after it is Persistent the link goes silent (dropouts) for the
        // rest of the run, far longer than the recover window.
        let cfg = E0bConfig {
            ghost: Some(GhostSpec {
                start_tick: 300,
                end_tick: None,
                bias_m: [1.6, -1.2],
            }),
            own_tx: None,
            cfo: None,
            ..E0bConfig::default()
        };
        let mut fx = e0b(seed, &cfg);
        let silent_from = 700;
        for tick in &mut fx.ticks[silent_from..] {
            for r in &mut tick.readings {
                if r.sensor == e0b_sensor::LINK_A {
                    r.value = None;
                }
            }
        }
        let run = drive(&fx);
        let a = e0b_sensor::LINK_A;
        let before = &run.ticks[silent_from - 1];
        assert_eq!(
            before.health_after[a],
            ContradictionHealth::Persistent,
            "seed {seed}"
        );
        let silent_s = (fx.ticks.last().expect("ticks").at_ms - before.at_ms) / 1000;
        assert!(
            silent_s * 1000 > 2 * RECOVER_MS,
            "silence must outlast the window twice"
        );
        assert!(
            run.ticks[silent_from..]
                .iter()
                .all(|t| t.health_after[a] == ContradictionHealth::Persistent),
            "seed {seed}: silence cleared the link"
        );
        eprintln!("m7 silence seed {seed}: Persistent held through {silent_s} s of silence");
    }
}

/// `(contradicted, eligible)` gate verdicts of `sensor` in the `span_ms` up to and including `at_ms`.
fn trailing_share(run: &m7_common::Run, sensor: usize, at_ms: i64, span_ms: i64) -> (usize, usize) {
    let (mut c, mut e) = (0, 0);
    for t in run
        .ticks
        .iter()
        .filter(|t| t.at_ms <= at_ms && t.at_ms > at_ms - span_ms)
    {
        match &t.verdicts[sensor] {
            Some(Verdict::Contradicted) => {
                c += 1;
                e += 1;
            }
            Some(Verdict::Supported) => e += 1,
            _ => {}
        }
    }
    (c, e)
}
