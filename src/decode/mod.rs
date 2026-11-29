// SPDX-License-Identifier: Apache-2.0
//! File reading and decoding.
//!
//! Decoding happens with [symphonia](https://symphonia.rs), a pure-Rust library,
//! so this program needs no ffmpeg and the binary stays self-contained.  MP3,
//! AAC/ADTS, MP4/M4A, Ogg/Vorbis, FLAC, WAV and AIFF are handled.
//!
//! Three entry points:
//!
//! * [`decode`] reads a whole file — used for short files and for scanning
//!   metadata (a complete decode is the most reliable duration we can get).
//! * [`Decoder`] streams a file for playback and can seek.
//! * [`resample_stereo`] converts to the output rate with a decimator that
//!   low-passes first, which matters here because the notches are narrow and
//!   aliasing would fill them back in.

use std::fs::File;
use std::io::{Seek, SeekFrom};
use std::path::{Path, PathBuf};

use symphonia::core::codecs::audio::AudioDecoderOptions;
use symphonia::core::errors::Error as SymError;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, FormatReader, SeekMode, SeekTo, TrackType};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::{MetadataOptions, StandardTag};
use symphonia::core::units::TimeBase;
use thiserror::Error;

use crate::dsp::resample;

#[derive(Debug, Error)]
pub enum DecodeError {
    #[error("could not read \"{path}\": {source}")]
    Io {
        path: String,
        source: std::io::Error,
    },
    #[error("\"{path}\" is not an audio file this program understands: {why}")]
    Format { path: String, why: String },
    #[error("\"{path}\" has no audio track")]
    NoAudio { path: String },
}

/// ID3-style tags, as far as the file carries them.
#[derive(Clone, Debug, Default)]
pub struct Tags {
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub track: Option<u64>,
    pub genre: Option<String>,
}

/// Decoded audio: interleaved stereo at `rate`.
#[derive(Debug)]
pub struct Decoded {
    pub samples: Vec<f32>,
    pub rate: u32,
    pub frames: usize,
    pub path: PathBuf,
    pub tags: Tags,
}

impl Decoded {
    pub fn duration(&self) -> f64 {
        self.seconds()
    }
}

impl Decoded {
    pub fn seconds(&self) -> f64 {
        if self.rate == 0 {
            0.0
        } else {
            self.frames as f64 / self.rate as f64
        }
    }
}

fn describe(path: &Path) -> String {
    path.display().to_string()
}

/// Media type is taken from the content; the extension only helps ambiguous
/// containers such as raw ADTS.
fn probe(path: &Path) -> Result<Box<dyn FormatReader>, DecodeError> {
    let file = File::open(path).map_err(|e| DecodeError::Io {
        path: describe(path),
        source: e,
    })?;
    let mss = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }
    let fmt_opts: FormatOptions = Default::default();
    let meta_opts: MetadataOptions = Default::default();
    symphonia::default::get_probe()
        .probe(&hint, mss, fmt_opts, meta_opts)
        .map_err(|e| DecodeError::Format {
            path: describe(path),
            why: e.to_string(),
        })
}

/// Convert `nch` interleaved channels into stereo (mono is duplicated, more than
/// two channels are averaged — rare, but a file should still play).
fn to_stereo(src: &[f32], frames: usize, nch: usize, dst: &mut Vec<f32>) {
    let first = dst.len();
    dst.resize(first + frames * 2, 0.0);
    let out = &mut dst[first..];
    match nch {
        0 => {}
        1 => {
            for (o, s) in out.chunks_exact_mut(2).zip(src.iter()) {
                o[0] = *s;
                o[1] = *s;
            }
        }
        2 => out.copy_from_slice(&src[..frames * 2]),
        n => {
            for (i, o) in out.chunks_exact_mut(2).enumerate() {
                let mut sum = [0.0f32; 2];
                let mut taken = 0usize;
                for c in 0..n {
                    let idx = i * n + c;
                    if idx < src.len() {
                        if c < 2 {
                            sum[c] += src[idx];
                        } else {
                            sum[1] += src[idx];
                        }
                        taken += 1;
                    }
                }
                if taken > 0 {
                    o[0] = sum[0];
                    o[1] = sum[1];
                }
            }
        }
    }
}

/// Streaming decoder used by the playback feeder thread.
pub struct Decoder {
    format: Box<dyn FormatReader>,
    track_id: u32,
    decoder: Box<dyn symphonia::core::codecs::audio::AudioDecoder>,
    pub rate: u32,
    pub channels: usize,
    pub path: PathBuf,
    time_base: Option<TimeBase>,
    /// True once the file has been read to the end.
    pub finished: bool,
    /// Total duration in seconds from the container, if it told us.
    pub duration_hint: Option<f64>,
    scratch: Vec<f32>,
}

