// SPDX-License-Identifier: Apache-2.0
//! Sound-card output.
//!
//! The audio callback is the only place in this program with a real-time
//! deadline.  It does exactly three things:
//!
//! 1. take frames from a lock-free ring buffer (silence when it runs dry, which
//!    is counted as an underrun),
//! 2. run the three-band filter chain,
//! 3. apply volume, soft clipping and the probe tone.
//!
//! It never decodes, never allocates and never takes a lock the GUI holds for
//! long — the GUI locks the core only to hand over coefficients or settings,
//! which is microseconds and only happens when the user touches something.

use std::os::fd::AsRawFd;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{BufferSize, Device, SampleFormat, Stream, StreamConfig, SupportedBufferSize};
use thiserror::Error;

use crate::audio::ring::{Reader, Writer, ring};
use crate::dsp::EqEngine;
use crate::dsp::pump::Pump;
use crate::player::DEFAULT_TARGET_FILL_SEC;

/// Sample rates the device menu offers.
pub const OFFERED_RATES: [u32; 4] = [44100, 48000, 88200, 96000];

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

/// Everything the callback touches.  The GUI shares it through the same mutex.
pub struct AudioCore {
    pub engine: EqEngine,
    pub pump: Pump,
    pub reader: Reader,
    pub channels: usize,
    pub sample_rate: f64,
    pub underruns: AtomicU64,
    pub missing_frames: AtomicU64,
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
            underruns: AtomicU64::new(0),
            missing_frames: AtomicU64::new(0),
            active: AtomicBool::new(true),
        }
    }

    pub fn set_active(&self, on: bool) {
        self.active.store(on, Ordering::Relaxed);
    }

    /// Silence the filter states (seek, track change).
    pub fn reset(&mut self) {
        self.engine.reset();
        self.pump.reset();
    }

    /// One block of audio on its way to the sound card.
    pub fn render(&mut self, out: &mut [f32], frames: usize) {
        let nch = self.channels;
        let want = frames.min(out.len() / nch);
        let got = self.reader.read(out, want);
        if got < want {
            self.missing_frames
                .fetch_add((want - got) as u64, Ordering::Relaxed);
            // Only count a real dropout once audio has started flowing; the
            // first blocks after start-up and after a track change are always
            // short and would otherwise look like dropouts.
            if got > 0 {
                self.underruns.fetch_add(1, Ordering::Relaxed);
            }
            for v in out[got * nch..want * nch].iter_mut() {
                *v = 0.0;
            }
        }
        self.engine.process(&mut out[..want * nch], want);
        self.pump.process(&mut out[..want * nch], want);
        for v in out[want * nch..].iter_mut() {
            *v = 0.0;
        }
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

/// Small hardware buffer: the ring in front of it already absorbs scheduler
/// jitter, and a big card buffer would only add latency.
fn buffer_for(supported: &SupportedBufferSize) -> BufferSize {
    match supported {
        SupportedBufferSize::Range { min, max } => {
            BufferSize::Fixed((*min).clamp(64, 1024).min(*max))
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
            config.buffer_size = buffer_for(cfg.buffer_size());
        }
        let rate = config.sample_rate;
        let channels = config.channels.max(1);

        let cap_frames = (rate as f64 * DEFAULT_TARGET_FILL_SEC * 4.0).max(4096.0) as usize;
        let (writer, reader) = ring(cap_frames, channels as usize);
        let core = Arc::new(Mutex::new(build(channels as usize, rate as f64, reader)));

        let stream = match format {
            SampleFormat::F32 => build_f32(&device, &config, Arc::clone(&core)),
            SampleFormat::I16 => build_i16(&device, &config, Arc::clone(&core)),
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
    pub fn fill_seconds(&self) -> f64 {
        let used = self
            .core
            .lock()
            .map(|c| c.reader.capacity() - c.reader.available())
            .unwrap_or(0);
        used as f64 / self.sample_rate.max(1.0)
    }
}

fn build_f32(
    device: &Device,
    config: &StreamConfig,
    core: Arc<Mutex<AudioCore>>,
) -> Result<Stream, AudioError> {
    let name = describe(device).0;
    device
        .build_output_stream(
            *config,
            move |data: &mut [f32], _info| {
                if let Ok(mut g) = core.lock() {
                    if !g.active.load(Ordering::Relaxed) {
                        data.fill(0.0);
                        return;
                    }
                    let frames = data.len() / g.channels.max(1);
                    data.fill(0.0);
                    g.render(data, frames);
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
) -> Result<Stream, AudioError> {
    let name = describe(device).0;
    let mut scratch: Vec<f32> = Vec::new();
    device
        .build_output_stream(
            *config,
            move |data: &mut [i16], _info| {
                let nch = core.lock().map(|g| g.channels).unwrap_or(2);
                let frames = data.len() / nch.max(1);
                scratch.clear();
                scratch.resize(frames * nch, 0.0);
                if let Ok(mut g) = core.lock() {
                    if g.active.load(Ordering::Relaxed) {
                        g.render(&mut scratch, frames);
                    }
                }
                for (d, s) in data.iter_mut().zip(scratch.iter()) {
                    *d = (s.clamp(-1.0, 1.0) * 32767.0) as i16;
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
