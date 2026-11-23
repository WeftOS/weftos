//! `f32` block Goertzel: one bin, a bank of bins, and a one-shot helper.

#[cfg(feature = "std")]
use crate::omega_for;
use crate::{GoertzelError, finish_power};

/// A complex value as `(re, im)`.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Complex {
    /// Real part.
    pub re: f32,
    /// Imaginary part.
    pub im: f32,
}

/// `2 - 2 cos(w) = 4 sin^2(w / 2)`, accurate where `2 cos(w)` rounds to 2.
#[cfg(feature = "std")]
fn two_minus_coeff(w: f64) -> f64 {
    let s = (0.5 * w).sin();
    4.0 * s * s
}

/// Validate a resonator coefficient `2 cos(w)`.
fn check_coeff(coeff: f32) -> Result<(), GoertzelError> {
    if !coeff.is_finite() || coeff.abs() > 2.0 {
        return Err(GoertzelError::InvalidCoefficient);
    }
    Ok(())
}

/// Single-bin Goertzel over a block of `f32` samples, with `f64` state.
///
/// The state and coefficient are `f64` so low frequencies and long blocks
/// stay accurate; see the [module precision notes](super#precision).
///
/// Feed samples with [`push`](Self::push), read the result with
/// [`power`](Self::power) or [`complex`](Self::complex), then
/// [`reset`](Self::reset) for the next block. Non-finite samples are
/// replaced by zero and counted in [`non_finite_count`](Self::non_finite_count),
/// so one bad sample cannot poison the state.
///
/// # Examples
///
/// ```
/// use weftos_dsp::Goertzel;
///
/// # #[cfg(not(feature = "std"))]
/// # fn main() {}
/// # #[cfg(feature = "std")]
/// # fn main() -> Result<(), weftos_dsp::GoertzelError> {
/// let mut g = Goertzel::new(1000.0, 8000.0)?;
/// for n in 0..64 {
///     let x = (2.0 * core::f32::consts::PI * 1000.0 / 8000.0 * n as f32).sin();
///     g.push(x);
/// }
/// // Amplitude 1, N = 64 on a bin centre: power is (A*N/2)^2 = 1024.
/// assert!((g.power() - 1024.0).abs() < 1.0);
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, PartialEq)]
pub struct Goertzel {
    coeff: f64,
    two_minus_coeff: f64,
    sin_w: Option<f64>,
    s1: f64,
    s2: f64,
    len: usize,
    rejected: usize,
}

impl Goertzel {
    /// Create a detector for `freq_hz` at `sample_rate_hz`.
    ///
    /// The coefficient is `2 cos(2 pi f / fs)`. This constructor uses
    /// `std` trigonometry; [`from_coeff`](Self::from_coeff) does not.
    ///
    /// # Errors
    ///
    /// Returns an error if the sample rate is not positive and finite, or
    /// the frequency is not finite and within `[0, fs / 2]`.
    #[cfg(feature = "std")]
    pub fn new(freq_hz: f32, sample_rate_hz: f32) -> Result<Self, GoertzelError> {
        let w = omega_for(freq_hz, sample_rate_hz)?;
        Ok(Self {
            coeff: 2.0 * w.cos(),
            two_minus_coeff: two_minus_coeff(w),
            sin_w: Some(w.sin()),
            s1: 0.0,
            s2: 0.0,
            len: 0,
            rejected: 0,
        })
    }

    /// Create a detector from a precomputed coefficient `2 cos(w)`.
    ///
    /// This is the core constructor: it needs no trigonometry. A detector
    /// built this way has no `sin(w)`, so [`complex`](Self::complex)
    /// returns `None`; use [`power`](Self::power).
    ///
    /// # Errors
    ///
    /// Returns [`GoertzelError::InvalidCoefficient`] if `coeff` is not
    /// finite or lies outside `[-2, 2]`.
    pub fn from_coeff(coeff: f32) -> Result<Self, GoertzelError> {
        check_coeff(coeff)?;
        Ok(Self {
            coeff: f64::from(coeff),
            two_minus_coeff: 2.0 - f64::from(coeff),
            sin_w: None,
            s1: 0.0,
            s2: 0.0,
            len: 0,
            rejected: 0,
        })
    }

    /// The resonator coefficient `2 cos(w)`, rounded to `f32`.
    #[must_use]
    pub fn coeff(&self) -> f32 {
        self.coeff as f32
    }

    /// Process one sample. A non-finite sample counts as zero.
    #[inline]
    pub fn push(&mut self, x: f32) {
        let x = if x.is_finite() {
            f64::from(x)
        } else {
            self.rejected += 1;
            0.0
        };
        let s0 = x + self.coeff * self.s1 - self.s2;
        self.s2 = self.s1;
        self.s1 = s0;
        self.len += 1;
    }

    /// Process a slice of samples.
    pub fn push_block(&mut self, samples: &[f32]) {
        for &x in samples {
            self.push(x);
        }
    }

    /// Bin power `|X|^2` of the samples pushed since the last reset.
    ///
    /// Returns `0.0` before any sample and `f32::INFINITY` if the state
    /// overflowed. For a unit-amplitude tone centred on the bin and a block
    /// of `N` samples the value is `(N / 2)^2`.
    #[must_use]
    pub fn power(&self) -> f32 {
        finish_power(self.two_minus_coeff, self.s1, self.s2)
    }