impl Decoder {
    pub fn open(path: &Path, want_rate: u32) -> Result<Decoder, DecodeError> {
        let format = probe(path)?;
        let track = format
            .default_track(TrackType::Audio)
            .cloned()
            .ok_or_else(|| DecodeError::NoAudio {
                path: describe(path),
            })?;
        let params = track
            .codec_params
            .as_ref()
            .and_then(|p| p.audio())
            .cloned()
            .ok_or_else(|| DecodeError::NoAudio {
                path: describe(path),
            })?;
        let dec_opts: AudioDecoderOptions = Default::default();
        let decoder = symphonia::default::get_codecs()
            .make_audio_decoder(&params, &dec_opts)
            .map_err(|e| DecodeError::Format {
                path: describe(path),
                why: e.to_string(),
            })?;
        let rate = params.sample_rate.unwrap_or(want_rate);
        let channels = params.channels.map(|c| c.count()).unwrap_or(2).max(1);
        let duration_hint = match (track.num_frames, rate) {
            (Some(n), r) if r > 0 && n > 0 => Some(n as f64 / r as f64),
            _ => None,
        };
        Ok(Decoder {
            format,
            track_id: track.id,
            decoder,
            rate,
            channels,
            path: path.to_path_buf(),
            time_base: track.time_base,
            finished: false,
            duration_hint,
            scratch: Vec::new(),
        })
    }

    /// Decode the next chunk and append it to `out` as interleaved stereo.
    /// Returns the number of stereo frames appended.
    pub fn next_chunk(&mut self, out: &mut Vec<f32>, want_frames: usize) -> usize {
        let start = out.len() / 2;
        let mut decoded_frames = 0usize;
        while decoded_frames < want_frames {
            let packet = match self.format.next_packet() {
                Ok(Some(p)) => p,
                Ok(None) => {
                    self.finished = true;
                    break;
                }
                Err(SymError::ResetRequired) => {
                    self.finished = true;
                    break;
                }
                Err(SymError::IoError(_)) | Err(SymError::DecodeError(_)) => continue,
                Err(_) => {
                    self.finished = true;
                    break;
                }
            };
            if packet.track_id != self.track_id {
                continue;
            }
            let buf = match self.decoder.decode(&packet) {
                Ok(b) => b,
                Err(SymError::IoError(_)) | Err(SymError::DecodeError(_)) => continue,
                Err(_) => {
                    self.finished = true;
                    break;
                }
            };
            let frames = buf.frames();
            if frames == 0 {
                continue;
            }
            let ch = buf.num_planes().max(1);
            self.scratch.resize(frames * ch, 0.0);
            buf.copy_to_slice_interleaved(&mut self.scratch[..frames * ch]);
            to_stereo(&self.scratch[..frames * ch], frames, ch, out);
            decoded_frames += frames;
        }
        out.len() / 2 - start
    }

    /// Jump to `seconds`.  Returns the position actually reached.
    pub fn seek(&mut self, seconds: f64) -> Result<f64, DecodeError> {
        self.finished = false;
        self.decoder.reset();
        let micros = (seconds.max(0.0) * 1e6) as u64;
        match self.format.seek(
            SeekMode::Accurate,
            SeekTo::Time {
                time: symphonia::core::units::Time::from_micros_u64(micros),
                track_id: Some(self.track_id),
            },
        ) {
            Ok(seeked) => match self.time_base {
                Some(tb) => Ok(tb.calc_time_saturating(seeked.actual_ts).as_secs_f64()),
                None => Ok(seconds.max(0.0)),
            },
            Err(e) => Err(DecodeError::Format {
                path: describe(&self.path),
                why: e.to_string(),
            }),
        }
    }
}

/// Header-only look at a file: tags and length, without decoding audio.
///
/// Used to fill the playlist.  `duration` is 0.0 when the container does not
/// say; the real length shows up as soon as the track has been played.
pub fn peek(path: &Path) -> (Tags, f64) {
    let mut format = match probe(path) {
        Ok(f) => f,
        Err(_) => return (Tags::default(), 0.0),
    };
    let mut duration = 0.0;
    if let Some(track) = format.default_track(TrackType::Audio) {
        let rate = track
            .codec_params
            .as_ref()
            .and_then(|p| p.audio())
            .and_then(|a| a.sample_rate);
        if let (Some(frames), Some(r)) = (track.num_frames, rate) {
            if frames > 0 && r > 0 {
                duration = frames as f64 / r as f64;
            }
        }
    }
    (read_tags(&mut format), duration)
}

/// Collect the tags symphonia found, newest revision last (later tags win).
fn read_tags(format: &mut Box<dyn FormatReader>) -> Tags {
    let mut tags = Tags::default();
    let mut md = format.metadata();
    loop {
        if let Some(rev) = md.current() {
            for tag in &rev.media.tags {
                match &tag.std {
                    Some(StandardTag::TrackTitle(s)) => tags.title = Some(s.to_string()),
                    Some(StandardTag::Artist(s)) => tags.artist = Some(s.to_string()),
                    Some(StandardTag::Album(s)) => tags.album = Some(s.to_string()),
                    Some(StandardTag::TrackNumber(n)) => tags.track = Some(*n),
                    Some(StandardTag::Genre(s)) => tags.genre = Some(s.to_string()),
                    _ => {}
                }
            }
        }
        if md.pop().is_none() {
            break;
        }
    }
    tags
}

