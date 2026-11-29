// SPDX-License-Identifier: Apache-2.0
//! Level control, soft clipping and the measurement probe — the stage that sits
//! **after** the filter chain, right before the sound card.
//!
//! Order matters: the probe tone is added after the filters, so whatever the
//! user hears of the probe has passed through all three bands.  That is what
//! makes the probe usable to find a tinnitus frequency — when the notch is on
//! the probe frequency, the probe disappears (or gets much quieter) even though
//! the generated tone itself is constant.

use serde::{Deserialize, Serialize};

use super::chain::Meter;

/// Ramp time for volume changes and for the probe amplitude, in seconds.
/// 5 ms is short enough to feel instantaneous and long enough to never click.
pub const PROBE_RAMP_SEC: f64 = 0.005;
/// Default soft-clip knee.  0 switches soft clipping off (hard clip instead).
pub const DEFAULT_KNEE: f64 = 0.92;
/// Lower bound of the level the volume slider can reach.
pub const MIN_LEVEL_DB: f64 = -96.0;

/// Amplitude that corresponds to `db` relative to full scale.
pub fn db_to_lin(db: f64) -> f64 {
    if db <= MIN_LEVEL_DB || !db.is_finite() {
        0.0
    } else {
        10.0f64.powf(db / 20.0)
    }
}

/// Level in dB relative to full scale (silence maps to [`MIN_LEVEL_DB`]).
pub fn lin_to_db(v: f64) -> f64 {
    if v <= 0.0 {
        MIN_LEVEL_DB
    } else {
        (20.0 * v.log10()).max(MIN_LEVEL_DB)
    }
}

/// Smooth limiter: below `knee` nothing happens, above it the excess is bent
/// through `tanh`, so the curve stays continuous in value *and* slope.
///
/// Hard clipping produces odd harmonics that a tinnitus sufferer typically
/// perceives as harsh; the soft knee avoids that without squaring off peaks.
pub fn softclip(x: f64, knee: f64) -> f64 {
    if knee <= 0.0 {
        return x.clamp(-1.0, 1.0);
    }
    let knee = knee.min(0.999_999);
    let a = x.abs();
    if a <= knee {
        return x;
    }
    let s = if x < 0.0 { -1.0 } else { 1.0 };
    s * (knee + (1.0 - knee) * ((a - knee) / (1.0 - knee)).tanh())
}

/// Probe oscillator settings.
#[derive(Copy, Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
pub struct ProbeSettings {
    /// Probe off by default — nobody wants a surprise tone in their ear.
    #[serde(default)]
    pub enabled: bool,
    /// Probe frequency in Hz (0 … 24000).
    #[serde(default)]
    pub freq: f64,
    /// Probe level in dBFS (−96 … 0).
    #[serde(default)]
    pub level_db: f64,
}

impl ProbeSettings {
    pub fn clamped(mut self) -> Self {
        self.freq = self.freq.clamp(0.0, 24000.0);
        self.level_db = self.level_db.clamp(MIN_LEVEL_DB, 0.0);
        self
    }

    /// Probe amplitude as used by [`Pump`].
    pub fn amplitude(&self) -> f64 {
        if self.enabled {
            db_to_lin(self.level_db)
        } else {
            0.0
        }
    }
}

/// Volume + softclip + probe stage.
pub struct Pump {
    sr: f64,
    nch: usize,
    gain: f64,
    target_gain: f64,
    gain_coef: f64,
    knee: f64,
    probe_phase: f64,
    probe_freq: f64,
    probe_amp: f64,
    target_probe_amp: f64,
    peak: f64,
    nframes: i64,
}

impl Pump {
    pub fn new(sample_rate: f64) -> Self {
        let sr = if sample_rate > 0.0 {
            sample_rate
        } else {
            44100.0
        };
        Pump {
            sr,
            nch: 2,
            gain: 1.0,
            target_gain: 1.0,
            gain_coef: Self::ramp_coef(sr, PROBE_RAMP_SEC),
            knee: DEFAULT_KNEE,
            probe_phase: 0.0,
            probe_freq: 0.0,
            probe_amp: 0.0,
            target_probe_amp: 0.0,
            peak: 0.0,
            nframes: 0,
        }
    }

