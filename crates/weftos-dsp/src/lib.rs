//! Goertzel single-bin spectral power for a handful of known frequencies.
//!
//! The Goertzel recurrence evaluates one DFT bin per pass over the samples
//! with two multiply-adds of state per bin and no sample buffer. It also
//! takes any target frequency, not only multiples of `fs / N`.
//!
//! # Forms
//!
//! | Type | Arithmetic | Use |
//! |---|---|---|
//! | [`Goertzel`] | `f32` in, `f64` state | one bin, power or complex value |
//! | [`GoertzelBank`] | `f32` in, `f64` state | `K` bins, one pass over the samples |
//! | [`GoertzelQ15`] | `i16` input, `i32` state | cores without an FPU |
//! | [`SlidingGoertzel`] | `f32` in, `f64` state | fresh power every sample |
//!
//! # Precision
//!
//! The resonator state grows like `1 / sin(w)` (up to `N^2 / 2` at DC)
//! while the answer is only about `N`, and the coefficient `2 cos(w)` sits
//! within `w^2` of 2 at low frequency. In `f32` both lose all their bits
//! (measured: 26 percent power error at 1 Hz / 8 kHz with `N = 4096`, and
//! a result of exactly 0 for DC at `N = 16384`). The `f32` types therefore
//! keep the coefficient and the state in `f64` and only the input samples
//! and the returned power are `f32`. With the well-conditioned finish
//! below, the measured relative power error against an `f64` DFT is under
//! `5e-8` for `N` up to 65536 at 0 to 1 Hz (DC included) with a `1e-6`
//! test bound; the state rounding grows with `N`, so check a
//! block length well beyond `1e5` before trusting more than six digits.
//! `f64` is a cheap choice on FPU cores; cores without one use
//! [`GoertzelQ15`], whose accuracy envelope is in its own docs.
//!
//! # `no_std`
//!
//! The crate is `#![no_std]` with `forbid(unsafe_code)`, has no
//! dependencies and never allocates. The default `std` feature adds only
//! the `new` convenience constructors (which need `cos` and `sin`) and the
//! `std::error::Error` impl for [`GoertzelError`]. Without it, build
//! detectors from precomputed coefficients with the `from_*` constructors.
//!
//! # Goertzel or FFT
//!
//! Per sample and per bin the block recurrence costs 3 flops
//! (`s0 = x + c*s1 - s2`). A complex FFT costs about `5 N log2 N` flops for
//! all bins and a real FFT about `2.5 N log2 N`. Dividing gives the
//! break-even bin count: roughly `1.7 log2 N` against a complex FFT and
//! `0.8 log2 N` against a real FFT. Optimised SIMD FFTs pull both lower,
//! so use the rule of thumb "K at most about `log2 N`" and measure when it
//! is close.
//!
//! | N | log2 N | break-even K vs complex FFT | vs real FFT |
//! |---|---|---|---|
//! | 256 | 8 | 13 | 7 |
//! | 512 | 9 | 15 | 7.5 |
//! | 1024 | 10 | 17 | 8 |
//! | 4096 | 12 | 20 | 10 |
//!
//! Prefer the FFT when you need most bins (mel filterbanks, band-energy
//! ratios over hundreds of bins) or a resynthesisable spectrum. Prefer
//! Goertzel for a few tones or bands, for frequencies that do not sit on a
//! bin of a convenient `N`, for streaming use where an `N`-sample buffer is
//! unwelcome, and on cores without an FPU (see [`GoertzelQ15`]).
//!
//! # Windowing and leakage
//!
//! A plain block is a rectangular window: its sidelobes are only about
//! 13 dB below the peak, so strong off-bin energy leaks into the bin. When
//! that matters, multiply each sample by a window (for example Hann)
//! before [`Goertzel::push`]; this costs one multiply per sample and
//! widens the main lobe, so close tones need a longer block. A tone that
//! is not centred on the bin loses power from the bin (scalloping) unless
//! the target frequency is set to the tone, which Goertzel allows.
//! [`SlidingGoertzel`] with damping below 1 applies an exponential taper
//! instead of a rectangular window.

