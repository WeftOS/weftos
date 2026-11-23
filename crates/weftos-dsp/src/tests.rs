//! Tests against a naive O(N*K) DFT computed in `f64` inside the test.

use core::f64::consts::PI;
use core::num::NonZeroUsize;

use std::{eprintln, string::ToString, vec, vec::Vec};

use super::*;

/// Deterministic xorshift noise in `[-1, 1)`.
pub(super) struct Rng(u64);

impl Rng {
    pub(super) fn next(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        ((self.0 >> 40) as f32 / (1u64 << 23) as f32) - 1.0
    }
}

/// Reference: `y = sum x[m] e^{jw(N-m)}` and `|X|^2` for `X = sum x[m] e^{-jwm}`.
pub(super) fn ref_dft(x: &[f32], omega: f64) -> (f64, f64, f64) {
    let n = x.len() as f64;
    let (mut xr, mut xi) = (0.0, 0.0);
    for (m, &v) in x.iter().enumerate() {
        let a = omega * m as f64;
        xr += f64::from(v) * a.cos();
        xi -= f64::from(v) * a.sin();
    }
    let p = xr * xr + xi * xi;
    // y = e^{jwN} X
    let (c, s) = ((omega * n).cos(), (omega * n).sin());
    (xr * c - xi * s, xr * s + xi * c, p)
}

pub(super) fn omega(f: f32, fs: f32) -> f64 {
    2.0 * PI * f64::from(f) / f64::from(fs)
}

pub(super) fn tone(n: usize, f: f32, fs: f32, amp: f32) -> Vec<f32> {
    (0..n)
        .map(|i| amp * (omega(f, fs) * i as f64).sin() as f32)
        .collect()
}

/// `N * sum x^2`: the scale that bounds any bin power.
pub(super) fn energy_scale(x: &[f32]) -> f64 {
    x.len() as f64 * x.iter().map(|&v| f64::from(v) * f64::from(v)).sum::<f64>()
}

pub(super) fn block(f: f32, fs: f32, x: &[f32]) -> f32 {
    let mut g = Goertzel::new(f, fs).unwrap();
    g.push_block(x);
    g.power()
}

#[test]
fn integer_bin_tone() {
    let (fs, n) = (8000.0, 256);
    let x = tone(n, 500.0, fs, 1.0); // bin 16
    let p = f64::from(block(500.0, fs, &x));
    let want = (n as f64 / 2.0).powi(2);
    assert!((p - want).abs() / want < 1e-4, "got {p}, want {want}");
    let (_, _, rp) = ref_dft(&x, omega(500.0, fs));
    assert!((p - rp).abs() / rp < 1e-4, "got {p}, ref {rp}");
}

#[test]
fn non_integer_bin_matches_reference() {
    let (fs, n) = (8000.0, 256);
    for &f in &[523.3_f32, 1234.5, 77.7, 3999.0] {
        let x = tone(n, f, fs, 0.8);
        let p = f64::from(block(f, fs, &x));
        let (_, _, rp) = ref_dft(&x, omega(f, fs));
        assert!((p - rp).abs() / rp < 1e-3, "f {f}: got {p}, ref {rp}");
        // Centring on the tone keeps the energy a bin-grid DFT splits (images near DC/Nyquist allow 2%).
        let on_grid = f64::from(block((f * n as f32 / fs).round() * fs / n as f32, fs, &x));
        assert!(p >= on_grid * 0.98, "f {f}: centred {p} < grid {on_grid}");
    }
}

#[test]
fn complex_result_matches_reference() {
    let (fs, n) = (8000.0, 200);
    let mut rng = Rng(7);
    let mut x = tone(n, 910.0, fs, 0.6);
    for v in &mut x {
        *v += 0.2 * rng.next();
    }
    let mut g = Goertzel::new(910.0, fs).unwrap();
    g.push_block(&x);
    let c = g.complex().expect("sin(w) known");
    let (yr, yi, _) = ref_dft(&x, omega(910.0, fs));
    let scale = (energy_scale(&x)).sqrt();
    assert!(
        (f64::from(c.re) - yr).abs() < 1e-4 * scale,
        "{} vs {yr}",
        c.re
    );
    assert!(
        (f64::from(c.im) - yi).abs() < 1e-4 * scale,
        "{} vs {yi}",
        c.im
    );
    assert!(Goertzel::from_coeff(1.0).unwrap().complex().is_none());
}

