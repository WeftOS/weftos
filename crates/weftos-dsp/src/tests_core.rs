//! Tests that need neither `std` nor trigonometry: they build detectors
//! from caller-supplied coefficients, so they also run without the `std`
//! feature.

use super::*;

/// One sample of a tone at `fs / 4`: `sin(pi n / 2)` is 0, 1, 0, -1, ...
fn quarter_fs(n: usize) -> f32 {
    [0.0, 1.0, 0.0, -1.0][n % 4]
}

#[test]
fn from_coeff_finds_quarter_rate_tone() {
    let mut g = Goertzel::from_coeff(0.0).expect("coefficient 0 is valid");
    for n in 0..64 {
        g.push(quarter_fs(n));
    }
    let p = g.power();
    assert!((p - 1024.0).abs() < 1e-3, "power {p}");
}

#[test]
fn bank_separates_quarter_rate_from_dc() {
    // 2 cos(pi/2) = 0 and 2 cos(0) = 2.
    let mut bank = GoertzelBank::<2>::from_coeffs([0.0, 2.0]).expect("valid coefficients");
    for n in 0..64 {
        bank.push(quarter_fs(n));
    }
    let [tone, dc] = bank.powers();
    assert!((tone - 1024.0).abs() < 1e-3, "tone {tone}");
    assert!(dc < 1e-3, "dc {dc}");
}

#[test]
fn q15_from_coeff_q28_finds_quarter_rate_tone() {
    let mut g = GoertzelQ15::from_coeff_q28(0, 0).expect("valid");
    for n in 0..64 {
        g.push([0_i16, 8192, 0, -8192][n % 4]);
    }
    // Amplitude 0.25 of full scale, N = 64: power (0.25 * 32)^2 = 64.
    let want = 64.0_f64;
    let got = f64::from(g.power_f32());
    assert!((got - want).abs() / want < 1e-3, "got {got}, want {want}");
}

#[test]
fn sliding_from_phasor_tracks_quarter_rate_tone() {
    let mut s = SlidingGoertzel::<64>::from_phasor(0.0, 1.0, 1.0, None).expect("valid phasor");
    for n in 0..200 {
        s.push(quarter_fs(n));
    }
    assert!(s.is_full());
    assert!((s.power() - 1024.0).abs() < 1.0, "power {}", s.power());
}

#[test]
fn rejects_out_of_range_coefficient() {
    assert_eq!(
        Goertzel::from_coeff(2.5).unwrap_err(),
        GoertzelError::InvalidCoefficient
    );
    assert_eq!(
        Goertzel::from_coeff(f32::NAN).unwrap_err(),
        GoertzelError::InvalidCoefficient
    );
}
