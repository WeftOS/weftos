//! Spectral characterisation for the microphone adapter.
//!
//! [`SpectralAnalyzer`] runs a [`weftos_dsp::GoertzelBank`] over each PCM
//! window and reports the power at a small set of band centres. The
//! microphone adapter attaches the result to its level object when
//! spectral mode is on (see `MicrophoneAdapter::with_spectral`), which
//! upgrades the declared characterisation from `rate` to `spectral`
//! without removing any scalar field.
//!
//! # Band choice
//!
//! Six octave-spaced centres: 125 Hz, 250 Hz, 500 Hz, 1 kHz, 2 kHz and
//! 4 kHz. The adapter default is 16 kHz mono (Nyquist 8 kHz), the rate
//! speech and classifier front ends use, so these six cover the speech
//! range with one bin per octave and leave the top octave to the
//! scalar level. Six sits at or below the Goertzel-versus-FFT break-even
//! of about `log2 N` bins for the 8000-sample window (see the
//! `weftos-dsp` docs), so a bank is cheaper than an FFT here.
//!
//! The highest centre must stay at or below 0.45 of the sample rate so
//! the bin is well away from Nyquist; [`MIN_SAMPLE_RATE_HZ`] encodes that.
//!
//! # What a bin means
//!
//! Each bin is the power of a Hann-windowed Goertzel evaluated at exactly
//! the centre frequency, not an integral over the octave. With the
//! default 8000-sample window at 16 kHz the resolution is 2 Hz, so a bin
//! is far narrower than its octave: a tone away from the centre does
//! not register, and broadband noise is sampled at one point of its
//! spectrum. The value is reported as the dBFS of a sine whose RMS
//! matches the bin, so a full-scale sine centred on a bin reads
//! -3.01 dBFS, the same convention as the adapter's `rms_db`.
//!
//! # Minimum window
//!
//! A Hann window's main lobe is about four bins wide, so a bin needs a
//! resolution of at most a quarter of the lowest centre
//! ([`MIN_WINDOW_BINS_PER_LOWEST_BAND`]) for the 125 Hz band to stay
//! separate from its neighbours. [`SpectralAnalyzer::min_window_samples`]
//! gives the resulting length: 512 samples (32 ms) at 16 kHz, resolution
//! 31.25 Hz. [`SpectralAnalyzer::annotate`] leaves a shorter window, such
//! as a partial read at end of file, as a plain `rate` level, because its
//! low bins would be wrong while still looking plausible.
//!
//! # Precision
//!
//! The window length (8000 samples by default) is far inside the
//! `weftos-dsp` envelope: relative power error below `1e-6` up to
//! 65536 samples, including at 125 Hz.

use core::f64::consts::PI;
use std::fmt;

use serde_json::{Value, json};
use weftos_dsp::{GoertzelBank, GoertzelError};

use crate::physical::Characterization;

/// Number of spectral bands.
pub const BAND_COUNT: usize = 6;

/// Band centre frequencies in Hz (octave-spaced).
pub const BAND_CENTRES_HZ: [f32; BAND_COUNT] = [125.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0];

/// Band labels, one per centre.
pub const BAND_LABELS: [&str; BAND_COUNT] =
    ["125 Hz", "250 Hz", "500 Hz", "1 kHz", "2 kHz", "4 kHz"];

/// Lowest sample rate that keeps the top centre at or below 0.45 fs.
pub const MIN_SAMPLE_RATE_HZ: u32 = 8_889;

/// Window length, in multiples of `fs / lowest_centre`, below which the
/// lowest band is not resolvable (a Hann main lobe is about 4 bins wide).
pub const MIN_WINDOW_BINS_PER_LOWEST_BAND: usize = 4;

/// Silence floor in dBFS, matching the adapter's level floor.
pub const FLOOR_DB: f32 = -120.0;

/// Why a [`SpectralAnalyzer`] could not be built.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum SpectralError {
    /// The sample rate is below [`MIN_SAMPLE_RATE_HZ`].
    SampleRateTooLow {
        /// The rejected rate in Hz.
        sample_rate_hz: u32,
    },
    /// The Goertzel bank rejected a band centre.
    Dsp(GoertzelError),
}

impl fmt::Display for SpectralError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::SampleRateTooLow { sample_rate_hz } => write!(
                f,
                "sample rate {sample_rate_hz} Hz is below the {MIN_SAMPLE_RATE_HZ} Hz spectral minimum"
            ),
            Self::Dsp(e) => write!(f, "goertzel bank rejected a band: {e}"),
        }
    }
}

impl std::error::Error for SpectralError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Dsp(e) => Some(e),
            Self::SampleRateTooLow { .. } => None,
        }
    }
}

impl From<GoertzelError> for SpectralError {
    fn from(e: GoertzelError) -> Self {
        Self::Dsp(e)
    }
}

