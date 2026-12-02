// SPDX-License-Identifier: Apache-2.0
//! Level control, soft clipping and the measurement probe — the stage that sits
//! **after** the filter chain, right before the sound card.
//!
//! Order matters, and this is deliberate: the probe tone is added *after* the
//! filters, so it runs past all six bands untouched.  The probe therefore works
//! whether the player is playing, paused or stopped, and it works with the
//! filters on, off or bypassed.  To measure a frequency the user can hear for
//! itself, that is the only honest arrangement: a probe that went through the
//! notch would tell you the notch works, not what the ear hears.

use serde::{Deserialize, Serialize};

use super::chain::Meter;

/// Ramp time for volume changes and for the probe amplitude, in seconds.
/// 5 ms is short enough to feel instantaneous and long enough to never click.
pub const PROBE_RAMP_SEC: f64 = 0.005;
/// Default soft-clip knee.  0 switches soft clipping off (hard clip instead).
pub const DEFAULT_KNEE: f64 = 0.92;
/// Lower bound of the level the volume slider can reach.
pub const MIN_LEVEL_DB: f64 = -96.0;
/// Lowest probe frequency worth offering.
pub const MIN_PROBE_FREQ: f64 = 1.0;
/// Highest probe frequency anybody can offer, independent of the sound card.
pub const MAX_PROBE_FREQ: f64 = 24_000.0;
/// Glide time of the probe frequency, in seconds.  Without it, an octave jump
/// moves the zero crossings of an audible tone in one sample — a click.
pub const PROBE_GLIDE_SEC: f64 = 0.02;
/// Highest probe frequency the given rate can render without aliasing.
///
/// A tone is sampled cleanly only well below Nyquist; 5 % margin keeps the
/// reconstruction filter of the DAC out of the way.  At 8 kHz that is 3.8 kHz,
/// at 48 kHz 22.8 kHz — a fixed 24 kHz limit would silently alias at every
/// rate below 48 kHz.
pub fn probe_limit(sample_rate: f64) -> f64 {
    let nyq = sample_rate.max(1.0) / 2.0;
    (nyq * 0.95).clamp(MIN_PROBE_FREQ, MAX_PROBE_FREQ)
}

/// `freq` moved by `octaves` octaves (negative = down), clamped into the range
/// the current rate allows.  A clamped step is not a full octave — the GUI
/// shows the limit instead of pretending otherwise.
pub fn octave(freq: f64, octaves: i32, limit: f64) -> f64 {
    let f = freq * 2.0f64.powi(octaves);
    f.clamp(MIN_PROBE_FREQ, limit.max(MIN_PROBE_FREQ))
}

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

/// Smoothly move `v` towards `target`, but snap once the remainder is far below
/// hearing.  A pure exponential never quite arrives, and for a measurement tone
/// "999.97 Hz" or "-20.03 dBFS" is not good enough.
fn approach(v: f64, target: f64, coef: f64) -> f64 {
    let d = target - v;
    if d.abs() <= target.abs() * 1e-12 + 1e-15 {
        target
    } else {
        v + d * coef
    }
}

/// Probe oscillator settings.
#[derive(Copy, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ProbeSettings {
    /// Probe off by default — nobody wants a surprise tone in their ear.
    #[serde(default)]
    pub enabled: bool,
    /// Probe frequency in Hz (1 … [`MAX_PROBE_FREQ`], and never above what the
    /// output rate can render — see [`probe_limit`]).
    #[serde(default)]
    pub freq: f64,
    /// Probe level in dBFS (−96 … 0).
    #[serde(default)]
    pub level_db: f64,
}

impl Default for ProbeSettings {
    fn default() -> Self {
        ProbeSettings {
            enabled: false,
            freq: 1000.0,
            level_db: -18.0,
        }
    }
}

impl ProbeSettings {
    /// Clamp into the range the given sample rate allows.
    pub fn clamped_to(mut self, max_hz: f64) -> Self {
        self.freq = self.freq.clamp(MIN_PROBE_FREQ, max_hz.max(MIN_PROBE_FREQ));
        self.level_db = self.level_db.clamp(MIN_LEVEL_DB, 0.0);
        self
    }

