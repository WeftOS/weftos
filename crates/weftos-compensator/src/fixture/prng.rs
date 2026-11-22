//! A small seeded generator: splitmix64 plus Box-Muller. No dependencies, fully deterministic.

/// Golden-ratio increment used by splitmix64 and by stream derivation.
const GAMMA: u64 = 0x9E37_79B9_7F4A_7C15;

/// A seeded pseudo-random generator (splitmix64).
///
/// The same seed always yields the same sequence on every platform. It is not cryptographic.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Prng {
    state: u64,
}

impl Prng {
    /// Creates a generator from a seed.
    #[must_use]
    pub fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    /// Creates an independent generator for `stream` under `seed`.
    ///
    /// Giving each sensor its own stream keeps one sensor's noise unchanged when another sensor is
    /// added to or removed from a fixture.
    #[must_use]
    pub fn stream(seed: u64, stream: u64) -> Self {
        let mut p = Self::new(seed ^ stream.wrapping_add(1).wrapping_mul(GAMMA));
        // Mix once so nearby stream ids do not start with nearby states.
        let _ = p.next_u64();
        p
    }

    /// The next 64 random bits.
    pub fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(GAMMA);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// A uniform value in `[0, 1)`.
    pub fn next_f64(&mut self) -> f64 {
        // 53 random bits fill the f64 mantissa exactly.
        (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64
    }

    /// A uniform value in `[lo, hi)`.
    pub fn range_f64(&mut self, lo: f64, hi: f64) -> f64 {
        lo + (hi - lo) * self.next_f64()
    }

    /// A uniform integer in `lo..=hi` (returns `lo` when `hi <= lo`).
    pub fn range_usize(&mut self, lo: usize, hi: usize) -> usize {
        if hi <= lo {
            return lo;
        }
        let span = (hi - lo) as u64 + 1;
        lo + (self.next_u64() % span) as usize
    }

    /// A standard normal sample (Box-Muller).
    pub fn gaussian(&mut self) -> f64 {
        // 1 - u is in (0, 1], so the log is finite.
        let u1 = 1.0 - self.next_f64();
        let u2 = self.next_f64();
        (-2.0 * u1.ln()).sqrt() * (std::f64::consts::TAU * u2).cos()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_seed_same_sequence() {
        let mut a = Prng::new(42);
        let mut b = Prng::new(42);
        for _ in 0..100 {
            assert_eq!(a.next_u64(), b.next_u64());
        }
    }

    #[test]
    fn known_splitmix_vector() {
        // Reference splitmix64 output for seed 0.
        let mut p = Prng::new(0);
        assert_eq!(p.next_u64(), 0xE220_A839_7B1D_CDAF);
    }

    #[test]
    fn streams_differ() {
        let mut a = Prng::stream(7, 0);
        let mut b = Prng::stream(7, 1);
        assert_ne!(a.next_u64(), b.next_u64());
    }

    #[test]
    fn uniform_in_unit_interval() {
        let mut p = Prng::new(1);
        for _ in 0..1000 {
            let x = p.next_f64();
            assert!((0.0..1.0).contains(&x), "x = {x}");
        }
    }

    #[test]
    fn range_usize_is_inclusive_and_bounded() {
        let mut p = Prng::new(3);
        let mut seen_hi = false;
        for _ in 0..500 {
            let v = p.range_usize(2, 5);
            assert!((2..=5).contains(&v), "v = {v}");
            seen_hi |= v == 5;
        }
        assert!(seen_hi);
        assert_eq!(p.range_usize(4, 4), 4);
        assert_eq!(p.range_usize(9, 1), 9);
    }

    #[test]
    fn gaussian_moments() {
        let mut p = Prng::new(11);
        let n = 20_000;
        let xs: Vec<f64> = (0..n).map(|_| p.gaussian()).collect();
        let mean = xs.iter().sum::<f64>() / n as f64;
        let var = xs.iter().map(|x| (x - mean).powi(2)).sum::<f64>() / n as f64;
        assert!(mean.abs() < 0.03, "mean = {mean}");
        assert!((var - 1.0).abs() < 0.05, "var = {var}");
    }
}