#[test]
fn two_tones_resolved_and_noise_matches_reference() {
    let (fs, n) = (8000.0, 512);
    let mut x = tone(n, 600.0, fs, 1.0);
    for (v, w) in x.iter_mut().zip(tone(n, 1500.0, fs, 0.5)) {
        *v += w;
    }
    let p600 = block(600.0, fs, &x);
    let p1500 = block(1500.0, fs, &x);
    let p1000 = block(1000.0, fs, &x);
    assert!(p600 > 3.0 * p1500 && p1500 > 100.0 * p1000);

    let mut rng = Rng(42);
    let noise: Vec<f32> = (0..n).map(|_| rng.next()).collect();
    for &f in &[100.0_f32, 750.3, 2000.0, 3100.9] {
        let p = f64::from(block(f, fs, &noise));
        let (_, _, rp) = ref_dft(&noise, omega(f, fs));
        assert!(
            (p - rp).abs() < 1e-5 * energy_scale(&noise),
            "f {f}: {p} vs {rp}"
        );
    }
}

#[test]
fn bank_matches_single_bins() {
    let (fs, n) = (8000.0, 300);
    let mut rng = Rng(3);
    let x: Vec<f32> = (0..n).map(|_| rng.next()).collect();
    let freqs = [200.0, 440.0, 1000.5, 3500.0];
    let mut bank = GoertzelBank::new(freqs, fs).unwrap();
    bank.push_block(&x);
    for (p, f) in bank.powers().iter().zip(freqs) {
        assert_eq!(*p, block(f, fs, &x));
    }
    assert_eq!(bank.len(), n);
    bank.reset();
    assert!(bank.is_empty() && bank.powers() == [0.0; 4]);
}

#[test]
fn dc_and_nyquist() {
    let n = 128;
    let dc = vec![0.5_f32; n];
    let p = f64::from(block(0.0, 8000.0, &dc));
    let want = (0.5 * n as f64).powi(2);
    assert!((p - want).abs() / want < 1e-4, "dc {p} vs {want}");

    let alt: Vec<f32> = (0..n)
        .map(|i| if i % 2 == 0 { 0.5 } else { -0.5 })
        .collect();
    let p = f64::from(block(4000.0, 8000.0, &alt));
    assert!((p - want).abs() / want < 1e-4, "nyquist {p} vs {want}");
    assert!(block(0.0, 8000.0, &alt) < 1e-3);
}

#[test]
fn validation_rejects_bad_input_without_panic() {
    assert_eq!(
        Goertzel::new(100.0, 0.0),
        Err(GoertzelError::InvalidSampleRate)
    );
    assert_eq!(
        Goertzel::new(100.0, -8.0),
        Err(GoertzelError::InvalidSampleRate)
    );
    assert_eq!(
        Goertzel::new(-1.0, 8000.0),
        Err(GoertzelError::FrequencyOutOfRange)
    );
    assert_eq!(
        Goertzel::new(4001.0, 8000.0),
        Err(GoertzelError::FrequencyOutOfRange)
    );
    assert_eq!(
        Goertzel::new(f32::NAN, 8000.0),
        Err(GoertzelError::NonFiniteParameter)
    );
    assert_eq!(
        Goertzel::new(1.0, f32::INFINITY),
        Err(GoertzelError::NonFiniteParameter)
    );
    assert_eq!(
        Goertzel::from_coeff(2.5),
        Err(GoertzelError::InvalidCoefficient)
    );
    assert_eq!(
        Goertzel::from_coeff(f32::NAN),
        Err(GoertzelError::InvalidCoefficient)
    );
    assert_eq!(block_power(&[], 1.0), Err(GoertzelError::EmptyWindow));
    assert!(GoertzelBank::<2>::new([100.0, 9000.0], 8000.0).is_err());
    assert_eq!(
        SlidingGoertzel::<0>::new(1.0, 8.0, 1.0, None).unwrap_err(),
        GoertzelError::EmptyWindow
    );
    assert_eq!(
        SlidingGoertzel::<8>::new(1.0, 8.0, 1.5, None).unwrap_err(),
        GoertzelError::InvalidDamping
    );
    assert_eq!(
        GoertzelQ15::new(100.0, 8000.0, 16),
        Err(GoertzelError::InvalidShift)
    );
    assert_eq!(
        GoertzelQ15::from_coeff_q28(i32::MAX, 0),
        Err(GoertzelError::InvalidCoefficient)
    );
    assert!(!GoertzelError::InvalidShift.to_string().is_empty());
}

