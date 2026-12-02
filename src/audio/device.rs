// SPDX-License-Identifier: Apache-2.0
//! Sound-card output.
//!
//! The audio callback is the only place in this program with a real-time
//! deadline.  It does exactly three things:
//!
//! 1. take frames from a lock-free ring buffer (silence when it runs dry, which
//!    is counted as an underrun),
//! 2. run the six-band filter chain (skipped while nothing plays),
//! 3. apply volume, soft clipping and the probe tone — the last two always, so
//!    the probe works while the player is stopped.
//!
//! It never decodes, never allocates and never blocks: the callback uses
//! `try_lock`, and if the GUI happens to hold the lock it emits silence and
//! counts the event (`blocked`) instead of waiting — waiting is what would turn
//! a GUI hiccup into an audible dropout.

use std::os::fd::AsRawFd;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{BufferSize, Device, SampleFormat, Stream, StreamConfig, SupportedBufferSize};
use thiserror::Error;

use crate::audio::ring::{Reader, Writer, ring};
use crate::dsp::EqEngine;
use crate::dsp::pump::{ProbeSettings, Pump};
use crate::dsp::{Band, EqError};
use crate::player::DEFAULT_TARGET_FILL_SEC;

/// Sample rates the device menu offers.
pub const OFFERED_RATES: [u32; 4] = [44100, 48000, 88200, 96000];

/// Hardware period the callback asks for, in milliseconds, when the user did not
/// pick one.
///
/// The old code asked for the *smallest* period the driver advertises, which on
/// PipeWire/Pulse is around 64 frames — under 1.5 ms, i.e. some 750 callbacks a
/// second, each with a deadline tighter than a scheduler quantum.  Every GUI
/// repaint, page fault or busy core then costs a period, and the resulting
/// dropout happens in the sound server, where this program cannot even see it.
/// 20 ms is inaudible as latency for a player and gives the callback a hundred
/// times more slack.
pub const DEFAULT_BUFFER_MS: u32 = 20;
/// Bounds of the menu a user can pick from (and of `--buffer-ms`).
pub const MIN_BUFFER_MS: u32 = 2;
pub const MAX_BUFFER_MS: u32 = 200;

#[derive(Debug, Error)]
pub enum AudioError {
    #[error("no audio output device found")]
    NoDevice,
    #[error("device \"{want}\" is gone — pick another one in the Audio menu")]
    DeviceGone { want: String },
    #[error("could not read the settings of device \"{device}\": {why}")]
    Config { device: String, why: String },
    #[error("device \"{device}\" cannot do {rate} Hz with two channels")]
    Unsupported { device: String, rate: u32 },
    #[error("could not open \"{device}\": {why}")]
    Build { device: String, why: String },
}

/// One entry of the device menu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceInfo {
    pub name: String,
    /// cpal device id in string form (e.g. `alsa:hw:0,0`); stored in settings.
    pub id: String,
    pub is_default: bool,
    /// Sample rates worth offering, ascending.
    pub rates: Vec<u32>,
    pub max_channels: u16,
}

fn describe(device: &Device) -> (String, String) {
    let name = device
        .description()
        .map(|d| d.name().to_string())
        .unwrap_or_else(|_| "unknown device".into());
    let id = device
        .id()
        .map(|i| i.to_string())
        .unwrap_or_else(|_| name.clone());
    (name, id)
}

/// Short backend label, taken from the id prefix (`alsa:…` → `ALSA`).
pub fn backend_name() -> String {
    let id = cpal::default_host()
        .default_output_device()
        .and_then(|d| d.id().ok())
        .map(|i| i.to_string())
        .unwrap_or_default();
    match id.split(':').next().unwrap_or("") {
        "alsa" => "ALSA".into(),
        "pulse" => "PulseAudio".into(),
        "pipewire" => "PipeWire".into(),
        "jack" => "JACK".into(),
        "" => "default".into(),
        other => other.to_owned(),
    }
}

fn rates_of(device: &Device) -> (Vec<u32>, u16) {
    let mut rates: Vec<u32> = Vec::new();
    let mut channels = 1u16;
    if let Ok(configs) = device.supported_output_configs() {
        for c in configs {
            channels = channels.max(c.channels());
            for r in OFFERED_RATES {
                if c.contains_rate(r) && !rates.contains(&r) {
                    rates.push(r);
                }
            }
        }
    }
    if let Ok(cfg) = device.default_output_config() {
        channels = channels.max(cfg.channels());
        let r = cfg.sample_rate();
        if !rates.contains(&r) {
            rates.push(r);
        }
    }
    rates.sort_unstable();
    if rates.is_empty() {
        rates.extend_from_slice(&OFFERED_RATES);
    }
    (rates, channels.max(1))
}

