//! Microbenchmark: can `eml-core` help a Goertzel detector?
//!
//! Uses an inline copy of the production Goertzel loop (f32 samples, f64
//! state and coefficient, per-sample `is_finite` branch; same shape as
//! `clawft_substrate::goertzel::GoertzelBank::push`) and
//! `std::time::Instant`. Prints one table per question:
//!
//! 1. ns per sample-bin of the Goertzel inner loop.
//! 2. ns per `EmlModel::predict_primary` call by depth and input count.
//! 3. Per-block finalisation: native power/sqrt/log10 vs trained EML models,
//!    with the accuracy of the EML approximation.
//! 4. A learned detection decision over K bin powers vs a fixed threshold on
//!    a synthetic tone-in-noise task, repeated over several seeds.
//!
//! Run: `cargo run -p eml-core --release --example goertzel_eml_bench`.
//! Set `BENCH_CPU` to record the CPU model in the header.

use std::hint::black_box;
use std::time::Instant;

use eml_core::EmlModel;

const RUNS: usize = 9;
const SEEDS: usize = 8;

// ---------------------------------------------------------------- helpers

struct Rng(u64);

impl Rng {
    fn next_u(&mut self) -> f64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as f64 / (1u64 << 53) as f64
    }
    /// Standard normal via Box-Muller.
    fn gauss(&mut self) -> f64 {
        let (a, b) = (self.next_u().max(1e-12), self.next_u());
        (-2.0 * a.ln()).sqrt() * (2.0 * std::f64::consts::PI * b).cos()
    }
}

/// Median of `RUNS` timings, each `f` call returning elapsed ns for `units` units.
fn median_ns_per_unit(units: usize, mut f: impl FnMut()) -> f64 {
    let mut v: Vec<f64> = (0..RUNS)
        .map(|_| {
            let t = Instant::now();
            f();
            t.elapsed().as_nanos() as f64 / units as f64
        })
        .collect();
    v.sort_by(|a, b| a.partial_cmp(b).expect("finite timing"));
    v[RUNS / 2]
}

// ------------------------------------------------- (i) Goertzel inner loop

/// Production loop: f32 samples, f64 coefficient and state, non-finite
/// samples counted and replaced by zero, well-conditioned finish.
#[inline(never)]
fn goertzel_bins<const K: usize>(x: &[f32], coeffs: &[f64; K]) -> ([f32; K], usize) {
    let mut s1 = [0.0_f64; K];
    let mut s2 = [0.0_f64; K];
    let mut rejected = 0_usize;
    for &v in x {
        let v = if v.is_finite() {
            f64::from(v)
        } else {
            rejected += 1;
            0.0
        };
        for i in 0..K {
            let s0 = v + coeffs[i] * s1[i] - s2[i];
            s2[i] = s1[i];
            s1[i] = s0;
        }
    }
    let mut p = [0.0_f32; K];
    for i in 0..K {
        let d = s1[i] - s2[i];
        let q = d * d + (2.0 - coeffs[i]) * s1[i] * s2[i];
        p[i] = if q.is_nan() {
            f32::INFINITY
        } else {
            q.max(0.0) as f32
        };
    }
    (p, rejected)
}

fn bench_loop<const K: usize>(n: usize) -> f64 {
    let x: Vec<f32> = (0..n).map(|i| ((i as f32) * 0.37).sin()).collect();
    let mut coeffs = [0.0_f64; K];
    for (i, c) in coeffs.iter_mut().enumerate() {
        *c = 2.0 * (0.1 + 0.13 * i as f64).cos();
    }
    let reps = (4_000_000 / (n * K)).max(20);
    median_ns_per_unit(reps * n * K, || {
        for _ in 0..reps {
            black_box(goertzel_bins::<K>(black_box(&x), black_box(&coeffs)));
        }
    })
}

// ------------------------------------------------------- (ii) EML predict

fn random_model(depth: usize, inputs: usize, seed: u64) -> EmlModel {
    let mut m = EmlModel::new(depth, inputs, 1);
    let mut r = Rng(seed);
    for p in m.params_slice_mut() {
        *p = r.next_u() * 2.0 - 1.0;
    }
    m
}

