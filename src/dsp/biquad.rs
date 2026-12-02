// SPDX-License-Identifier: Apache-2.0
//! Biquad filter design following the RBJ Audio EQ Cookbook.
//!
//! Every design returns normalised coefficients with `a0 == 1`:
//!
//! ```text
//! H(z) = (b0 + b1·z⁻¹ + b2·z⁻²) / (1 + a1·z⁻¹ + a2·z⁻²)
//! ```
//!
//! Six shapes are implemented:
//!
//! * [`FilterKind::Notch`] – band-stop with transmission zeros exactly at ±f0,
//!   which is what allows notch depths far beyond 100 dB.
//! * [`FilterKind::Bell`] – peaking boost/cut of `gain_db` at f0, symmetric on
//!   the logarithmic frequency axis.
//! * [`FilterKind::LowShelf`] / [`FilterKind::HighShelf`] – `gain_db` of
//!   boost/cut below / above f0, flat on both sides.  These keep the music
//!   natural: nothing is removed, one side is simply turned up or down.
//! * [`FilterKind::LowCut`] – high-pass, throws away everything *below* f0
//!   (rumble, the fundamental of a humming tone).
//! * [`FilterKind::HighCut`] – low-pass, throws away everything *above* f0
//!   (hiss, the harsh top end).
//!
//! Q definition (cookbook): `Q = f0 / BW`, where BW is the bandwidth measured at
//! the half-power / half-gain points (−3.01 dB for a notch and for the cuts,
//! `gain_db / 2` for a bell and for the shelves).
//!
//! Naming of the two cuts follows what players call them, not what they are:
//! a *low cut* removes lows, so electrically it is a **high-pass**; a *high
//! cut* removes highs, so it is a **low-pass**.  The JSON keys are `lowcut` /
//! `highcut` to keep preset files readable for humans.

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
/// A notch bandwidth is quoted at the half-power point.  The same level is used
/// for the two cuts, which is the usual corner definition.
pub const NOTCH_LEVEL_DB: f64 = -3.010_299_956_639_551_4;
/// Slope of one biquad section, in dB per octave, for the cut filters.
pub const SLOPE_DB_PER_OCTAVE: f64 = 12.0;
/// Narrowest band the TMNMT band-stop accepts, in octaves.
pub const MIN_BW_OCT: f64 = 0.05;
/// Widest band there, in octaves.
pub const MAX_BW_OCT: f64 = 6.0;
/// The starting point the TMNMT measurement protocol asks for.
pub const DEFAULT_BW_OCT: f64 = 0.5;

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
    #[error("bandwidth must be {min}..={max} octaves, got {bw}")]
    BadBandwidth { bw: f64, min: f64, max: f64 },
    #[error("this shape is designed from a bandwidth in octaves, not from Q")]
    NeedsBandwidth,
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
        self.b0 == 1.0 && self.b1 == 0.0 && self.b2 == 0.0 && self.a1 == 0.0 && self.a2 == 0.0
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
    /// Fourth-order Butterworth band-stop (two biquads) for TMNMT measurements:
    /// set by centre frequency and bandwidth in octaves, no Q.
    BandStop,
    /// Peaking boost/cut.
    Bell,
    /// Boost/cut of everything below f0.
    LowShelf,
    /// Boost/cut of everything above f0.
    HighShelf,
    /// High-pass: removes everything below f0.
    LowCut,
    /// Low-pass: removes everything above f0.
    HighCut,
}

impl FilterKind {
    /// Every shape there is, in the order the menu offers them.
    pub const ALL: [FilterKind; 7] = [
        FilterKind::Notch,
        FilterKind::BandStop,
        FilterKind::Bell,
        FilterKind::LowShelf,
        FilterKind::HighShelf,
        FilterKind::LowCut,
        FilterKind::HighCut,
    ];