/// Per-band result for one window.
#[derive(Debug, Clone, PartialEq)]
pub struct Spectrum {
    /// Linear energy per band: the mean square of a sine matching the bin,
    /// in full-scale-squared units.
    pub energy: [f32; BAND_COUNT],
    /// The same per band in dBFS, floored at [`FLOOR_DB`].
    pub db: [f32; BAND_COUNT],
    /// Samples analysed.
    pub window_samples: usize,
    /// Non-finite input samples, each counted as zero.
    pub non_finite_samples: usize,
}

/// Goertzel band analyser for one sample rate.
#[derive(Debug, Clone)]
pub struct SpectralAnalyzer {
    bank: GoertzelBank<BAND_COUNT>,
    sample_rate_hz: u32,
}

impl SpectralAnalyzer {
    /// Build an analyser for `sample_rate_hz`.
    ///
    /// # Errors
    ///
    /// Returns [`SpectralError::SampleRateTooLow`] below
    /// [`MIN_SAMPLE_RATE_HZ`].
    pub fn new(sample_rate_hz: u32) -> Result<Self, SpectralError> {
        if sample_rate_hz < MIN_SAMPLE_RATE_HZ {
            return Err(SpectralError::SampleRateTooLow { sample_rate_hz });
        }
        let bank = GoertzelBank::new(BAND_CENTRES_HZ, sample_rate_hz as f32)?;
        Ok(Self {
            bank,
            sample_rate_hz,
        })
    }

    /// Whether `sample_rate_hz` can drive an analyser.
    pub fn supports(sample_rate_hz: u32) -> bool {
        sample_rate_hz >= MIN_SAMPLE_RATE_HZ
    }

    /// Shortest window, in samples, that [`Self::annotate`] will analyse.
    ///
    /// `ceil(4 * fs / 125)`: 512 at 16 kHz, 1536 at 48 kHz.
    pub fn min_window_samples(&self) -> usize {
        let lowest = f64::from(BAND_CENTRES_HZ[0]);
        (MIN_WINDOW_BINS_PER_LOWEST_BAND as f64 * f64::from(self.sample_rate_hz) / lowest).ceil()
            as usize
    }

    /// Analyse full-scale-normalised samples (nominally within `[-1, 1]`).
    ///
    /// A non-finite sample counts as zero and is reported in
    /// [`Spectrum::non_finite_samples`]. An empty slice yields silence.
    pub fn analyze(&self, samples: &[f32]) -> Spectrum {
        let n = samples.len();
        let mut bank = self.bank.clone();
        bank.reset();
        let mut window_sum = 0.0_f64;
        for (i, &x) in samples.iter().enumerate() {
            let w = 0.5 * (1.0 - (2.0 * PI * i as f64 / n as f64).cos());
            window_sum += w;
            // The product is finite whenever `x` is; NaN or infinity stays
            // non-finite so the bank counts and zeroes it.
            bank.push((f64::from(x) * w) as f32);
        }
        let powers = bank.powers();
        let mut energy = [0.0_f32; BAND_COUNT];
        let mut db = [FLOOR_DB; BAND_COUNT];
        if window_sum > 0.0 {
            // Windowed sine of amplitude A gives power (A * sum(w) / 2)^2,
            // and its mean square is A^2 / 2.
            let scale = 2.0 / (window_sum * window_sum);
            for i in 0..BAND_COUNT {
                let e = (f64::from(powers[i]) * scale) as f32;
                energy[i] = if e.is_finite() { e } else { 0.0 };
                db[i] = to_db(energy[i]);
            }
        }
        Spectrum {
            energy,
            db,
            window_samples: n,
            non_finite_samples: bank.non_finite_count(),
        }
    }

    /// Analyse signed-16-bit little-endian PCM bytes; a trailing odd byte is ignored.
    pub fn analyze_s16le(&self, bytes: &[u8]) -> Spectrum {
        let samples: Vec<f32> = bytes
            .chunks_exact(2)
            .map(|c| f32::from(i16::from_le_bytes([c[0], c[1]])) / 32768.0)
            .collect();
        self.analyze(&samples)
    }

