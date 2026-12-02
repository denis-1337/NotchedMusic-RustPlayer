// SPDX-License-Identifier: Apache-2.0
//! Digital signal processing: filter design, the section chain, and the band
//! model that the user actually edits.
//!
//! The user-facing model is deliberately small: six bands in series, each band
//! one of six shapes (notch, bell, low/high shelf, low/high cut), each band one
//! to four cascaded biquads ("order").  Everything else in this module exists to
//! keep that model honest — a band that cannot be designed must not be accepted,
//! and what the plot shows must be what you hear.

pub mod biquad;
pub mod chain;
pub mod pump;
pub mod resample;

use serde::{Deserialize, Serialize};

pub use biquad::{Coefs, FilterError, FilterKind};
pub use chain::{Chain, FADE_SEC, MAX_CHANNELS, MAX_SECTIONS, Meter};
pub use resample::{ResampleError, Resampler};

/// Number of filter bands, always in series.
pub const N_BANDS: usize = 6;
/// Biquads per band (`order`).
pub const MAX_ORDER: u32 = 4;
/// Default crossfade length for live changes, in milliseconds.
pub const DEFAULT_FADE_MS: f64 = 6.0;

/// Errors of the band model.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum EqError {
    #[error(transparent)]
    Filter(#[from] FilterError),
    #[error("order must be 1..{MAX_ORDER}, got {0}")]
    BadOrder(u32),
    #[error("band index {0} out of range (0..{N_BANDS})")]
    BadIndex(usize),
}

/// One user-visible filter.
#[derive(Copy, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Band {
    #[serde(default)]
    pub kind: FilterKind,
    #[serde(default = "default_freq")]
    pub freq: f64,
    #[serde(default = "default_q")]
    pub q: f64,
    /// Bandwidth in octaves, used by the TMNMT band-stop only.
    #[serde(default = "default_bw")]
    pub bw_oct: f64,
    #[serde(default)]
    pub gain_db: f64,
    #[serde(default = "default_order")]
    pub order: u32,
    #[serde(default = "default_enabled")]
    pub enabled: bool,
}

fn default_freq() -> f64 {
    4000.0
}
fn default_q() -> f64 {
    8.0
}
fn default_bw() -> f64 {
    biquad::DEFAULT_BW_OCT
}
fn default_order() -> u32 {
    1
}
fn default_enabled() -> bool {
    true
}

impl Default for Band {
    fn default() -> Self {
        Band {
            kind: FilterKind::Notch,
            freq: 4000.0,
            q: 8.0,
            bw_oct: biquad::DEFAULT_BW_OCT,
            gain_db: 0.0,
            order: 1,
            enabled: true,
        }
    }
}

impl Band {
    /// A band that does nothing (used for the unused slots of a preset).
    pub fn off() -> Self {
        Band {
            enabled: false,
            ..Band::default()
        }
    }

    /// Check the parameters themselves (not the sample-rate dependent part).
    /// The highest centre frequency this band can be given.
    ///
    /// `limit` is the engine-wide cap; a band stop also has to keep its **own
    /// upper edge** under it, otherwise `fc · 2^(bw/2)` would sit at Nyquist and
    /// the filter could not be designed at all (the pre-warp of an edge at
    /// Nyquist is infinite).  Every place that moves a frequency — the panel's
    /// slider, the octave buttons, a preset loaded from disk — asks here, so a
    /// stored file can never produce a filter the engine refuses.
    pub fn freq_ceiling(&self, limit: f64) -> f64 {
        if self.kind == FilterKind::BandStop {
            (limit / 2f64.powf(self.bw_oct / 2.0)).max(10.0)
        } else {
            limit
        }
    }