/// ALSA, JACK and OSS shout into stderr while they probe for devices, and a
/// media player has no business printing that.  fd 2 is redirected for the
/// length of one enumeration; real problems are reported through `Result`.
struct QuietStderr {
    saved: i32,
}

impl QuietStderr {
    fn new() -> Option<QuietStderr> {
        let null = std::fs::OpenOptions::new()
            .write(true)
            .open("/dev/null")
            .ok()?;
        let saved = unsafe { libc::dup(2) };
        if saved < 0 {
            return None;
        }
        unsafe { libc::dup2(null.as_raw_fd(), 2) };
        Some(QuietStderr { saved })
    }
}

impl Drop for QuietStderr {
    fn drop(&mut self) {
        unsafe {
            libc::dup2(self.saved, 2);
            libc::close(self.saved);
        }
    }
}

/// All output devices, the system default first.
pub fn list_devices() -> Vec<DeviceInfo> {
    let _quiet = QuietStderr::new();
    let host = cpal::default_host();
    let default_id: Option<String> = host
        .default_output_device()
        .and_then(|d| d.id().ok())
        .map(|i| i.to_string());
    let mut out: Vec<DeviceInfo> = Vec::new();
    if let Ok(devices) = host.output_devices() {
        for d in devices {
            let (name, id) = describe(&d);
            let (rates, max_channels) = rates_of(&d);
            out.push(DeviceInfo {
                name,
                id,
                is_default: false,
                rates,
                max_channels,
            });
        }
    }
    if let Some(def) = &default_id
        && let Some(pos) = out.iter().position(|i| &i.id == def)
    {
        let mut d = out.remove(pos);
        d.is_default = true;
        out.insert(0, d);
    }
    out
}

/// Name of the system default output.
pub fn default_device_name() -> Option<String> {
    let _quiet = QuietStderr::new();
    let d = cpal::default_host().default_output_device()?;
    Some(describe(&d).0)
}

/// Counters that live **outside** the audio mutex.
///
/// The callback is the only writer; everybody else only reads.  They have to be
/// readable without the mutex, because a status line that blocks on the filters
/// is one more thread in the way of the callback — and the callback giving up
/// is exactly what an audible dropout is.
#[derive(Clone, Default)]
pub struct Counters {
    /// Blocks where the ring could not keep up.
    pub underruns: Arc<AtomicU64>,
    /// Frames the callback had to fill with silence.
    pub missing_frames: Arc<AtomicU64>,
    /// Frames handed to the sound card since the last reset: the yardstick for
    /// telling a cold start from a dropout.
    pub delivered: Arc<AtomicU64>,
    /// Callbacks that found the mutex held.  Lives outside the mutex because
    /// that is exactly when it is incremented.
    pub blocked: Arc<AtomicU64>,
    /// Peak and RMS of what the level stage handed out, as `f64` bits, so the
    /// level bar needs no lock either.
    pub peak_bits: Arc<AtomicU64>,
    pub rms_bits: Arc<AtomicU64>,
}

/// Everything the callback touches.  The GUI shares it through the same mutex.
pub struct AudioCore {
    pub engine: EqEngine,
    pub pump: Pump,
    pub reader: Reader,
    pub channels: usize,
    pub sample_rate: f64,
    pub counters: Counters,
    /// Cleared when the stream should emit silence.
    pub active: AtomicBool,
}

impl AudioCore {
    pub fn new(engine: EqEngine, pump: Pump, reader: Reader, channels: usize, rate: f64) -> Self {
        AudioCore {
            engine,
            pump,
            reader,
            channels: channels.clamp(1, crate::dsp::MAX_CHANNELS),
            sample_rate: rate,
            counters: Counters::default(),
            active: AtomicBool::new(true),
        }
    }

    /// Handles for the counters, for threads that must not take the mutex.
    pub fn counters(&self) -> Counters {
        self.counters.clone()
    }

    pub fn set_active(&self, on: bool) {
        self.active.store(on, Ordering::Relaxed);
    }

    /// Silence the filter states (seek, track change).
    pub fn reset(&mut self) {
        self.engine.reset();
        self.pump.reset();
        self.counters.delivered.store(0, Ordering::Relaxed);
    }

