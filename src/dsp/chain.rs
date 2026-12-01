// SPDX-License-Identifier: Apache-2.0
//! Cascade of biquad sections with click-free live parameter changes.
//!
//! One [`Section`] is one biquad.  A [`Chain`] holds a fixed number of sections
//! that are processed in series, which is how the three EQ bands (each band up
//! to four biquads) are realised.
//!
//! The important design point — learned the hard way in the C kernel of the
//! Python version — is that a live knob change must crossfade **the result of
//! two parallel filter paths**, not the coefficients:
//!
//! > Interpolating coefficients does not prevent the click.  For a notch that
//! > sits exactly on a tone, a single changed denominator already lifts the
//! > cancellation and lets the full amplitude through, so the click stays
//! > audible.
//!
//! Therefore each section keeps the old coefficients *and* their state running
//! next to the new ones and mixes the two outputs linearly.  The new path
//! inherits the old state, because for small changes (dragging a slider) that is
//! nearly right, and snapping the state to zero would itself click.

use super::biquad::Coefs;

/// The engine handles stereo; more channels are clamped to this.
pub const MAX_CHANNELS: usize = 2;
/// Six bands × four biquads per band.
pub const MAX_SECTIONS: usize = super::N_BANDS * super::MAX_ORDER as usize;
/// Length of a live parameter crossfade in seconds (≈6 ms: far below the
/// audible click threshold, far above one block at ordinary settings).
pub const FADE_SEC: f64 = 0.006;

/// Peak level and RMS collected since the last [`Chain::take_meter`].
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct Meter {
    pub peak: f64,
    pub rms: f64,
}

#[derive(Copy, Clone)]
struct Section {
    /// Target coefficients.
    c: [f64; 5],
    /// Coefficients we are fading away from.
    old: [f64; 5],
    /// State belonging to `c` …
    st: [[f64; 4]; MAX_CHANNELS],
    /// … and the state belonging to `old`.
    st_old: [[f64; 4]; MAX_CHANNELS],
    fade_total: i64,
    fade_left: i64,
}

impl Default for Section {
    fn default() -> Self {
        Section {
            c: Coefs::IDENTITY.as_array(),
            old: Coefs::IDENTITY.as_array(),
            st: [[0.0; 4]; MAX_CHANNELS],
            st_old: [[0.0; 4]; MAX_CHANNELS],
            fade_total: 0,
            fade_left: 0,
        }
    }
}

impl Section {
    fn state_energy(&self, nch: usize) -> f64 {
        let mut e = 0.0;
        for ch in 0..nch {
            for k in 0..4 {
                let v = self.st[ch][k] + self.st_old[ch][k];
                e += v.abs();
            }
        }
        e
    }
}

/// Direct form II transposed, `a0 == 1`:
///
/// ```text
/// y    = b0·x + s1
/// s1'  = b1·x − a1·y + s2
/// s2'  = b2·x − a2·y
/// ```
#[inline(always)]
fn bi_step(c: &[f64; 5], st: &mut [f64; 4], x: f64) -> f64 {
    let y = c[0] * x + st[0];
    st[0] = c[1] * x - c[3] * y + st[1];
    st[1] = c[2] * x - c[4] * y;
    y
}

/// Number of frames a crossfade of `secs` seconds spans at `fs`.
pub fn fade_frames(fs: f64, secs: f64) -> i64 {
    let f = (fs * secs).round() as i64;
    f.max(1)
}

/// Chain of [`MAX_SECTIONS`] biquads in series, stereo, with metering.
pub struct Chain {
    secs: Vec<Section>,
    nch: usize,
    /// Indices of the sections that do something in the current block.  Kept in
    /// the struct because the audio callback must not allocate.
    active: [u8; MAX_SECTIONS],
    n_active: usize,
    /// Crossfade progress of each active section, parallel to `active`.
    prog: [f64; MAX_SECTIONS],
    peak: [f64; MAX_CHANNELS],
    sumsq: [f64; MAX_CHANNELS],
    nframes: i64,
}

impl Chain {
    pub fn new(channels: usize) -> Self {
        let nch = channels.clamp(1, MAX_CHANNELS);
        Chain {
            secs: vec![Section::default(); MAX_SECTIONS],
            nch,
            active: [0; MAX_SECTIONS],
            n_active: 0,
            prog: [1.0; MAX_SECTIONS],
            peak: [0.0; MAX_CHANNELS],
            sumsq: [0.0; MAX_CHANNELS],
            nframes: 0,
        }
    }

    pub fn channels(&self) -> usize {
        self.nch
    }

    /// Clear all filter states and the meter (does not change coefficients).
    pub fn reset(&mut self) {
        for s in &mut self.secs {
            s.st = [[0.0; 4]; MAX_CHANNELS];
            s.st_old = [[0.0; 4]; MAX_CHANNELS];
        }
        self.peak = [0.0; MAX_CHANNELS];
        self.sumsq = [0.0; MAX_CHANNELS];
        self.nframes = 0;
    }