    pub fn validate(&self) -> Result<(), EqError> {
        if !self.freq.is_finite() || self.freq <= 0.0 {
            return Err(EqError::Filter(FilterError::BadFrequency {
                freq: self.freq,
                min: 0.0,
                max: f64::INFINITY,
                fs: 0.0,
            }));
        }
        if !(1..=MAX_ORDER).contains(&self.order) {
            return Err(EqError::BadOrder(self.order));
        }
        if !(biquad::MIN_Q <= self.q && self.q <= biquad::MAX_Q) {
            return Err(EqError::Filter(FilterError::BadQ(self.q)));
        }
        if !(biquad::MIN_BW_OCT <= self.bw_oct && self.bw_oct <= biquad::MAX_BW_OCT) {
            return Err(EqError::Filter(FilterError::BadBandwidth {
                bw: self.bw_oct,
                min: biquad::MIN_BW_OCT,
                max: biquad::MAX_BW_OCT,
            }));
        }
        if !(biquad::MIN_GAIN_DB <= self.gain_db && self.gain_db <= biquad::MAX_GAIN_DB) {
            return Err(EqError::Filter(FilterError::BadGain(self.gain_db)));
        }
        Ok(())
    }

    /// The biquads of this band, designed at `fs`.
    ///
    /// Most shapes are one biquad repeated `order` times; the band-stop is a
    /// fixed pair of different sections (a fourth-order Butterworth), which is
    /// why this returns a list rather than one filter and a count.
    pub fn coefs(&self, fs: f64) -> Result<Vec<Coefs>, EqError> {
        if self.kind == FilterKind::BandStop {
            return Ok(biquad::bandstop_sections(self.freq, self.bw_oct, fs)?);
        }
        let c = biquad::design(self.kind, self.freq, fs, self.q, self.gain_db)?;
        Ok(vec![c; self.order.max(1) as usize])
    }

    /// Level of the half-gain point for the bandwidth read-out.
    pub fn level_db(&self) -> f64 {
        match self.kind {
            FilterKind::Notch | FilterKind::BandStop => biquad::NOTCH_LEVEL_DB,
            FilterKind::LowCut | FilterKind::HighCut => biquad::NOTCH_LEVEL_DB,
            FilterKind::Bell | FilterKind::LowShelf | FilterKind::HighShelf => self.gain_db / 2.0,
        }
    }

    /// Where the handle sits in the plot: shelves and bells sit on half the
    /// gain, a cut sits on its corner (0 dB) because that is the point the
    /// frequency knob moves.
    pub fn handle_db(&self) -> f64 {
        if self.kind.is_cut() {
            0.0
        } else {
            self.level_db()
        }
    }

    /// Does moving the gain knob do anything here?
    pub fn uses_gain(&self) -> bool {
        self.kind.uses_gain()
    }

    /// `(lower, upper)` crossing frequencies of the half-gain point.
    pub fn crossings(&self, fs: f64) -> Option<(f64, f64)> {
        if self.kind == FilterKind::BandStop {
            // By construction these are the -3 dB points, so they are stated
            // rather than searched for.
            let (lo, hi) = biquad::bandstop_edges(self.freq, self.bw_oct);
            return (hi < fs / 2.0).then_some((lo, hi));
        }
        let coefs = self.coefs(fs).ok()?;
        biquad::crossings_db(&coefs, fs, self.level_db(), self.freq, 10.0, fs / 2.0)
    }

    /// Response of this band alone in dB (0 dB when disabled).
    pub fn response_db(&self, freq: f64, fs: f64) -> f64 {
        if !self.enabled {
            return 0.0;
        }
        match self.coefs(fs) {
            Ok(coefs) => biquad::cascade_response_db(&coefs, freq, fs),
            Err(_) => 0.0,
        }
    }

    /// Bandwidth in Hz (`f0 / Q`, or the distance between the two edges).
    pub fn bandwidth_hz(&self) -> f64 {
        if self.kind == FilterKind::BandStop {
            let (lo, hi) = biquad::bandstop_edges(self.freq, self.bw_oct);
            return hi - lo;
        }
        biquad::bandwidth_hz(self.freq, self.q)
    }

    /// Bandwidth expressed in octaves, handy for "about half an octave".
    pub fn bandwidth_octaves(&self) -> f64 {
        if self.kind == FilterKind::BandStop {
            return self.bw_oct;
        }
        match self.crossings(48000.0) {
            Some((lo, hi)) => (hi / lo).log2(),
            None => (self.bandwidth_hz() / self.freq).log2(),
        }
    }

    /// Is this band set by centre frequency plus bandwidth?
    pub fn uses_bw(&self) -> bool {
        self.kind == FilterKind::BandStop
    }