    /// Change one band of the live filter chain.
    pub fn set_band(&mut self, index: usize, band: &Band) -> Result<(), EqError> {
        self.engine.set_band(index, band)
    }

    pub fn set_bypass(&mut self, on: bool) -> bool {
        self.engine.set_bypass(on)
    }

    /// The probe tone.  It is mixed in behind the filters, so its level is what
    /// the user set and a notch at its own frequency still leaves it audible.
    pub fn set_probe(&mut self, settings: ProbeSettings) {
        self.pump.set_probe(settings.freq, settings.level_db);
        if !settings.enabled {
            self.pump.probe_off();
        }
    }

    /// Move the tone by whole octaves, relative to where it is now.
    pub fn probe_octave(&mut self, octaves: i32) {
        self.pump.shift_probe_octaves(octaves);
    }

    /// Biggest boost the filter chain asks for anywhere in the audio band — the
    /// point where the level stage starts grinding.  See [`EqEngine::peak_boost_db`].
    pub fn peak_boost_db(&self) -> f64 {
        self.engine.peak_boost_db()
    }

    /// One block of audio on its way to the sound card.
    ///
    /// `active` only decides whether the *music* flows.  The level stage and the
    /// probe always run, which is what makes the probe work while nothing is
    /// playing.
    pub fn render(&mut self, out: &mut [f32], frames: usize) {
        let nch = self.channels;
        let want = frames.min(out.len() / nch);
        if self.active.load(Ordering::Relaxed) {
            let got = self.reader.read(out, want);
            self.counters
                .delivered
                .fetch_add(got as u64, Ordering::Relaxed);
            if got < want {
                self.counters
                    .missing_frames
                    .fetch_add((want - got) as u64, Ordering::Relaxed);
                // A short block is a dropout once audio has been flowing.  The
                // old rule — count only blocks that were partly filled — hid
                // precisely the gaps people heard: a block that found the buffer
                // completely empty is the loudest kind of hole and was never
                // reported.  The empty blocks before the first samples arrive
                // (start-up, seek, track change) stay uncounted.
                if self.counters.delivered.load(Ordering::Relaxed) >= (want * 2) as u64 {
                    self.counters.underruns.fetch_add(1, Ordering::Relaxed);
                }
                for v in out[got * nch..want * nch].iter_mut() {
                    *v = 0.0;
                }
            }
            self.engine.process(&mut out[..want * nch], want);
        } else {
            for v in out[..want * nch].iter_mut() {
                *v = 0.0;
            }
        }
        self.pump.process(&mut out[..want * nch], want);
        for v in out[want * nch..].iter_mut() {
            *v = 0.0;
        }
        // Publish the level for the GUI through an atomic: a level bar that
        // takes the audio mutex would be yet another reason for the callback to
        // be told to wait.
        let meter = self.pump.take_meter();
        self.counters
            .peak_bits
            .store(meter.peak.to_bits(), Ordering::Relaxed);
        self.counters
            .rms_bits
            .store(meter.rms.to_bits(), Ordering::Relaxed);
    }
}

/// An open output stream.  Dropping it closes the device.
pub struct Sink {
    stream: Stream,
    pub core: Arc<Mutex<AudioCore>>,
    pub device_name: String,
    pub sample_rate: f64,
    pub channels: usize,
    pub buffer_frames: usize,
    /// Counter handles for readers that must not touch the mutex.
    pub counters: Counters,
    /// Spare ring handle used only to read how much audio is buffered.
    fill: Reader,
}

/// Pick a stream configuration: prefer the requested rate, two channels and
/// float samples; fall back to whatever the device actually offers.
fn choose_config(
    device: &Device,
    wanted_rate: u32,
) -> Result<(StreamConfig, SampleFormat), AudioError> {
    let name = describe(device).0;
    let mut fallback: Option<(u8, StreamConfig, SampleFormat)> = None;
    if let Ok(configs) = device.supported_output_configs() {
        for c in configs {
            if !c.contains_rate(wanted_rate) {
                continue;
            }
            let ch = c.channels();
            if ch < 1 {
                continue;
            }
            let fmt = c.sample_format();
            // Score: float beats integer, stereo beats anything else.
            let mut score = 0u8;
            if fmt == SampleFormat::F32 {
                score += 4;
            }
            if ch == 2 {
                score += 2;
            }
            let cfg = c.with_sample_rate(wanted_rate).config();
            if fallback
                .as_ref()
                .map(|(s, _, _)| score > *s)
                .unwrap_or(true)
            {
                fallback = Some((score, cfg, fmt));
            }
        }
    }
    fallback
        .map(|(_, cfg, fmt)| (cfg, fmt))
        .ok_or(AudioError::Unsupported {
            device: name,
            rate: wanted_rate,
        })
}

