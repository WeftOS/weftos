//! Fixed-point Goertzel for `i16` (Q15) samples on cores without an FPU.
//!
//! # Number formats
//!
//! * Input: `i16`, interpreted as Q15 (`x / 32768`). The recurrence runs in
//!   the same integer units as the input, so no scaling of the samples is
//!   needed.
//! * Coefficient `2 cos(w)` lies in `[-2, 2]`, which does not fit Q15. It
//!   is stored as an `i32` with [`COEFF_FRAC_BITS`] fractional bits (Q28),
//!   so `2.0` is `2 << 28` and the quantisation step is `2^-28`.
//! * State: two `i32` values. The product `coeff * s1` is formed in `i64`
//!   (at most `2^29 * 2^31 = 2^60`), shifted back by 28 bits with rounding.
//!
//! # Overflow headroom and block-length limit
//!
//! The state obeys `s[n] = sum_k x[n-k] sin((k+1)w) / sin(w)` and
//! `|sin((k+1)w) / sin(w)| <= k + 1`, so for any frequency
//! `|s[n]| <= A * N (N + 1) / 2` with `A` the largest input magnitude and
//! `N` the block length. The worst case is DC or Nyquist (a double
//! integrator). With `A = 32768` that stays inside `i32` only for
//! `N <= 361`. An input pre-shift of `shift` bits (an arithmetic shift
//! right applied to every sample, rounding to nearest with ties up, so
//! zero-mean input stays zero-mean) divides `A` by `2^shift` and raises
//! the limit; [`max_block_len`] gives the exact figure (rounding keeps
//! `|x >> shift| <= 32768 >> shift`). The cost of the shift is `shift`
//! bits of input resolution: the pre-shift quantisation noise is about
//! `2^(2 shift) / 12` LSB^2 per sample.
//!
//! The coefficient step `2^-28` limits very low frequencies: at
//! `w = 2 pi f / fs` the effective frequency error is about
//! `2^-29 / w`, so keep `w` above about `1e-3` (8 Hz at 8 kHz) when
//! the bin must be tight. For lower targets use the `f32` types, whose
//! state is `f64`.
//!
//! Within the limit nothing can overflow. Beyond it, the state saturates
//! at the `i32` range instead of wrapping and [`GoertzelQ15::saturated`]
//! reports it; a saturated result must not be trusted.
//!
//! The final power uses `i128` once per block and is returned in
//! (shifted input LSB)^2 units by [`GoertzelQ15::power_raw`], or as an
//! `f32` in full-scale-squared units by [`GoertzelQ15::power_f32`], which
//! matches an `f32` Goertzel run on `x / 32768`.

use crate::GoertzelError;
#[cfg(feature = "std")]
use crate::omega_for;

/// Fractional bits of the stored coefficient (Q28).
pub const COEFF_FRAC_BITS: u32 = 28;

/// Largest value of `|coeff|` in the stored format (`2.0`).
const COEFF_MAX_Q: i32 = 2 << COEFF_FRAC_BITS;

/// Largest input pre-shift accepted.
const MAX_SHIFT: u8 = 15;