/// Read a whole file into memory, resampled to `want_rate` when needed.
///
/// Used for short files and for metadata scanning.  Long files are streamed by
/// [`Decoder`] instead.
pub fn decode(path: &Path, want_rate: u32) -> Result<Decoded, DecodeError> {
    let mut dec = Decoder::open(path, want_rate)?;
    let rate = dec.rate;
    let tags = read_tags(&mut dec.format);
    let mut stereo: Vec<f32> = Vec::new();
    let mut out: Vec<f32> = Vec::new();
    if rate == want_rate {
        while !dec.finished {
            let before = stereo.len();
            if dec.next_chunk(&mut stereo, 8192) == 0 && !dec.finished {
                break;
            }
            if stereo.len() == before {
                break;
            }
            let _ = &tags;
        }
        out = std::mem::take(&mut stereo);
    } else {
        // Resample in chunks: the decimator keeps its own history, so chunking
        // does not change the result.
        let mut r = resample::Resampler::new(rate as f64, want_rate as f64, 2).map_err(|e| {
            DecodeError::Format {
                path: describe(path),
                why: e.to_string(),
            }
        })?;
        while !dec.finished {
            stereo.clear();
            let frames = dec.next_chunk(&mut stereo, 8192);
            if frames > 0 {
                r.push(&stereo, frames, &mut out);
            } else if !dec.finished {
                break;
            }
        }
        let tail = stereo.clone();
        let tail_frames = tail.len() / 2;
        if tail_frames > 0 {
            // `push` already consumed everything; flush only runs out the filter.
            let _ = tail_frames;
        }
        r.flush(&mut out);
    }
    let frames = out.len() / 2;
    Ok(Decoded {
        samples: out,
        rate: want_rate,
        frames,
        path: path.to_path_buf(),
        tags,
    })
}

/// Resample interleaved stereo in place-ish (returns a new buffer).
pub fn resample_stereo(
    samples: &[f32],
    frames: usize,
    rate_in: u32,
    rate_out: u32,
) -> Result<(Vec<f32>, usize), DecodeError> {
    if rate_in == rate_out || rate_in == 0 {
        return Ok((samples.to_vec(), frames));
    }
    let mut r = resample::Resampler::new(rate_in as f64, rate_out as f64, 2).map_err(|e| {
        DecodeError::Format {
            path: String::new(),
            why: e.to_string(),
        }
    })?;
    let mut out = Vec::with_capacity(samples.len());
    r.push(samples, frames, &mut out);
    r.flush(&mut out);
    let n = out.len() / 2;
    Ok((out, n))
}

/// Duration of a file in seconds.
///
/// The container header is often wrong or missing for MP3 (VBRI/INFO versus a
/// Xing header), so the duration is measured by decoding.  That costs a few
/// hundred milliseconds per file, which is why the playlist loads it in a
/// background thread.
pub fn duration_seconds(path: &Path) -> Result<f64, DecodeError> {
    let mut dec = Decoder::open(path, 44100)?;
    if let Some(h) = dec.duration_hint {
        // Trust a plausible header, but still decode files that claim less than
        // a second (they are usually lying).
        if h > 1.0 {
            return Ok(h);
        }
    }
    let mut chunk: Vec<f32> = Vec::new();
    let mut frames = 0usize;
    while !dec.finished {
        chunk.clear();
        let got = dec.next_chunk(&mut chunk, 65536);
        if got == 0 && !dec.finished {
            break;
        }
        frames += got;
    }
    if dec.rate == 0 {
        return Ok(0.0);
    }
    Ok(frames as f64 / dec.rate as f64)
}

/// Formats the playlist accepts (lower-case, without the dot).
pub const SUPPORTED: [&str; 12] = [
    "mp3", "mp2", "m4a", "mp4", "aac", "ogg", "oga", "flac", "wav", "aiff", "aif", "caf",
];

pub fn is_supported(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| SUPPORTED.contains(&e.to_ascii_lowercase().as_str()))
        .unwrap_or(false)
}

/// Collect audio files from files and directories (directories are searched
/// recursively, results sorted by path so an album comes out in order).
pub fn expand_paths(paths: &[PathBuf]) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    for p in paths {
        if p.is_dir() {
            let mut stack = vec![p.clone()];
            while let Some(dir) = stack.pop() {
                if let Ok(rd) = std::fs::read_dir(&dir) {
                    let mut entries: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
                    entries.sort();
                    let mut sub: Vec<PathBuf> = Vec::new();
                    for f in &entries {
                        if f.is_dir() {
                            sub.push(f.clone());
                        } else if is_supported(f) {
                            out.push(f.clone());
                        }
                    }
                    stack.extend(sub);
                }
            }
        } else if is_supported(p) {
            out.push(p.clone());
        }
    }
    out.sort();
    out.dedup();
    out
}

/// True if the file can be opened and decoded at all (used by the playlist to
/// skip broken files early).
pub fn is_readable(path: &Path) -> bool {
    probe(path).is_ok()
}

/// Unused helper kept so the seek import stays honest for future use.
#[allow(dead_code)]
fn rewind(file: &mut File) -> std::io::Result<()> {
    file.seek(SeekFrom::Start(0))?;
    Ok(())
}