    /// Clamp into the widest range there is (48 kHz and up).
    pub fn clamped(self) -> Self {
        self.clamped_to(MAX_PROBE_FREQ)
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
    target_probe_freq: f64,
    freq_coef: f64,
    probe_amp: f64,
    target_probe_amp: f64,
    /// The level the user asked for, in dBFS **at the output**, before the
    /// filters are folded in.
    probe_request_db: f64,
    peak: f64,
    /// Running square sum since the last [`Pump::take_meter`], for the level
    /// bar's RMS trace.
    sumsq: f64,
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
            target_probe_freq: 0.0,
            freq_coef: Self::ramp_coef(sr, PROBE_GLIDE_SEC),
            probe_amp: 0.0,
            target_probe_amp: 0.0,
            probe_request_db: ProbeSettings::default().level_db,
            peak: 0.0,
            sumsq: 0.0,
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
        self.freq_coef = Self::ramp_coef(sample_rate, PROBE_GLIDE_SEC);
        self.probe_phase = 0.0;
        let limit = probe_limit(sample_rate);
        if self.probe_freq > limit {
            self.probe_freq = limit;
        }
        if self.target_probe_freq > limit {
            self.target_probe_freq = limit;
        }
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

    /// The probe as the user set it.  `level_db` is the level **at the output**:
    /// the tone is mixed in behind every filter, so no notch, bell or cut can
    /// take it away and nothing has to be compensated.
    pub fn probe(&self) -> ProbeSettings {
        ProbeSettings {
            enabled: self.target_probe_amp > 0.0,
            freq: self.probe_freq,
            level_db: self.probe_request_db,
        }
    }

    /// Highest probe frequency that is clean at the current rate.
    pub fn probe_limit(&self) -> f64 {
        probe_limit(self.sr)
    }

    /// Start/stop/change the probe.  The amplitude ramps and the frequency
    /// glides, so neither a level change nor an octave jump clicks.
    pub fn set_probe(&mut self, freq: f64, level_db: f64) {
        let st = ProbeSettings {
            enabled: true,
            freq,
            level_db,
        }
        .clamped_to(self.probe_limit());
        self.probe_request_db = st.level_db;
        self.target_probe_freq = st.freq;
        if self.probe_freq <= 0.0 {
            // First start: no glide from 0 Hz through the audible band.
            self.probe_freq = st.freq;
        }
        self.target_probe_amp = st.amplitude();
    }

    /// Move the probe by whole octaves relative to what is set now.
    pub fn shift_probe_octaves(&mut self, octaves: i32) {
        let target = octave(
            self.target_probe_freq.max(self.probe_freq),
            octaves,
            self.probe_limit(),
        );
        self.set_probe(target, self.probe_request_db);
    }

    pub fn probe_off(&mut self) {
        self.target_probe_amp = 0.0;
    }

    /// Forget state (used on track change / seek).
    pub fn reset(&mut self) {
        self.probe_phase = 0.0;
        self.peak = 0.0;
        self.sumsq = 0.0;
        self.nframes = 0;
    }

    /// Process `frames` frames of interleaved float audio in place.
    ///
    /// The probe is computed once per frame and added to every channel, which
    /// puts the tone in the centre and matches the C kernel of the original
    /// implementation.
    pub fn process(&mut self, buf: &mut [f32], frames: usize) {
        let gc = self.gain_coef;
        let fc = self.freq_coef;
        let nch = self.nch;
        let max_frames = (buf.len() / nch).min(frames);
        let mut peak = self.peak;
        let mut sumsq = self.sumsq;

        for f in 0..max_frames {
            // Gain and probe level ramp once per frame, not per sample.
            self.gain = approach(self.gain, self.target_gain, gc);
            self.probe_amp = approach(self.probe_amp, self.target_probe_amp, gc);
            self.probe_freq = approach(self.probe_freq, self.target_probe_freq, fc);
            let g = self.gain;

            let mut probe = 0.0;
            if self.probe_amp > 1e-6 && self.probe_freq > 0.0 {
                // `probe_phase` counts *cycles*, not radians: it is wrapped with
                // floor() and multiplied by 2π on the way out.  Accumulating
                // radians here instead made every probe tone 2π times too high —
                // a requested 1 kHz sounded at 6283 Hz.
                probe = self.probe_amp * (self.probe_phase * std::f64::consts::TAU).sin();
                self.probe_phase += self.probe_freq / self.sr;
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
                sumsq += y * y;
            }
        }

        self.peak = peak;
        self.sumsq = sumsq;
        self.nframes += max_frames as i64;
    }

    /// Number of channels this stage works on (fixed to 2, mono is upmixed
    /// before it reaches the pump).
    pub fn channels(&self) -> usize {
        self.nch
    }

    /// Peak and RMS of everything this stage handed out since the last call.
    /// The GUI reads that through an atomic, so nothing here needs a lock.
    pub fn take_meter(&mut self) -> Meter {
        let samples = (self.nframes.max(0) as f64 * self.nch as f64).max(1.0);
        let m = Meter {
            peak: self.peak,
            rms: (self.sumsq / samples).sqrt(),
        };
        self.peak = 0.0;
        self.sumsq = 0.0;
        self.nframes = 0;
        m
    }
}

impl Default for Pump {
    fn default() -> Self {
        Pump::new(44100.0)
    }
}