    /// How deep the stop band actually gets, for the panel read-out.  A notch or
    /// band-stop is zero on the unit circle, so the honest answer is "off the
    /// scale": what is measured here is the model's own number, not a limit of
    /// the audio path.
    pub fn depth_db(&self, fs: f64) -> f64 {
        self.response_db(self.freq, fs)
    }
}

/// The three bands plus the section chain that renders them.
pub struct EqEngine {
    bands: [Band; N_BANDS],
    chain: Chain,
    sr: f64,
    bypass: bool,
    fade_ms: f64,
}

impl EqEngine {
    pub fn new(sample_rate: f64, channels: usize) -> Self {
        let sr = if sample_rate > 0.0 {
            sample_rate
        } else {
            44100.0
        };
        let mut eng = EqEngine {
            bands: [
                Band::default(),
                Band::off(),
                Band::off(),
                Band::off(),
                Band::off(),
                Band::off(),
            ],
            chain: Chain::new(channels),
            sr,
            bypass: false,
            fade_ms: DEFAULT_FADE_MS,
        };
        eng.fit_bands();
        eng.apply_all(0);
        eng
    }

    pub fn sample_rate(&self) -> f64 {
        self.sr
    }

    /// Highest filter frequency that still makes sense at the current rate.
    pub fn freq_limit(&self) -> f64 {
        (22050.0f64).min(self.sr / 2.0 * 0.98)
    }

    /// Change the sample rate: clamp band frequencies into the new range and
    /// re-design immediately (filter states are dropped, this is a device
    /// change, not a knob move).
    pub fn set_sample_rate(&mut self, sample_rate: f64) {
        if sample_rate <= 0.0 || (sample_rate - self.sr).abs() < 1e-9 {
            return;
        }
        self.sr = sample_rate;
        self.fit_bands();
        self.chain.reset();
        self.apply_all(0);
    }

    /// Keep every band inside what the current rate can represent, otherwise a
    /// low output rate (8 kHz) would already fail on the default band: 4000 Hz
    /// is Nyquist there and puts the poles on the unit circle.
    fn fit_bands(&mut self) {
        let limit = self.freq_limit();
        for b in &mut self.bands {
            let ceiling = b.freq_ceiling(limit);
            if b.freq > ceiling {
                b.freq = ceiling;
            }
            if b.freq < 10.0 {
                b.freq = 10.0;
            }
        }
    }

    pub fn band(&self, index: usize) -> Result<Band, EqError> {
        self.bands
            .get(index)
            .copied()
            .ok_or(EqError::BadIndex(index))
    }

    pub fn bands(&self) -> [Band; N_BANDS] {
        self.bands
    }

    pub fn fade_ms(&self) -> f64 {
        self.fade_ms
    }

    pub fn set_fade_ms(&mut self, ms: f64) {
        self.fade_ms = ms.max(0.0);
    }

    fn fade_frames(&self, ms: f64) -> i64 {
        chain::fade_frames(self.sr, ms / 1000.0)
    }

    /// Replace one band.  The parameters are validated and designed *before*
    /// they are stored, so a rejected change leaves both the definition and the
    /// sound untouched — the GUI and the audio never disagree.
    pub fn set_band(&mut self, index: usize, band: &Band) -> Result<(), EqError> {
        if index >= N_BANDS {
            return Err(EqError::BadIndex(index));
        }
        band.validate()?;
        let coefs = band.coefs(self.sr)?;
        drop(coefs);
        self.bands[index] = *band;
        self.apply(index, self.fade_frames(self.fade_ms));
        Ok(())
    }

    /// Nudge one band through a closure (used by dragging and the keyboard).
    pub fn update<F: FnOnce(&mut Band)>(&mut self, index: usize, f: F) -> Result<(), EqError> {
        let mut b = self.band(index)?;
        f(&mut b);
        self.set_band(index, &b)
    }

    /// Push the definition of one band into the chain.
    fn apply(&mut self, index: usize, fade: i64) {
        let band = self.bands[index];
        let base = index * MAX_ORDER as usize;
        let mut coefs: Vec<Coefs> = Vec::with_capacity(MAX_ORDER as usize);
        if band.enabled && !self.bypass {
            coefs = band.coefs(self.sr).unwrap_or_default();
        }
        for k in 0..MAX_ORDER as usize {
            let c = coefs.get(k).copied().unwrap_or(Coefs::IDENTITY);
            self.chain.set_section(base + k, c, fade);
        }
    }