    /// Complex result `y[N] = e^{jwN} * X(w)` with `X(w) = sum x[n] e^{-jwn}`.
    ///
    /// The magnitude equals `|X(w)|`. The phase is referenced to the end of
    /// the block, which is what you want when comparing the same bin across
    /// consecutive blocks. Returns `None` for detectors built with
    /// [`from_coeff`](Self::from_coeff).
    #[must_use]
    pub fn complex(&self) -> Option<Complex> {
        let sin_w = self.sin_w?;
        Some(Complex {
            re: (0.5 * self.coeff * self.s1 - self.s2) as f32,
            im: (sin_w * self.s1) as f32,
        })
    }

    /// Number of samples pushed since the last reset.
    #[must_use]
    pub fn len(&self) -> usize {
        self.len
    }

    /// True if no sample has been pushed since the last reset.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Count of non-finite samples replaced by zero (not cleared by `reset`).
    #[must_use]
    pub fn non_finite_count(&self) -> usize {
        self.rejected
    }

    /// Clear the state to start a new block.
    pub fn reset(&mut self) {
        self.s1 = 0.0;
        self.s2 = 0.0;
        self.len = 0;
    }
}

/// `K` Goertzel bins evaluated in one pass over the samples.
///
/// The bins are interleaved per sample, so the dependency chain of one bin
/// overlaps with the others. Size `K` is a const generic: no allocation.
///
/// # Examples
///
/// ```
/// use weftos_dsp::GoertzelBank;
///
/// # #[cfg(not(feature = "std"))]
/// # fn main() {}
/// # #[cfg(feature = "std")]
/// # fn main() -> Result<(), weftos_dsp::GoertzelError> {
/// let mut bank = GoertzelBank::new([500.0, 1000.0, 2000.0], 8000.0)?;
/// bank.push_block(&[0.0; 128]);
/// assert_eq!(bank.powers(), [0.0; 3]);
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, PartialEq)]
pub struct GoertzelBank<const K: usize> {
    coeffs: [f64; K],
    two_minus: [f64; K],
    s1: [f64; K],
    s2: [f64; K],
    len: usize,
    rejected: usize,
}

impl<const K: usize> GoertzelBank<K> {
    /// Create a bank for `freqs_hz` at `sample_rate_hz`.
    ///
    /// # Errors
    ///
    /// Same conditions as [`Goertzel::new`], for any of the frequencies.
    #[cfg(feature = "std")]
    pub fn new(freqs_hz: [f32; K], sample_rate_hz: f32) -> Result<Self, GoertzelError> {
        let mut coeffs = [0.0_f64; K];
        let mut two_minus = [0.0_f64; K];
        for ((c, d), &f) in coeffs
            .iter_mut()
            .zip(two_minus.iter_mut())
            .zip(freqs_hz.iter())
        {
            let w = omega_for(f, sample_rate_hz)?;
            *c = 2.0 * w.cos();
            *d = two_minus_coeff(w);
        }
        Ok(Self::with_state(coeffs, two_minus))
    }

    fn with_state(coeffs: [f64; K], two_minus: [f64; K]) -> Self {
        Self {
            coeffs,
            two_minus,
            s1: [0.0; K],
            s2: [0.0; K],
            len: 0,
            rejected: 0,
        }
    }

    /// Create a bank from precomputed coefficients `2 cos(w)`.
    ///
    /// # Errors
    ///
    /// Returns [`GoertzelError::InvalidCoefficient`] if any coefficient is
    /// not finite or lies outside `[-2, 2]`.
    pub fn from_coeffs(coeffs: [f32; K]) -> Result<Self, GoertzelError> {
        for &c in &coeffs {
            check_coeff(c)?;
        }
        Ok(Self::with_state(
            coeffs.map(f64::from),
            coeffs.map(|c| 2.0 - f64::from(c)),
        ))
    }

    /// Process one sample for every bin. A non-finite sample counts as zero.
    #[inline]
    pub fn push(&mut self, x: f32) {
        let x = if x.is_finite() {
            f64::from(x)
        } else {
            self.rejected += 1;
            0.0
        };
        for i in 0..K {
            let s0 = x + self.coeffs[i] * self.s1[i] - self.s2[i];
            self.s2[i] = self.s1[i];
            self.s1[i] = s0;
        }
        self.len += 1;
    }

    /// Process a slice of samples.
    pub fn push_block(&mut self, samples: &[f32]) {
        for &x in samples {
            self.push(x);
        }
    }

    /// Power of every bin, in the order the bank was built.
    #[must_use]
    pub fn powers(&self) -> [f32; K] {
        let mut out = [0.0_f32; K];
        for (i, p) in out.iter_mut().enumerate() {
            *p = finish_power(self.two_minus[i], self.s1[i], self.s2[i]);
        }
        out
    }

    /// Number of samples pushed since the last reset.
    #[must_use]
    pub fn len(&self) -> usize {
        self.len
    }

    /// True if no sample has been pushed since the last reset.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Count of non-finite samples replaced by zero (not cleared by `reset`).
    #[must_use]
    pub fn non_finite_count(&self) -> usize {
        self.rejected
    }

    /// Clear the state to start a new block.
    pub fn reset(&mut self) {
        self.s1 = [0.0; K];
        self.s2 = [0.0; K];
        self.len = 0;
    }
}

/// One-shot bin power of `samples` for a coefficient `2 cos(w)`.
///
/// # Errors
///
/// Returns [`GoertzelError::EmptyWindow`] for an empty slice and
/// [`GoertzelError::InvalidCoefficient`] for a bad coefficient.
pub fn block_power(samples: &[f32], coeff: f32) -> Result<f32, GoertzelError> {
    if samples.is_empty() {
        return Err(GoertzelError::EmptyWindow);
    }
    let mut g = Goertzel::from_coeff(coeff)?;
    g.push_block(samples);
    Ok(g.power())
}