    /// One-pole ramp coefficient for a time constant of `secs`.
    fn ramp_coef(sr: f64, secs: f64) -> f64 {
        if sr <= 0.0 || secs <= 0.0 {
            return 1.0;
        }
        1.0 - (-1.0 / (secs * sr)).exp()
    }

    pub fn sample_rate(&self) -> f64 {
        self.sr
    }

    /// Adopt a new sample rate (drops the oscillator phase: it is inaudible).
    pub fn set_sample_rate(&mut self, sample_rate: f64) {
        if sample_rate <= 0.0 {
            return;
        }
        self.sr = sample_rate;
        self.gain_coef = Self::ramp_coef(sample_rate, PROBE_RAMP_SEC);
        self.probe_phase = 0.0;
    }

    /// The volume that was asked for (the actual gain ramps towards it).
    pub fn target_gain(&self) -> f64 {
        self.target_gain
    }

    /// Set the target volume; the actual gain ramps there over ~5 ms.
    pub fn set_gain(&mut self, gain: f64) {
        self.target_gain = gain.clamp(0.0, 4.0);
    }

    pub fn set_gain_db(&mut self, db: f64) {
        self.set_gain(db_to_lin(db));
    }

    pub fn gain_db(&self) -> f64 {
        lin_to_db(self.target_gain)
    }

    pub fn knee(&self) -> f64 {
        self.knee
    }

    /// 0 … 0.99 = soft knee, 0 = hard clipping.
    pub fn set_knee(&mut self, knee: f64) {
        self.knee = knee.clamp(0.0, 0.99);
    }

    pub fn probe(&self) -> ProbeSettings {
        ProbeSettings {
            enabled: self.target_probe_amp > 0.0,
            freq: self.probe_freq,
            level_db: lin_to_db(self.target_probe_amp),
        }
    }

    /// Start/stop/change the probe.  The amplitude ramps, so this never clicks.
    pub fn set_probe(&mut self, freq: f64, level_db: f64) {
        let st = ProbeSettings {
            enabled: true,
            freq,
            level_db,
        }
        .clamped();
        self.probe_freq = st.freq;
        self.target_probe_amp = st.amplitude();
    }

    pub fn probe_off(&mut self) {
        self.target_probe_amp = 0.0;
    }

    /// Forget state (used on track change / seek).
    pub fn reset(&mut self) {
        self.probe_phase = 0.0;
        self.peak = 0.0;
        self.nframes = 0;
    }

    /// Process `frames` frames of interleaved float audio in place.
    ///
    /// The probe is computed once per frame and added to every channel, which
    /// puts the tone in the centre and matches the C kernel of the original
    /// implementation.
    pub fn process(&mut self, buf: &mut [f32], frames: usize) {
        let gc = self.gain_coef;
        let nch = self.nch;
        let max_frames = (buf.len() / nch).min(frames);
        let mut peak = self.peak;

        for f in 0..max_frames {
            // Gain and probe level ramp once per frame, not per sample.
            self.gain += (self.target_gain - self.gain) * gc;
            self.probe_amp += (self.target_probe_amp - self.probe_amp) * gc;
            let g = self.gain;

            let mut probe = 0.0;
            if self.probe_amp > 1e-6 && self.probe_freq > 0.0 {
                probe = self.probe_amp * (self.probe_phase * std::f64::consts::TAU).sin();
                self.probe_phase += self.probe_freq * std::f64::consts::TAU / self.sr;
                self.probe_phase -= self.probe_phase.floor();
            }

            for ch in 0..nch {
                let i = f * nch + ch;
                let y = softclip(buf[i] as f64 * g + probe, self.knee);
                buf[i] = y as f32;
                let a = if y < 0.0 { -y } else { y };
                if a > peak {
                    peak = a;
                }
            }
        }

        self.peak = peak;
        self.nframes += max_frames as i64;
    }

    /// Number of channels this stage works on (fixed to 2, mono is upmixed
    /// before it reaches the pump).
    pub fn channels(&self) -> usize {
        self.nch
    }

    /// Report the peak level since the last call and reset it.
    pub fn take_meter(&mut self) -> Meter {
        let m = Meter {
            peak: self.peak,
            rms: 0.0,
        };
        self.peak = 0.0;
        self.nframes = 0;
        m
    }
}

impl Default for Pump {
    fn default() -> Self {
        Pump::new(44100.0)
    }
}