/// Hardware buffer size for one callback.
///
/// `buffer_ms == 0` means "use [`DEFAULT_BUFFER_MS`]".  The requested period is
/// clamped into what the driver allows; drivers that only tell us "unknown" get
/// their own default, which they know best.
fn buffer_for(supported: &SupportedBufferSize, rate: u32, buffer_ms: u32) -> BufferSize {
    let ms = if buffer_ms == 0 {
        DEFAULT_BUFFER_MS
    } else {
        buffer_ms.clamp(MIN_BUFFER_MS, MAX_BUFFER_MS)
    };
    let want = ((rate as u64 * ms as u64 / 1000).max(64)) as u32;
    match supported {
        SupportedBufferSize::Range { min, max } => {
            if *max == 0 {
                return BufferSize::Default;
            }
            BufferSize::Fixed(want.clamp(*min, *max))
        }
        SupportedBufferSize::Unknown => BufferSize::Default,
    }
}

impl Sink {
    /// Open `device_id` (or the system default) and start the callback.
    ///
    /// `build` creates the DSP for the rate and channel count that were actually
    /// negotiated — the caller cannot know them in advance.
    pub fn open<F>(
        device_id: Option<&str>,
        wanted_rate: u32,
        buffer_ms: u32,
        build: F,
    ) -> Result<(Sink, Writer), AudioError>
    where
        F: FnOnce(usize, f64, Reader) -> AudioCore,
    {
        let _quiet = QuietStderr::new();
        let host = cpal::default_host();
        let device: Device = match device_id {
            Some(want) => {
                let list: Vec<Device> = host
                    .output_devices()
                    .map_err(|e| AudioError::Config {
                        device: want.to_string(),
                        why: e.to_string(),
                    })?
                    .collect();
                // The full id (`alsa:pulse`), the part behind the backend
                // (`pulse`) and a piece of the display name all work.
                let wanted = want.to_lowercase();
                let found = list
                    .iter()
                    .find(|d| d.id().map(|i| i.to_string()).as_deref() == Ok(want))
                    .or_else(|| {
                        list.iter().find(|d| {
                            d.id()
                                .map(|i| i.to_string())
                                .is_ok_and(|id| id.rsplit(':').next() == Some(want))
                        })
                    })
                    .or_else(|| {
                        list.iter().find(|d| {
                            d.description()
                                .map(|t| t.name().to_lowercase())
                                .is_ok_and(|name| name.contains(&wanted))
                        })
                    });
                found.cloned().ok_or_else(|| AudioError::DeviceGone {
                    want: want.to_string(),
                })?
            }
            None => host.default_output_device().ok_or(AudioError::NoDevice)?,
        };
        let (device_name, _) = describe(&device);

        let (mut config, format) = match choose_config(&device, wanted_rate) {
            Ok(pair) => pair,
            Err(_) => {
                // The device does not list the rate but may still accept it.
                let cfg = device
                    .default_output_config()
                    .map_err(|e| AudioError::Config {
                        device: device_name.clone(),
                        why: e.to_string(),
                    })?;
                (cfg.config(), cfg.sample_format())
            }
        };
        if let Ok(cfg) = device.default_output_config() {
            config.buffer_size = buffer_for(cfg.buffer_size(), config.sample_rate, buffer_ms);
        }
        let rate = config.sample_rate;
        let channels = config.channels.max(1);

        let cap_frames = (rate as f64 * DEFAULT_TARGET_FILL_SEC * 4.0).max(4096.0) as usize;
        let (writer, reader) = ring(cap_frames, channels as usize);
        let fill = reader.watcher();
        let core = Arc::new(Mutex::new(build(channels as usize, rate as f64, reader)));
        // Hand the counter handles to the callback and to the caller: neither
        // may take the mutex to find out how the stream is doing.
        let counters = match core.lock() {
            Ok(g) => g.counters(),
            Err(_) => {
                return Err(AudioError::Build {
                    device: device_name.clone(),
                    why: "the audio core was poisoned while opening".to_string(),
                });
            }
        };

        let stream = match format {
            SampleFormat::F32 => build_f32(&device, &config, Arc::clone(&core), &counters),
            SampleFormat::I16 => build_i16(&device, &config, Arc::clone(&core), &counters),
            other => Err(AudioError::Build {
                device: device_name.clone(),
                why: format!("unsupported sample format {other:?}"),
            }),
        }?;

        let buffer_frames = stream.buffer_size().map(|n| n as usize).unwrap_or(512);
        stream.play().map_err(|e| AudioError::Build {
            device: device_name.clone(),
            why: e.to_string(),
        })?;
        Ok((
            Sink {
                stream,
                core,
                device_name,
                sample_rate: rate as f64,
                channels: channels as usize,
                buffer_frames,
                counters,
                fill,
            },
            writer,
        ))
    }