/// Longest block guaranteed not to overflow the `i32` state.
///
/// Solves `(32768 >> shift) * N * (N + 1) / 2 <= i32::MAX` for the
/// largest `N`. With `shift = 0` this is 361. Returns 0 for `shift > 15`.
#[must_use]
pub const fn max_block_len(shift: u8) -> u32 {
    if shift > MAX_SHIFT {
        return 0;
    }
    let a = 32768_u64 >> shift;
    let (mut lo, mut hi) = (0_u64, 1_u64 << 20);
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        if a * mid * (mid + 1) / 2 <= i32::MAX as u64 {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    if lo > u32::MAX as u64 {
        u32::MAX
    } else {
        lo as u32
    }
}

/// Single-bin Goertzel on `i16` samples with `i32` state.
///
/// # Examples
///
/// ```
/// use weftos_dsp::GoertzelQ15;
///
/// # #[cfg(not(feature = "std"))]
/// # fn main() {}
/// # #[cfg(feature = "std")]
/// # fn main() -> Result<(), weftos_dsp::GoertzelError> {
/// let mut g = GoertzelQ15::new(1000.0, 8000.0, 0)?;
/// for n in 0..64 {
///     let x = (16384.0 * (2.0 * core::f32::consts::PI * n as f32 / 8.0).sin()) as i16;
///     g.push(x);
/// }
/// // Amplitude 0.5 of full scale, N = 64: (0.5 * 64 / 2)^2 = 256.
/// assert!((g.power_f32() - 256.0).abs() < 2.0);
/// assert!(!g.saturated());
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoertzelQ15 {
    coeff_q: i32,
    shift: u8,
    s1: i32,
    s2: i32,
    len: u32,
    saturated: bool,
}

impl GoertzelQ15 {
    /// Create a detector for `freq_hz` at `sample_rate_hz`.
    ///
    /// `shift` is the input pre-shift in bits (0 to 15); see the module
    /// docs and [`max_block_len`]. Uses `std` trigonometry; the core
    /// constructor is [`from_coeff_q28`](Self::from_coeff_q28).
    ///
    /// # Errors
    ///
    /// Returns an error for a bad frequency or sample rate (as
    /// [`Goertzel::new`](crate::Goertzel::new)) or `shift > 15`.
    #[cfg(feature = "std")]
    pub fn new(freq_hz: f32, sample_rate_hz: f32, shift: u8) -> Result<Self, GoertzelError> {
        let w = omega_for(freq_hz, sample_rate_hz)?;
        let coeff_q = (2.0 * w.cos() * f64::from(1_u32 << COEFF_FRAC_BITS)).round() as i32;
        Self::from_coeff_q28(coeff_q, shift)
    }

    /// Create a detector from a Q28 coefficient (`2 cos(w) * 2^28`).
    ///
    /// # Errors
    ///
    /// Returns [`GoertzelError::InvalidCoefficient`] if `|coeff_q| > 2 << 28`
    /// and [`GoertzelError::InvalidShift`] if `shift > 15`.
    pub fn from_coeff_q28(coeff_q: i32, shift: u8) -> Result<Self, GoertzelError> {
        if coeff_q.unsigned_abs() > COEFF_MAX_Q.unsigned_abs() {
            return Err(GoertzelError::InvalidCoefficient);
        }
        if shift > MAX_SHIFT {
            return Err(GoertzelError::InvalidShift);
        }
        Ok(Self {
            coeff_q,
            shift,
            s1: 0,
            s2: 0,
            len: 0,
            saturated: false,
        })
    }

    /// Process one sample.
    #[inline]
    pub fn push(&mut self, x: i16) {
        let x = i32::from(x);
        let x = if self.shift == 0 {
            x
        } else {
            (x + (1 << (self.shift - 1))) >> self.shift
        };
        let x = i64::from(x);
        let half = 1_i64 << (COEFF_FRAC_BITS - 1);
        let prod = (i64::from(self.coeff_q) * i64::from(self.s1) + half) >> COEFF_FRAC_BITS;
        let s0 = x + prod - i64::from(self.s2);
        let clamped = s0.clamp(i64::from(i32::MIN), i64::from(i32::MAX));
        self.saturated |= clamped != s0;
        self.s2 = self.s1;
        self.s1 = clamped as i32;
        self.len = self.len.saturating_add(1);
    }

    /// Process a slice of samples.
    pub fn push_block(&mut self, samples: &[i16]) {
        for &x in samples {
            self.push(x);
        }
    }

    /// Bin power in (shifted input LSB)^2 units, saturating at `u64::MAX`.
    #[must_use]
    pub fn power_raw(&self) -> u64 {
        let s1 = i128::from(self.s1);
        let s2 = i128::from(self.s2);
        let cross = (i128::from(self.coeff_q) * s1 * s2) >> COEFF_FRAC_BITS;
        let p = s1 * s1 + s2 * s2 - cross;
        u64::try_from(p.max(0)).unwrap_or(u64::MAX)
    }

    /// Bin power in full-scale-squared units, comparable to an `f32` run on `x / 32768`.
    #[must_use]
    pub fn power_f32(&self) -> f32 {
        let unshift = (1_u64 << (2 * u32::from(self.shift))) as f32;
        self.power_raw() as f32 * unshift / (1_u64 << 30) as f32
    }

    /// True if the state hit the `i32` limits. The result is then unreliable.
    #[must_use]
    pub fn saturated(&self) -> bool {
        self.saturated
    }

    /// Number of samples pushed since the last reset.
    #[must_use]
    pub fn len(&self) -> u32 {
        self.len
    }

    /// True if no sample has been pushed since the last reset.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Longest block for this detector's pre-shift that cannot overflow.
    #[must_use]
    pub fn block_limit(&self) -> u32 {
        max_block_len(self.shift)
    }

    /// Clear the state (and the saturation flag) to start a new block.
    pub fn reset(&mut self) {
        self.s1 = 0;
        self.s2 = 0;
        self.len = 0;
        self.saturated = false;
    }
}
