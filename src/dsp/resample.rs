// SPDX-License-Identifier: Apache-2.0
//! Polyphase resampler: windowed-sinc filter in a phase table, linear
//! interpolation between neighbouring phases.
//!
//! Why this and not a crate: the player only ever converts between ordinary
//! sound-card rates (44.1 k ↔ 48 k, sometimes 88.2 k/96 k) and it must not add
//! measurable junk around a narrow notch.  `PHASES` filters built from a
//! Kaiser-windowed sinc, with interpolation between two adjacent phases, give
//! well over 90 dB image rejection for a fraction of the cost — and they are
//! easy to verify (see `tests/resample.rs`).
//!
//! Positions are tracked in **global input frames**, so chunk boundaries cannot
//! shift the phase, and samples before the beginning / after the end simply
//! read as silence.

use thiserror::Error;

/// Table phases (linear interpolation between them).
pub const PHASES: usize = 64;
/// Zero crossings of the sinc per side; the filter is `2*CROSSINGS` taps long.
pub const CROSSINGS: usize = 24;
/// Kaiser window beta — about 110 dB side lobes.
pub const KAISER_BETA: f64 = 9.0;
/// Portion of the band we keep: 0.91 · Nyquist.  A brick-wall filter at exactly
/// Nyquist rings audibly, professional converters do the same.
pub const BAND_KEEP: f64 = 0.91;

#[derive(Debug, Error)]
pub enum ResampleError {
    #[error("sample rate must be positive, got {0}")]
    BadRate(f64),
}

fn bessel_i0(x: f64) -> f64 {
    let mut sum = 1.0;
    let mut term = 1.0;
    let xx = x * x / 4.0;
    for k in 1..40 {
        term *= xx / (k as f64 * k as f64);
        sum += term;
        if term < 1e-18 * sum {
            break;
        }
    }
    sum
}

fn kaiser(n: usize, len: usize) -> f64 {
    let t = (n as f64 - (len - 1) as f64 / 2.0) / ((len - 1) as f64 / 2.0);
    let t = t.clamp(-1.0, 1.0);
    bessel_i0(KAISER_BETA * (1.0 - t * t).sqrt()) / bessel_i0(KAISER_BETA)
}

fn sinc(x: f64) -> f64 {
    if x.abs() < 1e-12 {
        1.0
    } else {
        let px = std::f64::consts::PI * x;
        px.sin() / px
    }
}

/// Phase table: `(PHASES + 1) * TAPS` coefficients.
pub fn build_table(fc: f64) -> Vec<f32> {
    let len = 2 * CROSSINGS;
    let mut table = vec![0.0f32; (PHASES + 1) * len];
    for p in 0..=PHASES {
        let frac = p as f64 / PHASES as f64;
        for j in 0..len {
            // Distance from the ideal sampling point, in input frames.
            let t = j as f64 - (CROSSINGS as f64 - 1.0 + frac);
            table[p * len + j] = (fc * sinc(fc * t) * kaiser(j, len)) as f32;
        }
    }
    // Normalise so a low tone passes at unity gain (verified in the tests).
    // One phase is enough: every phase holds the same underlying filter, just
    // shifted, and summing all of them would measure something meaningless.
    let w = 0.002; // rad/sample ≈ 44 Hz at 44.1 kHz
    let mut re = 0.0f64;
    let mut im = 0.0f64;
    for (j, tap) in table.iter().take(len).enumerate() {
        let c = *tap as f64;
        re += c * (w * j as f64).cos();
        im += c * (w * j as f64).sin();
    }
    let gain = 1.0 / (re * re + im * im).sqrt().max(1e-12);
    for v in table.iter_mut() {
        *v *= gain as f32;
    }
    table
}

/// Number of taps of the filter.
pub const TAPS: usize = 2 * CROSSINGS;

/// Asynchronous resampler for interleaved `f32` frames.
pub struct Resampler {
    ratio: f64,
    /// How far the read position moves through the **input** per output frame.
    step: f64,
    table: Vec<f32>,
    nch: usize,
    /// History of input frames; `hist[0]` is global frame `hist_base`.
    hist: Vec<f32>,
    hist_base: usize,
    /// Read position in global input frames.
    rpos: f64,
    /// Total input frames ever fed (used by [`Resampler::flush`]).
    total_in: usize,
    /// Output frames still to discard at the start (filter delay).
    skip: usize,
}

