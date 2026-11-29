// SPDX-License-Identifier: Apache-2.0
//! Notched Music — MP3 player with three live notch/bell filters, made for
//! listening to notched music (tinnitus retraining).
//!
//! Layout:
//!
//! * [`dsp`] — biquad design, the section chain that crossfades live changes,
//!   the volume/soft-clip/probe pump and the resampler.
//! * [`decode`] — symphonia based decoding straight to interleaved `f32`.
//! * [`audio`] — lock-free ring buffer plus the sound-card sink.
//! * [`player`] — playlist, transport, feeder thread.
//! * [`presets`] — the JSON preset format (reads the files of the older Python
//!   version of this player).
//! * [`plot`] — the frequency-response widget with the draggable handles.
//! * [`gui`] — the egui window.
//!
//! One binary, no helper processes: decoding is done in this process, so there
//! is no dependency on `ffmpeg` at run time.

pub mod audio;
pub mod decode;
pub mod dsp;
pub mod gui;
pub mod player;
pub mod plot;
pub mod presets;

/// Version from `Cargo.toml`.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
/// Project page (documentation in English).
pub const PROJECT_URL: &str = "https://github.com/denis-1337/NotchedMusic-RustPlayer";
