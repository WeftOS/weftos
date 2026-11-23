//! Sliding (per-sample) Goertzel over a window of `N` samples.
//!
//! # Recurrence
//!
//! With `g = r e^{jw}` the detector keeps
//! `S[n] = sum_{k=0}^{N-1} g^{k+1} x[n-k]`, updated per sample as
//!
//! ```text
//! S[n] = g * (S[n-1] + x[n]) - g^(N+1) * x[n-N]
//! ```
//!
//! The comb term uses `g^(N+1)`, not `r^N`, so the window is exact for any
//! frequency, not only integer bins. With `r = 1` the power `|S|^2` equals
//! the block [`Goertzel`](crate::Goertzel) power over the latest `N`
//! samples. The cost is one complex multiply and a few adds per sample
//! (about 10 flops) plus an `N`-sample ring buffer, against `3 N` flops to
//! rerun a block per output.
//!
//! # Stability and drift
//!
//! The state, phasor and comb constants are `f64`; only the input samples
//! and the ring buffer are `f32`. The phasor is built (and, for
//! [`from_phasor`](SlidingGoertzel::from_phasor), normalised) in `f64`, so
//! `|g|` equals the damping to about `1e-16`. An earlier `f32` state with
//! `f32` casts of `g` and `g^(N+1)` drifted systematically (`|g|` off by
//! about `1e-7`, imperfect comb cancellation): about `4.8e-4` relative power
//! error after 32 million samples at `N = 256`, `r = 1`, no re-sync. With
//! `f64` state the same configuration shows no difference from the block
//! value at `f32` resolution (relative error 0 after 400 000 samples,
//! asserted below `1e-5` in `sliding_drift_without_and_with_guards`).
//!
//! With `r = 1` the pole sits on the unit circle, so rounding error
//! injected each sample is never damped and in principle random-walks
//! (about `sqrt(M) * eps * |S|` after `M` samples, `eps` now `f64`).
//! Two guards are offered; combine them for very long runs:
//!
//! * **Damping `r < 1`** pulls the pole inside the unit circle so error
//!   decays with time constant `1 / (1 - r)` samples. The price is an
//!   exponential taper `r^(k+1)` over the window (the oldest sample has
//!   weight `r^N`), so the result differs slightly from a rectangular
//!   block; keep `1 - r` below `0.01 / N` for a taper under 1 percent.
//! * **Periodic re-sync** recomputes `S` from the ring buffer in `f64`
//!   every `resync_every` samples, costing `O(N)` per re-sync. Choose it
//!   so the amortised cost `N / resync_every` stays small, for example
//!   `N` to `16 N`. A re-sync also clears any state left by an earlier
//!   very large finite sample once it has left the window.
//!
//! Before `N` samples have arrived the window is zero-padded; use
//! [`SlidingGoertzel::is_full`] to know when the power is a full-window value.

use core::num::NonZeroUsize;

use crate::GoertzelError;
#[cfg(feature = "std")]
use crate::omega_for;

/// Complex `(re, im)` pair in `f64` for the setup and re-sync maths.
type C64 = (f64, f64);

fn cmul(a: C64, b: C64) -> C64 {
    (a.0 * b.0 - a.1 * b.1, a.0 * b.1 + a.1 * b.0)
}

/// `base^exp` by square-and-multiply (core only, no `powf`).
fn cpow(base: C64, mut exp: usize) -> C64 {
    let mut acc: C64 = (1.0, 0.0);
    let mut b = base;
    while exp > 0 {
        if exp & 1 == 1 {
            acc = cmul(acc, b);
        }
        b = cmul(b, b);
        exp >>= 1;
    }
    acc
}

/// Square root of `q` for `q` close to 1 (here within 0.001), by Newton's method.
///
/// `core` has no `sqrt`; starting from 1, five iterations converge to
/// `f64` precision for this range.
fn sqrt_near_one(q: f64) -> f64 {
    debug_assert!(
        (q - 1.0).abs() < 2e-3,
        "sqrt_near_one input {q} is outside 1 +- 0.002"
    );
    let mut x = 1.0;
    for _ in 0..5 {
        x = 0.5 * (x + q / x);
    }
    x
}

/// Sliding Goertzel over a window of `N` samples, one bin.
///
/// # Examples
///
/// ```
/// use weftos_dsp::SlidingGoertzel;
///
/// # #[cfg(not(feature = "std"))]
/// # fn main() {}
/// # #[cfg(feature = "std")]
/// # fn main() -> Result<(), weftos_dsp::GoertzelError> {
/// let mut s = SlidingGoertzel::<64>::new(1000.0, 8000.0, 1.0, None)?;
/// for n in 0..200 {
///     s.push((2.0 * core::f32::consts::PI * n as f32 / 8.0).sin());
/// }
/// assert!(s.is_full());
/// assert!((s.power() - 1024.0).abs() < 2.0);
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone)]
pub struct SlidingGoertzel<const N: usize> {
    g: C64,
    g_n1: C64,
    s_re: f64,
    s_im: f64,
    buf: [f32; N],
    head: usize,
    filled: usize,
    since_sync: usize,
    resync_every: Option<NonZeroUsize>,
}

impl<const N: usize> SlidingGoertzel<N> {
    /// Create a sliding detector for `freq_hz` at `sample_rate_hz`.
    ///
    /// `damping` is `r` in `(0, 1]`; `resync_every` is the re-sync period
    /// in samples (`None` disables it). Uses `std` trigonometry; the core
    /// constructor is [`from_phasor`](Self::from_phasor).
    ///
    /// # Errors
    ///
    /// Returns an error for a bad frequency, sample rate or damping, or
    /// `N == 0`.
    #[cfg(feature = "std")]
    pub fn new(
        freq_hz: f32,
        sample_rate_hz: f32,
        damping: f32,
        resync_every: Option<NonZeroUsize>,
    ) -> Result<Self, GoertzelError> {
        let w = omega_for(freq_hz, sample_rate_hz)?;
        Self::build((w.cos(), w.sin()), damping, resync_every)
    }

