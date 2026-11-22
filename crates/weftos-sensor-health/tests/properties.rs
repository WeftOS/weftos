//! Statistical properties, as seeded loops (no proptest in the workspace). Every assertion names
//! the seed so a failure reproduces. The signal model is in `common/sim.rs`.

mod common;

use common::kit::{Kit, THREE};
use common::sim::{STEP_MS, Scenario, Tally, run};
use rand::rngs::StdRng;
use rand::{Rng, SeedableRng};
use weftos_sensor_health::{ContradictionHealth as H, UnixMillis};

const SEEDS: [u64; 3] = [11, 29, 53];

/// Healthy AR(1) innovations, three agreeing independent rigs: zero Persistent entries. Each
/// seed is one sensor of `ticks_per_seed` ticks at 1 Hz.
fn ar1_false_alarm(ticks_per_seed: i64, seeds: &[u64]) {
    let mut total = Tally::default();
    for &seed in seeds {
        let mut rng = StdRng::seed_from_u64(seed);
        let t = run(&mut rng, ticks_per_seed, &Scenario::healthy(0.9));
        assert_eq!(
            t.persistent_entries, 0,
            "seed {seed}: Persistent entered on a healthy AR(1) sensor: {t:?}"
        );
        assert!(
            t.max_health.is_none_or(|h| h < H::Persistent),
            "seed {seed}: {t:?}"
        );
        total.ticks += t.ticks;
        total.accepted += t.accepted;
        total.accepted_contradicted += t.accepted_contradicted;
        total.downgraded += t.downgraded;
    }
    println!(
        "AR(1) rho=0.9, defaults: {} ticks over {} seeds, {} eligible, {} contradicted \
         (rate {:.5}), {} downgraded, 0 Persistent entries",
        total.ticks,
        seeds.len(),
        total.accepted,
        total.accepted_contradicted,
        total.contradicted_rate(),
        total.downgraded
    );
}

#[test]
fn ar1_false_alarm_zero_persistent_entries() {
    ar1_false_alarm(1_000_000, &SEEDS);
}

#[test]
#[ignore = "10^7 ticks: run in a CI lane with --run-ignored"]
fn ar1_false_alarm_zero_persistent_entries_1e7() {
    ar1_false_alarm(10_000_000, &SEEDS);
}

/// A bias on the target itself (rigs agree and are right) enters Persistent within one enter
/// window plus one bucket of the bias starting.
#[test]
fn bias_on_target_enters_within_window() {
    for seed in [3_u64, 5, 8, 13, 21] {
        for bias in [4.5_f64, 6.0, 9.0] {
            let mut rng = StdRng::seed_from_u64(seed);
            let onset = 600;
            let sc = Scenario {
                rho: 0.9,
                target_bias: bias,
                rig_bias: [0.0; 3],
                bias_from_tick: onset,
            };
            let t = run(&mut rng, onset + 900, &sc);
            let first = t
                .first_persistent_ms
                .unwrap_or_else(|| panic!("seed {seed} bias {bias}: never entered: {t:?}"));
            let lag_ms = first - onset * STEP_MS;
            assert!(
                (0..=360_000).contains(&lag_ms),
                "seed {seed} bias {bias}: entered {lag_ms} ms after onset (limit 360000): {t:?}"
            );
        }
    }
}

/// One biased rig never gets a healthy target into Persistent: it either breaks the rig
/// agreement (votes become Uncorroborated) or shifts the innovation too little to reach p_enter.
#[test]
fn bias_on_one_rig_never_puts_target_in_persistent() {
    for seed in [2_u64, 4, 6, 10, 14] {
        for bias in [2.0_f64, 3.5, 4.2, 5.0, 8.0, 15.0] {
            let mut rng = StdRng::seed_from_u64(seed);
            let sc = Scenario {
                rho: 0.9,
                target_bias: 0.0,
                rig_bias: [bias, 0.0, 0.0],
                bias_from_tick: 300,
            };
            let t = run(&mut rng, 40_000, &sc);
            assert_eq!(
                t.persistent_entries, 0,
                "seed {seed} rig bias {bias}: target entered Persistent: {t:?}"
            );
            if bias >= 5.0 {
                assert!(
                    t.downgraded > 1_000,
                    "seed {seed} rig bias {bias}: disagreeing rigs should downgrade votes: {t:?}"
                );
            }
        }
    }
}

/// Plays `n` contradicted ticks at 1 Hz from `start_ms`, then returns the last time.
fn burst(kit: &mut Kit, start_ms: i64, n: i64) -> i64 {
    kit.drive("s", "p1", (start_ms, STEP_MS), n, true, &["rig-a", "rig-b"])
}

/// Contradictions confined to two buckets never enter, whatever their share of the window: the
/// bucket rule (min_buckets 3) is the only thing that stops them. A spread burst enters (control).
#[test]
fn contradictions_concentrated_in_two_buckets_never_enter() {
    let bucket_ms = 60_000;
    for seed in [1_u64, 7, 19, 31, 43, 61] {
        let mut rng = StdRng::seed_from_u64(seed);
        let mut kit = Kit::new(&["s"], &THREE);
        let mut t = 0_i64;
        for cycle in 0..200 {
            let bucket = t.div_euclid(bucket_ms) + 1;
            let offset = rng.gen_range(0..bucket_ms);
            let len = rng.gen_range(20..=60_i64);
            let start = bucket * bucket_ms + offset;
            let end = burst(&mut kit, start, len);
            assert!(
                end.div_euclid(bucket_ms) - start.div_euclid(bucket_ms) <= 1,
                "burst must stay inside two buckets"
            );
            assert!(
                kit.health("s") < H::Persistent,
                "seed {seed} cycle {cycle}: entered with {len} contradicted ticks in two buckets"
            );
            // Quiet gap longer than the enter window so bursts never share a window.
            let gap = rng.gen_range(310_000..700_000);
            let _ = kit.tracker.advance(UnixMillis::new(end + gap));
            t = end + gap;
        }
    }
    // Control: the same ticks spread over three buckets do enter.
    let mut kit = Kit::new(&["s"], &THREE);
    kit.drive("s", "p1", (0, 7_000), 20, true, &["rig-a", "rig-b"]);
    assert_eq!(kit.health("s"), H::Persistent, "control must enter");
}