    fn apply_all(&mut self, fade: i64) {
        for i in 0..N_BANDS {
            self.apply(i, fade);
        }
    }

    pub fn bypass(&self) -> bool {
        self.bypass
    }

    /// Crossfade all filters to bypass; the band definitions stay as they are.
    pub fn set_bypass(&mut self, on: bool) -> bool {
        if on == self.bypass {
            return on;
        }
        self.bypass = on;
        let fade = self.fade_frames(self.fade_ms);
        for i in 0..N_BANDS {
            self.apply(i, fade);
        }
        self.bypass
    }

    pub fn is_bypassed(&self) -> bool {
        self.bypass
    }

    /// Filter `frames` frames of interleaved float audio in place.
    pub fn process(&mut self, buf: &mut [f32], frames: usize) {
        self.chain.process(buf, frames);
    }

    /// Drop all filter states (e.g. after a seek or a track change).
    pub fn reset(&mut self) {
        self.chain.reset();
    }

    /// Total response of the active bands in dB at `freq`.
    pub fn response_db(&self, freq: f64) -> f64 {
        if self.bypass {
            return 0.0;
        }
        let mut sum = 0.0;
        for b in &self.bands {
            sum += b.response_db(freq, self.sr);
        }
        sum
    }

    /// Highest boost the active bands produce anywhere in the audio band, in dB
    /// (0 when nothing is lifted).  Shelves and resonant cuts stack up far past
    /// 0 dB, and that is what drives the soft clipper into grinding, so the GUI
    /// warns with this number.
    pub fn peak_boost_db(&self) -> f64 {
        if self.bypass {
            return 0.0;
        }
        chain_peak_boost_db(&self.bands, self.sr)
    }

    pub fn chain_channels(&self) -> usize {
        self.chain.channels()
    }

    pub fn take_meter(&mut self) -> Meter {
        self.chain.take_meter()
    }

    pub fn is_fading(&self) -> bool {
        self.chain.is_fading()
    }
}

/// Cheap fingerprint of everything that changes what a set of bands does.
///
/// The GUI uses this twice: to decide whether the boost warning has to be
/// recomputed, and to decide whether the response curves in the plot are still
/// current.  Both are expensive enough that doing them once per frame — through
/// the audio mutex in the boost case — was a real source of dropouts.
pub fn band_signature(bands: &[Band], sample_rate: f64) -> u64 {
    let mut h: u64 = 0x9e37_79b9_7f4a_7c15;
    let mut mix = |v: u64| {
        h ^= v;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    };
    mix(sample_rate as u64);
    for b in bands {
        mix((b.freq * 8.0) as i64 as u64);
        mix((b.q * 64.0) as i64 as u64);
        mix((b.bw_oct * 512.0) as i64 as u64);
        mix((b.gain_db * 32.0) as i64 as u64);
        mix((b.order as u64) | ((b.enabled as u64) << 8) | ((b.kind as u64) << 16));
    }
    h
}

/// Loudest point of a set of bands, swept over the audio band.
///
/// Free-standing on purpose: the GUI keeps a mirror of the bands and can answer
/// this without reaching through the audio thread's mutex once per frame.
pub fn chain_peak_boost_db(bands: &[Band], sample_rate: f64) -> f64 {
    let mut all: Vec<Coefs> = Vec::new();
    for b in bands {
        if b.enabled {
            all.extend(b.coefs(sample_rate).unwrap_or_default());
        }
    }
    if all.is_empty() {
        return 0.0;
    }
    let top = (20000.0f64).min(sample_rate / 2.0 * 0.99);
    let steps = 160usize;
    let mut peak = f64::NEG_INFINITY;
    for i in 0..=steps {
        let f = 10.0f64 * (top / 10.0).powf(i as f64 / steps as f64);
        peak = peak.max(biquad::cascade_response_db(&all, f, sample_rate));
    }
    peak.max(0.0)
}
