// SPDX-License-Identifier: Apache-2.0
//! Biquad filter design following the RBJ Audio EQ Cookbook.
//!
//! Every design returns normalised coefficients with `a0 == 1`:
//!
//! ```text
//! H(z) = (b0 + b1·z⁻¹ + b2·z⁻²) / (1 + a1·z⁻¹ + a2·z⁻²)
//! ```
//!
//! Only the two shapes that notched music / tinnitus retraining actually needs
//! are implemented:
//!
//! * [`FilterKind::Notch`] – band-stop with transmission zeros exactly at ±f0,
//!   which is what allows notch depths far beyond 100 dB.
//! * [`FilterKind::Bell`] – peaking boost/cut of `gain_db` at f0, symmetric on
//!   the logarithmic frequency axis.
//!
//! Q definition (cookbook): `Q = f0 / BW`, where BW is the bandwidth measured at
//! the half-power / half-gain points (−3.01 dB for a notch, `gain_db / 2` for a
//! bell).

use std::f64::consts::PI;

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Lowest usable Q.  Below this the poles sit so close to the unit circle that
/// the filter rings for seconds and never settles.
pub const MIN_Q: f64 = 0.05;
/// Highest usable Q.
pub const MAX_Q: f64 = 200.0;
/// Minimum peaking gain in dB.
pub const MIN_GAIN_DB: f64 = -48.0;
/// Maximum peaking gain in dB.
pub const MAX_GAIN_DB: f64 = 48.0;
/// f0 must stay well above DC: below this ratio times fs the poles collapse…
pub const MIN_F0_RATIO: f64 = 1e-6;
/// …and clearly below Nyquist.
pub const MAX_F0_RATIO: f64 = 1.0 - 1e-3;
/// A notch bandwidth is quoted at the half-power point.
pub const NOTCH_LEVEL_DB: f64 = -3.010_299_956_639_551_4;

/// Invalid filter parameters.
#[derive(Error, Debug, Clone, PartialEq)]
pub enum FilterError {
    #[error("{0} is not finite: {1}")]
    NotFinite(String, f64),
    #[error("fs must be > 0, got {0}")]
    BadSampleRate(f64),
    #[error("f0={freq} Hz outside the valid range ({min:.3} … {max:.3} Hz for fs={fs} Hz)")]
    BadFrequency {
        freq: f64,
        min: f64,
        max: f64,
        fs: f64,
    },
    #[error("Q={0} outside [{MIN_Q}, {MAX_Q}]")]
    BadQ(f64),
    #[error("gain={0} dB outside [{MIN_GAIN_DB}, {MAX_GAIN_DB}]")]
    BadGain(f64),
    #[error("filter is unstable: pole radius {0} >= 1")]
    Unstable(f64),
}

/// Normalised biquad coefficients (`a0 == 1`).
#[derive(Copy, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Coefs {
    pub b0: f64,
    pub b1: f64,
    pub b2: f64,
    pub a1: f64,
    pub a2: f64,
}

impl Coefs {
    /// Pass-through: no influence on the signal at all.
    pub const IDENTITY: Coefs = Coefs {
        b0: 1.0,
        b1: 0.0,
        b2: 0.0,
        a1: 0.0,
        a2: 0.0,
    };

    pub const fn as_array(&self) -> [f64; 5] {
        [self.b0, self.b1, self.b2, self.a1, self.a2]
    }

    /// Exact identity test, used to skip sections that do nothing.
    pub fn is_identity(&self) -> bool {
        self.b0 == 1.0
            && self.b1 == 0.0
            && self.b2 == 0.0
            && self.a1 == 0.0
            && self.a2 == 0.0
    }

    /// Largest absolute deviation from the identity coefficients.
    pub fn max_dev_from_identity(&self) -> f64 {
        (self.b0 - 1.0)
            .abs()
            .max(self.b1.abs())
            .max(self.b2.abs())
            .max(self.a1.abs())
            .max(self.a2.abs())
    }