    /// Create a detector from `cos(w)` and `sin(w)` of the target frequency.
    ///
    /// # Errors
    ///
    /// Returns [`GoertzelError::EmptyWindow`] if `N == 0`,
    /// [`GoertzelError::NonFiniteParameter`] for NaN or infinity,
    /// [`GoertzelError::InvalidCoefficient`] if `cos^2 + sin^2` is not
    /// within 0.001 of 1, and [`GoertzelError::InvalidDamping`] if
    /// `damping` is outside `(0, 1]`.
    pub fn from_phasor(
        cos_w: f32,
        sin_w: f32,
        damping: f32,
        resync_every: Option<NonZeroUsize>,
    ) -> Result<Self, GoertzelError> {
        if N == 0 {
            return Err(GoertzelError::EmptyWindow);
        }
        if !(cos_w.is_finite() && sin_w.is_finite() && damping.is_finite()) {
            return Err(GoertzelError::NonFiniteParameter);
        }
        if (cos_w * cos_w + sin_w * sin_w - 1.0).abs() > 1e-3 {
            return Err(GoertzelError::InvalidCoefficient);
        }
        if damping <= 0.0 || damping > 1.0 {
            return Err(GoertzelError::InvalidDamping);
        }
        // Normalise in f64 so |g| is exactly `damping` whatever the f32 rounding of the inputs.
        let (c, s) = (f64::from(cos_w), f64::from(sin_w));
        let norm = sqrt_near_one(c * c + s * s);
        Self::build((c / norm, s / norm), damping, resync_every)
    }

    fn build(
        unit: C64,
        damping: f32,
        resync_every: Option<NonZeroUsize>,
    ) -> Result<Self, GoertzelError> {
        if N == 0 {
            return Err(GoertzelError::EmptyWindow);
        }
        if !damping.is_finite() {
            return Err(GoertzelError::NonFiniteParameter);
        }
        if damping <= 0.0 || damping > 1.0 {
            return Err(GoertzelError::InvalidDamping);
        }
        let r = f64::from(damping);
        let g = (r * unit.0, r * unit.1);
        Ok(Self {
            g,
            g_n1: cpow(g, N + 1),
            s_re: 0.0,
            s_im: 0.0,
            buf: [0.0; N],
            head: 0,
            filled: 0,
            since_sync: 0,
            resync_every,
        })
    }

    /// Slide the window by one sample. A non-finite sample counts as zero.
    #[inline]
    pub fn push(&mut self, x: f32) {
        let x = if x.is_finite() { x } else { 0.0 };
        let old = f64::from(self.buf[self.head]);
        let (gr, gi) = self.g;
        let (cr, ci) = self.g_n1;
        let x = f64::from(x);
        let (a_re, a_im) = (self.s_re + x, self.s_im);
        self.s_re = gr * a_re - gi * a_im - cr * old;
        self.s_im = gr * a_im + gi * a_re - ci * old;
        self.buf[self.head] = x as f32;
        self.head += 1;
        if self.head == N {
            self.head = 0;
        }
        self.filled = (self.filled + 1).min(N);
        self.since_sync += 1;
        let due = self
            .resync_every
            .is_some_and(|p| self.since_sync >= p.get());
        if due {
            self.resync();
        }
    }

    /// Process a slice of samples.
    pub fn push_block(&mut self, samples: &[f32]) {
        for &x in samples {
            self.push(x);
        }
    }

    /// Recompute the state directly from the ring buffer in `f64`.
    ///
    /// Costs `O(N)`. Clears accumulated rounding drift and recovers from a
    /// non-finite state.
    pub fn resync(&mut self) {
        let (mut re, mut im) = (0.0_f64, 0.0_f64);
        let mut p = self.g;
        let mut idx = self.head;
        for _ in 0..N {
            idx = if idx == 0 { N - 1 } else { idx - 1 };
            let x = f64::from(self.buf[idx]);
            re += p.0 * x;
            im += p.1 * x;
            p = cmul(p, self.g);
        }
        self.s_re = re;
        self.s_im = im;
        self.since_sync = 0;
    }

    /// Power `|S|^2` of the current window. `f32::INFINITY` on overflow.
    #[must_use]
    pub fn power(&self) -> f32 {
        let p = self.s_re * self.s_re + self.s_im * self.s_im;
        if p.is_nan() { f32::INFINITY } else { p as f32 }
    }

    /// Complex window value `S = sum g^(k+1) x[n-k]`.
    ///
    /// With `r = 1` this equals [`Goertzel::complex`](crate::Goertzel::complex)
    /// of the same `N` samples; its magnitude is `|X(w)|`.
    #[must_use]
    pub fn complex(&self) -> crate::Complex {
        crate::Complex {
            re: self.s_re as f32,
            im: self.s_im as f32,
        }
    }

    /// True once at least `N` samples have been pushed.
    #[must_use]
    pub fn is_full(&self) -> bool {
        self.filled == N
    }

    /// Clear the window and state.
    pub fn reset(&mut self) {
        self.buf = [0.0; N];
        self.head = 0;
        self.filled = 0;
        self.since_sync = 0;
        self.s_re = 0.0;
        self.s_im = 0.0;
    }
}