fn bench_predict(depth: usize, inputs: usize) -> f64 {
    let m = random_model(depth, inputs, 0x1234_5678 + depth as u64);
    let x: Vec<f64> = (0..inputs).map(|i| 0.1 + 0.1 * i as f64).collect();
    let reps = 100_000;
    median_ns_per_unit(reps, || {
        for _ in 0..reps {
            black_box(m.predict_primary(black_box(&x)));
        }
    })
}

// ------------------------------------------- (iii) finalisation + accuracy

const P_LO: f64 = 1e-4;
const DB_SPAN: f64 = 40.0;

fn db_norm(p: f64) -> f64 {
    (10.0 * p.log10() + DB_SPAN) / DB_SPAN
}

/// Targets are shifted up by `OFFSET`: the EML head output is `exp(l) - ln(r)`
/// clamped at zero, and the shipped trainer stalls at an all-zero output for
/// targets that start at 0 (checked: `sqrt(p)` and `p` do not converge at any
/// depth, `1 + sqrt(p)` does at depth 3). The offset is subtracted on use.
const OFFSET: f64 = 1.0;

fn train_model(depth: usize, f: impl Fn(f64) -> f64, log_spaced: bool) -> (EmlModel, bool) {
    let mut m = EmlModel::new(depth, 1, 1);
    for i in 0..200 {
        let u = i as f64 / 199.0;
        let p = if log_spaced { P_LO.powf(1.0 - u) } else { u };
        m.record(&[p], &[Some(f(p) + OFFSET)]);
    }
    let converged = m.train();
    (m, converged)
}

/// (max abs err, mean abs err) of `pred` vs `truth` over 2000 held-out points.
fn accuracy(pred: impl Fn(f64) -> f64, truth: impl Fn(f64) -> f64, log_spaced: bool) -> (f64, f64) {
    let (mut mx, mut sum) = (0.0_f64, 0.0_f64);
    let n = 2000;
    for i in 0..n {
        let u = (i as f64 + 0.5) / n as f64;
        let p = if log_spaced { P_LO.powf(1.0 - u) } else { u };
        let e = (pred(p) - truth(p)).abs();
        mx = mx.max(e);
        sum += e;
    }
    (mx, sum / n as f64)
}

// ----------------------------------------------------- (iv) detection task

const DET_N: usize = 256;
const DET_FS: f64 = 8000.0;
const DET_FREQS: [f32; 4] = [500.0, 1000.0, 1500.0, 2000.0];

/// One block: noise only, or a tone at one of the watched bins at `snr_db`.
fn det_features(rng: &mut Rng, tone_bin: Option<usize>, snr_db: f64) -> [f64; 4] {
    let amp = (2.0 * 10f64.powf(snr_db / 10.0)).sqrt(); // sigma = 1
    let w = tone_bin.map(|b| 2.0 * std::f64::consts::PI * f64::from(DET_FREQS[b]) / DET_FS);
    let phase = rng.next_u() * std::f64::consts::TAU;
    let x: Vec<f32> = (0..DET_N)
        .map(|n| {
            let t = w.map_or(0.0, |w| amp * (w * n as f64 + phase).sin());
            (t + rng.gauss()) as f32
        })
        .collect();
    let mut coeffs = [0.0_f64; 4];
    for (c, f) in coeffs.iter_mut().zip(DET_FREQS) {
        *c = 2.0 * (2.0 * std::f64::consts::PI * f64::from(f) / DET_FS).cos();
    }
    let (p, _) = goertzel_bins::<4>(&x, &coeffs);
    let total: f64 = DET_N as f64 * x.iter().map(|&v| f64::from(v) * f64::from(v)).sum::<f64>();
    let mut r = [0.0_f64; 4];
    for (o, &pk) in r.iter_mut().zip(p.iter()) {
        *o = f64::from(pk) / total; // fraction of energy in the bin
    }
    r
}