    /// Frequency response in dB at `freq` Hz for sample rate `fs`.
    ///
    /// Evaluated straight on the unit circle, so it stays exact at f0, where a
    /// notch measures [`f64::NEG_INFINITY`].
    pub fn response_db(&self, freq: f64, fs: f64) -> f64 {
        let w = 2.0 * PI * freq / fs;
        // `sin_cos` liefert (sin, cos) — nicht umgekehrt.
        let (s1, c1) = w.sin_cos();
        let (s2, c2) = (2.0 * w).sin_cos();
        // z⁻ᵏ = cos(kw) − j·sin(kw)
        let nr = self.b0 + self.b1 * c1 + self.b2 * c2;
        let ni = -(self.b1 * s1 + self.b2 * s2);
        let dr = 1.0 + self.a1 * c1 + self.a2 * c2;
        let di = -(self.a1 * s1 + self.a2 * s2);
        let n2 = nr * nr + ni * ni;
        let d2 = dr * dr + di * di;
        if d2 <= 0.0 {
            return f64::NAN;
        }
        if n2 <= 0.0 {
            return f64::NEG_INFINITY;
        }
        10.0 * (n2 / d2).log10()
    }

    /// Largest pole radius.  A filter is stable when this is < 1.
    pub fn max_pole_radius(&self) -> f64 {
        // Roots of z² + a1·z + a2 = 0.  For a complex conjugate pair the
        // product is a2, so both radii equal √a2; for real roots take the
        // larger magnitude exactly.
        let disc = self.a1 * self.a1 - 4.0 * self.a2;
        if disc < 0.0 {
            self.a2.max(0.0).sqrt()
        } else {
            let r = disc.sqrt();
            (((-self.a1 + r) / 2.0).abs()).max(((-self.a1 - r) / 2.0).abs())
        }
    }

    /// Reject designs whose poles reach the unit circle.
    pub fn check_stable(&self) -> Result<(), FilterError> {
        let r = self.max_pole_radius();
        // Written out so NaN counts as unstable instead of slipping through.
        if r.is_nan() || r >= 1.0 {
            return Err(FilterError::Unstable(r));
        }
        Ok(())
    }
}

/// Filter shape of one band.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum FilterKind {
    /// Band-stop, zero exactly at f0.
    #[default]
    Notch,
    /// Peaking boost/cut.
    Bell,
}

impl FilterKind {
    pub fn label(self) -> &'static str {
        match self {
            FilterKind::Notch => "Notch",
            FilterKind::Bell => "Bell",
        }
    }

    /// Name used inside preset files.
    pub fn key(self) -> &'static str {
        match self {
            FilterKind::Notch => "notch",
            FilterKind::Bell => "bell",
        }
    }
}

fn check_finite(name: &str, v: f64) -> Result<(), FilterError> {
    if v.is_finite() {
        Ok(())
    } else {
        Err(FilterError::NotFinite(name.to_owned(), v))
    }
}

/// Validate a design request against the ranges in this module.
pub fn validate(freq: f64, fs: f64, q: f64, gain_db: f64) -> Result<(), FilterError> {
    check_finite("freq", freq)?;
    check_finite("fs", fs)?;
    check_finite("q", q)?;
    check_finite("gain_db", gain_db)?;
    if fs <= 0.0 {
        return Err(FilterError::BadSampleRate(fs));
    }
    let (lo, hi) = (MIN_F0_RATIO * fs, MAX_F0_RATIO * fs);
    if !(lo < freq && freq < hi) {
        return Err(FilterError::BadFrequency {
            freq,
            min: lo,
            max: hi,
            fs,
        });
    }
    if !(MIN_Q..=MAX_Q).contains(&q) {
        return Err(FilterError::BadQ(q));
    }
    if !(MIN_GAIN_DB..=MAX_GAIN_DB).contains(&gain_db) {
        return Err(FilterError::BadGain(gain_db));
    }
    Ok(())
}