    pub fn label(self) -> &'static str {
        match self {
            FilterKind::Notch => "Notch",
            FilterKind::BandStop => "Band stop (TMNMT)",
            FilterKind::Bell => "Bell",
            FilterKind::LowShelf => "Low shelf",
            FilterKind::HighShelf => "High shelf",
            FilterKind::LowCut => "Low cut",
            FilterKind::HighCut => "High cut",
        }
    }

    /// Name used inside preset files.
    pub fn key(self) -> &'static str {
        match self {
            FilterKind::Notch => "notch",
            FilterKind::BandStop => "bandstop",
            FilterKind::Bell => "bell",
            FilterKind::LowShelf => "lowshelf",
            FilterKind::HighShelf => "highshelf",
            FilterKind::LowCut => "lowcut",
            FilterKind::HighCut => "highcut",
        }
    }

    /// Does this shape use `gain_db`?  Notch and the two cuts do not.
    pub fn uses_gain(self) -> bool {
        matches!(
            self,
            FilterKind::Bell | FilterKind::LowShelf | FilterKind::HighShelf
        )
    }

    /// Shapes that are set by a bandwidth in octaves instead of a Q.
    pub fn uses_bandwidth(self) -> bool {
        matches!(self, FilterKind::BandStop)
    }

    /// One-sided shapes, where f0 is a corner rather than a centre.
    pub fn is_cut(self) -> bool {
        matches!(self, FilterKind::LowCut | FilterKind::HighCut)
    }

    /// What the shape does, for the combo box in the filter panel.
    pub fn hint(self) -> &'static str {
        match self {
            FilterKind::Notch => "Notch (cut out one tone)",
            FilterKind::BandStop => "Band stop, 4th order (TMNMT: tone band)",
            FilterKind::Bell => "Bell (boost or cut a band)",
            FilterKind::LowShelf => "Low shelf (bass up/down)",
            FilterKind::HighShelf => "High shelf (treble up/down)",
            FilterKind::LowCut => "Low cut (roll off the bass)",
            FilterKind::HighCut => "High cut (roll off the treble)",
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

/// Low shelf: `gain_db` of boost/cut below `freq`, flat above it.  `q` controls
/// how much ringing the transition has, exactly like on the other shapes.
///
/// A shelf is built from an analog prototype and the bilinear transform rather
/// than from a cookbook line, because the shelf formulas floating around differ
/// in where the `A` sits and several of them do *not* put the half-gain point at
/// f0.  With `A = 10^(gain_db/40)`, the prewarped `k = tan(pi f0 / fs)` and the
/// damping of [`shelf_damping`], the analogue prototype is
/// `A (s^2 + a_z s + A) / (A s^2 + a_p s + 1)`: exactly `gain_db` down to f0,
/// exactly 0 dB above it, and exactly `gain_db/2` at f0 itself — at every
/// sample rate, because `k = tan(pi f0 / fs)` prewarps f0 onto the prototype's
/// corner.  Getting the constant terms in that prototype right matters: with a
/// `1` where the `A` belongs the shape silently turns into a bell that is flat
/// at both ends.  [`highshelf`] is the same prototype with `s` flipped,
/// `A (A s^2 + a_z s + 1) / (s^2 + a_p s + A)`.
pub fn lowshelf(freq: f64, fs: f64, q: f64, gain_db: f64) -> Result<Coefs, FilterError> {
    validate(freq, fs, q, gain_db)?;
    let a = 10.0f64.powf(gain_db / 40.0);
    let k = (PI * freq / fs).tan();
    let (ap, az) = shelf_damping(a, q);
    let (b0, b1, b2) = (
        1.0 + az * k + a * k * k,
        2.0 * (a * k * k - 1.0),
        1.0 - az * k + a * k * k,
    );
    let (a0, a1, a2) = (a + ap * k + k * k, 2.0 * (k * k - a), a - ap * k + k * k);
    let c = Coefs {
        b0: a * b0 / a0,
        b1: a * b1 / a0,
        b2: a * b2 / a0,
        a1: a1 / a0,
        a2: a2 / a0,
    };
    c.check_stable()?;
    Ok(c)
}

/// High shelf: `gain_db` of boost/cut above `freq`, flat below it.
pub fn highshelf(freq: f64, fs: f64, q: f64, gain_db: f64) -> Result<Coefs, FilterError> {
    validate(freq, fs, q, gain_db)?;
    let a = 10.0f64.powf(gain_db / 40.0);
    let k = (PI * freq / fs).tan();
    let (ap, az) = shelf_damping(a, q);
    let (b0, b1, b2) = (a + az * k + k * k, 2.0 * (k * k - a), a - az * k + k * k);
    let (a0, a1, a2) = (
        1.0 + ap * k + a * k * k,
        2.0 * (a * k * k - 1.0),
        1.0 - ap * k + a * k * k,
    );
    let c = Coefs {
        b0: a * b0 / a0,
        b1: a * b1 / a0,
        b2: a * b2 / a0,
        a1: a1 / a0,
        a2: a2 / a0,
    };
    c.check_stable()?;
    Ok(c)
}

/// Damping of the shelf prototype: pole and zero get the same value, which is
/// what pins the half-gain point to f0 for any gain and any slope.  The band's
/// Q is read as the shelf slope, 0.707 meaning the standard S = 1; a higher Q
/// makes the transition steeper and adds a little resonance at the corner.
fn shelf_damping(a: f64, q: f64) -> (f64, f64) {
    let slope = (q / std::f64::consts::FRAC_1_SQRT_2).clamp(0.1, 8.0);
    let d = (a / slope).sqrt();
    (d, d)
}

/// Low cut = high-pass: everything below `freq` is thrown away.
pub fn lowcut(freq: f64, fs: f64, q: f64) -> Result<Coefs, FilterError> {
    validate(freq, fs, q, 0.0)?;
    let w0 = 2.0 * PI * freq / fs;
    let (s0, cw) = w0.sin_cos();
    let alpha = s0 / (2.0 * q);
    let a0 = 1.0 + alpha;
    let c = Coefs {
        b0: (1.0 + cw) / 2.0 / a0,
        b1: -(1.0 + cw) / a0,
        b2: (1.0 + cw) / 2.0 / a0,
        a1: -2.0 * cw / a0,
        a2: (1.0 - alpha) / a0,
    };
    c.check_stable()?;
    Ok(c)
}

/// High cut = low-pass: everything above `freq` is thrown away.
pub fn highcut(freq: f64, fs: f64, q: f64) -> Result<Coefs, FilterError> {
    validate(freq, fs, q, 0.0)?;
    let w0 = 2.0 * PI * freq / fs;
    let (s0, cw) = w0.sin_cos();
    let alpha = s0 / (2.0 * q);
    let a0 = 1.0 + alpha;
    let c = Coefs {
        b0: (1.0 - cw) / 2.0 / a0,
        b1: (1.0 - cw) / a0,
        b2: (1.0 - cw) / 2.0 / a0,
        a1: -2.0 * cw / a0,
        a2: (1.0 - alpha) / a0,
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
        // Two sections, and it is the bandwidth that is asked for, not a Q:
        // see `bandstop_sections`.  Refuse here rather than build half of it.
        FilterKind::BandStop => Err(FilterError::NeedsBandwidth),
        FilterKind::Bell => bell(freq, fs, q, gain_db),
        FilterKind::LowShelf => lowshelf(freq, fs, q, gain_db),
        FilterKind::HighShelf => highshelf(freq, fs, q, gain_db),
        FilterKind::LowCut => lowcut(freq, fs, q),
        FilterKind::HighCut => highcut(freq, fs, q),
    }
}

/// The two -3 dB edges of a band with centre `fc` and width `bw` octaves:
/// `fc * 2^(-bw/2)` and `fc * 2^(+bw/2)`.
pub fn bandstop_edges(fc: f64, bw: f64) -> (f64, f64) {
    (
        fc * 2f64.powf(-bw / 2.0),
        fc * 2f64.powf(bw / 2.0).min(f64::MAX / 2.0),
    )
}

/// Butterworth band-stop of the fourth order: two cascaded biquads, 24 dB per
/// octave on both skirts, and *minimal phase* — the zeros sit exactly on the
/// unit circle at ±fc, which is what makes the stop band come out silent
/// instead of the mirrored zeros of an all-stop.
///
/// Built from the analogue prototype rather than from a cookbook table: push the
/// second-order Butterworth low-pass `1/(s² + √2·s + 1)` through the band-stop
/// transform `s → (s² + w0²)/(B·s)`.  Each of its two poles then yields one
/// conjugate pair, i.e. one biquad, and the pair's damping is what fixes the
/// bandwidth — `Q` never enters.  Both edges are prewarped with the same `tan()`
/// constant that the bilinear substitution uses, so the -3 dB points land where
/// they were asked for at every sample rate.
pub fn bandstop_sections(fc: f64, bw: f64, fs: f64) -> Result<Vec<Coefs>, FilterError> {
    validate(fc, fs, 1.0, 0.0)?;
    if !bw.is_finite() || !(MIN_BW_OCT..=MAX_BW_OCT).contains(&bw) {
        return Err(FilterError::BadBandwidth {
            bw,
            min: MIN_BW_OCT,
            max: MAX_BW_OCT,
        });
    }
    let (fl, fh) = bandstop_edges(fc, bw);
    if fh.is_nan() || fh >= fs / 2.0 {
        return Err(FilterError::BadFrequency {
            freq: fh,
            min: 0.0,
            max: fs / 2.0,
            fs,
        });
    }
    // Pre-warp both edges with the *same* constant the bilinear substitution
    // uses.  That is the whole trick behind "the −3 dB points sit where they
    // were asked for": in the warped domain the Butterworth band stop has its
    // −3 dB points exactly at ±B/2 around w0, and warping pulls them back onto
    // the frequencies the user typed in, at any sample rate.
    let warp = |f: f64| (std::f64::consts::PI * f / fs).tan();
    let (bl, bh) = (warp(fl), warp(fh));
    let (band, w0) = (bh - bl, (bl * bh).sqrt());
    if band <= 0.0 || !band.is_finite() || !w0.is_finite() {
        return Err(FilterError::BadBandwidth {
            bw,
            min: MIN_BW_OCT,
            max: MAX_BW_OCT,
        });
    }
    // Two of the four band-stop poles are the roots of s² + c₁·s + w0² with
    // c₁ = B(1 + i)/√2 (that is the Butterworth pair √2/2·(−1 ± i) pushed
    // through the band-stop transform); the *other* root of the same quadratic
    // belongs to the second biquad.  Taking one root from each conjugate
    // quadratic instead — the obvious shortcut — yields two identical, wrong
    // sections whose cascade drifts several dB in the pass band.
    let u = band / std::f64::consts::SQRT_2;
    // c₁² = (iu + u)² = 2i·u², so the discriminant is real-and-imaginary clean:
    let (d_re, d_im) = (-4.0 * w0 * w0, band * band);
    let modulus = (d_re * d_re + d_im * d_im).sqrt().sqrt();
    let angle = d_im.atan2(d_re) / 2.0;
    let (sq_re, sq_im) = (modulus * angle.cos(), modulus * angle.sin());
    let mut out = Vec::with_capacity(2);
    for sign in [1.0f64, -1.0] {
        let re = (-u + sign * sq_re) / 2.0;
        let im = (-u + sign * sq_im) / 2.0;
        // Each section pairs its pole with that pole's conjugate, so its
        // constant term is |r|² and not w0²: they differ, and forcing w0² here
        // is what puts a pole outside the unit circle.
        let w = re * re + im * im;
        // g·(s² + w0²) with g = |r|/w0 keeps this section at 0 dB at both ends
        // of the band; the zeros of both sections sit at exactly ±fc, which is
        // why the stop band is silent rather than merely deep.
        let g = w.sqrt() / w0;
        let a0 = 1.0 - 2.0 * re + w;
        let c = Coefs {
            b0: g * (1.0 + w0 * w0) / a0,
            b1: 2.0 * g * (w0 * w0 - 1.0) / a0,
            b2: g * (1.0 + w0 * w0) / a0,
            a1: 2.0 * (w - 1.0) / a0,
            a2: (1.0 + 2.0 * re + w) / a0,
        };
        c.check_stable()?;
        out.push(c);
    }
    Ok(out)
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