    pub fn pause(&self) {
        let _ = self.stream.pause();
    }

    pub fn play(&self) {
        let _ = self.stream.play();
    }

    /// Seconds of audio still waiting in the ring (0…capacity).
    ///
    /// Uses the ring's own atomics: asking the audio core would take the mutex,
    /// and the status line asks on every frame.
    pub fn fill_seconds(&self) -> f64 {
        self.fill.buffered() as f64 / self.sample_rate.max(1.0)
    }
}

fn build_f32(
    device: &Device,
    config: &StreamConfig,
    core: Arc<Mutex<AudioCore>>,
    counters: &Counters,
) -> Result<Stream, AudioError> {
    let name = describe(device).0;
    let blocked_cb = Arc::clone(&counters.blocked);
    device
        .build_output_stream(
            *config,
            move |data: &mut [f32], _info| {
                // Look away first, then wait.  Handing the sound card a period
                // of silence is an audible click, and every holder of this
                // mutex now does microsecond work (knobs, transport, filter
                // changes — counters and the level bar no longer take it at
                // all), so a short wait is the cheaper mistake.  `data` is
                // always filled: an untouched buffer would replay the previous
                // period, which is how it used to crackle.
                let mut waited = false;
                let mut guard = match core.try_lock() {
                    Ok(g) => Some(g),
                    Err(_) => {
                        waited = true;
                        core.lock().ok()
                    }
                };
                match guard.as_mut() {
                    Some(g) => {
                        let frames = data.len() / g.channels.max(1);
                        data.fill(0.0);
                        g.render(data, frames);
                    }
                    None => data.fill(0.0),
                }
                if waited {
                    blocked_cb.fetch_add(1, Ordering::Relaxed);
                }
            },
            move |e| {
                // A disconnected device must not kill the program: count it and
                // let the GUI ask for a new one.
                eprintln!("notched-music: audio error: {e}");
            },
            None,
        )
        .map_err(|e| AudioError::Build {
            device: name,
            why: e.to_string(),
        })
}

fn build_i16(
    device: &Device,
    config: &StreamConfig,
    core: Arc<Mutex<AudioCore>>,
    counters: &Counters,
) -> Result<Stream, AudioError> {
    let name = describe(device).0;
    let blocked_cb = Arc::clone(&counters.blocked);
    let mut scratch: Vec<f32> = Vec::new();
    device
        .build_output_stream(
            *config,
            move |data: &mut [i16], _info| {
                let mut waited = false;
                let mut guard = match core.try_lock() {
                    Ok(g) => Some(g),
                    Err(_) => {
                        waited = true;
                        core.lock().ok()
                    }
                };
                match guard.as_mut() {
                    Some(g) => {
                        let nch = g.channels.max(1);
                        let frames = data.len() / nch;
                        scratch.clear();
                        scratch.resize(frames * nch, 0.0);
                        g.render(&mut scratch, frames);
                        for (d, s) in data.iter_mut().zip(scratch.iter()) {
                            *d = (s.clamp(-1.0, 1.0) * 32767.0) as i16;
                        }
                    }
                    None => data.fill(0),
                }
                if waited {
                    blocked_cb.fetch_add(1, Ordering::Relaxed);
                }
            },
            move |e| {
                eprintln!("notched-music: audio error: {e}");
            },
            None,
        )
        .map_err(|e| AudioError::Build {
            device: name,
            why: e.to_string(),
        })
}

/// Rates offered for a device id (`None` = system default).
pub fn rates_for(device_id: Option<&str>) -> Vec<u32> {
    list_devices()
        .into_iter()
        .find(|d| match device_id {
            Some(want) => d.id == want,
            None => d.is_default,
        })
        .map(|d| d.rates)
        .unwrap_or_else(|| OFFERED_RATES.to_vec())
}