/// Notch (band-stop) with transmission zeros exactly at ±f0.
pub fn notch(freq: f64, fs: f64, q: f64) -> Result<Coefs, FilterError> {
    validate(freq, fs, q, 0.0)?;
    let w0 = 2.0 * PI * freq / fs;
    let alpha = w0.sin() / (2.0 * q);
    let cw = w0.cos();
    let a0 = 1.0 + alpha;
    let c = Coefs {
        b0: 1.0 / a0,
        b1: -2.0 * cw / a0,
        b2: 1.0 / a0,
        a1: -2.0 * cw / a0,
        a2: (1.0 - alpha) / a0,
    };
    c.check_stable()?;
    Ok(c)
}

/// Bell (peaking) with `gain_db` of boost/cut at `freq`.
pub fn bell(freq: f64, fs: f64, q: f64, gain_db: f64) -> Result<Coefs, FilterError> {
    validate(freq, fs, q, gain_db)?;
    let a_lin = 10.0f64.powf(gain_db / 40.0);
    let w0 = 2.0 * PI * freq / fs;
    let alpha = w0.sin() / (2.0 * q);
    let cw = w0.cos();
    let a0 = 1.0 + alpha / a_lin;
    let c = Coefs {
        b0: (1.0 + alpha * a_lin) / a0,
        b1: -2.0 * cw / a0,
        b2: (1.0 - alpha * a_lin) / a0,
        a1: -2.0 * cw / a0,
        a2: (1.0 - alpha / a_lin) / a0,
    };
    c.check_stable()?;
    Ok(c)
}

/// Design one filter of the given kind.
pub fn design(
    kind: FilterKind,
    freq: f64,
    fs: f64,
    q: f64,
    gain_db: f64,
) -> Result<Coefs, FilterError> {
    match kind {
        FilterKind::Notch => notch(freq, fs, q),
        FilterKind::Bell => bell(freq, fs, q, gain_db),
    }
}

/// Combined response of a cascade in dB.
pub fn cascade_response_db(coefs: &[Coefs], freq: f64, fs: f64) -> f64 {
    let mut sum = 0.0;
    for c in coefs {
        let r = c.response_db(freq, fs);
        if r == f64::NEG_INFINITY {
            return f64::NEG_INFINITY;
        }
        sum += r;
    }
    sum
}

/// Bandwidth `BW = f0 / Q` (half-power / half-gain points).
pub fn bandwidth_hz(freq: f64, q: f64) -> f64 {
    freq / q
}

/// Frequencies where the response of `centre` crosses `level_db` on the way
/// down and up again.  Returns `(lower, upper)` or `None` when either side does
/// not cross inside `[fmin, fmax]`.
pub fn crossings_db(
    coefs: &[Coefs],
    fs: f64,
    level_db: f64,
    centre: f64,
    fmin: f64,
    fmax: f64,
) -> Option<(f64, f64)> {
    let fmax = fmax.min(MAX_F0_RATIO * fs);
    let at = |f: f64| cascade_response_db(coefs, f, fs) - level_db;
    let steps = 2000usize;

    let walk = |limit: f64| -> Option<f64> {
        let mut prev_f = centre;
        let mut prev_d = at(centre);
        for i in 1..=steps {
            let t = i as f64 / steps as f64;
            let f = centre * (limit / centre).powf(t);
            let d = at(f);
            // Any sign change counts: a bell starts above the level and walks
            // down through it, a notch starts far below and walks up through it.
            if (prev_d > 0.0) != (d > 0.0) {
                // Interpolate the zero crossing on the log axis.
                let t = (prev_d / (prev_d - d)).clamp(0.0, 1.0);
                return Some(prev_f * (f / prev_f).powf(t));
            }
            prev_f = f;
            prev_d = d;
        }
        None
    };

    match (walk(fmin), walk(fmax)) {
        (Some(lo), Some(hi)) => Some((lo, hi)),
        _ => None,
    }
}