fn det_set(rng: &mut Rng, n: usize) -> Vec<([f64; 4], bool)> {
    (0..n)
        .map(|i| {
            if i % 2 == 0 {
                (det_features(rng, None, 0.0), false)
            } else {
                let snr = -16.0 + 8.0 * rng.next_u(); // -16 .. -8 dB
                let bin = (rng.next_u() * 4.0) as usize % 4;
                (det_features(rng, Some(bin), snr), true)
            }
        })
        .collect()
}

fn max_ratio(r: &[f64; 4]) -> f64 {
    r.iter().cloned().fold(0.0, f64::max)
}

fn scale_features(r: &[f64; 4]) -> [f64; 4] {
    let mut o = [0.0; 4];
    for (a, b) in o.iter_mut().zip(r) {
        *a = (b * DET_N as f64 / 16.0).min(1.0);
    }
    o
}

/// (tpr, fpr, accuracy) at `thr` for a score.
fn rates(set: &[([f64; 4], bool)], score: impl Fn(&[f64; 4]) -> f64, thr: f64) -> (f64, f64, f64) {
    let (mut tp, mut fp, mut pos, mut neg) = (0.0, 0.0, 0.0, 0.0);
    for (f, y) in set {
        let hit = score(f) > thr;
        if *y {
            pos += 1.0;
            tp += f64::from(u8::from(hit));
        } else {
            neg += 1.0;
            fp += f64::from(u8::from(hit));
        }
    }
    (tp / pos, fp / neg, (tp + neg - fp) / (pos + neg))
}

/// Area under the ROC curve via the rank-sum statistic with mid-ranks for ties.
fn auc(set: &[([f64; 4], bool)], score: impl Fn(&[f64; 4]) -> f64) -> f64 {
    let mut s: Vec<(f64, bool)> = set.iter().map(|(f, y)| (score(f), *y)).collect();
    s.sort_by(|a, b| a.0.partial_cmp(&b.0).expect("finite score"));
    let (mut rank_sum, mut pos) = (0.0, 0.0);
    let mut i = 0;
    while i < s.len() {
        let mut j = i;
        while j < s.len() && s[j].0 == s[i].0 {
            j += 1;
        }
        let mid = (i + 1 + j) as f64 / 2.0; // mean of ranks i+1..=j
        for (_, y) in &s[i..j] {
            if *y {
                rank_sum += mid;
                pos += 1.0;
            }
        }
        i = j;
    }
    let neg = s.len() as f64 - pos;
    (rank_sum - pos * (pos + 1.0) / 2.0) / (pos * neg)
}

/// Mean and sample standard deviation.
fn mean_sd(v: &[f64]) -> (f64, f64) {
    let n = v.len() as f64;
    let m = v.iter().sum::<f64>() / n;
    let var = v.iter().map(|x| (x - m).powi(2)).sum::<f64>() / (n - 1.0).max(1.0);
    (m, var.sqrt())
}

/// One seed of the detection task: (fixed, eml) as (tpr, fpr, acc, auc), the
/// fixed threshold, EML convergence, and the trained model.
struct SeedRun {
    fixed: [f64; 4],
    eml: [f64; 4],
    thr: f64,
    converged: bool,
    model: EmlModel,
    sample: [f64; 4],
}

fn run_seed(seed: u64) -> SeedRun {
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15 ^ seed.wrapping_mul(0xD134_2543_DE82_EF95));
    for _ in 0..8 {
        rng.next_u();
    }
    let train = det_set(&mut rng, 600);
    let test = det_set(&mut rng, 4000);
    // Fixed baseline: single threshold on the max bin energy fraction, tuned on train.
    let (mut thr, mut best_acc) = (0.0, 0.0);
    for i in 1..400 {
        let t = i as f64 * 0.0005;
        let (_, _, a) = rates(&train, max_ratio, t);
        if a > best_acc {
            best_acc = a;
            thr = t;
        }
    }
    let mut m = EmlModel::new(3, 4, 1);
    for (f, y) in &train {
        m.record(
            &scale_features(f),
            &[Some(OFFSET + f64::from(u8::from(*y)))],
        );
    }
    let converged = m.train();
    let escore = |f: &[f64; 4]| m.predict_primary(&scale_features(f)) - OFFSET;
    let (ft, ff, fa) = rates(&test, max_ratio, thr);
    let (et, ef, ea) = rates(&test, escore, 0.5);
    let fixed = [ft, ff, fa, auc(&test, max_ratio)];
    let eml = [et, ef, ea, auc(&test, escore)];
    let sample = test[1].0;
    SeedRun {
        fixed,
        eml,
        thr,
        converged,
        model: m,
        sample,
    }
}