#[test]
fn non_finite_samples_do_not_poison_state() {
    let mut g = Goertzel::new(500.0, 8000.0).unwrap();
    let x = tone(64, 500.0, 8000.0, 1.0);
    for (i, &v) in x.iter().enumerate() {
        g.push(if i == 10 { f32::NAN } else { v });
    }
    g.push(f32::INFINITY);
    assert_eq!(g.non_finite_count(), 2);
    assert!(g.power().is_finite() && g.power() > 0.0);
    // Overflow of the state is reported, not hidden.
    let mut big = Goertzel::from_coeff(2.0).unwrap();
    for _ in 0..4 {
        big.push(f32::MAX);
    }
    assert_eq!(big.power(), f32::INFINITY);
}

pub(super) fn q15_samples(x: &[f32]) -> Vec<i16> {
    x.iter().map(|&v| (v * 32767.0).round() as i16).collect()
}

fn q15_vs_f32_rel_err(x: &[f32], f: f32, fs: f32) -> f64 {
    let q = q15_samples(x);
    let xf: Vec<f32> = q.iter().map(|&v| f32::from(v) / 32768.0).collect();
    let mut g = GoertzelQ15::new(f, fs, 0).unwrap();
    g.push_block(&q);
    assert!(!g.saturated());
    let pq = f64::from(g.power_f32());
    let pf = f64::from(block(f, fs, &xf));
    (pq - pf).abs() / pf.max(1e-12)
}

#[test]
fn q15_agrees_with_f32() {
    let (fs, n) = (8000.0, 256);
    let mut worst = 0.0_f64;
    for &f in &[100.0_f32, 500.0, 523.3, 1500.0, 3000.0, 3900.0] {
        let x = tone(n, f, fs, 0.5);
        let e = q15_vs_f32_rel_err(&x, f, fs);
        eprintln!("q15 tone f={f}: rel err {e:.3e}");
        worst = worst.max(e);
    }
    assert!(worst < 1e-4, "worst tone rel err {worst}");

    // Noise: compare absolute error to the energy scale.
    let mut rng = Rng(11);
    let x: Vec<f32> = (0..n).map(|_| 0.25 * rng.next()).collect();
    let q = q15_samples(&x);
    let xf: Vec<f32> = q.iter().map(|&v| f32::from(v) / 32768.0).collect();
    let mut worst_abs = 0.0_f64;
    for &f in &[100.0_f32, 750.3, 2000.0, 3100.9] {
        let mut g = GoertzelQ15::new(f, fs, 0).unwrap();
        g.push_block(&q);
        let e = (f64::from(g.power_f32()) - f64::from(block(f, fs, &xf))).abs() / energy_scale(&xf);
        eprintln!("q15 noise f={f}: abs err / energy {e:.3e}");
        worst_abs = worst_abs.max(e);
    }
    assert!(worst_abs < 1e-5, "worst noise err {worst_abs}");
}

#[test]
fn q15_block_limit_and_saturation() {
    assert_eq!(max_block_len(0), 361);
    assert_eq!(max_block_len(4), 1447);
    assert_eq!(max_block_len(16), 0);
    // Worst case: full-scale negative DC at the documented limit.
    let mut g = GoertzelQ15::from_coeff_q28(2 << COEFF_FRAC_BITS, 0).unwrap();
    for _ in 0..361 {
        g.push(i16::MIN);
    }
    assert!(!g.saturated());
    let want = (32768.0_f64 * 361.0).powi(2); // (A*N)^2 for DC power
    let got = f64::from(g.power_f32()) * (1u64 << 30) as f64;
    assert!((got - want).abs() / want < 1e-3, "{got} vs {want}");
    // One more sample, and the next, overflow; saturation is flagged, no wrap.
    g.push(i16::MIN);
    g.push(i16::MIN);
    assert!(g.saturated());
    g.reset();
    assert!(!g.saturated() && g.is_empty());
    // Pre-shift extends the limit.
    let mut s = GoertzelQ15::from_coeff_q28(2 << COEFF_FRAC_BITS, 4).unwrap();
    assert_eq!(s.block_limit(), 1447);
    for _ in 0..1447 {
        s.push(i16::MIN);
    }
    assert!(!s.saturated());
    // Nyquist worst case is symmetric.
    let mut ny = GoertzelQ15::from_coeff_q28(-(2 << COEFF_FRAC_BITS), 0).unwrap();
    for i in 0..361 {
        ny.push(if i % 2 == 0 { i16::MIN } else { i16::MAX });
    }
    assert!(!ny.saturated());
    // Silence and extreme single samples never panic.
    let mut z = GoertzelQ15::new(1000.0, 8000.0, 0).unwrap();
    z.push_block(&[0; 64]);
    assert_eq!(z.power_raw(), 0);
    z.push(i16::MAX);
    z.push(i16::MIN);
}