    /// Replace `level`'s characterisation with `spectral` and attach `spectrum`.
    ///
    /// Every existing field stays, so scalar consumers keep working. Does
    /// nothing unless `level` is an object reporting `available: true`
    /// and `pcm_bytes` holds at least [`Self::min_window_samples`] samples;
    /// in every other case the level keeps its `rate` characterisation and
    /// gains no `spectrum`.
    pub fn annotate(&self, level: &mut Value, pcm_bytes: &[u8]) {
        let Some(obj) = level.as_object_mut() else {
            return;
        };
        if obj.get("available") != Some(&Value::Bool(true))
            || pcm_bytes.len() / 2 < self.min_window_samples()
        {
            return;
        }
        let s = self.analyze_s16le(pcm_bytes);
        let bins: Vec<Value> = (0..BAND_COUNT)
            .map(|i| {
                json!({
                    "label": BAND_LABELS[i],
                    "freq_hz": BAND_CENTRES_HZ[i],
                    "energy": s.energy[i],
                    "db": s.db[i],
                })
            })
            .collect();
        obj.insert(
            "characterization".into(),
            Value::String(Characterization::Spectral.as_str().into()),
        );
        obj.insert(
            "spectrum".into(),
            json!({
                "unit": "dBFS",
                "window": "hann",
                "window_samples": s.window_samples,
                "sample_rate": self.sample_rate_hz,
                "resolution_hz": f64::from(self.sample_rate_hz) / s.window_samples as f64,
                "non_finite_samples": s.non_finite_samples,
                "bins": bins,
            }),
        );
    }
}