// -------------------------------------------------------------------- main

fn main() {
    println!(
        "goertzel_eml_bench (eml-core {} example)",
        env!("CARGO_PKG_VERSION")
    );
    println!(
        "machine: arch={} os={} cpu={}",
        std::env::consts::ARCH,
        std::env::consts::OS,
        std::env::var("BENCH_CPU").unwrap_or_else(|_| "unset (set BENCH_CPU)".into())
    );
    if cfg!(debug_assertions) {
        eprintln!("WARNING: debug build, every timing below is meaningless. Use --release.");
        println!("WARNING: debug build, timings are NOT valid");
    }
    println!(
        "method: median of {RUNS} runs, black_box on inputs/outputs, profile={}\n",
        if cfg!(debug_assertions) {
            "DEBUG"
        } else {
            "release"
        }
    );

    println!(
        "(i) Goertzel production loop (f32 in, f64 state, is_finite branch), ns per sample-bin"
    );
    println!("{:>6} {:>4} {:>12}", "N", "K", "ns/sample-bin");
    let (mut loop_ns, mut loop_ns_k16) = (0.0, 0.0);
    for &n in &[256usize, 1024, 4096] {
        let r = [bench_loop::<1>(n), bench_loop::<4>(n), bench_loop::<16>(n)];
        for (k, v) in [1, 4, 16].iter().zip(r) {
            println!("{n:>6} {k:>4} {v:>12.3}");
        }
        if n == 1024 {
            loop_ns = r[0];
            loop_ns_k16 = r[2];
        }
    }
    println!("(K=1 is latency-bound; K=4/16 interleave bins and approach throughput-bound)\n");

    println!("(ii) EmlModel::predict_primary, 1 head");
    println!(
        "{:>5} {:>7} {:>10} {:>16} {:>17}",
        "depth", "inputs", "ns/call", "= samples (K=1)", "= samples (K=16)"
    );
    let mut p3_8 = 0.0;
    for depth in [2usize, 3, 4, 5] {
        for inputs in [1usize, 4, 8] {
            let ns = bench_predict(depth, inputs);
            if depth == 3 && inputs == 8 {
                p3_8 = ns;
            }
            println!(
                "{depth:>5} {inputs:>7} {ns:>10.1} {:>16.0} {:>17.0}",
                ns / loop_ns,
                ns / loop_ns_k16
            );
        }
    }
    println!();

    println!("(iii) per-block finalisation, power -> magnitude -> dB, N=512 K=4 context");
    let (mag, mag_ok) = train_model(3, f64::sqrt, false);
    let (db, db_ok) = train_model(3, db_norm, true);
    let (mag_max, mag_mean) = accuracy(|p| mag.predict_primary(&[p]) - OFFSET, f64::sqrt, false);
    let (db_max, db_mean) = accuracy(
        |p| (db.predict_primary(&[p]) - OFFSET) * DB_SPAN - DB_SPAN,
        |p| 10.0 * p.log10(),
        true,
    );
    println!(
        "EML models: depth 3, 1 input, 200 training points (targets offset +1), converged: sqrt={mag_ok} dB={db_ok}"
    );
    println!("accuracy over 2000 held-out points:");
    println!(
        "  sqrt(p), p in [0,1], linear spacing   : max abs err {mag_max:.4}  mean {mag_mean:.4} (value range 0..1)"
    );
    println!(
        "  10log10(p), p in [1e-4,1], log spacing: max abs err {db_max:.2} dB  mean {db_mean:.2} dB (range -40..0 dB)"
    );
    let (s1, s2, c) = (black_box(3.1_f32), black_box(-2.2_f32), black_box(1.7_f32));
    let reps = 200_000;
    let power_only = median_ns_per_unit(reps, || {
        for _ in 0..reps {
            let p = black_box(s1) * s1 + s2 * s2 - c * s1 * s2;
            black_box(p > 5.0);
        }
    });
    let native = median_ns_per_unit(reps, || {
        for _ in 0..reps {
            let p = black_box(s1) * s1 + s2 * s2 - c * s1 * s2;
            black_box((p.sqrt(), 10.0 * p.log10()));
        }
    });
    let eml = median_ns_per_unit(reps, || {
        for _ in 0..reps {
            let p = f64::from(black_box(s1) * s1 + s2 * s2 - c * s1 * s2) * 0.01;
            black_box((mag.predict_primary(&[p]), db.predict_primary(&[p])));
        }
    });
    println!("{:<44} {:>10}", "variant", "ns/block");
    println!("{:<44} {:>10.2}", "power + threshold compare", power_only);
    println!(
        "{:<44} {:>10.2}",
        "power + sqrt + log10 (native f32)", native
    );
    println!(
        "{:<44} {:>10.2}",
        "power + 2 EML predicts (sqrt, dB; depth 3)", eml
    );
    println!(
        "for scale: one single-bin N=512 Goertzel block ~ {:.0} ns (N=1024, K=1 rate x 512)\n",
        loop_ns * 512.0
    );

    println!(
        "(iv) detection over K=4 bin powers, N={DET_N}, fs={DET_FS}, tone SNR -16..-8 dB, 50% positives"
    );
    println!(
        "{SEEDS} seeds, each: 600 train blocks, 4000 test blocks; fixed threshold tuned on train, EML at 0.5"
    );
    let runs: Vec<SeedRun> = (0..SEEDS as u64).map(run_seed).collect();
    let conv = runs.iter().filter(|r| r.converged).count();
    println!("EML model: depth 3, 4 inputs, converged on {conv} of {SEEDS} seeds");
    let stat = |pick: &dyn Fn(&SeedRun) -> f64| mean_sd(&runs.iter().map(pick).collect::<Vec<_>>());
    let (fx, thr0, m0) = (black_box(runs[0].sample), runs[0].thr, &runs[0].model);
    let reps = 200_000;
    let fixed_ns = median_ns_per_unit(reps, || {
        for _ in 0..reps {
            black_box(max_ratio(black_box(&fx)) > thr0);
        }
    });
    let eml_ns = median_ns_per_unit(reps, || {
        for _ in 0..reps {
            black_box(m0.predict_primary(&scale_features(black_box(&fx))) - OFFSET > 0.5);
        }
    });
    println!(
        "{:<22} {:>14} {:>14} {:>14} {:>14} {:>11}",
        "decision (mean +- sd)", "TPR", "FPR", "accuracy", "AUC", "ns/decision"
    );
    for (name, which, ns) in [
        ("fixed thr (max frac)", 0, fixed_ns),
        ("EML depth 3 @0.5", 1, eml_ns),
    ] {
        let col = |k: usize| {
            let (m, s) = stat(&|r: &SeedRun| if which == 0 { r.fixed[k] } else { r.eml[k] });
            format!("{m:.3} +- {s:.3}")
        };
        println!(
            "{name:<22} {:>14} {:>14} {:>14} {:>14} {ns:>11.2}",
            col(0),
            col(1),
            col(2),
            col(3)
        );
    }
    let diff: Vec<f64> = runs.iter().map(|r| r.eml[3] - r.fixed[3]).collect();
    let (dm, ds) = mean_sd(&diff);
    println!(
        "paired AUC difference (EML - fixed): {dm:+.4} +- {ds:.4} (sd over seeds); EML AUC higher on {} of {SEEDS} seeds",
        diff.iter().filter(|d| **d > 0.0).count()
    );
    println!("(ns/decision timed on seed 0's model)");
    println!(
        "\nsummary: depth-3/8-input predict = {p3_8:.0} ns = {:.0} single-bin Goertzel samples (K=1 denominator, {loop_ns:.2} ns, latency-bound) or {:.0} sample-bins (K=16 denominator, {loop_ns_k16:.2} ns, throughput-bound)",
        p3_8 / loop_ns,
        p3_8 / loop_ns_k16
    );
}