fn run_sliding<const N: usize>(
    s: &mut SlidingGoertzel<N>,
    x: &[f32],
    f: f32,
    fs: f32,
) -> (f64, f64) {
    let mut worst_rel = 0.0_f64;
    let mut worst_fill = 0.0_f64;
    for (i, &v) in x.iter().enumerate() {
        s.push(v);
        if i + 1 >= N {
            let want = f64::from(block(f, fs, &x[i + 1 - N..=i]));
            let got = f64::from(s.power());
            let e = (got - want).abs() / want.max(1e-3 * N as f64);
            worst_rel = worst_rel.max(e);
        } else {
            worst_fill = worst_fill.max(f64::from(s.power()));
        }
    }
    (worst_rel, worst_fill)
}

#[test]
fn sliding_matches_block_after_fill() {
    let (fs, f) = (8000.0, 523.3);
    let mut rng = Rng(5);
    let mut x = tone(2000, f, fs, 0.7);
    for v in &mut x {
        *v += 0.3 * rng.next();
    }
    let mut s = SlidingGoertzel::<128>::new(f, fs, 1.0, NonZeroUsize::new(512)).unwrap();
    assert!(!s.is_full());
    let (rel, _) = run_sliding(&mut s, &x, f, fs);
    assert!(s.is_full());
    eprintln!("sliding r=1 resync=512: worst rel err {rel:.3e}");
    assert!(rel < 1e-3, "rel err {rel}");

    // Complex value equals the block complex value when r = 1.
    let mut g = Goertzel::new(f, fs).unwrap();
    g.push_block(&x[x.len() - 128..]);
    let (c, bc) = (s.complex(), g.complex().unwrap());
    assert!((c.re - bc.re).abs() < 1e-2 && (c.im - bc.im).abs() < 1e-2);
}

#[test]
fn sliding_damped_matches_weighted_reference() {
    let (fs, f, r) = (8000.0_f32, 700.0_f32, 0.995_f32);
    let x = tone(600, f, fs, 1.0);
    let mut s = SlidingGoertzel::<64>::new(f, fs, r, None).unwrap();
    s.push_block(&x);
    let w = omega(f, fs);
    let (mut re, mut im) = (0.0_f64, 0.0_f64);
    for k in 0..64 {
        let mag = f64::from(r).powi(k as i32 + 1);
        let ph = w * (k as f64 + 1.0);
        let xv = f64::from(x[x.len() - 1 - k]);
        re += mag * ph.cos() * xv;
        im += mag * ph.sin() * xv;
    }
    let want = re * re + im * im;
    let got = f64::from(s.power());
    assert!((got - want).abs() / want < 1e-3, "{got} vs {want}");
}

/// Measured 0 (below f32 resolution) at 400k samples with the f64 state; the
/// old f32 state gave 1e-4 at 1M. 1e-5 leaves headroom and still fails a regression to f32.
const DRIFT_BOUND: f64 = 1e-5;

#[test]
fn sliding_drift_without_and_with_guards() {
    let (fs, f) = (8000.0, 523.3);
    let mut rng = Rng(9);
    let m = 400_000;
    let x: Vec<f32> = tone(m, f, fs, 0.5)
        .into_iter()
        .map(|v| v + 0.2 * rng.next())
        .collect();
    let want = f64::from(block(f, fs, &x[m - 256..]));
    let mut rel = [0.0_f64; 3];
    let cfgs = [(1.0, None), (0.9999, None), (1.0, NonZeroUsize::new(4096))];
    for (i, (r, rs)) in cfgs.into_iter().enumerate() {
        let mut s = SlidingGoertzel::<256>::new(f, fs, r, rs).unwrap();
        s.push_block(&x);
        rel[i] = (f64::from(s.power()) - want).abs() / want;
    }
    eprintln!(
        "drift after {m} samples (N=256): r=1 {:.2e}, r=0.9999 {:.2e} (taper incl.), r=1+resync {:.2e}",
        rel[0], rel[1], rel[2]
    );
    assert!(rel[2] < 1e-3, "resync drift {}", rel[2]);
    assert!(rel[0] < DRIFT_BOUND, "undamped drift {}", rel[0]);
}

#[test]
fn sliding_recovers_from_non_finite_input() {
    let mut s = SlidingGoertzel::<32>::new(500.0, 8000.0, 1.0, None).unwrap();
    s.push(f32::NAN);
    s.push(f32::INFINITY);
    for i in 0..64 {
        s.push((omega(500.0, 8000.0) * f64::from(i)).sin() as f32);
    }
    assert!(s.power().is_finite());
    assert!((s.power() - 256.0).abs() < 2.0, "power {}", s.power());
    s.reset();
    assert!(!s.is_full() && s.power() == 0.0);
}