/// `10 log10(e)` floored at [`FLOOR_DB`]; non-positive energy gives the floor.
fn to_db(e: f32) -> f32 {
    if e <= 0.0 {
        return FLOOR_DB;
    }
    (10.0 * e.log10()).max(FLOOR_DB)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapter::OntologyAdapter;
    use crate::delta::StateDelta;
    use crate::mic::MicrophoneAdapter;
    use crate::physical::PhysicalSensorAdapter;
    use crate::sensor_paths::HOST_LOCAL_MIC_SUMMARY;
    use std::time::Duration;
    use tempfile::TempDir;

    const FS: u32 = 16_000;
    const N: usize = 8000;

    fn tone(freq: f32, amp: f32, n: usize) -> Vec<f32> {
        (0..n)
            .map(|i| amp * (2.0 * PI * f64::from(freq) * i as f64 / f64::from(FS)).sin() as f32)
            .collect()
    }

    fn argmax(db: &[f32; BAND_COUNT]) -> usize {
        (0..BAND_COUNT)
            .max_by(|&a, &b| db[a].total_cmp(&db[b]))
            .expect("non-empty")
    }

    fn to_s16le(x: &[f32]) -> Vec<u8> {
        x.iter()
            .flat_map(|&v| ((v * 32767.0).round() as i16).to_le_bytes())
            .collect()
    }

    #[test]
    fn tone_lands_in_its_band_and_reads_the_expected_level() {
        let a = SpectralAnalyzer::new(FS).unwrap();
        for (i, &f) in BAND_CENTRES_HZ.iter().enumerate() {
            let s = a.analyze(&tone(f, 0.5, N));
            assert_eq!(argmax(&s.db), i, "band {} db {:?}", BAND_LABELS[i], s.db);
            // Amplitude 0.5: mean square 0.125 = -9.03 dBFS.
            assert!(
                (s.db[i] + 9.03).abs() < 0.2,
                "{} read {}",
                BAND_LABELS[i],
                s.db[i]
            );
            for (j, &d) in s.db.iter().enumerate() {
                if j != i {
                    assert!(
                        d < s.db[i] - 40.0,
                        "{} leaked {d} into {}",
                        BAND_LABELS[i],
                        BAND_LABELS[j]
                    );
                }
            }
        }
    }

    #[test]
    fn silence_reads_the_floor_with_zero_energy() {
        let a = SpectralAnalyzer::new(FS).unwrap();
        let s = a.analyze(&vec![0.0; N]);
        assert!(s.energy.iter().all(|&e| e == 0.0), "{:?}", s.energy);
        assert!(s.db.iter().all(|&d| d == FLOOR_DB), "{:?}", s.db);
        let e = a.analyze(&[]);
        assert!(e.db.iter().all(|&d| d == FLOOR_DB));
    }

    #[test]
    fn non_finite_samples_are_counted_and_zeroed() {
        let a = SpectralAnalyzer::new(FS).unwrap();
        let mut x = tone(1000.0, 0.5, N);
        let clean = a.analyze(&x);
        x[10] = f32::NAN;
        x[20] = f32::INFINITY;
        x[30] = f32::NEG_INFINITY;
        let s = a.analyze(&x);
        assert_eq!(s.non_finite_samples, 3);
        assert!(s.energy.iter().chain(&s.db).all(|v| v.is_finite()));
        assert_eq!(argmax(&s.db), 3);
        assert!((s.db[3] - clean.db[3]).abs() < 0.5);
    }

    #[test]
    fn rejects_a_sample_rate_below_the_minimum() {
        assert_eq!(
            SpectralAnalyzer::new(8000).unwrap_err(),
            SpectralError::SampleRateTooLow {
                sample_rate_hz: 8000
            }
        );
        assert!(!SpectralAnalyzer::supports(8000));
        assert!(SpectralAnalyzer::new(MIN_SAMPLE_RATE_HZ).is_ok());
    }

    #[test]
    fn annotate_emits_spectral_with_expected_bins_and_keeps_scalars() {
        let a = SpectralAnalyzer::new(FS).unwrap();
        let mut level = json!({
            "available": true, "rms_db": -9.0, "peak_db": -6.0,
            "sample_rate": FS, "samples_in_window": N, "characterization": "rate",
        });
        a.annotate(&mut level, &to_s16le(&tone(500.0, 0.5, N)));
        assert_eq!(
            level["characterization"],
            Characterization::Spectral.as_str()
        );
        assert_eq!(level["rms_db"], -9.0);
        let bins = level["spectrum"]["bins"].as_array().unwrap();
        assert_eq!(bins.len(), BAND_COUNT);
        for (i, b) in bins.iter().enumerate() {
            assert_eq!(b["label"], BAND_LABELS[i]);
            assert_eq!(b["freq_hz"].as_f64().unwrap() as f32, BAND_CENTRES_HZ[i]);
        }
        let best = bins
            .iter()
            .max_by(|x, y| {
                x["db"]
                    .as_f64()
                    .unwrap()
                    .total_cmp(&y["db"].as_f64().unwrap())
            })
            .unwrap();
        assert_eq!(best["label"], "500 Hz");
        assert_eq!(level["spectrum"]["window_samples"], N);

        // An unavailable level is left alone.
        let mut gone = json!({"available": false, "characterization": "rate"});
        a.annotate(&mut gone, &[0, 0]);
        assert_eq!(
            gone,
            json!({"available": false, "characterization": "rate"})
        );
    }

    #[test]
    fn min_window_follows_the_sample_rate() {
        assert_eq!(SpectralAnalyzer::new(FS).unwrap().min_window_samples(), 512);
        assert_eq!(
            SpectralAnalyzer::new(48_000).unwrap().min_window_samples(),
            1536
        );
    }

    #[test]
    fn short_windows_stay_rate_and_gain_no_spectrum() {
        let a = SpectralAnalyzer::new(FS).unwrap();
        let min = a.min_window_samples();
        let rate = json!({"available": true, "rms_db": -9.0, "characterization": "rate"});
        for n in [2, 200, min - 1] {
            let mut level = rate.clone();
            a.annotate(&mut level, &to_s16le(&tone(250.0, 0.5, n)));
            assert_eq!(level, rate, "n={n} must be left alone");
        }
        let mut level = rate.clone();
        a.annotate(&mut level, &to_s16le(&tone(250.0, 0.5, min)));
        assert_eq!(level["characterization"], "spectral", "n={min}");
        assert_eq!(level["spectrum"]["window_samples"], min);
        // A trailing odd byte does not count as a sample.
        let mut level = rate.clone();
        let mut pcm = to_s16le(&tone(250.0, 0.5, min - 1));
        pcm.push(0);
        a.annotate(&mut level, &pcm);
        assert_eq!(level, rate);
    }

    #[test]
    fn adapter_defaults_to_rate_and_spectral_mode_declares_spectral() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("x.raw");
        let plain = MicrophoneAdapter::with_source(path.clone(), FS);
        assert_eq!(plain.characterization(), Characterization::Rate);
        let spectral = MicrophoneAdapter::with_source(path.clone(), FS).with_spectral(true);
        assert_eq!(spectral.characterization(), Characterization::Spectral);
        // A rate too low for the bands keeps the honest scalar declaration.
        let low = MicrophoneAdapter::with_source(path, 8000).with_spectral(true);
        assert_eq!(low.characterization(), Characterization::Rate);
    }

    #[tokio::test]
    async fn poller_emits_spectral_summary_in_spectral_mode() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("tone.raw");
        std::fs::write(&path, to_s16le(&tone(2000.0, 0.5, N))).unwrap();
        let a = MicrophoneAdapter::with_source(path, FS)
            .with_spectral(true)
            .with_dual_emit_legacy(false);
        let mut sub = a
            .open(HOST_LOCAL_MIC_SUMMARY, serde_json::Value::Null)
            .await
            .unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        while std::time::Instant::now() < deadline {
            let Ok(Some(StateDelta::Replace { path, value })) =
                tokio::time::timeout(Duration::from_millis(700), sub.rx.recv()).await
            else {
                continue;
            };
            if path != HOST_LOCAL_MIC_SUMMARY {
                continue;
            }
            assert_eq!(value["characterization"], "spectral");
            assert!(value["rms_db"].as_f64().is_some(), "scalar level kept");
            let bins = value["spectrum"]["bins"].as_array().unwrap();
            assert_eq!(bins.len(), BAND_COUNT);
            assert!(bins[4]["db"].as_f64().unwrap() > -12.0);
            return;
        }
        panic!("no spectral summary within 3 s");
    }
}