#![no_std]
#![forbid(unsafe_code)]

#[cfg(feature = "std")]
extern crate std;

mod block;
mod q15;
mod sliding;

#[cfg(all(test, feature = "std"))]
mod tests;
#[cfg(test)]
mod tests_core;
#[cfg(all(test, feature = "std"))]
mod tests_precision;

use core::fmt;

pub use block::{Complex, Goertzel, GoertzelBank, block_power};
pub use q15::{COEFF_FRAC_BITS, GoertzelQ15, max_block_len};
pub use sliding::SlidingGoertzel;

/// Why a Goertzel constructor or helper rejected its input.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum GoertzelError {
    /// The sample rate is zero, negative, or not finite.
    InvalidSampleRate,
    /// The frequency lies outside `[0, fs / 2]`.
    FrequencyOutOfRange,
    /// A parameter is NaN or infinite.
    NonFiniteParameter,
    /// A coefficient lies outside `[-2, 2]` or is inconsistent.
    InvalidCoefficient,
    /// The damping factor is outside `(0, 1]`.
    InvalidDamping,
    /// The window or block length is zero.
    EmptyWindow,
    /// The Q15 input pre-shift is larger than 15 bits.
    InvalidShift,
}

impl fmt::Display for GoertzelError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let msg = match self {
            Self::InvalidSampleRate => "sample rate must be finite and greater than zero",
            Self::FrequencyOutOfRange => "frequency must be within 0 and half the sample rate",
            Self::NonFiniteParameter => "parameter is not finite",
            Self::InvalidCoefficient => "coefficient must be finite and within -2 and 2",
            Self::InvalidDamping => "damping must be greater than zero and at most one",
            Self::EmptyWindow => "window or block length must be greater than zero",
            Self::InvalidShift => "input shift must be at most 15 bits",
        };
        f.write_str(msg)
    }
}

#[cfg(feature = "std")]
impl std::error::Error for GoertzelError {}

/// Check `freq_hz` against `[0, fs/2]` and return `omega = 2 pi f / fs` in radians.
///
/// Uses `f64` internally so the angle keeps its precision for large `fs`.
#[cfg(feature = "std")]
pub(crate) fn omega_for(freq_hz: f32, sample_rate_hz: f32) -> Result<f64, GoertzelError> {
    if !freq_hz.is_finite() || !sample_rate_hz.is_finite() {
        return Err(GoertzelError::NonFiniteParameter);
    }
    if sample_rate_hz <= 0.0 {
        return Err(GoertzelError::InvalidSampleRate);
    }
    if freq_hz < 0.0 || freq_hz > sample_rate_hz / 2.0 {
        return Err(GoertzelError::FrequencyOutOfRange);
    }
    Ok(2.0 * core::f64::consts::PI * f64::from(freq_hz) / f64::from(sample_rate_hz))
}

/// Resonator power `s1^2 + s2^2 - coeff*s1*s2`, mapped to a safe `f32`.
///
/// Evaluated as `(s1 - s2)^2 + (2 - coeff) * s1 * s2`, which is the same
/// quantity but has no cancellation when `coeff` is near 2 (low frequency).
/// `two_minus_coeff` is passed in so the caller can supply `4 sin^2(w/2)`
/// at full precision. A true zero rounded slightly negative clamps to zero;
/// a state that overflowed `f32` on the way out, or is NaN, reports
/// `f32::INFINITY`.
pub(crate) fn finish_power(two_minus_coeff: f64, s1: f64, s2: f64) -> f32 {
    let d = s1 - s2;
    let p = d * d + two_minus_coeff * s1 * s2;
    if p.is_nan() {
        f32::INFINITY
    } else {
        p.max(0.0) as f32
    }
}
