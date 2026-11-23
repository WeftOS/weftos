//! Precision regression tests: low frequency, long blocks, shifted Q15.

use super::tests::{block, omega, q15_samples, ref_dft, tone};
use std::{eprintln, vec, vec::Vec};

use super::*;

/// Input with a large DC part and a weak tone, so low-frequency bins are hard.
fn dc_plus_tone(n: usize) -> Vec<f32> {
    (0..n)
        .map(|i| 0.1 + 0.05 * (0.7 * i as f64).sin() as f32)
        .collect()
}

/// Relative error of the `f32`-API power against the `f64` DFT.
fn low_freq_rel_err(n: usize, f: f32, fs: f32) -> f64 {
    let x = dc_plus_tone(n);
    let p = f64::from(block(f, fs, &x));
    let (_, _, rp) = ref_dft(&x, omega(f, fs));
    (p - rp).abs() / rp
}

#[test]
fn low_frequency_long_block_matches_reference() {
    // The cases that were 20 to 100 percent wrong with an f32 state.
    let cases = [
        (4096, 1.0_f32, 8000.0_f32),
        (4096, 0.0, 8000.0),
        (16384, 0.0, 8000.0),
        (8192, 0.3, 1000.0),
        (16384, 0.5, 8000.0),
        (65536, 0.25, 8000.0),
    ];
    for (n, f, fs) in cases {
        let e = low_freq_rel_err(n, f, fs);
        eprintln!("low freq N={n} f={f} fs={fs}: rel err {e:.2e}");
        assert!(e < LOW_FREQ_TOL, "N={n} f={f} fs={fs}: rel err {e:.3e}");
    }
}

const LOW_FREQ_TOL: f64 = 1e-6;

#[test]
fn low_frequency_bank_and_complex_match_reference() {
    let x = dc_plus_tone(4096);
    let mut bank = GoertzelBank::<2>::new([1.0, 0.0], 8000.0).unwrap();
    bank.push_block(&x);
    for (p, f) in bank.powers().into_iter().zip([1.0_f32, 0.0]) {
        let (_, _, rp) = ref_dft(&x, omega(f, 8000.0));
        assert!(
            (f64::from(p) - rp).abs() / rp < LOW_FREQ_TOL,
            "f {f}: {p} vs {rp}"
        );
    }
    let mut g = Goertzel::new(1.0, 8000.0).unwrap();
    g.push_block(&x);
    let c = g.complex().unwrap();
    let (yr, yi, rp) = ref_dft(&x, omega(1.0, 8000.0));
    let mag = rp.sqrt();
    assert!(
        (f64::from(c.re) - yr).abs() < 1e-5 * mag,
        "{} vs {yr}",
        c.re
    );
    assert!(
        (f64::from(c.im) - yi).abs() < 1e-5 * mag,
        "{} vs {yi}",
        c.im
    );
}

#[test]
fn high_power_overflow_is_reported_not_wrong() {
    // The state is f64, so the f32 power can only overflow on the way out.
    let mut g = Goertzel::from_coeff(2.0).unwrap();
    g.push_block(&vec![1.0e30_f32; 64]);
    assert_eq!(g.power(), f32::INFINITY);
}

#[test]
fn q15_shifted_accuracy_and_rounding_bias() {
    let fs = 8000.0_f32;
    for shift in [1_u8, 3, 4] {
        let n = (max_block_len(shift) as usize).min(1024);
        let mut worst = 0.0_f64;
        for &f in &[500.0_f32, 523.3, 1500.0, 3000.0] {
            let x = tone(n, f, fs, 0.5);
            let q = q15_samples(&x);
            let xf: Vec<f32> = q.iter().map(|&v| f32::from(v) / 32768.0).collect();
            let mut g = GoertzelQ15::new(f, fs, shift).unwrap();
            g.push_block(&q);
            assert!(!g.saturated());
            let (_, _, rp) = ref_dft(&xf, omega(f, fs));
            let e = (f64::from(g.power_f32()) - rp).abs() / rp;
            eprintln!("q15 shift {shift} f={f}: rel err vs f64 DFT {e:.3e}");
            worst = worst.max(e);
        }
        // Measured worst 1.7e-5 / 5.1e-5 / 9.9e-5 at shift 1 / 3 / 4: pre-shift quantisation noise.
        assert!(
            worst < 2.0e-5 * f64::from(1_u32 << shift),
            "shift {shift}: {worst}"
        );
    }
    // Zero-mean low-level input has no DC bias from the pre-shift.
    let alt: Vec<i16> = (0..256).map(|i| if i % 2 == 0 { 1 } else { -1 }).collect();
    let mut dc = GoertzelQ15::new(0.0, 8000.0, 4).unwrap();
    dc.push_block(&alt);
    // Floor shifting would give a -0.5 LSB mean and a DC power of 16384 here.
    assert_eq!(dc.power_raw(), 0, "pre-shift DC bias");
}

#[test]
fn lowest_spectral_band_long_window_matches_reference() {
    // The 125 Hz band of the microphone analyser at 16 kHz, with the
    // 8000-sample window it uses by default.
    for n in [8000, 65536] {
        let e = low_freq_rel_err(n, 125.0, 16000.0);
        eprintln!("125 Hz N={n} fs=16000: rel err {e:.2e}");
        assert!(e < LOW_FREQ_TOL, "N={n}: rel err {e:.3e}");
    }
}