    /// Replace the coefficients of one section.
    ///
    /// `fade_frames == 0` switches immediately; otherwise the old and the new
    /// path run in parallel and are mixed over `fade_frames` frames.
    pub fn set_section(&mut self, index: usize, coefs: Coefs, fade_frames: i64) {
        let Some(s) = self.secs.get_mut(index) else {
            return;
        };
        let c = coefs.as_array();
        if fade_frames <= 0 {
            s.c = c;
            s.old = c;
            s.fade_left = 0;
            s.fade_total = 0;
        } else {
            s.old = s.c;
            s.st_old = s.st;
            s.c = c;
            s.fade_total = fade_frames;
            s.fade_left = fade_frames;
        }
    }

    /// Target coefficients of one section (what the plot draws).
    pub fn section(&self, index: usize) -> Coefs {
        let a = self
            .secs
            .get(index)
            .map(|s| s.c)
            .unwrap_or(Coefs::IDENTITY.as_array());
        Coefs {
            b0: a[0],
            b1: a[1],
            b2: a[2],
            a1: a[3],
            a2: a[4],
        }
    }

    /// `true` while any section is still crossfading.
    pub fn is_fading(&self) -> bool {
        self.secs.iter().any(|s| s.fade_left > 0)
    }

    /// Process `frames` frames of interleaved float audio in place.
    pub fn process(&mut self, buf: &mut [f32], frames: usize) {
        let nch = self.nch;
        if buf.len() < frames * nch {
            // Defensive: never read past the buffer.
            return;
        }

        // Which sections do something?  An identity section without a running
        // fade is skipped — but only if no state is still ringing, otherwise it
        // would freeze and reappear the next time it is enabled (e.g. after
        // bypass).
        self.n_active = 0;
        for i in 0..self.secs.len() {
            let s = &self.secs[i];
            if s.fade_left > 0
                || !Coefs::from_array(s.c).is_identity()
                || !Coefs::from_array(s.old).is_identity()
                || s.state_energy(nch) != 0.0
            {
                self.active[self.n_active] = i as u8;
                self.n_active += 1;
            }
        }
        if self.n_active == 0 {
            self.count_meter(buf, frames, nch);
            return;
        }

        for v in self.prog.iter_mut() {
            *v = 1.0;
        }

        for f in 0..frames {
            // Advance every crossfade at most once per frame.
            let mut fading = false;
            for k in 0..self.n_active {
                let i = self.active[k] as usize;
                let s = &mut self.secs[i];
                self.prog[k] = 1.0;
                if s.fade_left > 0 {
                    s.fade_left -= 1;
                    self.prog[k] = 1.0 - s.fade_left as f64 / s.fade_total as f64;
                    if s.fade_left == 0 {
                        s.old = s.c;
                        s.st_old = s.st;
                    } else {
                        fading = true;
                    }
                }
            }

            let frame = &mut buf[f * nch..(f + 1) * nch];
            if !fading {
                for k in 0..self.n_active {
                    let i = self.active[k] as usize;
                    let s = &mut self.secs[i];
                    for ch in 0..nch {
                        frame[ch] = bi_step(&s.c, &mut s.st[ch], frame[ch] as f64) as f32;
                    }
                }
            } else {
                for k in 0..self.n_active {
                    let i = self.active[k] as usize;
                    let a = self.prog[k];
                    let s = &mut self.secs[i];
                    for ch in 0..nch {
                        let v = frame[ch] as f64;
                        let yn = bi_step(&s.c, &mut s.st[ch], v);
                        let yo = bi_step(&s.old, &mut s.st_old[ch], v);
                        frame[ch] = (yo + (yn - yo) * a) as f32;
                    }
                }
            }
        }

        self.count_meter(buf, frames, nch);
    }

    fn count_meter(&mut self, buf: &[f32], frames: usize, nch: usize) {
        let mut peak = [0.0f64; MAX_CHANNELS];
        let mut sumsq = [0.0f64; MAX_CHANNELS];
        for f in 0..frames {
            for ch in 0..nch {
                let v = buf[f * nch + ch] as f64;
                peak[ch] = peak[ch].max(v.abs());
                sumsq[ch] += v * v;
            }
        }
        for ch in 0..nch {
            if peak[ch] > self.peak[ch] {
                self.peak[ch] = peak[ch];
            }
            self.sumsq[ch] += sumsq[ch];
        }
        self.nframes += frames as i64;
    }

    /// Report peak and RMS, then reset the accumulators.
    pub fn take_meter(&mut self) -> Meter {
        let mut pmax: f64 = 0.0;
        let mut s: f64 = 0.0;
        for v in self.peak.iter().take(self.nch) {
            pmax = pmax.max(*v);
        }
        for v in self.sumsq.iter().take(self.nch) {
            s += *v;
        }
        let rms = if self.nframes > 0 {
            (s / (self.nframes * self.nch as i64) as f64).sqrt()
        } else {
            0.0
        };
        self.peak = [0.0; MAX_CHANNELS];
        self.sumsq = [0.0; MAX_CHANNELS];
        self.nframes = 0;
        Meter { peak: pmax, rms }
    }
}

impl Coefs {
    /// Rebuild from the flat array the chain stores.
    pub fn from_array(a: [f64; 5]) -> Coefs {
        Coefs {
            b0: a[0],
            b1: a[1],
            b2: a[2],
            a1: a[3],
            a2: a[4],
        }
    }
}