impl Resampler {
    pub fn new(rate_in: f64, rate_out: f64, channels: usize) -> Result<Resampler, ResampleError> {
        if !rate_in.is_finite() || !rate_out.is_finite() || rate_in <= 0.0 || rate_out <= 0.0 {
            return Err(ResampleError::BadRate(if rate_in <= 0.0 {
                rate_in
            } else {
                rate_out
            }));
        }
        let ratio = rate_out / rate_in;
        // Cut at whichever Nyquist is lower.
        let fc = if ratio < 1.0 {
            BAND_KEEP * ratio
        } else {
            BAND_KEEP
        };
        Ok(Resampler {
            ratio,
            step: rate_in / rate_out,
            table: build_table(fc),
            nch: channels.max(1),
            hist: Vec::new(),
            hist_base: 0,
            rpos: 0.0,
            total_in: 0,
            skip: CROSSINGS,
        })
    }

    pub fn ratio(&self) -> f64 {
        self.ratio
    }

    pub fn reset(&mut self) {
        self.hist.clear();
        self.hist_base = 0;
        self.rpos = 0.0;
        self.total_in = 0;
        self.skip = CROSSINGS;
    }

    #[inline]
    fn sample(&self, frame: usize, ch: usize) -> f32 {
        if frame < self.hist_base {
            return 0.0;
        }
        let i = (frame - self.hist_base) * self.nch + ch;
        match self.hist.get(i) {
            Some(v) => *v,
            None => 0.0,
        }
    }

    /// Emit one output frame at the current read position.
    fn emit(&self, out: &mut Vec<f32>) {
        let pos = self.rpos;
        let i = pos.floor();
        let frac = pos - i;
        let base = if i >= (CROSSINGS - 1) as f64 {
            i as usize - (CROSSINGS - 1)
        } else {
            0
        };
        let phase = ((frac * PHASES as f64) as usize).min(PHASES - 1);
        let u = (frac * PHASES as f64) - phase as f64;
        let t0 = &self.table[phase * TAPS..];
        let t1 = &self.table[(phase + 1) * TAPS..];
        for c in 0..self.nch {
            let mut acc = 0.0f32;
            for j in 0..TAPS {
                let s = self.sample(base + j, c);
                if s != 0.0 {
                    let h = t0[j] * (1.0 - u as f32) + t1[j] * u as f32;
                    acc += s * h;
                }
            }
            out.push(acc);
        }
    }

    /// Resample `frames` frames of interleaved `input`, appending to `out`.
    pub fn push(&mut self, input: &[f32], frames: usize, out: &mut Vec<f32>) {
        let frames = frames.min(input.len() / self.nch);
        if frames > 0 {
            self.hist.extend_from_slice(&input[..frames * self.nch]);
            self.total_in += frames;
        }
        // An output frame needs taps up to floor(rpos) + CROSSINGS.
        let available = self.hist_base + self.hist.len() / self.nch;
        let mut buf: Vec<f32> = Vec::with_capacity(64 * self.nch);
        while (self.rpos.floor() as usize) + CROSSINGS < available {
            self.emit(&mut buf);
            self.rpos += self.step;
        }
        // Forget input frames that no future output can reach.
        let lowest = (self.rpos.floor() as usize)
            .saturating_sub(CROSSINGS - 1)
            .min(available);
        if lowest > self.hist_base {
            let drop = lowest - self.hist_base;
            self.hist.drain(..drop * self.nch);
            self.hist_base = lowest;
        }
        self.trim_start(&mut buf, out);
    }

    /// Drop the filter delay from the very first output of the stream.
    fn trim_start(&mut self, buf: &mut Vec<f32>, out: &mut Vec<f32>) {
        if self.skip == 0 {
            out.append(buf);
            return;
        }
        let drop = self.skip.min(buf.len() / self.nch);
        buf.drain(..drop * self.nch);
        self.skip -= drop;
        out.append(buf);
    }

    /// Emit what is left (input is exhausted); then reset for the next file.
    pub fn flush(&mut self, out: &mut Vec<f32>) {
        let end = self.total_in + CROSSINGS;
        let mut buf: Vec<f32> = Vec::with_capacity(64 * self.nch);
        while (self.rpos.floor() as usize) < end {
            self.emit(&mut buf);
            self.rpos += self.step;
        }
        self.trim_start(&mut buf, out);
        self.reset();
    }

    /// Resample a whole buffer in one go (used by tests and offline tools).
    pub fn process_all(
        input: &[f32],
        frames: usize,
        channels: usize,
        rate_in: f64,
        rate_out: f64,
    ) -> Result<Vec<f32>, ResampleError> {
        let mut r = Resampler::new(rate_in, rate_out, channels)?;
        let mut out = Vec::with_capacity(
            (frames as f64 * (rate_out / rate_in)) as usize * channels + channels,
        );
        r.push(input, frames, &mut out);
        r.flush(&mut out);
        Ok(out)
    }
}
